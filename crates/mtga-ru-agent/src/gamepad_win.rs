//! Геймпад для MTG Arena (ROG Ally / Steam Deck / Xbox) — консольное управление без курсора.
//!
//! Крестовина или левый стик переводят золотую рамку между тем, что реально можно нажать на экране
//! (кнопки, вкладки, карты в руке и на поле): цели находит `focus_ui` рейкастом Unity.
//! Курсор скрыт; нажатия синтезируются в центр выделенной цели.
//!
//! Кнопки: A — нажать (разыграть карту, атаковать, выбрать цель), X — рассмотреть карту (ПКМ),
//! Y — Space (пропустить приоритет / главная кнопка), B — назад/отмена, B дважды — на главную,
//! LB — к верхнему меню (в матче — к руке), RB — к главной кнопке экрана,
//! LT (держать) — Ctrl, полный контроль; RT — Shift+Enter, передать до конца хода;
//! L3 — Shift+Ctrl, постоянный полный контроль; R3 — Z, отменить; правый стик — прокрутка;
//! Start — меню (Esc), View — русский ↔ оригинал.
//! Источники ввода: XInput (Windows, Proton) и мост SteamOS `mtga_ru/gamepad.bin` (плагин Decky).

#![cfg(all(windows, target_arch = "x86_64"))]

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::Duration;

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_DOWN, VK_ESCAPE,
    VK_CONTROL, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SetCursorPos, WM_KEYDOWN, WM_KEYUP, WM_MOUSEMOVE,
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

type FnXInputGetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

const DPAD_UP: u16 = 0x0001;
const DPAD_DOWN: u16 = 0x0002;
const DPAD_LEFT: u16 = 0x0004;
const DPAD_RIGHT: u16 = 0x0008;
const BTN_START: u16 = 0x0010;
const BTN_BACK: u16 = 0x0020;
const BTN_L3: u16 = 0x0040;
const BTN_R3: u16 = 0x0080;
const BTN_LB: u16 = 0x0100;
const BTN_RB: u16 = 0x0200;
const BTN_A: u16 = 0x1000;
const BTN_B: u16 = 0x2000;
const BTN_X: u16 = 0x4000;
const BTN_Y: u16 = 0x8000;


#[inline]
fn make_lparam(x: i32, y: i32) -> LPARAM {
    (((y as u16) as usize) << 16 | ((x as u16) as usize)) as LPARAM
}

unsafe fn load_xinput() -> Option<FnXInputGetState> {
    for dll in [
        b"xinput1_4.dll\0".as_slice(),
        b"xinput1_3.dll\0".as_slice(),
        b"xinput9_1_0.dll\0".as_slice(),
    ] {
        let h = LoadLibraryA(dll.as_ptr());
        if !h.is_null() {
            if let Some(f) = GetProcAddress(h, b"XInputGetState\0".as_ptr()) {
                return Some(core::mem::transmute(f));
            }
        }
    }
    None
}

unsafe extern "system" fn find_hwnd_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == GetCurrentProcessId() {
        *(lparam as *mut HWND) = hwnd;
        return 0;
    }
    1
}

unsafe fn get_hwnd() -> HWND {
    let cached = crate::touch_win::mtga_hwnd();
    if !cached.is_null() {
        return cached;
    }
    let mut hwnd: HWND = core::ptr::null_mut();
    EnumWindows(Some(find_hwnd_cb), &mut hwnd as *mut HWND as LPARAM);
    hwnd
}

unsafe fn send_mouse_flag(flags: u32) {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
}

unsafe fn send_wheel(delta: i32) {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
}

unsafe fn send_key(hwnd: HWND, vk: u16, up: bool) {
    let scan = MapVirtualKeyW(vk as u32, 0) as u16;
    let inp = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
    // Also post directly to Unity HWND with proper scan code bits in LPARAM (reliable in Wine/Proton)
    let lp: LPARAM = if up {
        ((1usize) | ((scan as usize) << 16) | (1usize << 30) | (1usize << 31)) as LPARAM
    } else {
        ((1usize) | ((scan as usize) << 16)) as LPARAM
    };
    PostMessageW(hwnd, if up { WM_KEYUP } else { WM_KEYDOWN }, vk as usize, lp);
}

unsafe fn tap_key(hwnd: HWND, vk: u16) {
    send_key(hwnd, vk, false);
    std::thread::sleep(Duration::from_millis(24));
    send_key(hwnd, vk, true);
}

