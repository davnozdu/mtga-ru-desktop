//! Native iPad-style Touch Mode for MTG Arena on SteamOS (ROG Ally / Steam Deck) & Windows.
//!
//! Pure Win32 `WndProc` implementation (ZERO risky Mono icall detours!):
//! 1. Completely hides the mouse cursor (`WM_SETCURSOR` -> `SetCursor(NULL); return 1` + `ShowCursor(FALSE)`).
//! 2. Clears sticky hover after lifting finger (moves invisible cursor to `(0, 0)` on `WM_LBUTTONUP`).
//! 3. Long-press (~350ms without moving > 16px) sends Right-Click (`WM_RBUTTONDOWN`/`WM_RBUTTONUP`)
//!    so you can inspect/zoom any card by holding a finger on it, just like on iPad/Android.
//! 4. Triple-tap in the top-left corner (`< 96px`) toggles Russian <-> English original live!

#![cfg(all(windows, target_arch = "x86_64"))]

use core::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateIconIndirect, DefWindowProcW, DestroyIcon, EnumWindows,
    GetWindowThreadProcessId, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, SetCursor,
    SetTimer, SetWindowLongPtrW, ShowCursor, GWLP_WNDPROC, HCURSOR, ICONINFO, IDC_ARROW,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR,
    WM_TIMER,
};

const TIMER_LONG_PRESS: usize = 0x4D54_4701;
const LONG_PRESS_MS: u32 = 350;
const MOVE_SLOP_PX: i32 = 16;

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MTGA_HWND: AtomicIsize = AtomicIsize::new(0);
static HIDE_CURSOR: AtomicBool = AtomicBool::new(true);
static GAMEPAD_INPUT: AtomicBool = AtomicBool::new(false);
static CURSOR_HIDDEN_ONCE: AtomicBool = AtomicBool::new(false);
static GOLD_CURSOR: AtomicIsize = AtomicIsize::new(0);
static FOCUS_W: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(64);
static FOCUS_H: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(64);
static BUILT_W: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
static BUILT_H: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// Sets the dynamic ("rubber-band") golden focus frame size in pixels (e.g. small on buttons, large on cards).
pub fn set_focus_size(w: i32, h: i32) {
    // Clamp to hardware-cursor-safe bounds and quantize to 8px to avoid redundant rebuilds
    let qw = ((w + 8).clamp(40, 224) + 4) & !7;
    let qh = ((h + 8).clamp(40, 224) + 4) & !7;
    let prev_w = FOCUS_W.swap(qw, Ordering::AcqRel);
    let prev_h = FOCUS_H.swap(qh, Ordering::AcqRel);
    if prev_w != qw || prev_h != qh {
        let hwnd = mtga_hwnd();
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_SETCURSOR, 0, 0);
            }
        }
    }
}

