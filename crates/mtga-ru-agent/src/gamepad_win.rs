//! Native XInput Gamepad controller for MTG Arena on SteamOS (ROG Ally / Steam Deck) & Windows.
//!
//! Works seamlessly alongside Touch Mode:
//! - Moving D-Pad or analog stick shows the cursor and snaps/moves smoothly.
//! - Touching the screen hides the cursor again (pure iPad mode).
//!
//! Controls:
//! - D-Pad Down: snap into Hand zone (bottom card fan)
//! - D-Pad Up: cycle zones (Hand -> Your Board -> Opponent Board -> Top Menu)
//! - D-Pad Left / Right: step card-by-card in Hand, or across Top Menu / Board slots
//! - Left / Right Stick: smooth analog cursor movement (with deadzone & acceleration)
//! - A: Left Click (press & hold supported for dragging cards!)
//! - X: Right Click (zoom / inspect card)
//! - Y: Space (Confirm / Pass priority / Resolve)
//! - B: Esc (Cancel / Back / Close menu)
//! - LB: Z (Undo action)
//! - RB: Shift + Enter (Pass Turn)
//! - LT / RT: Mouse Wheel Down / Up (scroll Collection / Deck Builder)
//! - Back / View: Live toggle Russian <-> Original (EN)

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::c_void;
use std::time::Duration;

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible, SetCursorPos,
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
const BTN_BACK: u16 = 0x0020;
const BTN_LB: u16 = 0x0100;
const BTN_RB: u16 = 0x0200;
const BTN_A: u16 = 0x1000;
const BTN_B: u16 = 0x2000;
const BTN_X: u16 = 0x4000;
const BTN_Y: u16 = 0x8000;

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

unsafe fn send_mouse(flags: u32, wheel: i32) {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: wheel as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
}

unsafe fn send_key(vk: u16, up: bool) {
    let inp = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
}

unsafe fn tap_key(vk: u16) {
    send_key(vk, false);
    std::thread::sleep(Duration::from_millis(12));
    send_key(vk, true);
}

