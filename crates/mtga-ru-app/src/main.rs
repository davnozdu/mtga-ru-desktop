//! MTGA RU — unified CLI, local server, and simple GUI launcher for SteamOS, macOS, and Windows.

// Windows: без консольного окна при запуске двойным щелчком (CLI подключается к консоли родителя)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod journal;
mod server;
#[cfg(any(target_os = "macos", windows))]
mod window;

use std::path::PathBuf;
use std::process::Command;

use mtga_ru_core::{packs::PackStore, patcher, updater, APP_VERSION};

fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

fn print_help() {
    println!(
        "MTGA RU v{} ({}) — нативный русификатор MTG Arena на Rust\n\
         \n\
         Использование:\n\
           mtga-ru                       Запустить простой GUI в браузере (127.0.0.1:8738)\n\
           mtga-ru --server              Только HTTP-сервер (для Decky Loader / headless)\n\
           mtga-ru --bind 0.0.0.0        Адрес прослушивания (по умолчанию 127.0.0.1)\n\
           mtga-ru --port 8738           Порт HTTP-сервера\n\
           mtga-ru --patch               Автоматически найти игру и пропатчить в 1 клик\n\
           mtga-ru --unpatch             Удалить патч\n\
           mtga-ru --launch              Запустить MTG Arena с переводом\n\
           mtga-ru --import <путь>       Импортировать архив (.zip/.txt/папка) и собрать dict.bin\n\
           mtga-ru --rebuild             Пересобрать dict.bin из активного пака\n\
           mtga-ru --check-update        Проверить обновления на GitHub Releases",
        APP_VERSION,
        patcher::current_os_name()
    );
}

fn main() {
    #[cfg(windows)]
    window::attach_parent_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut server_only = false;
    let mut bind = "127.0.0.1".to_string();
    let mut port: u16 = 8738;

    let data_dir = patcher::default_data_dir();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "--server" => {
                server_only = true;
                bind = "0.0.0.0".to_string();
            }
            "--bind" => {
                if let Some(v) = args.get(i + 1) {
                    bind = v.clone();
                    i += 1;
                }
            }
            "--port" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(p) = v.parse::<u16>() {
                        port = p;
                    }
                    i += 1;
                }
            }
            "--patch" => {
                let store = PackStore::open(data_dir);
                let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) else {
                    eprintln!("Ошибка: MTG Arena не найдена.");
                    std::process::exit(1);
                };
                let Some(agent) = patcher::find_bundled_agent(&exe_dir) else {
                    eprintln!("Ошибка: не найден нативный агент рядом с {}", exe_dir.display());
                    std::process::exit(1);
                };
                match patcher::install_patch(
                    &gdir,
                    &store.data_dir,
                    &agent,
                    store.active_dict_bin().as_deref(),
                    store.config.flags(),
                    port as u32,
                ) {
                    Ok(msg) => println!("OK: {}", msg),
                    Err(e) => {
                        eprintln!("Ошибка: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--unpatch" => {
                let store = PackStore::open(data_dir);
                let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) else {
                    eprintln!("Ошибка: MTG Arena не найдена.");
                    std::process::exit(1);
                };
                match patcher::uninstall_patch(&gdir, &store.data_dir) {
                    Ok(msg) => println!("OK: {}", msg),
                    Err(e) => {
                        eprintln!("Ошибка: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--launch" => {
                let store = PackStore::open(data_dir);
                let Some(gdir) = patcher::find_game_dir(Some(&store.config.custom_game_dir)) else {
                    eprintln!("Ошибка: MTG Arena не найдена.");
                    std::process::exit(1);
                };
                let _ = patcher::ensure_runtime(
                    &gdir,
                    &store.data_dir,
                    patcher::find_bundled_agent(&exe_dir).as_deref(),
                    store.active_dict_bin().as_deref(),
                    store.config.flags(),
                    port as u32,
                );
                match patcher::launch_game(&gdir, &store.data_dir) {
                    Ok(msg) => println!("OK: {}", msg),
                    Err(e) => {
                        eprintln!("Ошибка: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--import" => {
                let Some(src) = args.get(i + 1) else {
                    eprintln!("Укажите путь после --import");
                    std::process::exit(1);
                };
                let mut store = PackStore::open(data_dir);
                let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
                match store.import_source(&PathBuf::from(src), None, port as u32, false, gdir.as_deref()) {
                    Ok(meta) => {
                        if let Some(gd) = gdir {
                            if let Some(d) = store.active_dict_bin() {
                                let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), port as u32);
                            }
                        }
                        println!("OK: {} ({} пар, {} КБ)", meta.name, meta.pairs, meta.bytes / 1024);
                    }
                    Err(e) => {
                        eprintln!("Ошибка импорта: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--rebuild" => {
                let mut store = PackStore::open(data_dir);
                let gdir = patcher::find_game_dir(Some(&store.config.custom_game_dir));
                match store.rebuild_active(port as u32, gdir.as_deref()) {
                    Ok(stats) => {
                        if let Some(gd) = gdir {
                            if let Some(d) = store.active_dict_bin() {
                                let _ = patcher::deploy_dict(&gd, &store.data_dir, &d, store.config.flags(), port as u32);
                            }
                        }
                        println!("OK: пересобран dict.bin ({} пар, {} КБ)", stats.pairs, stats.bytes / 1024);
                    }
                    Err(e) => {
                        eprintln!("Ошибка пересборки: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--check-update" => {
                match updater::check_for_updates() {
                    Ok(u) => println!("{}", serde_json::to_string_pretty(&u).unwrap_or_default()),
                    Err(e) => {
                        eprintln!("Ошибка: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            _ => {}
        }
        i += 1;
    }

    let url = format!("http://127.0.0.1:{}", port);
    // уже запущено (повторный запуск из Dock/Finder) — просто показываем интерфейс
    if !server_only && server_alive(port) {
        show_ui(&url);
        return;
    }
    if server_only {
        if let Err(e) = server::run_server(&bind, port, data_dir, exe_dir) {
            eprintln!("Ошибка сервера: {}", e);
            std::process::exit(1);
        }
        return;
    }

    // сервер — в фоне, окно — в главном потоке (так требует macOS)
    let (b, d, e) = (bind.clone(), data_dir.clone(), exe_dir.clone());
    std::thread::spawn(move || {
        if let Err(err) = server::run_server(&b, port, d, e) {
            eprintln!("Ошибка сервера: {}", err);
            std::process::exit(1);
        }
    });
    for _ in 0..40 {
        if server_alive(port) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    show_ui(&url);
    // окна нет (Linux) — сервер работает, пока процесс жив
    loop {
        std::thread::park();
    }
}

/// Окно приложения; если не получилось (или Linux) — вкладка браузера.
fn show_ui(url: &str) {
    #[cfg(any(target_os = "macos", windows))]
    {
        match window::run(url) {
            Ok(()) => std::process::exit(0),
            Err(e) => eprintln!("Окно не создано ({}), открываю браузер", e),
        }
    }
    open_browser(url);
}

/// Наш сервер уже отвечает на этом порту.
fn server_alive(port: u16) -> bool {
    use std::io::{Read, Write};
    let Ok(mut c) = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(300),
    ) else {
        return false;
    };
    let _ = c.set_read_timeout(Some(std::time::Duration::from_millis(800)));
    let _ = c.write_all(b"GET /favicon.png HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
    let mut buf = [0u8; 16];
    c.read(&mut buf).map(|n| buf[..n].starts_with(b"HTTP/")).unwrap_or(false)
}