#[inline]
unsafe fn key_down(vk: i32) -> bool {
    (GetAsyncKeyState(vk) as u16 & 0x8000) != 0
}

fn stick_axis(raw: i16) -> f32 {
    let f = raw as f32 / 32767.0;
    if f.abs() < 0.20 {
        0.0
    } else {
        let s = (f.abs() - 0.20) / 0.80;
        s * s * f.signum()
    }
}

/// Reads 16-byte Linux joystick bridge file `<MTGA_DIR>/mtga_ru/gamepad.bin` if present.
/// Format: <IHBBhhhh (seq:u32, buttons:u16, lt:u8, rt:u8, lx:i16, ly:i16, rx:i16, ry:i16)
fn read_bridge_gamepad(path: &PathBuf, out: &mut XInputGamepad) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 16];
    if f.seek(SeekFrom::Start(0)).is_err() || f.read_exact(&mut buf).is_err() {
        return false;
    }
    let seq = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if seq == 0 {
        return false;
    }
    let btns = u16::from_le_bytes([buf[4], buf[5]]);
    let lt = buf[6];
    let rt = buf[7];
    let lx = i16::from_le_bytes([buf[8], buf[9]]);
    let ly = i16::from_le_bytes([buf[10], buf[11]]);
    let rx = i16::from_le_bytes([buf[12], buf[13]]);
    let ry = i16::from_le_bytes([buf[14], buf[15]]);
    out.buttons |= btns;
    out.left_trigger = out.left_trigger.max(lt);
    out.right_trigger = out.right_trigger.max(rt);
    if out.thumb_lx == 0 { out.thumb_lx = lx; }
    if out.thumb_ly == 0 { out.thumb_ly = ly; }
    if out.thumb_rx == 0 { out.thumb_rx = rx; }
    if out.thumb_ry == 0 { out.thumb_ry = ry; }
    true
}

/// Переводит невидимый курсор на цель (для подсветки наведения в игре) — без показа курсора.
unsafe fn hover_client(hwnd: HWND, cx: f32, cy: f32) {
    let mut pt = POINT { x: cx as i32, y: cy as i32 };
    ClientToScreen(hwnd, &mut pt);
    SetCursorPos(pt.x, pt.y);
    // игра (Input System) берёт мышь из системного ввода — SetCursorPos/WM_MOUSEMOVE она не видит;
    // абсолютное перемещение через SendInput даёт ей настоящее «наведение» (курсор при этом скрыт)
    let sw = windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(0).max(1); // SM_CXSCREEN
    let sh = windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(1).max(1); // SM_CYSCREEN
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ((pt.x as i64 * 65535 + sw as i64 / 2) / (sw as i64 - 1).max(1)) as i32,
                dy: ((pt.y as i64 * 65535 + sh as i64 / 2) / (sh as i64 - 1).max(1)) as i32,
                mouseData: 0,
                dwFlags: 0x0001 | 0x8000, // MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
    PostMessageW(hwnd, WM_MOUSEMOVE, 0, make_lparam(cx as i32, cy as i32));
}

/// Запрос к фокус-навигации на главном потоке Unity и ожидание ответа (скан занимает кадр-другой).
fn nav_wait(dir: u8, nx: f32, ny: f32) -> Option<(f32, f32, f32, f32)> {
    let seq = crate::focus_ui::request_nav(dir, nx, ny);
    for _ in 0..120 {
        std::thread::sleep(Duration::from_millis(5));
        if let Some(r) = crate::focus_ui::poll_nav_result(seq) {
            return r;
        }
    }
    None
}

/// Направление левого стика с порогом (стик работает как крестовина, не как мышь).
fn stick_dir(g: &XInputGamepad) -> u8 {
    let x = g.thumb_lx as f32 / 32767.0;
    let y = g.thumb_ly as f32 / 32767.0;
    if x.abs() < 0.55 && y.abs() < 0.55 {
        return 0;
    }
    if y.abs() >= x.abs() {
        if y > 0.0 { crate::focus_ui::DIR_UP } else { crate::focus_ui::DIR_DOWN }
    } else if x > 0.0 {
        crate::focus_ui::DIR_RIGHT
    } else {
        crate::focus_ui::DIR_LEFT
    }
}