/// Creates/updates a crisp dynamically-sized `(W x H)` MTG-Gold focus rectangle cursor,
/// rendered by the compositor at 0% CPU and 0% Unity crash risk.
unsafe fn get_gold_focus_cursor() -> HCURSOR {
    let w = FOCUS_W.load(Ordering::Acquire).clamp(40, 224);
    let h = FOCUS_H.load(Ordering::Acquire).clamp(40, 224);
    let cached = GOLD_CURSOR.load(Ordering::Acquire);
    if cached != 0 && BUILT_W.load(Ordering::Relaxed) == w && BUILT_H.load(Ordering::Relaxed) == h {
        return cached as HCURSOR;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [core::mem::zeroed()],
    };
    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let hbm_color = CreateDIBSection(
        core::ptr::null_mut(),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits,
        core::ptr::null_mut(),
        0,
    );
    if hbm_color.is_null() || bits.is_null() {
        return LoadCursorW(core::ptr::null_mut(), IDC_ARROW);
    }
    let px = core::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
    px.fill(0);

    // BGRA colors: bright MTG gold (#FFD23F) + subtle translucent edge + dark contrast outline
    let gold_bright: u32 = 0xFF_FF_D2_3F;
    let gold_edge: u32 = 0xCC_F5_BE_32;
    let dark: u32 = 0xD0_14_0E_04;

    let arm_x = (w / 4).clamp(12, 32);
    let arm_y = (h / 4).clamp(12, 32);
    let corner_t = 5;
    let edge_t = 3;

    for y in 0..h {
        for x in 0..w {
            let dl = x;
            let dr = w - 1 - x;
            let dt = y;
            let db = h - 1 - y;
            let in_corner_h = dl < arm_x || dr < arm_x;
            let in_corner_v = dt < arm_y || db < arm_y;

            let is_corner = ((dt < corner_t || db < corner_t) && in_corner_h)
                || ((dl < corner_t || dr < corner_t) && in_corner_v);
            let is_edge = dt < edge_t || db < edge_t || dl < edge_t || dr < edge_t;
            let is_dark_outline = ((dt <= corner_t || db <= corner_t) && (dl <= arm_x || dr <= arm_x))
                || ((dl <= corner_t || dr <= corner_t) && (dt <= arm_y || db <= arm_y))
                || (dt == edge_t || db == edge_t || dl == edge_t || dr == edge_t);

            let c = if is_corner {
                gold_bright
            } else if is_edge {
                gold_edge
            } else if is_dark_outline {
                dark
            } else {
                0
            };
            if c != 0 {
                px[(y * w + x) as usize] = c;
            }
        }
    }

    // Non-null zeroed 1bpp AND-mask required by Wine/Gamescope so 32-bit alpha channel is rendered!
    let stride = ((w + 15) / 16) * 2; // WORD-aligned row stride for CreateBitmap
    let mask_bytes = vec![0u8; (stride * h) as usize];
    let hbm_mask = CreateBitmap(w, h, 1, 1, mask_bytes.as_ptr() as *const core::ffi::c_void);
    let ii = ICONINFO {
        fIcon: 0, // cursor
        xHotspot: (w / 2) as u32,
        yHotspot: (h / 2) as u32,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hcur = CreateIconIndirect(&ii) as HCURSOR;
    DeleteObject(hbm_color);
    if !hbm_mask.is_null() {
        DeleteObject(hbm_mask);
    }
    if !hcur.is_null() {
        let old = GOLD_CURSOR.swap(hcur as isize, Ordering::AcqRel);
        BUILT_W.store(w, Ordering::Relaxed);
        BUILT_H.store(h, Ordering::Relaxed);
        if old != 0 {
            DestroyIcon(old as HCURSOR);
        }
        hcur
    } else if cached != 0 {
        cached as HCURSOR
    } else {
        LoadCursorW(core::ptr::null_mut(), IDC_ARROW)
    }
}

pub fn mtga_hwnd() -> HWND {
    MTGA_HWND.load(Ordering::Acquire) as HWND
}

/// Marks synthetic mouse clicks coming from gamepad_win so touch_win keeps cursor visible.
pub fn set_gamepad_input(active: bool) {
    GAMEPAD_INPUT.store(active, Ordering::Release);
}

/// Switches cursor visibility dynamically: hidden on touch, visible when gamepad D-Pad/stick moves.
pub fn set_cursor_hidden(hide: bool) {
    HIDE_CURSOR.store(hide, Ordering::Release);
    let hwnd = mtga_hwnd();
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_SETCURSOR, 0, 0);
        }
    }
}

struct TouchState {
    down: bool,
    down_x: i32,
    down_y: i32,
    long_press_active: bool,
    corner_taps: u8,
    last_corner_tap: Option<Instant>,
    on_toggle_orig: Option<fn()>,
}

static mut TOUCH: TouchState = TouchState {
    down: false,
    down_x: 0,
    down_y: 0,
    long_press_active: false,
    corner_taps: 0,
    last_corner_tap: None,
    on_toggle_orig: None,
};

#[inline]
fn lo_i16(lp: LPARAM) -> i32 {
    (lp as u16 as i16) as i32
}

#[inline]
fn hi_i16(lp: LPARAM) -> i32 {
    (((lp >> 16) as u16) as i16) as i32
}

#[inline]
fn make_lparam(x: i32, y: i32) -> LPARAM {
    (((y as u16) as usize) << 16 | ((x as u16) as usize)) as LPARAM
}

