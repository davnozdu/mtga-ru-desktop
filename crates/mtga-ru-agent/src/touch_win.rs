//! Окно ввода MTG Arena (ROG Ally / Steam Deck / Windows):
//!
//! 1. Разделяет синтетические нажатия геймпада (`MTGA_PAD_EXTRA` в `GetMessageExtraInfo()`),
//!    настоящие касания пальцем по экрану (`MI_WP_SIGNATURE` / `touch_enabled`) и обычную мышь — без гонок потоков.
//! 2. В режиме крестовины скрывает курсор (фокус показывает золотая рамка); при движении левого стика
//!    показывает чёткий 32×32 золотой курсор MTG (ARGB `CreateIconIndirect`); при работе обычной мышью
//!    оставляет родные курсоры самой игры.
//! 3. В тач-режиме (как на iPad): долгий тап (~350 мс) = правый клик (рассмотреть карту),
//!    сброс залипшего наведения после отрыва пальца, тройной тап в левом верхнем углу (< 96 px) = РУ ↔ EN.

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateIconIndirect, DefWindowProcW, EnumWindows, GetMessageExtraInfo,
    GetWindowThreadProcessId, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, SetCursor,
    SetCursorPos, SetTimer, SetWindowLongPtrW, ShowCursor, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, GWLP_WNDPROC, HCURSOR, ICONINFO, IDC_ARROW,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR,
    WM_TIMER,
};

/// Метка в `MOUSEINPUT.dwExtraInfo`, по которой `WndProc` безошибочно узнаёт синтетический ввод нашего геймпада.
pub const MTGA_PAD_EXTRA: usize = 0x4D54_4741; // "MTGA"

const TIMER_LONG_PRESS: usize = 0x4D54_4701;
const LONG_PRESS_MS: u32 = 350;
const MOVE_SLOP_PX: i32 = 16;

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MTGA_HWND: AtomicIsize = AtomicIsize::new(0);
static TOUCH_ENABLED: AtomicBool = AtomicBool::new(false);
static HIDE_CURSOR: AtomicBool = AtomicBool::new(false);
static PAD_GOLD_CURSOR: AtomicBool = AtomicBool::new(false);
static GAMEPAD_INPUT: AtomicBool = AtomicBool::new(false);
static STICK_SWALLOW_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static PAD_ACTIVE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
/// Режим геймпада: чужая мышь (Steam Input «стик = мышь», трекпад) полностью отключена.
static MOUSE_LOCK: AtomicBool = AtomicBool::new(false);
/// До этого момента геймпад считается нажатым: клики мыши в это время — эмуляция, а не палец на экране.
static PAD_BUSY_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static MOUSE_BLOCKED: AtomicU32 = AtomicU32::new(0);
/// Последняя точка, куда навёл геймпад: клиентские и экранные координаты.
static PAD_CLIENT: AtomicU64 = AtomicU64::new(u64::MAX);
static PAD_SCREEN_X: AtomicI32 = AtomicI32::new(0);
static PAD_SCREEN_Y: AtomicI32 = AtomicI32::new(0);
static LAST_RESTORE_MS: AtomicU64 = AtomicU64::new(0);

/// Метка в `wParam` наших `WM_MOUSEMOVE`: у сообщений `PostMessageW` нет `dwExtraInfo`.
pub const PAD_POST_FLAG: usize = 0x4000_0000;

static GOLD_CURSOR: AtomicIsize = AtomicIsize::new(0);

#[inline]
pub(crate) fn monotonic_ms() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Отмечает, что игрок сейчас активно управляет геймпадом: в течение `4.0 с` побочные `WM_MOUSEMOVE`
/// не показывают системный курсор мыши и не гасят золотую рамку фокуса.
pub fn mark_gamepad_active() {
    PAD_ACTIVE_UNTIL_MS.store(monotonic_ms() + 4000, Ordering::Release);
}

