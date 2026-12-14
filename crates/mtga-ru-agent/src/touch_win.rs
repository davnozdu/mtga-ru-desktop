//! Native iPad-style Touch Mode for MTG Arena on SteamOS (ROG Ally / Steam Deck) & Windows.
//!
//! Features when `FLAG_TOUCH` is enabled:
//! 1. Completely hides the mouse cursor (`UnityEngine.Cursor.set_visible(false)`, blocks `SetCursor`,
//!    intercepts `WM_SETCURSOR` and calls `ShowCursor(FALSE)`).
//! 2. Clears sticky hover after lifting finger (moves invisible cursor to `(0, 0)` on `WM_LBUTTONUP`).
//! 3. Long-press (~350ms without moving > 16px) sends Right-Click (`WM_RBUTTONDOWN`/`WM_RBUTTONUP`)
//!    so you can inspect/zoom any card by holding a finger on it, just like on iPad/Android.
//! 4. Triple-tap in the top-left corner (`< 96px`) toggles Russian <-> English original live!

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, EnumWindows, GetWindowThreadProcessId, IsWindowVisible, KillTimer,
    PostMessageW, SetCursor, SetTimer, SetWindowLongPtrW, ShowCursor, GWLP_WNDPROC, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER,
};

use crate::detour::Detour;
use crate::mono::MonoApi;

const TIMER_LONG_PRESS: usize = 0x4D54_4701;
const LONG_PRESS_MS: u32 = 350;
const MOVE_SLOP_PX: i32 = 16;

type CursorVisibleFn = unsafe extern "C" fn(u8);
type SetCursorUnityFn = unsafe extern "C" fn(*mut c_void, f32, f32, i32);

static mut CURSOR_VISIBLE_ORIG: Option<CursorVisibleFn> = None;
static mut SET_CURSOR_UNITY_ORIG: Option<SetCursorUnityFn> = None;

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static CURSOR_HIDDEN_ONCE: AtomicBool = AtomicBool::new(false);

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

unsafe extern "C" fn hook_cursor_set_visible(_visible: u8) {
    if let Some(orig) = CURSOR_VISIBLE_ORIG {
        orig(0); // always force hidden
    }
}

unsafe extern "C" fn hook_unity_set_cursor(_tex: *mut c_void, _hx: f32, _hy: f32, _mode: i32) {
    // Suppress custom MTGA cursor bitmap in touch mode
}

unsafe extern "system" fn touch_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let orig_ptr = ORIG_WNDPROC.load(Ordering::Acquire);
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
            SetCursor(core::ptr::null_mut());
            return 1;
        }
        WM_LBUTTONDOWN => {
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            TOUCH.down = true;
            TOUCH.down_x = x;
            TOUCH.down_y = y;
            TOUCH.long_press_active = false;
            SetTimer(hwnd, TIMER_LONG_PRESS, LONG_PRESS_MS, None);

            // Triple-tap in top-left corner (< 96x96) toggles Russian <-> Original English
            if x >= 0 && x < 96 && y >= 0 && y < 96 {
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
                // Cancel left-press hover and send Right-Click to inspect/zoom card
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
            // Clear sticky hover after finger lift
            PostMessageW(hwnd, WM_MOUSEMOVE, 0, make_lparam(0, 0));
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

/// Installs Unity Cursor hooks + subclasses the MTGA window for iPad-like touch input.
pub unsafe fn install_touch_mode(
    mono: &MonoApi,
    detours: &mut Vec<Detour>,
    on_toggle_orig: fn(),
) -> String {
    TOUCH.on_toggle_orig = Some(on_toggle_orig);
    let mut parts = Vec::new();

    // 1. Hook UnityEngine.Cursor.set_visible(bool) and SetCursor(...)
    let cur_cls = mono.find_class(c"UnityEngine", c"Cursor");
    if !cur_cls.is_null() {
        let m_vis = (mono.class_get_method_from_name)(cur_cls, c"set_visible".as_ptr(), 1);
        if !m_vis.is_null() {
            let p = (mono.compile_method)(m_vis);
            if !p.is_null() {
                if let Ok(d) = Detour::new(p as *const (), hook_cursor_set_visible as *const ()) {
                    if d.enable().is_ok() {
                        let orig: CursorVisibleFn = core::mem::transmute(d.trampoline());
                        CURSOR_VISIBLE_ORIG = Some(orig);
                        orig(0);
                        detours.push(d);
                        parts.push("Cursor.visible=false");
                    }
                }
            }
        }
        let m_set = (mono.class_get_method_from_name)(cur_cls, c"SetCursor".as_ptr(), 3);
        if !m_set.is_null() {
            let p = (mono.compile_method)(m_set);
            if !p.is_null() {
                if let Ok(d) = Detour::new(p as *const (), hook_unity_set_cursor as *const ()) {
                    if d.enable().is_ok() {
                        SET_CURSOR_UNITY_ORIG = Some(core::mem::transmute(d.trampoline()));
                        detours.push(d);
                        parts.push("SetCursor blocked");
                    }
                }
            }
        }
    }

    // 2. Subclass main Unity HWND for WM_SETCURSOR + long-press=RMB + un-hover on lift.
    // Unity window may appear a few seconds after Mono init, so attach in a short background retry loop.
    std::thread::spawn(|| {
        for _ in 0..40 {
            let mut hwnd: HWND = core::ptr::null_mut();
            unsafe {
                EnumWindows(Some(find_unity_hwnd_cb), &mut hwnd as *mut HWND as LPARAM);
                if !hwnd.is_null() {
                    let prev = SetWindowLongPtrW(
                        hwnd,
                        GWLP_WNDPROC,
                        touch_wndproc as *const () as usize as isize,
                    );
                    if prev != 0 {
                        ORIG_WNDPROC.store(prev, Ordering::Release);
                        PostMessageW(hwnd, WM_SETCURSOR, 0, 0);
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    parts.push("WndProc async-attach");

    if parts.is_empty() {
        "не удалось активировать".into()
    } else {
        parts.join(", ")
    }
}
