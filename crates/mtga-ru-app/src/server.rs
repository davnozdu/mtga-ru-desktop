//! Local HTTP server & REST API powering both the simple Desktop GUI and the SteamOS Decky Loader plugin.

use std::fs;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use mtga_ru_core::{
    cards::{self, ExportOptions},
    compiler,
    llm::{self, TranslateProgress},
    packs::PackStore,
    patcher, rules, updater, APP_VERSION,
};

const WEB_UI_HTML: &str = include_str!("web_ui.html");

struct AppState {
    store: Mutex<PackStore>,
    exe_dir: PathBuf,
    port: u16,
    llm_stop: Arc<AtomicBool>,
    llm_progress: Arc<Mutex<TranslateProgress>>,
}

fn lan_ip() -> String {
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = s.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".into()
}

fn json_resp<T: serde::Serialize>(code: u16, val: &T) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    Response::from_data(body)
        .with_status_code(StatusCode(code))
        .with_header(Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap())
        .with_header(Header::from_bytes("Access-Control-Allow-Origin", "*").unwrap())
}

fn ok_msg(msg: impl Into<String>) -> Response<std::io::Cursor<Vec<u8>>> {
    json_resp(200, &serde_json::json!({ "ok": true, "message": msg.into() }))
}

fn err_msg(code: u16, msg: impl Into<String>) -> Response<std::io::Cursor<Vec<u8>>> {
    json_resp(code, &serde_json::json!({ "ok": false, "error": msg.into() }))
}

fn read_json<T: for<'de> Deserialize<'de>>(req: &mut Request) -> Result<T, String> {
    let mut s = String::new();
    req.as_reader().read_to_string(&mut s).map_err(|e| e.to_string())?;
    serde_json::from_str(&s).map_err(|e| format!("Некорректный JSON: {}", e))
}

fn scan_downloads() -> Vec<serde_json::Value> {
    let dl = patcher::home_dir().join("Downloads");
    let Ok(rd) = fs::read_dir(&dl) else { return Vec::new() };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| {
        std::cmp::Reverse(
            e.metadata()
                .and_then(|m| m.modified())
                .ok(),
        )
    });
    let mut out = Vec::new();
    for e in entries.into_iter().take(40) {
        let p = e.path();
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
        let low = name.to_lowercase();
        if p.is_file() && (low.ends_with(".zip") || low.ends_with(".txt") || low.ends_with(".json") || low.ends_with(".bin")) {
            let kb = e.metadata().map(|m| m.len() / 1024).unwrap_or(0).max(1);
            out.push(serde_json::json!({ "name": name, "path": p.to_string_lossy(), "size_kb": kb, "is_dir": false }));
        } else if p.is_dir() && (p.join("BepInEx/Translation").is_dir() || low.contains("magic") || low.contains("mtga") || low.contains("translation")) {
            out.push(serde_json::json!({ "name": format!("{}/", name), "path": p.to_string_lossy(), "size_kb": 0, "is_dir": true }));
        }
        if out.len() >= 15 {
            break;
        }
    }
    out
}