/// Игрок взялся за геймпад: отключаем мышь до касания экрана или клика при отпущенном геймпаде.
pub fn lock_mouse() {
    MOUSE_LOCK.store(true, Ordering::Release);
    PAD_BUSY_UNTIL_MS.store(monotonic_ms() + 300, Ordering::Release);
}

pub fn set_pad_pos(client: (i32, i32), screen: (i32, i32)) {
    PAD_SCREEN_X.store(screen.0, Ordering::Relaxed);
    PAD_SCREEN_Y.store(screen.1, Ordering::Relaxed);
    PAD_CLIENT.store(((client.0 as u32 as u64) << 32) | client.1 as u32 as u64, Ordering::Release);
}

/// Сколько событий чужой мыши отброшено с прошлого вызова (для журнала).
pub fn take_mouse_blocked() -> u32 {
    MOUSE_BLOCKED.swap(0, Ordering::Relaxed)
}

/// Чужая мышь сдвинула системный указатель — возвращаем его на цель геймпада (не чаще раза в 16 мс).
unsafe fn restore_pad_pos(x: i32, y: i32) {
    let p = PAD_CLIENT.load(Ordering::Acquire);
    if p == u64::MAX {
        return;
    }
    let (px, py) = ((p >> 32) as u32 as i32, p as u32 as i32);
    if (x - px).abs() <= 1 && (y - py).abs() <= 1 {
        return; // это эхо нашего же SetCursorPos
    }
    let now = monotonic_ms();
    if now.saturating_sub(LAST_RESTORE_MS.load(Ordering::Relaxed)) >= 16 {
        LAST_RESTORE_MS.store(now, Ordering::Relaxed);
        SetCursorPos(PAD_SCREEN_X.load(Ordering::Relaxed), PAD_SCREEN_Y.load(Ordering::Relaxed));
    }
}

/// Пока отклонён левый или правый стик геймпада (+250 мс после отпускания), блокирует побочные `WM_MOUSEMOVE`
/// от эмуляции «мыши на стике» Steam Input, чтобы курсор не всплывал и не сбивал фокус золотой рамки с карты.
pub fn mark_stick_active() {
    let now = monotonic_ms();
    STICK_SWALLOW_UNTIL_MS.store(now + 250, Ordering::Release);
    PAD_ACTIVE_UNTIL_MS.store(now + 4000, Ordering::Release);
}

