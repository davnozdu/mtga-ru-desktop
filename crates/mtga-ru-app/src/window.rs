//! Окно приложения: тот же веб-интерфейс, но в собственном окне на системном движке
//! (WKWebView на macOS, WebView2 на Windows) — без браузера и вкладок.

use std::path::PathBuf;

use std::sync::Mutex;

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use wry::{WebView, WebViewBuilder};

/// Сигналы окну из сервера и от горячей клавиши.
enum UserEv {
    ToggleOverlay,
}

/// Компактное окно с картами соперника поверх игры. Создаётся только по запросу и полностью
/// закрывается при скрытии, чтобы в фоне не висел второй веб-движок.
fn open_overlay(target: &EventLoopWindowTarget<UserEv>, url: &str) -> Option<(Window, WebView)> {
    let w = WindowBuilder::new()
        .with_title("Карты соперника — MTGA RU")
        .with_inner_size(LogicalSize::new(380.0, 560.0))
        .with_min_inner_size(LogicalSize::new(260.0, 240.0))
        .with_always_on_top(true)
        .build(target)
        .ok()?;
    let wv = WebViewBuilder::new()
        .with_url(format!("{}/journal?live=1", url))
        .with_navigation_handler(|u| u.starts_with("http://127.0.0.1") || u.starts_with("about:"))
        .build(&w)
        .ok()?;
    Some((w, wv))
}

/// Открывает окно и крутит цикл событий до закрытия. Ошибка — если окно/движок недоступны.
pub fn run(url: &str) -> Result<(), String> {
    let event_loop = EventLoopBuilder::<UserEv>::with_user_event().build();
    let proxy = Mutex::new(event_loop.create_proxy());
    let _ = crate::journal::OVERLAY.set(Box::new(move || {
        let _ = proxy.lock().unwrap().send_event(UserEv::ToggleOverlay);
    }));
    // F8 — показать/скрыть окно поверх игры (F9 в игре уже занята переключением RU ↔ EN)
    let hotkeys = global_hotkey::GlobalHotKeyManager::new().ok();
    if let Some(m) = hotkeys.as_ref() {
        let hk = global_hotkey::hotkey::HotKey::new(None, global_hotkey::hotkey::Code::F8);
        if m.register(hk).is_ok() {
            let _ = crate::journal::HOTKEY.set("F8");
            let p2 = Mutex::new(event_loop.create_proxy());
            global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |e: global_hotkey::GlobalHotKeyEvent| {
                if e.id == hk.id() && e.state == global_hotkey::HotKeyState::Pressed {
                    let _ = p2.lock().unwrap().send_event(UserEv::ToggleOverlay);
                }
            }));
        }
    }
    let base = url.trim_end_matches('/').to_string();
    let window = WindowBuilder::new()
        .with_title(format!("MTGA RU {}", mtga_ru_core::APP_VERSION))
        .with_inner_size(LogicalSize::new(1180.0, 860.0))
        .with_min_inner_size(LogicalSize::new(720.0, 520.0))
        .build(&event_loop)
        .map_err(|e| e.to_string())?;

    let downloads = dirs_downloads();
    let webview = WebViewBuilder::new()
        .with_url(url)
        // внешние ссылки (GitHub, обновления) — в браузере, а не внутри окна
        .with_new_window_req_handler(|u, _| {
            open_external(&u);
            wry::NewWindowResponse::Deny
        })
        .with_navigation_handler(|u| {
            if u.starts_with("http://127.0.0.1") || u.starts_with("about:") {
                true
            } else {
                open_external(&u);
                false
            }
        })
        // экспорт словаря — в «Загрузки», затем показать файл
        .with_download_started_handler(move |u, path| {
            let name = u.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("mtga-ru-export.zip");
            let name = if name.contains('.') { name.to_string() } else { format!("{name}.zip") };
            *path = downloads.join(name.replace("export.zip", "mtga-ru-export.zip"));
            true
        })
        .with_download_completed_handler(|_, path, ok| {
            if let (true, Some(p)) = (ok, path) {
                reveal(&p);
            }
        })
        .build(&window)
        .map_err(|e| e.to_string())?;

    let main_id = window.id();
    let mut overlay: Option<(Window, WebView)> = None;
    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _keep = (&webview, &hotkeys);
        match event {
            Event::UserEvent(UserEv::ToggleOverlay) => {
                if overlay.take().is_none() {
                    overlay = open_overlay(target, &base);
                    if let Some((w, _)) = overlay.as_ref() {
                        w.set_focus();
                    }
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                if window_id == main_id {
                    *control_flow = ControlFlow::Exit;
                    std::process::exit(0);
                }
                overlay = None;
            }
            _ => {}
        }
    })
}

fn dirs_downloads() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let d = home.join("Downloads");
    if d.is_dir() {
        d
    } else {
        home
    }
}

fn open_external(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
}

fn reveal(p: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(p).spawn();
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
}

/// Windows: приложение без консоли, но при запуске из cmd/PowerShell вывод CLI идёт в их консоль.
#[cfg(windows)]
pub fn attach_parent_console() {
    extern "system" {
        fn AttachConsole(pid: u32) -> i32;
    }
    unsafe {
        AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
    }
}
