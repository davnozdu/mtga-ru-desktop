//! `/journal` и `/api/journal/*`: журнал партий, закладки, колоды, помощник по колоде.
//!
//! Только для запросов с этого же компьютера: в логе игры есть данные аккаунта, поэтому сеть
//! (режим `--server` слушает 0.0.0.0) к журналу не допускается, а заголовка CORS здесь нет.

use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use tiny_http::{Header, Method, Request, Response, StatusCode};

use mtga_ru_core::{journal, llm, packs::PackPairs, patcher};

use crate::server::AppState;

const JOURNAL_HTML: &str = include_str!("journal/journal.html");
const MATCHLOG_JS: &str = include_str!("journal/matchlog.js");

type Resp = Response<std::io::Cursor<Vec<u8>>>;

/// Окно поверх игры (ставит window.rs, если оно есть на этой системе).
pub static OVERLAY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
/// Горячая клавиша окна поверх игры, если зарегистрирована.
pub static HOTKEY: OnceLock<&'static str> = OnceLock::new();

/// Переводы активного пака: держим в памяти, перечитываем только если пак сменился или обновился.
static PAIRS: Mutex<Option<(String, std::time::SystemTime, Arc<PackPairs>)>> = Mutex::new(None);

fn active_pairs(st: &AppState) -> Arc<PackPairs> {
    let (slug, path) = {
        let s = st.store.lock().unwrap();
        let slug = s.config.active_pack.clone();
        (slug.clone(), s.pack_dir(&slug).join("pack.json"))
    };
    let mt = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
    let mut g = PAIRS.lock().unwrap();
    if let Some((s, t, p)) = g.as_ref() {
        if *s == slug && *t == mt {
            return p.clone();
        }
    }
    let p = Arc::new(st.store.lock().unwrap().load_active_pairs());
    *g = Some((slug, mt, p.clone()));
    p
}

fn json<T: serde::Serialize>(code: u16, v: &T) -> Resp {
    Response::from_data(serde_json::to_vec(v).unwrap_or_default())
        .with_status_code(StatusCode(code))
        .with_header(Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
}

fn err(code: u16, msg: &str) -> Resp {
    json(code, &serde_json::json!({ "ok": false, "error": msg }))
}

fn param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        (k == key).then(|| crate::server::url_decode(v))
    })
}

fn header<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str())
}

/// Запрос с этого компьютера, к нашему адресу и (для POST) со страницы нашего же сервера.
fn local_only(req: &Request, method: &Method, port: u16) -> Result<(), Resp> {
    let loopback = req.remote_addr().map(|a| a.ip().is_loopback()).unwrap_or(false);
    if !loopback {
        return Err(err(403, "Журнал открывается только на этом компьютере"));
    }
    let host = header(req, "Host").unwrap_or("");
    let ok_host = [format!("127.0.0.1:{}", port), format!("localhost:{}", port)];
    if !ok_host.iter().any(|h| h == host) {
        return Err(err(403, "Неверный адрес"));
    }
    if *method == Method::Post {
        if let Some(o) = header(req, "Origin") {
            if !ok_host.iter().any(|h| o == format!("http://{}", h)) {
                return Err(err(403, "Чужая страница"));
            }
        }
    }
    Ok(())
}

fn body(req: &mut Request, max: usize) -> Result<Vec<u8>, Resp> {
    let mut b = Vec::new();
    req.as_reader().take(max as u64 + 1).read_to_end(&mut b).map_err(|_| err(400, "Не прочитал запрос"))?;
    if b.len() > max {
        return Err(err(413, "Слишком большой запрос"));
    }
    Ok(b)
}

fn game_dir(st: &AppState) -> Option<std::path::PathBuf> {
    let s = st.store.lock().unwrap();
    patcher::find_game_dir(Some(&s.config.custom_game_dir))
}