/// Создаёт чёткий 32×32 ARGB золотой курсор-указатель MTG с тёмной обводкой (виден на любом фоне и в Wine/Gamescope).
unsafe fn get_gold_focus_cursor() -> HCURSOR {
    let cached = GOLD_CURSOR.load(Ordering::Acquire);
    if cached != 0 {
        return cached as HCURSOR;
    }

    let hdc = CreateCompatibleDC(null_mut());
    if hdc.is_null() {
        return LoadCursorW(null_mut(), IDC_ARROW);
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 32,
            biHeight: -32, // top-down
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
    let mut bits_ptr: *mut c_void = null_mut();
    let hbm_color = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0);
    DeleteDC(hdc);
    if hbm_color.is_null() || bits_ptr.is_null() {
        if !hbm_color.is_null() {
            DeleteObject(hbm_color);
        }
        return LoadCursorW(null_mut(), IDC_ARROW);
    }

    let px = core::slice::from_raw_parts_mut(bits_ptr as *mut u32, 32 * 32);
    px.fill(0);

    // Аккуратная стрелка-ромб MTG (остриё в (2, 2)) с обсидиановой каймой и золотым градиентом
    for y in 0..26i32 {
        for x in 0..22i32 {
            let fx = (x - 2) as f32;
            let fy = (y - 2) as f32;
            if fx < -1.0 || fy < -1.0 {
                continue;
            }
            // Контур классического острого указателя с выемкой снизу
            let in_outer = fx >= -1.0
                && fy >= -1.0
                && fy <= 21.0
                && fx <= fy * 0.78 + 1.2
                && (fy <= 14.0 || fx <= (22.0 - fy) * 1.15 + 2.0);
            if !in_outer {
                continue;
            }
            let in_inner = fx >= 0.6
                && fy >= 0.8
                && fy <= 19.2
                && fx <= fy * 0.74 - 0.3
                && (fy <= 13.2 || fx <= (20.8 - fy) * 1.1 + 0.6);

            let col = if in_inner {
                // Тёплое золото MTG с лёгким бликом у острия
                let t = ((fx + fy) / 26.0).clamp(0.0, 1.0);
                let r = (255.0 - t * 22.0) as u32;
                let g = (224.0 - t * 48.0) as u32;
                let b = (92.0 - t * 50.0) as u32;
                (0xFF << 24) | (r << 16) | (g << 8) | b
            } else {
                // Тёмная контрастная обводка (premultiplied ~92% alpha)
                (0xEC << 24) | (0x18 << 16) | (0x12 << 8) | 0x06
            };
            px[(y as usize) * 32 + (x as usize)] = col;
        }
    }

    // Пустая 1bpp AND-маска (все нули — альфа берётся целиком из 32-битного ARGB буфера)
    let and_mask = [0u8; 128];
    let hbm_mask = CreateBitmap(32, 32, 1, 1, and_mask.as_ptr() as *const c_void);
    if hbm_mask.is_null() {
        DeleteObject(hbm_color);
        return LoadCursorW(null_mut(), IDC_ARROW);
    }

    let ii = ICONINFO {
        fIcon: 0, // курсор (не иконка)
        xHotspot: 2,
        yHotspot: 2,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let cur = CreateIconIndirect(&ii);
    DeleteObject(hbm_mask);
    DeleteObject(hbm_color);

    if cur.is_null() {
        LoadCursorW(null_mut(), IDC_ARROW)
    } else {
        GOLD_CURSOR.store(cur as isize, Ordering::Release);
        cur
    }
}

pub fn mtga_hwnd() -> HWND {
    MTGA_HWND.load(Ordering::Acquire) as HWND
}

/// Дополнительный флаг на время серии синтетических кликов геймпада (возвращает предыдущее состояние).
pub fn set_gamepad_input(active: bool) -> bool {
    GAMEPAD_INPUT.swap(active, Ordering::AcqRel)
}

/// Включает/выключает показ золотого курсора левого стика геймпада.
pub fn set_pad_cursor(active: bool) {
    PAD_GOLD_CURSOR.store(active, Ordering::Release);
}

/// Переключает скрытие курсора (скрыт при навигации крестовиной и при касаниях тачскрина).
pub fn set_cursor_hidden(hide: bool) {
    let prev = HIDE_CURSOR.swap(hide, Ordering::AcqRel);
    if prev != hide {
        let hwnd = mtga_hwnd();
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_SETCURSOR, 0, 0);
            }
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
    last_move_xy: (i32, i32),
    smooth_mouse_moves: u8,
    /// Нажатие чужой мыши/пальца уже передано игре — его отпускание тоже нужно передать
    foreign_down: bool,
    on_toggle_orig: Option<fn()>,
}