unsafe fn move_client(hwnd: HWND, cx: f32, cy: f32) {
    let mut pt = POINT {
        x: cx as i32,
        y: cy as i32,
    };
    ClientToScreen(hwnd, &mut pt);
    SetCursorPos(pt.x, pt.y);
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

pub fn spawn_gamepad(on_toggle_orig: fn(), on_log: fn(&str)) {
    let _ = std::thread::Builder::new()
        .name("mtga-ru-gamepad".into())
        .spawn(move || unsafe {
            let Some(xinput_get_state) = load_xinput() else {
                on_log("геймпад: XInput DLL не найдена, выкл");
                return;
            };
            on_log("геймпад (XInput): активен (крестовина = зоны/рука, стик = курсор, A=клик, X=карта, Y=Space, B=Esc, Back=РУ/EN)");

            // Normalized cursor position inside MTGA client window [0.0..1.0]
            let mut nx: f32 = 0.50;
            let mut ny: f32 = 0.50;
            // Zone rows: 0 = Top Menu (6%), 1 = Opp Board (34%), 2 = Your Board (62%), 3 = Hand (92%)
            let zone_y: [f32; 4] = [0.06, 0.34, 0.62, 0.92];
            let mut zone: usize = 3;

            let mut prev_btns: u16 = 0;
            let mut wheel_cd: u8 = 0;

            loop {
                std::thread::sleep(Duration::from_millis(16)); // ~60 Hz
                let mut state = XInputState::default();
                let mut found = false;
                for idx in 0..4u32 {
                    if xinput_get_state(idx, &mut state) == 0 {
                        found = true;
                        break;
                    }
                }
                if !found {
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }

                let hwnd = get_hwnd();
                if hwnd.is_null() {
                    continue;
                }
                let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetClientRect(hwnd, &mut rect) == 0 {
                    continue;
                }
                let w = (rect.right - rect.left).max(1) as f32;
                let h = (rect.bottom - rect.top).max(1) as f32;

                let g = state.gamepad;
                let b = g.buttons;
                let pressed = b & !prev_btns;
                let released = prev_btns & !b;
                prev_btns = b;

                let mut moved = false;

                // 1. D-Pad Zone Snapping & Card-by-Card Stepping
                if (pressed & DPAD_DOWN) != 0 {
                    if zone < 3 {
                        zone += 1;
                    }
                    ny = zone_y[zone];
                    if zone == 3 {
                        nx = nx.clamp(0.22, 0.78);
                    }
                    moved = true;
                }
                if (pressed & DPAD_UP) != 0 {
                    if zone > 0 {
                        zone -= 1;
                    }
                    ny = zone_y[zone];
                    moved = true;
                }
                if (pressed & DPAD_LEFT) != 0 {
                    let step = if zone == 3 { 0.065 } else if zone == 0 { 0.085 } else { 0.09 };
                    nx = (nx - step).clamp(0.05, 0.95);
                    ny = zone_y[zone];
                    moved = true;
                }
                if (pressed & DPAD_RIGHT) != 0 {
                    let step = if zone == 3 { 0.065 } else if zone == 0 { 0.085 } else { 0.09 };
                    nx = (nx + step).clamp(0.05, 0.95);
                    ny = zone_y[zone];
                    moved = true;
                }

                // 2. Smooth Analog Stick Cursor (Left or Right stick)
                let sx = stick_axis(g.thumb_lx) + stick_axis(g.thumb_rx);
                let sy = -(stick_axis(g.thumb_ly) + stick_axis(g.thumb_ry));
                if sx != 0.0 || sy != 0.0 {
                    nx = (nx + sx * 0.014).clamp(0.01, 0.99);
                    ny = (ny + sy * 0.022).clamp(0.01, 0.99);
                    // Sync nearest zone to manual cursor
                    zone = if ny < 0.16 { 0 } else if ny < 0.48 { 1 } else if ny < 0.78 { 2 } else { 3 };
                    moved = true;
                }

                if moved {
                    crate::touch_win::set_cursor_hidden(false);
                    move_client(hwnd, nx * w, ny * h);
                }

                // 3. Action Buttons (XYAB + Bumpers + View)
                if (pressed & BTN_A) != 0 {
                    move_client(hwnd, nx * w, ny * h);
                    send_mouse(MOUSEEVENTF_LEFTDOWN, 0);
                }
                if (released & BTN_A) != 0 {
                    send_mouse(MOUSEEVENTF_LEFTUP, 0);
                }
                if (pressed & BTN_X) != 0 {
                    move_client(hwnd, nx * w, ny * h);
                    send_mouse(MOUSEEVENTF_RIGHTDOWN, 0);
                }
                if (released & BTN_X) != 0 {
                    send_mouse(MOUSEEVENTF_RIGHTUP, 0);
                }
                if (pressed & BTN_Y) != 0 {
                    tap_key(VK_SPACE);
                }
                if (pressed & BTN_B) != 0 {
                    tap_key(VK_ESCAPE);
                }
                if (pressed & BTN_LB) != 0 {
                    tap_key(0x5A); // 'Z' = Undo
                }
                if (pressed & BTN_RB) != 0 {
                    send_key(VK_SHIFT, false);
                    tap_key(VK_RETURN);
                    send_key(VK_SHIFT, true);
                }
                if (pressed & BTN_BACK) != 0 {
                    on_toggle_orig();
                }

                // 4. Triggers (LT / RT) = Smooth Mouse Wheel Scroll (Collection / Deck Builder)
                if wheel_cd > 0 {
                    wheel_cd -= 1;
                } else if g.right_trigger > 80 {
                    send_mouse(MOUSEEVENTF_WHEEL, 120);
                    wheel_cd = 6;
                } else if g.left_trigger > 80 {
                    send_mouse(MOUSEEVENTF_WHEEL, -120);
                    wheel_cd = 6;
                }
            }
        });
}
