//! Сверхлёгкий нативный Win32-оверлей золотой рамки фокуса геймпада для Windows 10/11 (ROG Ally / ПК).
//!
//! Оптимизирован под 120 Гц экран ROG Ally и экономию батареи:
//! - Вместо полноэкранного буфера 1920×1080 (8.3 МБ) окно и DIB создаются ровно по размеру текущей цели
//!   (квантование до 32 px, ~60–180 КБ — в 45× меньше трафика в композитор Windows DWM!).
//! - Перелёт между кнопками/картами (`90 мс`) идёт на 120 Гц (`8 мс`), мягкая пульсация длится `1.5 с` на 30 Гц,
//!   далее до `5.0 с` — **0 перерисовок (0% CPU и GPU)**, затем плавное угасание за `0.3 с` и `SW_HIDE`.
//! - Работает полностью вне Unity/DirectX (0% риска вылета `UnityPlayer.dll`).
//! - Под Wine/Proton (SteamOS/Bazzite) не запускается — там работает `mtga_focus_overlay.py` в Gamescope.

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetForegroundWindow,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PeekMessageW, RegisterClassExW,
    ShowWindow, TranslateMessage, UpdateLayeredWindow, MSG, PM_REMOVE, SW_HIDE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const THICK: i32 = 4;
const GLOW: i32 = 6;
const PAD: i32 = 4;
const MARGIN: i32 = PAD + GLOW + THICK + 2;
const CORNER: f32 = 0.22;
const PULSE_SEC: f32 = 1.5;
const HIDE_SEC: f32 = 5.0;
const FADE_SEC: f32 = 0.30;
const FLY_SEC: f32 = 0.085;

pub fn is_wine() -> bool {
    static WINE: OnceLock<bool> = OnceLock::new();
    *WINE.get_or_init(|| unsafe {
        let ntdll = GetModuleHandleA(b"ntdll.dll\0".as_ptr());
        !ntdll.is_null() && GetProcAddress(ntdll, b"wine_get_version\0".as_ptr()).is_some()
    })
}