/// Консольное управление без курсора:
/// крестовина / левый стик — золотая рамка переходит к соседней кнопке или карте (то, что реально
/// получает нажатие на экране); A — нажать (удержание — перетащить: двигайте рамку, не отпуская A);
/// X — правый клик (рассмотреть карту); Y — Space; B — назад/отмена; Start — меню (Esc);
/// LB — Z (отменить), RB — Shift+Enter (передать ход); правый стик и триггеры — прокрутка;
/// View — русский / оригинал.
pub fn spawn_gamepad(on_toggle_orig: fn(), on_log: fn(&str)) {
    let _ = std::thread::Builder::new()
        .name("mtga-ru-gamepad".into())
        .spawn(move || unsafe {
            let xinput_get_state = load_xinput();
            let bridge_path = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("mtga_ru").join("gamepad.bin")))
                .unwrap_or_else(|| PathBuf::from("mtga_ru\\gamepad.bin"));
            on_log(&format!(
                "геймпад: активен без курсора (XInput={}, мост SteamOS=вкл; крестовина/стик — рамка по кнопкам и картам, A — нажать, B — назад, X — рассмотреть, Y — Space, Start — меню, View — РУ/EN)",
                xinput_get_state.is_some()
            ));

            // фокус — центр выделенной цели, в долях окна (0..1, y сверху вниз)
            let mut nx: f32 = 0.5;
            let mut ny: f32 = 0.5;
            let mut focused = false;
            let mut refresh_at: Option<std::time::Instant> = None;

            let mut prev_btns: u16 = 0;
            let mut prev_arrows: u8 = 0;
            let mut prev_dir: u8 = 0;
            let mut hold_ticks: u16 = 0;
            let mut wheel_cd: u8 = 0;
            let mut a_down = false;
            let mut logged_pad = false;
            let mut logged_bridge = false;
            let mut logged_input = false;
            // рамка гаснет сама (слой), а следующее нажатие сначала только показывает её на месте
            let mut last_nav = std::time::Instant::now();
            let mut last_b: Option<std::time::Instant> = None;
            let mut lt_held = false;
            let mut rt_held = false;
            const HIDE_AFTER: Duration = Duration::from_millis(5000);

            loop {
                std::thread::sleep(Duration::from_millis(16)); // ~60 Гц
                let hwnd = get_hwnd();
                if hwnd.is_null() {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetClientRect(hwnd, &mut rect) == 0 {
                    continue;
                }
                let w = (rect.right - rect.left).max(1) as f32;
                let h = (rect.bottom - rect.top).max(1) as f32;

                let mut g = XInputGamepad::default();
                if let Some(get_state) = xinput_get_state {
                    let mut st = XInputState::default();
                    for idx in 0..4u32 {
                        if get_state(idx, &mut st) == 0 {
                            g = st.gamepad;
                            if !logged_pad {
                                logged_pad = true;
                                on_log("геймпад: обнаружен XInput-контроллер");
                            }
                            break;
                        }
                    }
                }
                if read_bridge_gamepad(&bridge_path, &mut g) && !logged_bridge {
                    logged_bridge = true;
                    on_log("геймпад: подключён мост SteamOS (/dev/input/js* -> gamepad.bin)");
                }

                let mut arrows: u8 = 0;
                if key_down(VK_UP as i32) { arrows |= 1; }
                if key_down(VK_DOWN as i32) { arrows |= 2; }
                if key_down(VK_LEFT as i32) { arrows |= 4; }
                if key_down(VK_RIGHT as i32) { arrows |= 8; }
                prev_arrows = arrows;

                let b = g.buttons;
                let pressed = b & !prev_btns;
                let released = prev_btns & !b;
                prev_btns = b;

                // одно направление из крестовины, стрелок или стика; повтор при удержании
                let mut dir: u8 = 0;
                if b & DPAD_UP != 0 || arrows & 1 != 0 { dir = crate::focus_ui::DIR_UP; }
                else if b & DPAD_DOWN != 0 || arrows & 2 != 0 { dir = crate::focus_ui::DIR_DOWN; }
                else if b & DPAD_LEFT != 0 || arrows & 4 != 0 { dir = crate::focus_ui::DIR_LEFT; }
                else if b & DPAD_RIGHT != 0 || arrows & 8 != 0 { dir = crate::focus_ui::DIR_RIGHT; }
                else { dir = stick_dir(&g); }
                let mut fire = 0u8;
                if dir != 0 {
                    if dir != prev_dir {
                        hold_ticks = 0;
                        fire = dir;
                    } else {
                        hold_ticks = hold_ticks.saturating_add(1);
                        if hold_ticks >= 18 && (hold_ticks - 18) % 8 == 0 {
                            fire = dir;
                        }
                    }
                }
                prev_dir = dir;

                if fire != 0 {
                    // первое нажатие — просто выделить ближайшее к центру, дальше — переход
                    let d = if !focused {
                        crate::focus_ui::DIR_NEAREST
                    } else if last_nav.elapsed() >= HIDE_AFTER {
                        crate::focus_ui::DIR_SHOW
                    } else {
                        fire
                    };
                    last_nav = std::time::Instant::now();
                    if let Some((rx, ry, _, _)) = nav_wait(d, nx, ny) {
                        nx = rx;
                        ny = ry;
                        focused = true;
                        crate::touch_win::set_cursor_hidden(true);
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h);
                        crate::touch_win::set_gamepad_input(a_down);
                        if !logged_input {
                            logged_input = true;
                            on_log(&format!("геймпад: первая цель выбрана ({:.0}, {:.0})", nx * w, ny * h));
                        }
                    }
                    refresh_at = None;
                }

                // после нажатия экран обычно меняется — переставляем рамку на ближайшую живую цель
                if let Some(t) = refresh_at {
                    if t.elapsed() >= Duration::from_millis(700) && !a_down {
                        refresh_at = None;
                        match nav_wait(crate::focus_ui::DIR_NEAREST, nx, ny) {
                            Some((rx, ry, _, _)) => {
                                nx = rx;
                                ny = ry;
                            }
                            None => {
                                focused = false;
                                crate::focus_ui::hide_frame();
                            }
                        }
                    }
                }

                if (pressed & BTN_A) != 0 {
                    if !focused {
                        if let Some((rx, ry, _, _)) = nav_wait(crate::focus_ui::DIR_NEAREST, nx, ny) {
                            nx = rx;
                            ny = ry;
                            focused = true;
                        }
                    }
                    if focused && crate::focus_ui::focused_kind() == 2 {
                        // карта в руке: MTGA разыгрывает её двойным кликом (одиночный только выделяет)
                        crate::touch_win::set_cursor_hidden(true);
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h);
                        for _ in 0..2 {
                            std::thread::sleep(Duration::from_millis(20));
                            send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                            std::thread::sleep(Duration::from_millis(25));
                            send_mouse_flag(MOUSEEVENTF_LEFTUP);
                        }
                        std::thread::sleep(Duration::from_millis(12));
                        crate::touch_win::set_gamepad_input(false);
                        refresh_at = Some(std::time::Instant::now());
                    } else if focused {
                        a_down = true;
                        crate::touch_win::set_cursor_hidden(true);
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h);
                        std::thread::sleep(Duration::from_millis(12));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                    }
                }
                if (released & BTN_A) != 0 && a_down {
                    hover_client(hwnd, nx * w, ny * h);
                    send_mouse_flag(MOUSEEVENTF_LEFTUP);
                    std::thread::sleep(Duration::from_millis(12));
                    crate::touch_win::set_gamepad_input(false);
                    a_down = false;
                    refresh_at = Some(std::time::Instant::now());
                }
                if (pressed & BTN_X) != 0 && focused {
                    crate::touch_win::set_gamepad_input(true);
                    hover_client(hwnd, nx * w, ny * h);
                    std::thread::sleep(Duration::from_millis(12));
                    send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                }
                if (released & BTN_X) != 0 && focused {
                    send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                    std::thread::sleep(Duration::from_millis(12));
                    crate::touch_win::set_gamepad_input(false);
                }
                if (pressed & BTN_Y) != 0 {
                    tap_key(hwnd, VK_SPACE);
                    refresh_at = Some(std::time::Instant::now());
                }
                let double_b = (pressed & BTN_B) != 0
                    && last_b.map(|t| t.elapsed() < Duration::from_millis(450)).unwrap_or(false);
                if (pressed & BTN_B) != 0 {
                    last_b = if double_b { None } else { Some(std::time::Instant::now()) };
                }
                if double_b {
                    // двойное B — на главный экран: кнопка «Главная»; если её нет (матч) — меню игры (Esc)
                    std::thread::sleep(Duration::from_millis(250));
                    if let Some((rx, ry, _, _)) = nav_wait(crate::focus_ui::DIR_HOME, nx, ny) {
                        nx = rx;
                        ny = ry;
                        focused = true;
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h);
                        std::thread::sleep(Duration::from_millis(12));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                        std::thread::sleep(Duration::from_millis(18));
                        send_mouse_flag(MOUSEEVENTF_LEFTUP);
                        std::thread::sleep(Duration::from_millis(12));
                        crate::touch_win::set_gamepad_input(false);
                        on_log("геймпад: двойное B — на главную");
                    } else {
                        tap_key(hwnd, VK_ESCAPE);
                    }
                    refresh_at = Some(std::time::Instant::now());
                } else if (pressed & BTN_B) != 0 {
                    // «Назад»: кнопка Закрыть/Отмена/Назад, если есть; иначе правый клик (отмена в матче)
                    let seq = crate::focus_ui::request_smart_back();
                    let mut back = None;
                    for _ in 0..60 {
                        std::thread::sleep(Duration::from_millis(5));
                        if let Some(r) = crate::focus_ui::poll_nav_result(seq) {
                            back = r;
                            break;
                        }
                    }
                    crate::touch_win::set_gamepad_input(true);
                    if let Some((bx, by, _, _)) = back {
                        hover_client(hwnd, bx * w, by * h);
                        std::thread::sleep(Duration::from_millis(12));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                        std::thread::sleep(Duration::from_millis(18));
                        send_mouse_flag(MOUSEEVENTF_LEFTUP);
                    } else {
                        send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                        std::thread::sleep(Duration::from_millis(20));
                        send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                    }
                    std::thread::sleep(Duration::from_millis(12));
                    crate::touch_win::set_gamepad_input(false);
                    refresh_at = Some(std::time::Instant::now());
                }
                if (pressed & BTN_START) != 0 {
                    tap_key(hwnd, VK_ESCAPE);
                    refresh_at = Some(std::time::Instant::now());
                }
                // LB — к верхнему меню, RB — к главной кнопке экрана (Играть / Продолжить / кнопка хода)
                for (btn, d) in [(BTN_LB, crate::focus_ui::DIR_TOPBAR), (BTN_RB, crate::focus_ui::DIR_MAIN)] {
                    if (pressed & btn) != 0 {
                        if let Some((rx, ry, _, _)) = nav_wait(d, nx, ny) {
                            nx = rx;
                            ny = ry;
                            focused = true;
                            last_nav = std::time::Instant::now();
                            crate::touch_win::set_gamepad_input(true);
                            hover_client(hwnd, nx * w, ny * h);
                            crate::touch_win::set_gamepad_input(a_down);
                        }
                        refresh_at = None;
                    }
                }
                if (pressed & BTN_BACK) != 0 {
                    on_toggle_orig();
                }

                // Горячие клавиши матча MTGA (родные клавиши игры):
                // LT удерживать — Ctrl: «полный контроль» на следующее действие;
                // RT — Shift+Enter: передать приоритет до конца хода;
                // L3 — Shift+Ctrl: включить/выключить постоянный полный контроль; R3 — Z: отменить.
                let lt_on = g.left_trigger > 100;
                if lt_on != lt_held {
                    lt_held = lt_on;
                    send_key(hwnd, VK_CONTROL, !lt_on);
                }
                let rt_on = g.right_trigger > 100;
                if rt_on && !rt_held {
                    send_key(hwnd, VK_SHIFT, false);
                    std::thread::sleep(Duration::from_millis(15));
                    tap_key(hwnd, VK_RETURN);
                    std::thread::sleep(Duration::from_millis(15));
                    send_key(hwnd, VK_SHIFT, true);
                    refresh_at = Some(std::time::Instant::now());
                }
                rt_held = rt_on;
                if (pressed & BTN_L3) != 0 {
                    send_key(hwnd, VK_SHIFT, false);
                    send_key(hwnd, VK_CONTROL, false);
                    std::thread::sleep(Duration::from_millis(40));
                    send_key(hwnd, VK_CONTROL, true);
                    send_key(hwnd, VK_SHIFT, true);
                }
                if (pressed & BTN_R3) != 0 {
                    tap_key(hwnd, 0x5A); // Z — отменить
                }

                // правый стик по вертикали или триггеры — колесо (коллекция, колоды, магазин)
                let ry = stick_axis(g.thumb_ry);
                if wheel_cd > 0 {
                    wheel_cd -= 1;
                } else if ry > 0.25 || ry < -0.25 {
                    let up = ry > 0.25;
                    if focused {
                        hover_client(hwnd, nx * w, ny * h);
                    }
                    send_wheel(if up { 120 } else { -120 });
                    wheel_cd = 6;
                    refresh_at = Some(std::time::Instant::now());
                }
                let _ = prev_arrows;
            }
        });
}