fn handle(req: &mut Request, st: &Arc<AppState>) -> Response<std::io::Cursor<Vec<u8>>> {
    let full_url = req.url().to_string();
    let (path, query) = full_url.split_once('?').unwrap_or((&full_url, ""));
    let method = req.method().clone();

    if method == Method::Options {
        return Response::from_data(Vec::new())
            .with_status_code(204)
            .with_header(Header::from_bytes("Access-Control-Allow-Origin", "*").unwrap())
            .with_header(Header::from_bytes("Access-Control-Allow-Methods", "GET, POST, OPTIONS").unwrap())
            .with_header(Header::from_bytes("Access-Control-Allow-Headers", "Content-Type, X-Filename").unwrap());
    }

    match (method, path) {
        (Method::Get, "/") => Response::from_data(WEB_UI_HTML.as_bytes().to_vec())
            .with_header(Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap()),

        (Method::Get, "/orig") => {
            let orig = st.store.lock().unwrap().config.show_orig;
            Response::from_data(if orig { b"1\n".to_vec() } else { b"0\n".to_vec() })
                .with_header(Header::from_bytes("Content-Type", "text/plain").unwrap())
        }

        (Method::Get, "/api/status") => {
            let store = st.store.lock().unwrap();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            let ps = patcher::status(gdir.as_deref(), &store.data_dir);
            let mut packs: Vec<_> = store.config.packs.values().cloned().collect();
            packs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            let llm_prog = st.llm_progress.lock().unwrap().clone();
            let has_key = !store.config.llm.api_key.trim().is_empty();
            let has_card_db = gdir.as_deref().and_then(cards::find_card_db).is_some();

            json_resp(
                200,
                &serde_json::json!({
                    "version": APP_VERSION,
                    "patch": ps,
                    "active_pack": store.config.active_pack,
                    "packs": packs,
                    "fit": store.config.fit,
                    "font_fix": store.config.font_fix,
                    "marquee": store.config.marquee,
                    "original": store.config.original,
                    "touch_mode": store.config.touch_mode,
                    "gamepad_mode": store.config.gamepad_mode,
                    "show_orig": store.config.show_orig,
                    "has_card_db": has_card_db,
                    "web_url": format!("http://{}:{}", lan_ip(), st.port),
                    "dict_sync_url": store.config.dict_sync_url,
                    "dict_sync_has_token": !store.config.dict_sync_token.trim().is_empty(),
                    "downloads": scan_downloads(),
                    "llm": {
                        "base_url": store.config.llm.base_url,
                        "model": store.config.llm.model,
                        "threads": store.config.llm.threads,
                        "has_key": has_key,
                        "progress": llm_prog,
                    }
                }),
            )
        }

        (Method::Post, "/api/patch") => {
            let store = st.store.lock().unwrap();
            let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) else {
                return err_msg(400, "MTG Arena не найдена. Установите игру или укажите путь.");
            };
            let Some(agent) = patcher::find_bundled_agent(&st.exe_dir) else {
                return err_msg(500, format!("Не найден нативный агент рядом с {}", st.exe_dir.display()));
            };
            match patcher::install_patch(
                &gdir,
                &store.data_dir,
                &agent,
                store.active_dict_bin().as_deref(),
                store.config.flags(),
                st.port as u32,
            ) {
                Ok(m) => ok_msg(m),
                Err(e) => err_msg(500, e),
            }
        }

        (Method::Post, "/api/unpatch") => {
            let store = st.store.lock().unwrap();
            let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) else {
                return err_msg(400, "MTG Arena не найдена.");
            };
            match patcher::uninstall_patch(&gdir, &store.data_dir) {
                Ok(m) => ok_msg(m),
                Err(e) => err_msg(500, e),
            }
        }

        (Method::Post, "/api/launch") => {
            let store = st.store.lock().unwrap();
            let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) else {
                return err_msg(400, "MTG Arena не найдена.");
            };
            match patcher::launch_game(&gdir, &store.data_dir) {
                Ok(m) => ok_msg(m),
                Err(e) => err_msg(500, e),
            }
        }

        (Method::Post, "/api/game-dir") => {
            #[derive(Deserialize)]
            struct Body { path: String }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            store.config.custom_game_dir = b.path.trim().to_string();
            let _ = store.save_config();
            let found = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            if let Some(p) = found {
                ok_msg(format!("Игра найдена: {}", p.display()))
            } else {
                err_msg(404, "В указанной папке не найдена MTGA.exe / MTGA.app")
            }
        }

        (Method::Post, "/api/import") => {
            #[derive(Deserialize)]
            struct Body {
                path: String,
                #[serde(default)]
                merge: bool,
            }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            match store.import_source(&PathBuf::from(&b.path), None, st.port as u32, b.merge, gdir.as_deref()) {
                Ok(meta) => {
                    if let Some(gd) = gdir {
                        if let Some(d) = store.active_dict_bin() {
                            let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), st.port as u32);
                        }
                    }
                    ok_msg(format!("Словарь «{}» собран: {} пар ({} КБ)", meta.name, meta.pairs, meta.bytes / 1024))
                }
                Err(e) => err_msg(400, e),
            }
        }

        (Method::Post, "/api/upload") => {
            let fname = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("X-Filename"))
                .map(|h| url_decode(h.value.as_str()))
                .unwrap_or_else(|| "archive.zip".to_string());
            let safe = PathBuf::from(&fname)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archive.zip".to_string());

            let mut buf = Vec::new();
            if req.as_reader().read_to_end(&mut buf).is_err() || buf.is_empty() {
                return err_msg(400, "Пустой файл");
            }
            let mut store = st.store.lock().unwrap();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            let up_dir = store.data_dir.join("uploads");
            let _ = fs::create_dir_all(&up_dir);
            let tmp_path = up_dir.join(&safe);
            if fs::write(&tmp_path, &buf).is_err() {
                return err_msg(500, "Не удалось сохранить загруженный файл");
            }
            let merge = query.contains("merge=1");
            let res = store.import_source(&tmp_path, Some(&safe), st.port as u32, merge, gdir.as_deref());
            let _ = fs::remove_file(&tmp_path);
            match res {
                Ok(meta) => {
                    if let Some(gd) = gdir {
                        if let Some(d) = store.active_dict_bin() {
                            let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), st.port as u32);
                        }
                    }
                    ok_msg(format!("Загружен и собран «{}»: {} пар ({} КБ)", meta.name, meta.pairs, meta.bytes / 1024))
                }
                Err(e) => err_msg(400, e),
            }
        }

        (Method::Post, "/api/packs/select") => {
            #[derive(Deserialize)]
            struct Body { slug: String }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            if !store.pack_dir(&b.slug).join("dict.bin").is_file() {
                return err_msg(404, "Пак не найден");
            }
            store.config.active_pack = b.slug;
            let _ = store.save_config();
            if let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) {
                if let Some(d) = store.active_dict_bin() {
                    let _ = patcher::deploy_dict(&gdir, &store.data_dir, &d, store.config.flags(), st.port as u32);
                }
            }
            ok_msg("Активный перевод переключён")
        }

        (Method::Post, "/api/packs/delete") => {
            #[derive(Deserialize)]
            struct Body { slug: String }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            match store.delete_pack(&b.slug) {
                Ok(()) => ok_msg("Пак удалён"),
                Err(e) => err_msg(500, e),
            }
        }

        (Method::Post, "/api/packs/rebuild") => {
            let mut store = st.store.lock().unwrap();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            match store.rebuild_active(st.port as u32, gdir.as_deref()) {
                Ok(stats) => {
                    if let Some(gd) = gdir {
                        if let Some(d) = store.active_dict_bin() {
                            let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), st.port as u32);
                        }
                    }
                    ok_msg(format!("Словарь пересобран: {} пар ({} КБ)", stats.pairs, stats.bytes / 1024))
                }
                Err(e) => err_msg(400, e),
            }
        }

        (Method::Post, "/api/flags") => {
            #[derive(Deserialize)]
            struct Body {
                fit: bool,
                font_fix: bool,
                marquee: bool,
                original: bool,
                #[serde(default)]
                touch_mode: bool,
                #[serde(default)]
                gamepad_mode: bool,
            }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            store.config.fit = b.fit;
            store.config.font_fix = b.font_fix;
            store.config.marquee = b.marquee;
            store.config.original = b.original;
            store.config.touch_mode = b.touch_mode;
            store.config.gamepad_mode = b.gamepad_mode;
            let _ = store.save_config();
            let flags = store.config.flags();
            if let Some(d) = store.active_dict_bin() {
                compiler::patch_dict_flags(&d, flags, st.port as u32);
            }
            if let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) {
                let deployed = patcher::runtime_ru_dir(&gdir, &store.data_dir).join("dict.bin");
                compiler::patch_dict_flags(&deployed, flags, st.port as u32);
            }
            ok_msg("Настройки применены")
        }

        (Method::Post, "/api/orig") => {
            #[derive(Deserialize)]
            struct Body { enabled: bool }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            store.config.show_orig = b.enabled;
            let _ = store.save_config();
            if let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) {
                let ru_dir = patcher::runtime_ru_dir(&gdir, &store.data_dir);
                let _ = fs::create_dir_all(&ru_dir);
                let _ = fs::write(ru_dir.join("orig"), if b.enabled { "1\n" } else { "0\n" });
            }
            ok_msg(if b.enabled { "Показан оригинал (EN)" } else { "Включён русский перевод (RU)" })
        }

        (Method::Get, "/api/cards/search") => {
            let q = query
                .split('&')
                .find_map(|p| p.strip_prefix("q="))
                .map(url_decode)
                .unwrap_or_default();
            let store = st.store.lock().unwrap();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            let pairs = store.load_active_pairs();
            let items = cards::search_cards(gdir.as_deref(), &pairs, &q, 40);
            json_resp(200, &items)
        }

        (Method::Post, "/api/cards/edit") => {
            #[derive(Deserialize)]
            struct Body { en: String, ru: String }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            match store.upsert_pairs(&[(b.en, b.ru)], st.port as u32, gdir.as_deref()) {
                Ok(stats) => {
                    if let Some(gd) = gdir {
                        if let Some(d) = store.active_dict_bin() {
                            let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), st.port as u32);
                        }
                    }
                    ok_msg(format!("Сохранено! Словарь пересобран ({} пар)", stats.pairs))
                }
                Err(e) => err_msg(400, e),
            }
        }

        (Method::Post, "/api/validate") => {
            let store = st.store.lock().unwrap();
            let pairs: Vec<(String, String)> = store.load_active_pairs().into_iter().collect();
            let report = rules::validate_pack(&pairs);
            json_resp(200, &report)
        }

        (Method::Post, "/api/llm/config") => {
            #[derive(Deserialize)]
            struct Body {
                base_url: String,
                api_key: String,
                model: String,
                threads: usize,
            }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            store.config.llm.base_url = if b.base_url.trim().is_empty() {
                llm::DEEPSEEK_URL.into()
            } else {
                b.base_url.trim().to_string()
            };
            if !b.api_key.trim().is_empty() {
                store.config.llm.api_key = b.api_key.trim().to_string();
            }
            if !b.model.trim().is_empty() {
                store.config.llm.model = b.model.trim().to_string();
            }
            store.config.llm.threads = b.threads.clamp(1, 4);
            let _ = store.save_config();
            ok_msg("Настройки нейросети сохранены")
        }

        (Method::Post, "/api/llm/start") => {
            if st.llm_progress.lock().unwrap().running {
                return err_msg(409, "Перевод уже выполняется");
            }
            let Ok(opts) = read_json::<ExportOptions>(req) else { return err_msg(400, "Некорректный запрос"); };
            let (cfg, gdir, existing) = {
                let store = st.store.lock().unwrap();
                let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
                (store.config.llm.clone(), gdir, store.load_active_pairs())
            };
            let Some(gdir) = gdir else {
                return err_msg(400, "MTG Arena не найдена — нужна база карт Raw_CardDatabase_*.mtga");
            };
            if cfg.api_key.trim().is_empty() && !cfg.base_url.contains("localhost") && !cfg.base_url.contains("127.0.0.1") {
                return err_msg(400, "Укажите API-ключ нейросети");
            }
            let items = match cards::export_for_translation(&gdir, &existing, &opts) {
                Ok(v) if !v.is_empty() => v,
                Ok(_) => return ok_msg("Всё уже переведено — новых строк нет!"),
                Err(e) => return err_msg(400, e),
            };
            let count = items.len();
            st.llm_stop.store(false, Ordering::Release);
            let st_clone = st.clone();
            let stop = st.llm_stop.clone();
            let prog = st.llm_progress.clone();

            std::thread::spawn(move || {
                llm::run_translation(cfg, items, stop, prog, move |batch| {
                    let mut store = st_clone.store.lock().unwrap();
                    let gd = patcher::find_game_dir(Some(&store.config.custom_game_dir));
                    if store.upsert_pairs(&batch, st_clone.port as u32, gd.as_deref()).is_ok() {
                        if let Some(gd) = gd {
                            if let Some(d) = store.active_dict_bin() {
                                let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), st_clone.port as u32);
                            }
                        }
                    }
                });
            });
            ok_msg(format!("Запущен перевод нейросетью: {} строк", count))
        }

        (Method::Post, "/api/llm/stop") => {
            st.llm_stop.store(true, Ordering::Release);
            ok_msg("Остановка перевода...")
        }

        (Method::Get, "/api/llm/progress") => {
            let p = st.llm_progress.lock().unwrap().clone();
            json_resp(200, &p)
        }

        (Method::Get, "/api/log") => {
            let store = st.store.lock().unwrap();
            let txt = if let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) {
                let p = patcher::runtime_ru_dir(&gdir, &store.data_dir).join("mtga_ru.log");
                fs::read_to_string(p)
                    .map(|s| s.lines().rev().take(80).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"))
                    .unwrap_or_else(|_| "Лог пока пуст — запустите MTG Arena.".into())
            } else {
                "MTG Arena не найдена.".into()
            };
            json_resp(200, &serde_json::json!({ "log": txt }))
        }

        (Method::Get, "/api/export.zip") => {
            let store = st.store.lock().unwrap();
            match store.export_active_zip() {
                Ok(bytes) => Response::from_data(bytes)
                    .with_header(Header::from_bytes("Content-Type", "application/zip").unwrap())
                    .with_header(
                        Header::from_bytes(
                            "Content-Disposition",
                            "attachment; filename=\"dict-master.zip\"",
                        )
                        .unwrap(),
                    ),
                Err(e) => err_msg(400, e),
            }
        }

        (Method::Post, "/api/sync/config") => {
            #[derive(Deserialize)]
            struct Body {
                url: String,
                #[serde(default)]
                token: String,
            }
            let Ok(b) = read_json::<Body>(req) else { return err_msg(400, "Некорректный запрос"); };
            let mut store = st.store.lock().unwrap();
            store.config.dict_sync_url = if b.url.trim().is_empty() {
                mtga_ru_core::packs::default_sync_url()
            } else {
                b.url.trim().to_string()
            };
            if !b.token.trim().is_empty() {
                store.config.dict_sync_token = b.token.trim().to_string();
            }
            let _ = store.save_config();
            ok_msg("Источник синхронизации словаря сохранён")
        }

        (Method::Post, "/api/sync/pull") => {
            #[derive(Deserialize, Default)]
            struct Body {
                #[serde(default)]
                url: String,
                #[serde(default)]
                merge: bool,
            }
            let b = read_json::<Body>(req).unwrap_or_default();
            let mut store = st.store.lock().unwrap();
            let url = if b.url.trim().is_empty() {
                store.config.dict_sync_url.clone()
            } else {
                b.url.trim().to_string()
            };
            let tok = store.config.dict_sync_token.clone();
            let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
            match store.pull_from_url(&url, &tok, b.merge, st.port as u32, gdir.as_deref()) {
                Ok(meta) => {
                    if let Some(gd) = gdir {
                        if let Some(d) = store.active_dict_bin() {
                            let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), st.port as u32);
                        }
                    }
                    ok_msg(format!(
                        "Словарь синхронизирован: «{}» ({} пар, {} КБ)",
                        meta.name,
                        meta.pairs,
                        meta.bytes / 1024
                    ))
                }
                Err(e) => err_msg(400, e),
            }
        }

        (Method::Get, "/api/update/check") => match updater::check_for_updates() {
            Ok(u) => json_resp(200, &u),
            Err(e) => err_msg(502, e),
        },

        _ => err_msg(404, "Not found"),
    }
}

fn url_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
            out.push(b[i]);
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn run_server(bind: &str, port: u16, data_dir: PathBuf, exe_dir: PathBuf) -> Result<(), String> {
    let addr = format!("{}:{}", bind, port);
    let server = Server::http(&addr).map_err(|e| format!("Не удалось открыть {}: {}", addr, e))?;
    println!("MTGA RU server listening on http://{}", addr);

    let state = Arc::new(AppState {
        store: Mutex::new(PackStore::open(data_dir)),
        exe_dir,
        port,
        llm_stop: Arc::new(AtomicBool::new(false)),
        llm_progress: Arc::new(Mutex::new(TranslateProgress::default())),
    });

    for mut req in server.incoming_requests() {
        let st = state.clone();
        std::thread::spawn(move || {
            let resp = handle(&mut req, &st);
            let _ = req.respond(resp);
        });
    }
    Ok(())
}