pub unsafe fn is_mtga_foreground(mtga_hwnd: HWND) -> bool {
    if mtga_hwnd.is_null() || IsWindowVisible(mtga_hwnd) == 0 || IsIconic(mtga_hwnd) != 0 {
        return false;
    }
    let fg = GetForegroundWindow();
    if fg.is_null() {
        return false;
    }
    if fg == mtga_hwnd {
        return true;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(fg, &mut pid);
    pid == GetCurrentProcessId()
}

#[inline]
fn argb_premul(a: f32, r: f32, g: f32, b: f32) -> u32 {
    let a = a.clamp(0.0, 1.0);
    let ai = (a * 255.0) as u32;
    let ri = ((r * a).clamp(0.0, 255.0)) as u32;
    let gi = ((g * a).clamp(0.0, 255.0)) as u32;
    let bi = ((b * a).clamp(0.0, 255.0)) as u32;
    (ai << 24) | (ri << 16) | (gi << 8) | bi
}

struct DibSurface {
    hdc: HDC,
    hbmp: HBITMAP,
    old: *mut c_void,
    bits: *mut u32,
    cap_w: i32,
    cap_h: i32,
}

impl DibSurface {
    unsafe fn new() -> Self {
        Self {
            hdc: CreateCompatibleDC(null_mut()),
            hbmp: null_mut(),
            old: null_mut(),
            bits: null_mut(),
            cap_w: 0,
            cap_h: 0,
        }
    }

    unsafe fn ensure(&mut self, need_w: i32, need_h: i32) -> bool {
        if need_w <= 0 || need_h <= 0 {
            return false;
        }
        if need_w <= self.cap_w && need_h <= self.cap_h && !self.bits.is_null() {
            return true;
        }
        // Квантуем с запасом 64 px, чтобы при переходах между соседними картами и кнопками не пересоздавать DIB
        let w = ((need_w.max(self.cap_w) + 63) & !63).max(128);
        let h = ((need_h.max(self.cap_h) + 63) & !63).max(128);
        if !self.hbmp.is_null() {
            SelectObject(self.hdc, self.old);
            DeleteObject(self.hbmp);
            self.hbmp = null_mut();
            self.bits = null_mut();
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
        let mut bits: *mut c_void = null_mut();
        let hbmp = CreateDIBSection(self.hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbmp.is_null() || bits.is_null() {
            return false;
        }
        self.old = SelectObject(self.hdc, hbmp);
        self.hbmp = hbmp;
        self.bits = bits as *mut u32;
        self.cap_w = w;
        self.cap_h = h;
        true
    }

    unsafe fn clear_box(&mut self, w: i32, h: i32) {
        if self.bits.is_null() {
            return;
        }
        let w = w.min(self.cap_w).max(0) as usize;
        let h = h.min(self.cap_h).max(0) as usize;
        let stride = self.cap_w as usize;
        for py in 0..h {
            core::ptr::write_bytes(self.bits.add(py * stride), 0, w);
        }
    }

    unsafe fn fill_rect(&mut self, x: i32, y: i32, rw: i32, rh: i32, lim_w: i32, lim_h: i32, col: u32) {
        if self.bits.is_null() || rw <= 0 || rh <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + rw).min(lim_w).min(self.cap_w);
        let y1 = (y + rh).min(lim_h).min(self.cap_h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let stride = self.cap_w as usize;
        for py in y0..y1 {
            let row = self.bits.add(py as usize * stride);
            for px in x0..x1 {
                *row.add(px as usize) = col;
            }
        }
    }

    unsafe fn draw_corners(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, t: i32, col: u32, len: i32, bw: i32, bh: i32) {
        self.fill_rect(x0 - t, y0 - t, len + t, t, bw, bh, col);
        self.fill_rect(x0 - t, y0, t, len, bw, bh, col);

        self.fill_rect(x1 - len, y0 - t, len + t, t, bw, bh, col);
        self.fill_rect(x1, y0, t, len, bw, bh, col);

        self.fill_rect(x0 - t, y1, len + t, t, bw, bh, col);
        self.fill_rect(x0 - t, y1 - len, t, len, bw, bh, col);

        self.fill_rect(x1 - len, y1, len + t, t, bw, bh, col);
        self.fill_rect(x1, y1 - len, t, len, bw, bh, col);
    }

    /// Рисует уголки в локальном прямоугольнике `(bw × bh)` и возвращает `(win_off_x, win_off_y, bw, bh)`.
    unsafe fn render_tight(&mut self, rect: (f32, f32, f32, f32), pulse: Option<f32>, alpha: f32) -> Option<(i32, i32, i32, i32)> {
        let gx0 = rect.0.round() as i32;
        let gy0 = rect.1.round() as i32;
        let gx1 = rect.2.round() as i32;
        let gy1 = rect.3.round() as i32;
        let ox = gx0 - MARGIN;
        let oy = gy0 - MARGIN;
        let bw = (gx1 - gx0) + MARGIN * 2;
        let bh = (gy1 - gy0) + MARGIN * 2;
        if bw < 16 || bh < 16 || bw > 4096 || bh > 4096 {
            return None;
        }
        if !self.ensure(bw, bh) {
            return None;
        }
        self.clear_box(bw, bh);

        let x0 = MARGIN - PAD;
        let y0 = MARGIN - PAD;
        let x1 = bw - MARGIN + PAD;
        let y1 = bh - MARGIN + PAD;
        let p = pulse.unwrap_or(0.5);
        let min_side = ((x1 - x0).min(y1 - y0)).max(1) as f32;
        let len = (min_side * CORNER).max(14.0) as i32;

        let mut i = GLOW;
        while i > 0 {
            let a = alpha * (0.12 + 0.35 * p) * (1.0 - i as f32 / (GLOW + 1) as f32);
            self.draw_corners(
                x0 - i,
                y0 - i,
                x1 + i,
                y1 + i,
                2,
                argb_premul(a, 255.0, 200.0, 60.0),
                len + i,
                bw,
                bh,
            );
            i -= 2;
        }
        let k = 0.75 + 0.25 * p;
        self.draw_corners(
            x0,
            y0,
            x1,
            y1,
            THICK,
            argb_premul(0.97 * alpha, 255.0 * k, 214.0 * k, 74.0 * k),
            len,
            bw,
            bh,
        );
        Some((ox, oy, bw, bh))
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.hbmp.is_null() {
                SelectObject(self.hdc, self.old);
                DeleteObject(self.hbmp);
            }
            if !self.hdc.is_null() {
                DeleteDC(self.hdc);
            }
        }
    }
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn present_tight(overlay_hwnd: HWND, surf: &DibSurface, screen_x: i32, screen_y: i32, bw: i32, bh: i32) {
    let screen_dc = GetDC(null_mut());
    let mut pt_dst = POINT { x: screen_x, y: screen_y };
    let mut sz = SIZE { cx: bw, cy: bh };
    let mut pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(
        overlay_hwnd,
        screen_dc,
        &mut pt_dst,
        &mut sz,
        surf.hdc,
        &mut pt_src,
        0 as COLORREF,
        &blend,
        ULW_ALPHA,
    );
    if !screen_dc.is_null() {
        ReleaseDC(null_mut(), screen_dc);
    }
}

pub fn spawn_overlay(on_log: fn(&str)) {
    if is_wine() {
        return; // на SteamOS/Proton рамку рисует mtga_focus_overlay.py (GAMESCOPE_EXTERNAL_OVERLAY)
    }
    let _ = std::thread::Builder::new()
        .name("mtga-ru-win-overlay".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(null());
            let cls_name: Vec<u16> = "MTGARUFocusOverlay\0".encode_utf16().collect();
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(overlay_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls_name.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);

            let ex_style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let overlay = CreateWindowExW(
                ex_style,
                cls_name.as_ptr(),
                cls_name.as_ptr(),
                WS_POPUP,
                0,
                0,
                64,
                64,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if overlay.is_null() {
                on_log("оверлей фокуса (Win32): не удалось создать окно");
                return;
            }
            on_log("оверлей фокуса (Win32 120 Гц): подключён (компактный слой уголков поверх MTGA)");

            let mut surf = DibSurface::new();
            let mut shown = false;
            let mut last_seq = 0u32;
            let mut cur: Option<(f32, f32, f32, f32)> = None;
            let mut src: Option<(f32, f32, f32, f32)> = None;
            let mut dst: Option<(f32, f32, f32, f32)> = None;
            let t_boot = Instant::now();
            let mut fly_t0 = Instant::now();
            let mut active_until: Option<Instant> = None;
            let mut last_origin = (i32::MIN, i32::MIN);

            loop {
                let mut msg: MSG = core::mem::zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let mtga = crate::touch_win::mtga_hwnd();
                if !is_mtga_foreground(mtga) {
                    if shown {
                        ShowWindow(overlay, SW_HIDE);
                        shown = false;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                    continue;
                }

                let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetClientRect(mtga, &mut rc) == 0 {
                    std::thread::sleep(Duration::from_millis(80));
                    continue;
                }
                let cw = (rc.right - rc.left).max(1) as f32;
                let ch = (rc.bottom - rc.top).max(1) as f32;
                let mut pt = POINT { x: 0, y: 0 };
                ClientToScreen(mtga, &mut pt);

                let (seq, vis, fx, fy, fw, fh) = crate::focus_ui::focus_snapshot();
                let now = Instant::now();

                if seq != last_seq {
                    last_seq = seq;
                    if vis && fw > 0.001 && fh > 0.001 {
                        let nd = (fx * cw, fy * ch, (fx + fw) * cw, (fy + fh) * ch);
                        src = cur.or(Some(nd));
                        dst = Some(nd);
                        fly_t0 = now;
                        active_until = Some(now + Duration::from_secs_f32(PULSE_SEC));
                        if !shown {
                            ShowWindow(overlay, SW_SHOWNOACTIVATE);
                            shown = true;
                        }
                    } else {
                        cur = None;
                        src = None;
                        dst = None;
                        active_until = None;
                        if shown {
                            ShowWindow(overlay, SW_HIDE);
                            shown = false;
                        }
                    }
                }

                let Some(target) = dst else {
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                };

                let idle = now.duration_since(fly_t0).as_secs_f32();
                if idle >= HIDE_SEC {
                    let fade = (idle - HIDE_SEC) / FADE_SEC;
                    if fade < 1.0 {
                        let r = cur.unwrap_or(target);
                        if let Some((ox, oy, bw, bh)) = surf.render_tight(r, None, 1.0 - fade) {
                            present_tight(overlay, &surf, pt.x + ox, pt.y + oy, bw, bh);
                        }
                        last_origin = (pt.x, pt.y);
                        std::thread::sleep(Duration::from_millis(16));
                    } else {
                        cur = None;
                        src = None;
                        dst = None;
                        active_until = None;
                        if shown {
                            ShowWindow(overlay, SW_HIDE);
                            shown = false;
                        }
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    continue;
                }

                let animating = active_until.map(|u| now < u).unwrap_or(false);
                if animating {
                    let s = src.unwrap_or(target);
                    let flying = idle < FLY_SEC;
                    let interp = if flying {
                        let k = (idle / FLY_SEC).clamp(0.0, 1.0);
                        let ease = 1.0 - (1.0 - k) * (1.0 - k) * (1.0 - k);
                        (
                            s.0 + (target.0 - s.0) * ease,
                            s.1 + (target.1 - s.1) * ease,
                            s.2 + (target.2 - s.2) * ease,
                            s.3 + (target.3 - s.3) * ease,
                        )
                    } else {
                        target
                    };
                    cur = Some(interp);
                    let t_sec = now.duration_since(t_boot).as_secs_f32();
                    let pulse = 0.5 + 0.5 * (t_sec * core::f32::consts::TAU * 1.2).sin();
                    if let Some((ox, oy, bw, bh)) = surf.render_tight(interp, Some(pulse), 1.0) {
                        present_tight(overlay, &surf, pt.x + ox, pt.y + oy, bw, bh);
                    }
                    last_origin = (pt.x, pt.y);
                    // Во время перелёта — 120 Гц (8 мс), во время тихой пульсации — 30 Гц (33 мс)
                    std::thread::sleep(Duration::from_millis(if flying { 8 } else { 33 }));
                } else if cur != Some(target) || last_origin != (pt.x, pt.y) || active_until.is_some() {
                    cur = Some(target);
                    active_until = None;
                    if let Some((ox, oy, bw, bh)) = surf.render_tight(target, None, 1.0) {
                        present_tight(overlay, &surf, pt.x + ox, pt.y + oy, bw, bh);
                    }
                    last_origin = (pt.x, pt.y);
                    // Полный покой (0 перерисовок до следующего нажатия или автоскрытия)
                    std::thread::sleep(Duration::from_millis(60));
                } else {
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
        });
}