pub fn handle(req: &mut Request, method: &Method, path: &str, query: &str, st: &Arc<AppState>) -> Option<Resp> {
    if !(path == "/journal" || path.starts_with("/journal/") || path.starts_with("/api/journal/")) {
        return None;
    }
    if let Err(r) = local_only(req, method, st.port) {
        return Some(r);
    }
    let data_dir = st.store.lock().unwrap().data_dir.clone();
    let r = match (method, path) {
        (Method::Get, "/journal") | (Method::Get, "/journal/") => Response::from_data(JOURNAL_HTML.as_bytes().to_vec())
            .with_header(Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap())
            .with_header(Header::from_bytes("Cache-Control", "no-cache").unwrap()),
        (Method::Get, "/journal/matchlog.js") => Response::from_data(MATCHLOG_JS.as_bytes().to_vec())
            .with_header(Header::from_bytes("Content-Type", "application/javascript; charset=utf-8").unwrap())
            .with_header(Header::from_bytes("Cache-Control", "no-cache").unwrap()),

        (Method::Get, "/api/journal/caps") => {
            let llm_on = st.store.lock().unwrap().config.llm.configured();
            json(200, &serde_json::json!({
                "platform": patcher::current_os_name(),
                "llm": llm_on,
                "overlay": OVERLAY.get().is_some(),
                "hotkey": HOTKEY.get().copied(),
                "imgCacheMB": journal::img_cache_size(&data_dir) / 1_048_576,
                "imgCacheMaxMB": journal::IMG_CACHE_MAX / 1_048_576,
            }))
        }

        (Method::Get, "/api/journal/sources") => {
            let s = journal::log_sources(&data_dir);
            let note = if s.is_empty() {
                "Player.log не найден. Запустите MTG Arena хотя бы раз; на Linux вне Steam укажите папку лога в переменной MTGA_RU_LOG_DIR."
            } else {
                ""
            };
            json(200, &serde_json::json!({ "sources": s, "note": note }))
        }

        (Method::Get, "/api/journal/read") => {
            let id = param(query, "id").unwrap_or_default();
            let from = param(query, "from").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let max = param(query, "max").and_then(|v| v.parse::<u64>().ok()).unwrap_or(journal::READ_MAX);
            // путь — только из нашего же списка источников, не от страницы
            let Some(src) = journal::log_sources(&data_dir).into_iter().find(|s| s.id == id) else {
                return Some(err(404, "Нет такого источника"));
            };
            match journal::read_range(&src.path, from, max) {
                Ok((bytes, size)) => Response::from_data(bytes)
                    .with_header(Header::from_bytes("Content-Type", "application/octet-stream").unwrap())
                    .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
                    .with_header(Header::from_bytes("X-Size", size.to_string()).unwrap()),
                Err(e) => err(500, &e),
            }
        }

        (Method::Get, "/api/journal/kv") => {
            let key = param(query, "key").unwrap_or_default();
            match journal::kv_read(&data_dir, &key) {
                Ok(Some(b)) => {
                    let rev = journal::kv_revision(Some(&b));
                    Response::from_data(b)
                    .with_header(Header::from_bytes("X-Revision", rev).unwrap())
                    .with_header(Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap())
                    .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
                }
                Ok(None) => err(404, "нет"),
                Err(e) => err(500, &e),
            }
        }
        (Method::Post, "/api/journal/kv") => {
            let key = param(query, "key").unwrap_or_default();
            let b = match body(req, 32 << 20) {
                Ok(b) => b,
                Err(r) => return Some(r),
            };
            let expected = param(query, "rev");
            match journal::kv_put(&data_dir, &key, &b, expected.as_deref()) {
                Ok(true) => json(200, &serde_json::json!({ "ok": true })),
                Ok(false) => err(409, "Запись изменена другим окном"),
                Err(e) => err(400, &e),
            }
        }
        (Method::Post, "/api/journal/kv-del") => {
            match journal::kv_del(&data_dir, &param(query, "key").unwrap_or_default()) {
                Ok(()) => json(200, &serde_json::json!({ "ok": true })),
                Err(e) => err(500, &e),
            }
        }
        (Method::Get, "/api/journal/kv-list") => {
            json(200, &journal::kv_list(&data_dir, &param(query, "prefix").unwrap_or_default()))
        }

        (Method::Get, "/api/journal/cards") => {
            let ids: Vec<i64> = param(query, "ids")
                .unwrap_or_default()
                .split(',')
                .filter_map(|x| x.trim().parse().ok())
                .collect();
            let pairs = active_pairs(st);
            json(200, &serde_json::json!({ "cards": journal::card_infos(game_dir(st).as_deref(), &ids, &pairs) }))
        }
        (Method::Get, "/api/journal/names") => {
            let pairs = active_pairs(st);
            json(200, &serde_json::json!({ "names": journal::names_map(game_dir(st).as_deref(), &pairs) }))
        }
        (Method::Get, "/api/journal/lookup") => {
            let names: Vec<String> = param(query, "names")
                .unwrap_or_default()
                .split('|')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(200)
                .collect();
            json(200, &serde_json::json!({ "ids": journal::lookup_names(game_dir(st).as_deref(), &names) }))
        }
        (Method::Get, "/api/journal/setcards") => {
            let code: String = param(query, "code").unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
            let pairs = active_pairs(st);
            json(200, &serde_json::json!({ "cards": journal::set_cards(game_dir(st).as_deref(), &code, &pairs) }))
        }

        (Method::Get, "/api/journal/img") => {
            let id = param(query, "id").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
            let name = param(query, "name").unwrap_or_default();
            let size = param(query, "size").unwrap_or_default();
            match journal::card_image(&data_dir, id, &name, &size, journal::IMG_CACHE_MAX) {
                Ok(b) => Response::from_data(b)
                    .with_header(Header::from_bytes("Content-Type", "image/jpeg").unwrap())
                    .with_header(Header::from_bytes("Cache-Control", "private, max-age=604800").unwrap()),
                Err(e) => err(404, &e),
            }
        }
        (Method::Post, "/api/journal/img-clear") => {
            journal::img_cache_clear(&data_dir);
            json(200, &serde_json::json!({ "ok": true }))
        }

        (Method::Post, "/api/journal/llm") => {
            #[derive(serde::Deserialize)]
            struct Body {
                system: String,
                user: String,
            }
            let b = match body(req, 256 << 10) {
                Ok(b) => b,
                Err(r) => return Some(r),
            };
            let Ok(b) = serde_json::from_slice::<Body>(&b) else { return Some(err(400, "Некорректный запрос")) };
            // ключ и модель — те же, что для перевода нейросетью
            let cfg = st.store.lock().unwrap().config.llm.clone();
            if !cfg.configured() {
                return Some(err(400, "Нейросеть не настроена: укажите ключ в разделе перевода нейросетью"));
            }
            let user: String = b.user.chars().take(40_000).collect();
            let system: String = b.system.chars().take(4_000).collect();
            match llm::chat(&cfg, &system, &user, 3000) {
                Ok(t) => json(200, &serde_json::json!({ "ok": true, "text": t })),
                Err(e) => err(502, &e),
            }
        }

        (Method::Post, "/api/journal/overlay") => match OVERLAY.get() {
            Some(f) => {
                f();
                json(200, &serde_json::json!({ "ok": true }))
            }
            None => err(404, "Окно поверх игры есть в приложении для Windows и macOS. Здесь откройте журнал в браузере."),
        },

        _ => err(404, "Not found"),
    };
    Some(r)
}

/// При запуске: сохранить копию прошлого лога игры, если там есть матчи (быстро, в фоне).
pub fn on_start(data_dir: &Path) {
    let d = data_dir.to_path_buf();
    std::thread::spawn(move || journal::archive_prev_log(&d));
}