static mut TOUCH: TouchState = TouchState {
    down: false,
    down_x: 0,
    down_y: 0,
    long_press_active: false,
    corner_taps: 0,
    last_corner_tap: None,
    last_move_xy: (0, 0),
    smooth_mouse_moves: 0,
    foreign_down: false,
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

#[inline]
fn ensure_cursor_shown(show: bool) {
    unsafe {
        if show {
            let mut g = 0;
            while ShowCursor(1) < 0 && g < 8 {
                g += 1;
            }
        } else {
            let mut g = 0;
            while ShowCursor(0) >= 0 && g < 8 {
                g += 1;
            }
        }
    }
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

    let ts = &mut *(&raw mut TOUCH);
    let extra = GetMessageExtraInfo() as usize;
    let pad_post = msg == WM_MOUSEMOVE && (wparam & PAD_POST_FLAG) != 0;
    let wparam = if pad_post { wparam & !PAD_POST_FLAG } else { wparam };
    let from_pad = pad_post || extra == MTGA_PAD_EXTRA || GAMEPAD_INPUT.load(Ordering::Acquire);
    // Сигнатура Windows Touch / Pen -> Mouse: 0xFF515700..0xFF5157FF
    let is_win_touch = (extra & 0xFFFF_FF00) == 0xFF51_5700;
    let touch_mode = TOUCH_ENABLED.load(Ordering::Relaxed);

    if !from_pad {
        let locked = !is_win_touch && MOUSE_LOCK.load(Ordering::Acquire);
        let busy = locked && monotonic_ms() < PAD_BUSY_UNTIL_MS.load(Ordering::Acquire);
        let drop = match msg {
            WM_MOUSEMOVE if locked && !ts.foreign_down => {
                restore_pad_pos(lo_i16(lparam), hi_i16(lparam));
                true
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                if !busy {
                    if locked {
                        // Палец на экране или настоящий клик при отпущенном геймпаде: возвращаем управление мыши
                        MOUSE_LOCK.store(false, Ordering::Release);
                        CallWindowProcW(Some(orig), hwnd, WM_MOUSEMOVE, 0, lparam);
                    }
                    ts.foreign_down = true;
                }
                busy
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                let pass = ts.foreign_down || !locked;
                ts.foreign_down = false;
                !pass
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => busy,
            _ => false,
        };
        if drop {
            MOUSE_BLOCKED.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
    }

    match msg {
        WM_SETCURSOR => {
            if HIDE_CURSOR.load(Ordering::Relaxed) {
                ensure_cursor_shown(false);
                SetCursor(null_mut());
                return 1;
            }
            ensure_cursor_shown(true);
            if PAD_GOLD_CURSOR.load(Ordering::Relaxed) {
                let cur = get_gold_focus_cursor();
                if !cur.is_null() {
                    SetCursor(cur);
                    return 1;
                }
            }
            // Обычная мышь — отдаём игре её родные курсоры (меч атаки, прицел и т.д.)
        }
        WM_LBUTTONDOWN => {
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            ts.smooth_mouse_moves = 0;

            if !from_pad {
                // Клик пальцем или мышью убирает рамку геймпада
                crate::focus_ui::hide_frame();
                PAD_GOLD_CURSOR.store(false, Ordering::Release);
            }

            let as_touch = !from_pad && (touch_mode || is_win_touch);
            if as_touch {
                HIDE_CURSOR.store(true, Ordering::Release);
                ensure_cursor_shown(false);
                SetCursor(null_mut());
                ts.down = true;
                ts.down_x = x;
                ts.down_y = y;
                ts.long_press_active = false;
                SetTimer(hwnd, TIMER_LONG_PRESS, LONG_PRESS_MS, None);
            } else {
                ts.down = false;
                ts.long_press_active = false;
            }

            // Тройной тап в левый верхний угол (< 96×96) переключает РУ ↔ EN
            if !from_pad && (touch_mode || is_win_touch) && (0..96).contains(&x) && (0..96).contains(&y) {
                let fresh = ts
                    .last_corner_tap
                    .map(|t| t.elapsed() < Duration::from_millis(800))
                    .unwrap_or(false);
                ts.corner_taps = if fresh { ts.corner_taps + 1 } else { 1 };
                ts.last_corner_tap = Some(Instant::now());
                if ts.corner_taps >= 3 {
                    ts.corner_taps = 0;
                    if let Some(cb) = ts.on_toggle_orig {
                        cb();
                    }
                }
            }
        }
        WM_MOUSEMOVE => {
            if !from_pad && !is_win_touch && !ts.down && monotonic_ms() < STICK_SWALLOW_UNTIL_MS.load(Ordering::Acquire) {
                if HIDE_CURSOR.load(Ordering::Relaxed) {
                    ensure_cursor_shown(false);
                    SetCursor(null_mut());
                }
                return 0;
            }
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            if ts.down && !ts.long_press_active {
                if (x - ts.down_x).abs() > MOVE_SLOP_PX || (y - ts.down_y).abs() > MOVE_SLOP_PX {
                    KillTimer(hwnd, TIMER_LONG_PRESS);
                }
            } else if !from_pad
                && !is_win_touch
                && (wparam & 0x0001) == 0
                && (x != 0 || y != 0)
                && monotonic_ms() >= PAD_ACTIVE_UNTIL_MS.load(Ordering::Acquire)
            {
                // Если геймпад отложен (> 4 с) и игрок повёл обычную настольную мышь / трекпад —
                // возвращаем видимый системный курсор, чтобы настольная мышь не оставалась скрытой.
                let dx = (x - ts.last_move_xy.0).abs();
                let dy = (y - ts.last_move_xy.1).abs();
                ts.last_move_xy = (x, y);
                if (1..=140).contains(&(dx + dy)) {
                    ts.smooth_mouse_moves = ts.smooth_mouse_moves.saturating_add(1);
                    if ts.smooth_mouse_moves >= 5 && (HIDE_CURSOR.load(Ordering::Relaxed) || PAD_GOLD_CURSOR.load(Ordering::Relaxed)) {
                        PAD_GOLD_CURSOR.store(false, Ordering::Release);
                        if !touch_mode {
                            HIDE_CURSOR.store(false, Ordering::Release);
                            ensure_cursor_shown(true);
                        }
                        crate::focus_ui::hide_frame();
                    }
                } else if dx + dy > 140 {
                    ts.smooth_mouse_moves = 0;
                }
            }
        }
        WM_TIMER if wparam == TIMER_LONG_PRESS => {
            KillTimer(hwnd, TIMER_LONG_PRESS);
            if ts.down && !ts.long_press_active {
                ts.long_press_active = true;
                let lp = make_lparam(ts.down_x, ts.down_y);
                CallWindowProcW(Some(orig), hwnd, WM_LBUTTONUP, 0, make_lparam(0, 0));
                CallWindowProcW(Some(orig), hwnd, WM_MOUSEMOVE, 0, lp);
                CallWindowProcW(Some(orig), hwnd, WM_RBUTTONDOWN, 0x0002, lp);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            KillTimer(hwnd, TIMER_LONG_PRESS);
            let was_touch = ts.down;
            let was_long = ts.long_press_active;
            ts.down = false;
            ts.long_press_active = false;
            if was_long {
                let lp = make_lparam(ts.down_x, ts.down_y);
                CallWindowProcW(Some(orig), hwnd, WM_RBUTTONUP, 0, lp);
                PostMessageW(hwnd, WM_MOUSEMOVE, PAD_POST_FLAG, make_lparam(0, 0));
                return 0;
            }
            let res = CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam);
            // После касания пальцем уводим курсор в (0, 0), чтобы не висела подсветка карты;
            // после клика геймпадом или обычной мышью — оставляем на месте.
            if was_touch && !from_pad && HIDE_CURSOR.load(Ordering::Relaxed) {
                PostMessageW(hwnd, WM_MOUSEMOVE, PAD_POST_FLAG, make_lparam(0, 0));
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

/// Подключает `WndProc` к окну MTGA после его появления.
pub unsafe fn install_touch_mode(
    touch_enabled: bool,
    on_toggle_orig: fn(),
    on_attached: fn(&str),
) -> String {
    TOUCH_ENABLED.store(touch_enabled, Ordering::Release);
    HIDE_CURSOR.store(touch_enabled, Ordering::Release);
    (*(&raw mut TOUCH)).on_toggle_orig = Some(on_toggle_orig);
    std::thread::spawn(move || {
        for _ in 0..80 {
            let mut hwnd: HWND = null_mut();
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
                        if touch_enabled {
                            ensure_cursor_shown(false);
                        }
                        PostMessageW(hwnd, WM_SETCURSOR, 0, null::<c_void>() as LPARAM);
                        on_attached(if touch_enabled {
                            "окно MTGA подключено (тач-режим iPad + поддержка курсора/фокуса геймпада)"
                        } else {
                            "окно MTGA подключено (управление курсором и фокусом геймпада, мышь сохранена)"
                        });
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    "WndProc (ожидание окна MTGA)".into()
}
