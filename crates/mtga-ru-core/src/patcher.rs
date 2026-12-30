//! Cross-OS MTG Arena auto-discovery, 1-click patch/unpatch, and game launcher.
//!
//! - SteamOS / Linux (Proton): installs `winhttp.dll` + patches Steam `localconfig.vdf` `LaunchOptions`
//! - Windows: installs `winhttp.dll` directly next to `MTGA.exe`
//! - macOS: deploys `libmtga_ru.dylib` + `dict.bin` and launches `MTGA.app` with `DYLD_INSERT_LIBRARIES`

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use regex::Regex;
use serde::Serialize;

pub const MTGA_STEAM_APPID: &str = "2141910";
const DLL_OVERRIDE_TOKEN: &str = r#"WINEDLLOVERRIDES="winhttp=n,b""#;
const FULL_LAUNCH_OPT: &str = r#"WINEDLLOVERRIDES="winhttp=n,b" %command%"#;

#[derive(Clone, Debug, Serialize)]
pub struct PatchStatus {
    pub os: String,
    pub game_found: bool,
    pub game_dir: String,
    pub agent_installed: bool,
    pub dict_deployed: bool,
    pub launch_options_ok: bool,
    pub bepinex_present: bool,
}

pub fn current_os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "steamos"
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("DECKY_USER_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MTGA_RU_DATA_DIR") {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("DECKY_PLUGIN_SETTINGS_DIR") {
        return PathBuf::from(d);
    }
    // Портативный режим: папка `data` рядом с программой (её кладёт портативный архив;
    // на Windows/Linux её можно создать и вручную — тогда всё хранится рядом с mtga-ru).
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        let d = dir.join("data");
        if d.is_dir() {
            return d;
        }
    }
    let home = home_dir();
    if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support").join("MTGA-RU")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or(home)
            .join("MTGA-RU")
    } else {
        home.join(".config").join("mtga-ru")
    }
}

/* ----------------------------------------------------------- Steam Helpers */

pub(crate) fn steam_roots() -> Vec<PathBuf> {
    let home = home_dir();
    let mut cands = Vec::new();
    if cfg!(target_os = "windows") {
        cands.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        cands.push(PathBuf::from(r"C:\Program Files\Steam"));
    } else if cfg!(target_os = "macos") {
        cands.push(home.join("Library/Application Support/Steam"));
    } else {
        cands.push(home.join(".local/share/Steam"));
        cands.push(home.join(".steam/steam"));
        cands.push(home.join(".steam/root"));
        cands.push(PathBuf::from("/home/deck/.local/share/Steam"));
    }
    let mut out = Vec::new();
    for c in cands {
        if let Ok(rp) = fs::canonicalize(&c) {
            if rp.is_dir() && !out.contains(&rp) {
                out.push(rp);
            }
        }
    }
    out
}

