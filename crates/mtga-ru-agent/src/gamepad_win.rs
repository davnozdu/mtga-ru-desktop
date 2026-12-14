//! Native XInput + Arrow-Key Gamepad controller for MTG Arena (ROG Ally / Steam Deck / Windows).
//!
//! Works seamlessly alongside Touch Mode:
//! - Pressing D-Pad (or Arrow keys) or moving a stick shows the cursor and snaps between UI/board zones.
//! - Touching the screen hides the cursor again (pure iPad mode).
//!
//! D-Pad Zones:
//! - Zone 0 (Top Menu, y=4.5%): snaps across Главная, Профиль, Колоды, Бустеры, Магазин, Мастерство, Настройки
//! - Zone 1 (Opponent Board, y=34%)
//! - Zone 2 (Your Board, y=62%)
//! - Zone 3 (Hand / Play button, y=91%): steps card-by-card across your hand (and right to Play!)
//!
//! Buttons:
//! - A: Left Click (press & hold supported for dragging cards!)
//! - X: Right Click (zoom / inspect card)
//! - Y: Space (Confirm / Pass priority / Resolve)
//! - B: Esc (Cancel / Back / Close menu)
//! - LB: Z (Undo), RB: Shift+Enter (Pass Turn)
//! - LT / RT: Mouse Wheel Down / Up (scroll Collection / Deck Builder)
//! - Back / View: Live toggle Russian <-> Original (EN)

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
    KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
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
const BTN_LB: u16 = 0x0100;
const BTN_RB: u16 = 0x0200;
const BTN_A: u16 = 0x1000;
const BTN_B: u16 = 0x2000;
const BTN_X: u16 = 0x4000;
const BTN_Y: u16 = 0x8000;

// Exact normalized X coordinates for MTGA Top Navigation Bar (Главная, Профиль, Колоды, Бустеры, Магазин, Мастерство, Настройки)
const TOP_MENU_X: &[f32] = &[0.055, 0.135, 0.210, 0.285, 0.360, 0.440, 0.960];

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