unsafe extern "system" fn touch_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let orig_ptr = ORIG_WNDPROC.load(Ordering::Acquire);
    if orig_ptr == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let orig: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
        core::mem::transmute(orig_ptr);

    if !CURSOR_HIDDEN_ONCE.swap(true, Ordering::AcqRel) {
        let mut guard = 0;
        while ShowCursor(0) >= 0 && guard < 16 {
            guard += 1;
        }
    }

    match msg {
        WM_SETCURSOR => {
            if HIDE_CURSOR.load(Ordering::Relaxed) {
                let mut g = 0;
                while ShowCursor(0) >= 0 && g < 8 { g += 1; }
                SetCursor(core::ptr::null_mut());
                return 1;
            } else {
                let mut g = 0;
                while ShowCursor(1) < 0 && g < 8 { g += 1; }
                let cur = get_gold_focus_cursor();
                if !cur.is_null() {
                    SetCursor(cur);
                }
                return 1;
            }
        }
        WM_LBUTTONDOWN => {
            // Only hide cursor if this was a real touch/mouse click (not synthetic gamepad click)
            let from_pad = GAMEPAD_INPUT.load(Ordering::Acquire) || (wparam & 0x100) != 0;
            if !from_pad {
                HIDE_CURSOR.store(true, Ordering::Release);
                crate::focus_ui::hide_frame();
            }
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            TOUCH.down = !from_pad;
            TOUCH.down_x = x;
            TOUCH.down_y = y;
            TOUCH.long_press_active = false;
            if !from_pad {
                SetTimer(hwnd, TIMER_LONG_PRESS, LONG_PRESS_MS, None);
            }

            // Triple-tap in top-left corner (< 96x96) toggles Russian <-> Original English
            if (0..96).contains(&x) && (0..96).contains(&y) {
                let fresh = TOUCH
                    .last_corner_tap
                    .map(|t| t.elapsed() < Duration::from_millis(800))
                    .unwrap_or(false);
                if fresh {
                    TOUCH.corner_taps += 1;
                } else {
                    TOUCH.corner_taps = 1;
                }
                TOUCH.last_corner_tap = Some(Instant::now());
                if TOUCH.corner_taps >= 3 {
                    TOUCH.corner_taps = 0;
                    if let Some(cb) = TOUCH.on_toggle_orig {
                        cb();
                    }
                }
            }
        }
        WM_MOUSEMOVE => {
            if TOUCH.down && !TOUCH.long_press_active {
                let x = lo_i16(lparam);
                let y = hi_i16(lparam);
                if (x - TOUCH.down_x).abs() > MOVE_SLOP_PX || (y - TOUCH.down_y).abs() > MOVE_SLOP_PX {
                    KillTimer(hwnd, TIMER_LONG_PRESS);
                }
            }
        }
        WM_TIMER if wparam == TIMER_LONG_PRESS => {
            KillTimer(hwnd, TIMER_LONG_PRESS);
            if TOUCH.down && !TOUCH.long_press_active {
                TOUCH.long_press_active = true;
                let lp = make_lparam(TOUCH.down_x, TOUCH.down_y);
                CallWindowProcW(Some(orig), hwnd, WM_LBUTTONUP, 0, make_lparam(0, 0));
                CallWindowProcW(Some(orig), hwnd, WM_MOUSEMOVE, 0, lp);
                CallWindowProcW(Some(orig), hwnd, WM_RBUTTONDOWN, 0x0002, lp);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            KillTimer(hwnd, TIMER_LONG_PRESS);
            let was_long = TOUCH.long_press_active;
            TOUCH.down = false;
            TOUCH.long_press_active = false;
            if was_long {
                let lp = make_lparam(TOUCH.down_x, TOUCH.down_y);
                CallWindowProcW(Some(orig), hwnd, WM_RBUTTONUP, 0, lp);
                PostMessageW(hwnd, WM_MOUSEMOVE, 0, make_lparam(0, 0));
                return 0;
            }
            let res = CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam);
            if HIDE_CURSOR.load(Ordering::Relaxed) {
                PostMessageW(hwnd, WM_MOUSEMOVE, 0, make_lparam(0, 0));
            }
            return res;
        }
        _ => {}
    }

    CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn find_unity_hwnd_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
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

/// Subclasses the MTGA window for iPad-like touch input once the visible window appears.
pub unsafe fn install_touch_mode(on_toggle_orig: fn(), on_attached: fn(&str)) -> String {
    TOUCH.on_toggle_orig = Some(on_toggle_orig);
    std::thread::spawn(move || {
        for _ in 0..60 {
            let mut hwnd: HWND = core::ptr::null_mut();
            unsafe {
                EnumWindows(Some(find_unity_hwnd_cb), &mut hwnd as *mut HWND as LPARAM);
                if !hwnd.is_null() {
                    MTGA_HWND.store(hwnd as isize, Ordering::Release);
                    let prev = SetWindowLongPtrW(
                        hwnd,
                        GWLP_WNDPROC,
                        touch_wndproc as *const () as usize as isize,
                    );
                    if prev != 0 {
                        ORIG_WNDPROC.store(prev, Ordering::Release);
                        PostMessageW(hwnd, WM_SETCURSOR, 0, 0);
                        on_attached("тач-режим (iPad): окно MTGA подключено (курсор скрыт, долгий тап = карта)");
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    "WndProc (ожидание окна MTGA)".into()
}