pub(crate) fn find_steam_libraries(root: &Path) -> Vec<PathBuf> {
    let mut libs = vec![root.to_path_buf()];
    let vdf = root.join("steamapps").join("libraryfolders.vdf");
    let Ok(txt) = fs::read_to_string(&vdf) else { return libs };
    let re = Regex::new(r#""path"\s+"([^"]+)""#).unwrap();
    for cap in re.captures_iter(&txt) {
        let p = PathBuf::from(cap[1].replace("\\\\", "/"));
        if p.is_dir() && !libs.contains(&p) {
            libs.push(p);
        }
    }
    libs
}

/// macOS: the game dir is the `MTGA.app` bundle. Accepts the bundle itself or the folder holding it
/// (Steam: `steamapps/common/MTGA/MTGA.app`, next to `MTGA_Data`).
fn mac_bundle(p: &Path) -> Option<PathBuf> {
    if p.join("Contents/MacOS/MTGA").is_file() {
        return Some(p.to_path_buf());
    }
    let inner = p.join("MTGA.app");
    inner.join("Contents/MacOS/MTGA").is_file().then_some(inner)
}

pub fn find_game_dir(custom: Option<&str>) -> Option<PathBuf> {
    if let Some(c) = custom {
        let trimmed = c.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.join("MTGA.exe").is_file() {
                return Some(p);
            }
            if let Some(b) = mac_bundle(&p) {
                return Some(b);
            }
        }
    }

    if cfg!(target_os = "macos") {
        let home = home_dir();
        let mut cands = vec![
            PathBuf::from("/Applications/MTGA.app"),
            home.join("Applications/MTGA.app"),
            PathBuf::from("/Users/Shared/Epic Games/MagicTheGathering/MTGA.app"),
            PathBuf::from("/Users/Shared/Epic Games/MTGA/MTGA.app"),
        ];
        // Steam: основная библиотека и дополнительные из libraryfolders.vdf
        for root in steam_roots() {
            for lib in find_steam_libraries(&root) {
                for folder in ["MTGA", "Magic The Gathering Arena", "MTG Arena"] {
                    cands.push(lib.join("steamapps/common").join(folder));
                }
            }
        }
        return cands.iter().find_map(|c| mac_bundle(c));
    }

    // Windows & SteamOS: check Steam libraries first
    let re_dir = Regex::new(r#""installdir"\s+"([^"]+)""#).unwrap();
    for root in steam_roots() {
        for lib in find_steam_libraries(&root) {
            let manifest = lib.join("steamapps").join(format!("appmanifest_{}.acf", MTGA_STEAM_APPID));
            if let Ok(txt) = fs::read_to_string(&manifest) {
                if let Some(cap) = re_dir.captures(&txt) {
                    let cand = lib.join("steamapps/common").join(&cap[1]);
                    if cand.join("MTGA.exe").is_file() {
                        return Some(cand);
                    }
                }
            }
            for folder in ["MTGA", "Magic The Gathering Arena", "MTG Arena"] {
                let cand = lib.join("steamapps/common").join(folder);
                if cand.join("MTGA.exe").is_file() {
                    return Some(cand);
                }
            }
        }
    }

    if cfg!(target_os = "windows") {
        for p in [
            r"C:\Program Files\Wizards of the Coast\MTGA",
            r"C:\Program Files (x86)\Wizards of the Coast\MTGA",
            r"C:\Program Files\Epic Games\MagicTheGathering",
        ] {
            let cand = PathBuf::from(p);
            if cand.join("MTGA.exe").is_file() {
                return Some(cand);
            }
        }
    }

    None
}

/* --------------------------------------------------- Steam localconfig.vdf */

fn find_localconfig_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in steam_roots() {
        let ud = root.join("userdata");
        let Ok(rd) = fs::read_dir(&ud) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() && p.file_name().and_then(|s| s.to_str()).map(|s| s.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) {
                let cfg = p.join("config").join("localconfig.vdf");
                if cfg.is_file() {
                    out.push(cfg);
                }
            }
        }
    }
    out
}