/// Moves both Win32 screen cursor AND posts WM_MOUSEMOVE directly to Unity HWND so hover highlights work under Gamescope!
unsafe fn move_client(hwnd: HWND, cx: f32, cy: f32) {
    let ix = cx as i32;
    let iy = cy as i32;
    let mut pt = POINT { x: ix, y: iy };
    ClientToScreen(hwnd, &mut pt);
    SetCursorPos(pt.x, pt.y);
    PostMessageW(hwnd, WM_MOUSEMOVE, 0, make_lparam(ix, iy));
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
                "геймпад: активен (XInput={}, bridge=вкл, стрелки=вкл; крестовина/стик = навигация, A=клик, B=отмена, X=карта, Y=Space, Start=меню, View=РУ/EN)",
                xinput_get_state.is_some()
            ));

            // Start at Top Menu (Главная); D-Pad ONLY moves selection (never auto-clicks!), A = Confirm/Click.
            let mut top_idx: usize = 0;
            let mut nx: f32 = TOP_MENU_X[0];
            let mut ny: f32 = 0.045;
            // 8 smart UI rows covering Top Menu, Packs ("Открыть"), Decks, Store, Boards, Play button, and Hand
            let zone_y: [f32; 8] = [0.045, 0.16, 0.30, 0.46, 0.60, 0.74, 0.85, 0.93];
            let mut zone: usize = 0;

            let mut prev_btns: u16 = 0;
            let mut prev_arrows: u8 = 0;
            let mut dpad_hold_ticks: u8 = 0;
            let mut wheel_cd: u8 = 0;
            let mut logged_pad = false;
            let mut logged_bridge = false;
            let mut logged_input = false;

            loop {
                std::thread::sleep(Duration::from_millis(16)); // ~60 Hz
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

                // Poll XInput (0..4)
                let mut g = XInputGamepad::default();
                if let Some(get_state) = xinput_get_state {
                    let mut st = XInputState::default();
                    for idx in 0..4u32 {
                        if get_state(idx, &mut st) == 0 {
                            g = st.gamepad;
                            if !logged_pad {
                                logged_pad = true;
                                on_log("геймпад: обнаружен XInput-контроллер (ROG Ally / Xbox)");
                            }
                            break;
                        }
                    }
                }

                // Poll Linux Decky joystick bridge (`mtga_ru/gamepad.bin`)
                if read_bridge_gamepad(&bridge_path, &mut g) && !logged_bridge {
                    logged_bridge = true;
                    on_log("геймпад: подключён мост SteamOS (/dev/input/js* -> gamepad.bin)");
                }

                // Also poll keyboard arrow keys (in case Steam Input maps D-Pad to arrows!)
                let mut arrows: u8 = 0;
                if key_down(VK_UP as i32) { arrows |= 1; }
                if key_down(VK_DOWN as i32) { arrows |= 2; }
                if key_down(VK_LEFT as i32) { arrows |= 4; }
                if key_down(VK_RIGHT as i32) { arrows |= 8; }
                let arrow_pressed = arrows & !prev_arrows;
                prev_arrows = arrows;

                let b = g.buttons;
                let pressed = b & !prev_btns;
                let released = prev_btns & !b;
                prev_btns = b;

                // Support smooth console auto-repeat when holding D-Pad (~240ms delay, then every ~96ms)
                let dpad_held = (b & (DPAD_UP | DPAD_DOWN | DPAD_LEFT | DPAD_RIGHT)) != 0 || arrows != 0;
                let mut repeat_fire = false;
                if dpad_held {
                    dpad_hold_ticks = dpad_hold_ticks.saturating_add(1);
                    if dpad_hold_ticks >= 15 && (dpad_hold_ticks - 15) % 6 == 0 {
                        repeat_fire = true;
                    }
                } else {
                    dpad_hold_ticks = 0;
                }

                let go_up = (pressed & DPAD_UP) != 0 || (arrow_pressed & 1) != 0
                    || (repeat_fire && ((b & DPAD_UP) != 0 || (arrows & 1) != 0));
                let go_down = (pressed & DPAD_DOWN) != 0 || (arrow_pressed & 2) != 0
                    || (repeat_fire && ((b & DPAD_DOWN) != 0 || (arrows & 2) != 0));
                let go_left = (pressed & DPAD_LEFT) != 0 || (arrow_pressed & 4) != 0
                    || (repeat_fire && ((b & DPAD_LEFT) != 0 || (arrows & 4) != 0));
                let go_right = (pressed & DPAD_RIGHT) != 0 || (arrow_pressed & 8) != 0
                    || (repeat_fire && ((b & DPAD_RIGHT) != 0 || (arrows & 8) != 0));

                let nav_dir: u8 = if go_up {
                    crate::focus_ui::DIR_UP
                } else if go_down {
                    crate::focus_ui::DIR_DOWN
                } else if go_left {
                    crate::focus_ui::DIR_LEFT
                } else if go_right {
                    crate::focus_ui::DIR_RIGHT
                } else {
                    0
                };

                let mut moved = false;
                let mut used_real_ui = false;

                if nav_dir != 0 {
                    // 1. Try real Unity UI Selectable snapping (draws exact golden frame around real button!)
                    let seq = crate::focus_ui::request_nav(nav_dir, nx, ny);
                    for _ in 0..7 {
                        std::thread::sleep(Duration::from_millis(4));
                        if let Some(res) = crate::focus_ui::poll_nav_result(seq) {
                            if let Some((rx, ry, rw, rh)) = res {
                                nx = rx;
                                ny = ry;
                                crate::touch_win::set_focus_size(rw as i32, rh as i32);
                                // Keep nearest row synced for seamless fallback
                                let mut best_z = 0;
                                let mut best_d = f32::MAX;
                                for (zi, &zy) in zone_y.iter().enumerate() {
                                    let d = (ny - zy).abs();
                                    if d < best_d {
                                        best_d = d;
                                        best_z = zi;
                                    }
                                }
                                zone = best_z;
                                used_real_ui = true;
                                moved = true;
                            }
                            break;
                        }
                    }
                }

                // 2. Fallback to 8-row grid when no Unity UI Selectable exists in that direction (3D board / hand)
                if nav_dir != 0 && !used_real_ui {
                    if go_down {
                        if zone + 1 < zone_y.len() {
                            zone += 1;
                        }
                        ny = zone_y[zone];
                        if zone == 7 {
                            nx = nx.clamp(0.18, 0.90);
                        }
                        moved = true;
                    }
                    if go_up {
                        if zone > 0 {
                            zone -= 1;
                        }
                        ny = zone_y[zone];
                        if zone == 0 {
                            nx = TOP_MENU_X[top_idx];
                        }
                        moved = true;
                    }
                    if go_left {
                        if zone == 0 {
                            top_idx = if top_idx == 0 { TOP_MENU_X.len() - 1 } else { top_idx - 1 };
                            nx = TOP_MENU_X[top_idx];
                        } else {
                            let step = if zone == 7 { 0.06 } else { 0.08 };
                            nx = (nx - step).clamp(0.04, 0.96);
                        }
                        ny = zone_y[zone];
                        moved = true;
                    }
                    if go_right {
                        if zone == 0 {
                            top_idx = (top_idx + 1) % TOP_MENU_X.len();
                            nx = TOP_MENU_X[top_idx];
                        } else {
                            let step = if zone == 7 { 0.06 } else { 0.08 };
                            nx = (nx + step).clamp(0.04, 0.96);
                        }
                        ny = zone_y[zone];
                        moved = true;
                    }
                    if moved {
                        let (bw, bh) = if zone == 0 {
                            (136, 56)
                        } else if zone == 7 {
                            (128, 176) // tall card frame in hand
                        } else {
                            (112, 136) // creature / pack / deck frame
                        };
                        crate::touch_win::set_focus_size(bw, bh);
                    }
                }

                // Left Stick = Smooth fine cursor (updates nearest row + golden focus box)
                let sx = stick_axis(g.thumb_lx);
                let sy = -stick_axis(g.thumb_ly);
                if sx != 0.0 || sy != 0.0 {
                    nx = (nx + sx * 0.014).clamp(0.01, 0.99);
                    ny = (ny + sy * 0.020).clamp(0.01, 0.99);
                    let mut best_z = 0;
                    let mut best_d = f32::MAX;
                    for (zi, &zy) in zone_y.iter().enumerate() {
                        let d = (ny - zy).abs();
                        if d < best_d {
                            best_d = d;
                            best_z = zi;
                        }
                    }
                    zone = best_z;
                    crate::touch_win::set_focus_size(56, 56);
                    moved = true;
                }

                if moved {
                    if !logged_input {
                        logged_input = true;
                        on_log(&format!(
                            "геймпад: первый ввод (XInput_btns=0x{:04x}, arrows=0x{:02x}, zone={}, x={:.0}, y={:.0})",
                            b, arrows, zone, nx * w, ny * h
                        ));
                    }
                    crate::touch_win::set_cursor_hidden(false);
                    move_client(hwnd, nx * w, ny * h);
                }

                // Buttons: use SendInput so BOTH Unity EventSystem and Input.GetMouseButtonDown register clicks under Gamescope!
                if (pressed & BTN_A) != 0 {
                    crate::touch_win::set_cursor_hidden(false);
                    crate::touch_win::set_gamepad_input(true);
                    move_client(hwnd, nx * w, ny * h);
                    std::thread::sleep(Duration::from_millis(8));
                    send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                }
                if (released & BTN_A) != 0 {
                    send_mouse_flag(MOUSEEVENTF_LEFTUP);
                    std::thread::sleep(Duration::from_millis(10));
                    crate::touch_win::set_gamepad_input(false);
                }
                if (pressed & BTN_X) != 0 {
                    crate::touch_win::set_cursor_hidden(false);
                    crate::touch_win::set_gamepad_input(true);
                    move_client(hwnd, nx * w, ny * h);
                    std::thread::sleep(Duration::from_millis(8));
                    send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                }
                if (released & BTN_X) != 0 {
                    send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                    std::thread::sleep(Duration::from_millis(10));
                    crate::touch_win::set_gamepad_input(false);
                }
                if (pressed & BTN_Y) != 0 {
                    tap_key(hwnd, VK_SPACE);
                }
                if (pressed & BTN_B) != 0 {
                    // Console standard: B = Smart Back (finds Close/Cancel/Back/Home UI button and clicks it;
                    // falls back to RMB cancel/unzoom in match — NEVER opens Options menu!)
                    let seq = crate::focus_ui::request_smart_back();
                    let mut clicked_back = false;
                    for _ in 0..7 {
                        std::thread::sleep(Duration::from_millis(4));
                        if let Some(res) = crate::focus_ui::poll_nav_result(seq) {
                            if let Some((bx, by, bw, bh)) = res {
                                nx = bx;
                                ny = by;
                                crate::touch_win::set_focus_size(bw as i32, bh as i32);
                                crate::touch_win::set_cursor_hidden(false);
                                crate::touch_win::set_gamepad_input(true);
                                move_client(hwnd, nx * w, ny * h);
                                std::thread::sleep(Duration::from_millis(10));
                                send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                                std::thread::sleep(Duration::from_millis(18));
                                send_mouse_flag(MOUSEEVENTF_LEFTUP);
                                std::thread::sleep(Duration::from_millis(10));
                                crate::touch_win::set_gamepad_input(false);
                                clicked_back = true;
                            }
                            break;
                        }
                    }
                    if !clicked_back {
                        crate::touch_win::set_gamepad_input(true);
                        send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                        std::thread::sleep(Duration::from_millis(20));
                        send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                        std::thread::sleep(Duration::from_millis(10));
                        crate::touch_win::set_gamepad_input(false);
                    }
                }
                if (pressed & BTN_START) != 0 {
                    // Start (≡) = Pause / Options Menu (Esc)
                    tap_key(hwnd, VK_ESCAPE);
                }
                if (pressed & BTN_LB) != 0 {
                    tap_key(hwnd, 0x5A); // Z = Undo
                }
                if (pressed & BTN_RB) != 0 {
                    send_key(hwnd, VK_SHIFT, false);
                    std::thread::sleep(Duration::from_millis(10));
                    tap_key(hwnd, VK_RETURN);
                    std::thread::sleep(Duration::from_millis(10));
                    send_key(hwnd, VK_SHIFT, true);
                }
                if (pressed & BTN_BACK) != 0 {
                    on_toggle_orig();
                }

                // Right Stick Y or LT/RT = Mouse Wheel scroll (Collection / Deck Builder / Store)
                let ry = stick_axis(g.thumb_ry);
                if wheel_cd > 0 {
                    wheel_cd -= 1;
                } else if g.right_trigger > 80 || ry > 0.25 {
                    send_wheel(120);
                    wheel_cd = 6;
                } else if g.left_trigger > 80 || ry < -0.25 {
                    send_wheel(-120);
                    wheel_cd = 6;
                }
            }
        });
}
