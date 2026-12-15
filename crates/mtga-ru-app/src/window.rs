//! Окно приложения: тот же веб-интерфейс, но в собственном окне на системном движке
//! (WKWebView на macOS, WebView2 на Windows) — без браузера и вкладок.

use std::path::PathBuf;

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

/// Открывает окно и крутит цикл событий до закрытия. Ошибка — если окно/движок недоступны.
pub fn run(url: &str) -> Result<(), String> {
    let event_loop = EventLoopBuilder::new().build();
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

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _keep = &webview;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *control_flow = ControlFlow::Exit;
            std::process::exit(0);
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