fn find_app_block(text: &str, appid: &str) -> Option<(usize, usize)> {
    let apps_re = Regex::new(r#""apps"\s*\{"#).unwrap();
    let start = apps_re.find(text).map(|m| m.end()).unwrap_or(0);
    let app_re = Regex::new(&format!(r#""{}"\s*\{{"#, regex::escape(appid))).unwrap();
    let m = app_re.find(&text[start..])?;
    let brace_start = start + m.end() - 1;
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for i in brace_start..bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((brace_start, i + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn esc_vdf(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
fn unesc_vdf(s: &str) -> String {
    s.replace("\\\"", "\"").replace("\\\\", "\\")
}

pub fn has_launch_override(vdf: &Path) -> bool {
    let Ok(txt) = fs::read_to_string(vdf) else { return false };
    let Some((a, b)) = find_app_block(&txt, MTGA_STEAM_APPID) else { return false };
    let re = Regex::new(r#""LaunchOptions"\s+"((?:\\.|[^"\\])*)""#).unwrap();
    re.captures(&txt[a..b])
        .map(|c| unesc_vdf(&c[1]).contains("winhttp=n,b"))
        .unwrap_or(false)
}

pub fn patch_launch_options(vdf: &Path, enable: bool) -> bool {
    let Ok(txt) = fs::read_to_string(vdf) else { return false };
    let new_txt = if let Some((a, b)) = find_app_block(&txt, MTGA_STEAM_APPID) {
        let block = &txt[a..b];
        let re = Regex::new(r#"("LaunchOptions"\s+)"((?:\\.|[^"\\])*)""#).unwrap();
        let new_block = if let Some(cap) = re.captures(block) {
            let m2 = cap.get(2).unwrap();
            let cur = unesc_vdf(m2.as_str());
            let upd = if enable {
                if cur.contains("winhttp=n,b") {
                    cur.clone()
                } else if cur.trim().is_empty() {
                    FULL_LAUNCH_OPT.to_string()
                } else if cur.contains("%command%") {
                    format!("{} {}", DLL_OVERRIDE_TOKEN, cur.trim())
                } else {
                    format!("{} %command% {}", DLL_OVERRIDE_TOKEN, cur.trim())
                }
            } else {
                let s = cur
                    .replace(r#"WINEDLLOVERRIDES="winhttp=n,b""#, "")
                    .replace("WINEDLLOVERRIDES=winhttp=n,b", "");
                let s = s.trim();
                if s == "%command%" { String::new() } else { s.to_string() }
            };
            if upd == cur {
                return true;
            }
            format!("{}{}{}", &block[..m2.start()], esc_vdf(&upd), &block[m2.end()..])
        } else {
            if !enable {
                return true;
            }
            format!(
                "{}\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{}\"{}",
                &block[..1],
                esc_vdf(FULL_LAUNCH_OPT),
                &block[1..]
            )
        };
        format!("{}{}{}", &txt[..a], new_block, &txt[b..])
    } else {
        if !enable {
            return true;
        }
        let apps_re = Regex::new(r#""apps"\s*\{"#).unwrap();
        let Some(m) = apps_re.find(&txt) else { return false };
        let entry = format!(
            "\n\t\t\t\t\t\"{}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{}\"\n\t\t\t\t\t}}",
            MTGA_STEAM_APPID,
            esc_vdf(FULL_LAUNCH_OPT)
        );
        format!("{}{}{}", &txt[..m.end()], entry, &txt[m.end()..])
    };

    let bak = vdf.with_extension("vdf.mtga_ru.bak");
    if !bak.exists() {
        let _ = fs::copy(vdf, &bak);
    }
    let tmp = vdf.with_extension("vdf.tmp");
    if fs::write(&tmp, new_txt).is_err() {
        return false;
    }
    fs::rename(&tmp, vdf).is_ok()
}

/* ----------------------------------------------------- Agent & Dict Deploy */

pub fn runtime_ru_dir(game_dir: &Path, data_dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        data_dir.join("runtime")
    } else {
        game_dir.join("mtga_ru")
    }
}

pub fn find_bundled_agent(exe_dir: &Path) -> Option<PathBuf> {
    let fname = if cfg!(target_os = "macos") {
        "libmtga_ru.dylib"
    } else {
        "winhttp.dll"
    };
    let cands = [
        exe_dir.join(fname),
        exe_dir.join("bin").join(fname),
        exe_dir.parent().map(|p| p.join("bin").join(fname)).unwrap_or_default(),
        exe_dir.parent().map(|p| p.join("Resources").join(fname)).unwrap_or_default(),
    ];
    cands.into_iter().find(|p| p.is_file())
}

pub fn status(game_dir: Option<&Path>, data_dir: &Path) -> PatchStatus {
    let Some(gdir) = game_dir else {
        return PatchStatus {
            os: current_os_name().into(),
            game_found: false,
            game_dir: String::new(),
            agent_installed: false,
            dict_deployed: false,
            launch_options_ok: false,
            bepinex_present: false,
        };
    };

    let ru_dir = runtime_ru_dir(gdir, data_dir);
    let dict_deployed = ru_dir.join("dict.bin").is_file();

    let (agent_installed, launch_options_ok, bepinex_present) = if cfg!(target_os = "macos") {
        (ru_dir.join("libmtga_ru.dylib").is_file(), true, false)
    } else if cfg!(target_os = "windows") {
        (
            gdir.join("winhttp.dll").is_file(),
            true,
            gdir.join("BepInEx").is_dir() || gdir.join("doorstop_config.ini").is_file(),
        )
    } else {
        let vdfs = find_localconfig_files();
        let lo = vdfs.iter().any(|v| has_launch_override(v));
        (
            gdir.join("winhttp.dll").is_file(),
            lo,
            gdir.join("BepInEx").is_dir() || gdir.join("doorstop_config.ini").is_file(),
        )
    };

    PatchStatus {
        os: current_os_name().into(),
        game_found: true,
        game_dir: gdir.to_string_lossy().into_owned(),
        agent_installed,
        dict_deployed,
        launch_options_ok,
        bepinex_present,
    }
}

pub fn deploy_dict(game_dir: &Path, data_dir: &Path, src_dict: &Path, flags: u32, port: u32) -> Result<(), String> {
    let ru_dir = runtime_ru_dir(game_dir, data_dir);
    fs::create_dir_all(&ru_dir).map_err(|e| e.to_string())?;
    let tmp = ru_dir.join("dict.bin.tmp");
    let dst = ru_dir.join("dict.bin");
    fs::copy(src_dict, &tmp).map_err(|e| e.to_string())?;
    crate::compiler::patch_dict_flags(&tmp, flags, port);
    fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn install_patch(
    game_dir: &Path,
    data_dir: &Path,
    bundled_agent: &Path,
    active_dict: Option<&Path>,
    flags: u32,
    port: u32,
) -> Result<String, String> {
    let ru_dir = runtime_ru_dir(game_dir, data_dir);
    fs::create_dir_all(&ru_dir).map_err(|e| e.to_string())?;

    let mut notes = Vec::new();

    if cfg!(target_os = "macos") {
        let dst = ru_dir.join("libmtga_ru.dylib");
        fs::copy(bundled_agent, &dst).map_err(|e| format!("Не удалось скопировать dylib: {}", e))?;
        notes.push("macOS агент libmtga_ru.dylib установлен".to_string());
    } else {
        // Disable conflicting old BepInEx cleanly
        let doorstop = game_dir.join("doorstop_config.ini");
        if doorstop.is_file() {
            let bak = game_dir.join("doorstop_config.ini.bepinex_bak");
            if !bak.exists() {
                let _ = fs::rename(&doorstop, &bak);
            } else {
                let _ = fs::remove_file(&doorstop);
            }
            notes.push("Старый Doorstop отключён".into());
        }
        let bep = game_dir.join("BepInEx");
        if bep.is_dir() {
            let bak = game_dir.join("BepInEx.bak");
            if !bak.exists() {
                let _ = fs::rename(&bep, &bak);
                notes.push("Старый BepInEx перемещён в BepInEx.bak".into());
            }
        }
        let tmp = game_dir.join("winhttp.dll.tmp");
        let dst = game_dir.join("winhttp.dll");
        fs::copy(bundled_agent, &tmp).map_err(|e| format!("Не удалось скопировать winhttp.dll: {}", e))?;
        fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
        notes.push("Нативный Rust winhttp.dll установлен".into());

        if !cfg!(target_os = "windows") {
            let mut n = 0;
            for v in find_localconfig_files() {
                if patch_launch_options(&v, true) {
                    n += 1;
                }
            }
            if n > 0 {
                notes.push("Параметры запуска Steam прописаны (WINEDLLOVERRIDES)".into());
            }
        }
    }

    if let Some(d) = active_dict {
        deploy_dict(game_dir, data_dir, d, flags, port)?;
        notes.push("Словарь dict.bin развёрнут".into());
    }

    Ok(notes.join(". "))
}

/// После обновления программы меняет в папке игры старую `winhttp.dll` на новую, чтобы не нажимать
/// «Пропатчить игру» ещё раз. Не ставит патч туда, где его нет, и не трогает чужую DLL (BepInEx).
/// `Ok(true)` — файл заменён.
pub fn refresh_dll(game_dir: &Path, bundled_agent: &Path) -> Result<bool, String> {
    const MARK: &[u8] = b"mtga_ru.log";
    let dst = game_dir.join("winhttp.dll");
    let Ok(old) = fs::read(&dst) else { return Ok(false) };
    if !old.windows(MARK.len()).any(|w| w == MARK) {
        return Ok(false);
    }
    let new = fs::read(bundled_agent).map_err(|e| format!("Не читается winhttp.dll: {}", e))?;
    if new == old {
        return Ok(false);
    }
    let tmp = game_dir.join("winhttp.dll.tmp");
    fs::copy(bundled_agent, &tmp).map_err(|e| format!("Не удалось обновить winhttp.dll: {}", e))?;
    fs::rename(&tmp, &dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Не удалось обновить winhttp.dll (закройте игру): {}", e)
    })?;
    Ok(true)
}

/// Before launch: Windows / Linux — refresh `winhttp.dll` (see `refresh_dll`).
/// macOS: put the bundled agent into runtime/ if missing or different (app update)
/// and deploy the active dictionary if it is not there yet.
pub fn ensure_runtime(
    game_dir: &Path,
    data_dir: &Path,
    bundled_agent: Option<&Path>,
    active_dict: Option<&Path>,
    flags: u32,
    port: u32,
) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        if let Some(src) = bundled_agent {
            refresh_dll(game_dir, src)?;
        }
        return Ok(());
    }
    let ru = runtime_ru_dir(game_dir, data_dir);
    fs::create_dir_all(&ru).map_err(|e| e.to_string())?;
    if let Some(src) = bundled_agent {
        let dst = ru.join("libmtga_ru.dylib");
        let same = match (fs::read(src), fs::read(&dst)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if !same {
            let tmp = ru.join("libmtga_ru.dylib.tmp");
            fs::copy(src, &tmp).map_err(|e| format!("Не удалось скопировать агент: {}", e))?;
            fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
        }
    }
    if let Some(d) = active_dict {
        if !ru.join("dict.bin").is_file() {
            deploy_dict(game_dir, data_dir, d, flags, port)?;
        }
    }
    Ok(())
}

pub fn uninstall_patch(game_dir: &Path, data_dir: &Path) -> Result<String, String> {
    if cfg!(target_os = "macos") {
        let _ = fs::remove_file(runtime_ru_dir(game_dir, data_dir).join("libmtga_ru.dylib"));
    } else {
        let _ = fs::remove_file(game_dir.join("winhttp.dll"));
        if !cfg!(target_os = "windows") {
            for v in find_localconfig_files() {
                patch_launch_options(&v, false);
            }
        }
    }
    Ok("Патч отключён и удалён.".into())
}

/// Steam's macOS build of Arena exits immediately when the client is unavailable.
fn prepare_macos_steam(game_dir: &Path) -> Result<(), String> {
    let steam_install = game_dir.ancestors().any(|dir| {
        dir.file_name().and_then(|n| n.to_str()) == Some("common")
            && dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("steamapps")
    });
    if !steam_install {
        return Ok(());
    }

    let running = || Command::new("/usr/bin/pgrep")
        .args(["-x", "steam_osx"])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);
    if running() {
        return Ok(());
    }
    let status = Command::new("/usr/bin/open")
        .args(["-a", "Steam"])
        .status()
        .map_err(|e| format!("Не удалось открыть Steam: {e}"))?;
    if !status.success() {
        return Err("Не удалось открыть Steam. Запустите клиент Steam.".into());
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !running() {
        if std::time::Instant::now() >= deadline {
            return Err("Steam ещё запускается. Дождитесь входа в аккаунт и повторите запуск игры.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    // The client process appears before its IPC service and account login are ready.
    std::thread::sleep(std::time::Duration::from_secs(8));
    Ok(())
}

pub fn launch_game(game_dir: &Path, data_dir: &Path) -> Result<String, String> {
    if cfg!(target_os = "macos") {
        // Агент — arm64 (игра IL2CPP). Процесс x86_64 (Intel или Rosetta) запустил бы и игру
        // как x86_64 — агент в неё не загрузится.
        if cfg!(target_arch = "x86_64") {
            return Err("Перевод на macOS работает только на Apple Silicon (M1 и новее).".into());
        }
        let bin = game_dir.join("Contents/MacOS/MTGA");
        let ru = runtime_ru_dir(game_dir, data_dir);
        let dylib = ru.join("libmtga_ru.dylib");
        if !dylib.is_file() {
            return Err("Агент не установлен — нажмите «Установить патч».".into());
        }
        if !ru.join("dict.bin").is_file() {
            return Err("Словарь не собран — выберите или импортируйте перевод.".into());
        }
        prepare_macos_steam(game_dir)?;
        // Запуск напрямую: через /usr/bin/open или env SIP вычищает DYLD_* переменные.
        let mut cmd = Command::new(&bin);
        cmd.env("DYLD_INSERT_LIBRARIES", &dylib).env("MTGA_RU_DIR", &ru);
        if let Some(dir) = game_dir.parent() {
            cmd.current_dir(dir);
        }
        cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().map_err(|e| format!("Не удалось запустить MTGA.app: {}", e))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Err(format!("MTG Arena завершилась при запуске ({status}). Проверьте вход в Steam и попробуйте снова."));
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        return Ok("MTG Arena запущена с переводом. Лог агента — внизу страницы.".into());
    }

    if cfg!(target_os = "windows") {
        Command::new(game_dir.join("MTGA.exe"))
            .current_dir(game_dir)
            .spawn()
            .map_err(|e| format!("Не удалось запустить MTGA.exe: {}", e))?;
        return Ok("MTG Arena запущена (Windows).".into());
    }

    // SteamOS / Linux: launch via Steam URL
    let status = Command::new("steam")
        .args(["-applaunch", MTGA_STEAM_APPID])
        .spawn()
        .or_else(|_| Command::new("xdg-open").arg(format!("steam://rungameid/{}", MTGA_STEAM_APPID)).spawn());
    status.map_err(|e| format!("Не удалось запустить MTGA через Steam: {}", e))?;
    Ok("Запуск MTG Arena через Steam...".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_dll_updates_only_our_agent() {
        let d = std::env::temp_dir().join(format!("mtga-ru-refresh-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (dll, src) = (d.join("winhttp.dll"), d.join("bundled.dll"));
        fs::write(&src, b"new mtga_ru.log").unwrap();
        // патча нет — не ставим
        assert_eq!(refresh_dll(&d, &src), Ok(false));
        assert!(!dll.exists());
        // чужая DLL (BepInEx) — не трогаем
        fs::write(&dll, b"doorstop").unwrap();
        assert_eq!(refresh_dll(&d, &src), Ok(false));
        assert_eq!(fs::read(&dll).unwrap(), b"doorstop");
        // наша старая — меняем, второй раз не переписываем
        fs::write(&dll, b"old mtga_ru.log").unwrap();
        assert_eq!(refresh_dll(&d, &src), Ok(true));
        assert_eq!(fs::read(&dll).unwrap(), b"new mtga_ru.log");
        assert_eq!(refresh_dll(&d, &src), Ok(false));
        let _ = fs::remove_dir_all(&d);
    }
}
