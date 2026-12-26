//! Окно «рассмотреть карту» (`X`): лупа для маленьких экранов и закрытие кнопкой `B`.
//!
//! Увеличивается не картинка, а сам держатель карты в сцене Unity, поэтому текст остаётся чётким.
//! Точка опоры — левый верхний угол карты: она растёт вправо и вниз и не выходит за экран.
//! Пока окно закрыто, добавка к кадру — чтение одного поля.

#![cfg(all(windows, target_arch = "x86_64"))]

use crate::focus_ui::{find_method, invoke_args};
use crate::mono::{MonoApi, MonoMethod, MonoObject};
use core::ffi::{c_void, CStr};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};
use crate::detour::Detour;

/// Карта занимает ~60 % высоты экрана начиная с ~7 %; при 1,5 нижний край остаётся на ~97 %.
const ZOOM: f32 = 1.5;
/// Экран с шириной меньше этой (мм) считаем маленьким. 7" — 155 мм, 13" ноутбук — 290 мм.
const SMALL_SCREEN_MM: i32 = 230;

static ZOOM_ON: AtomicBool = AtomicBool::new(false);
static OPEN: AtomicBool = AtomicBool::new(false);
static DISMISS: AtomicBool = AtomicBool::new(false);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

impl V3 {
    fn zip(self, o: V3, f: impl Fn(f32, f32) -> f32) -> V3 {
        V3 { x: f(self.x, o.x), y: f(self.y, o.y), z: f(self.z, o.z) }
    }
    fn mul(self, k: f32) -> V3 {
        V3 { x: self.x * k, y: self.y * k, z: self.z * k }
    }
    fn near(self, o: V3) -> bool {
        (self.x - o.x).abs() + (self.y - o.y).abs() + (self.z - o.z).abs() < 0.01
    }
}

struct Api {
    mono: &'static MonoApi,
    log: fn(&str),
    orig: usize,
    off_model: usize,
    off_anchor: usize,
    m_dismiss: *mut MonoMethod,
    m_layout: *mut MonoMethod,
    m_card: *mut MonoMethod,
    m_collider: *mut MonoMethod,
    m_size: *mut MonoMethod,
    m_transform: *mut MonoMethod,
    m_pos: *mut MonoMethod,
    m_set_pos: *mut MonoMethod,
    m_scale: *mut MonoMethod,
    m_set_scale: *mut MonoMethod,
    m_lossy: *mut MonoMethod,
    m_up: *mut MonoMethod,
    m_local_pos: *mut MonoMethod,
    m_to_world: *mut MonoMethod,
    /// Исходные положение и масштаб, пока держатель увеличен
    saved: Option<(V3, V3)>,
    tried: bool,
    can_zoom: bool,
    logged: u8,
}

static mut API: Option<Api> = None;
static mut DETOUR: Option<Detour> = None;

pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

pub fn request_dismiss() {
    DISMISS.store(true, Ordering::Release);
}

/// Режим из меню: `on`, `off` или авто (по экрану, на который сейчас идёт картинка).
pub fn refresh_mode(setting: Option<&str>) -> bool {
    let on = match setting.map(str::trim) {
        Some("on") => true,
        Some("off") => false,
        _ => small_screen(),
    };
    ZOOM_ON.store(on, Ordering::Release);
    on
}

fn small_screen() -> bool {
    if crate::overlay_win::is_wine() {
        // SteamOS: ядро знает, какой экран включён. Любой внешний (телевизор, очки) важнее встроенного.
        let Ok(dir) = std::fs::read_dir("Z:\\sys\\class\\drm") else { return false };
        let mut internal = false;
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.contains('-') || name.contains("Writeback") {
                continue;
            }
            let on = std::fs::read_to_string(e.path().join("enabled")).map(|s| s.trim() == "enabled").unwrap_or(false);
            if on {
                if ["eDP", "LVDS", "DSI"].iter().any(|k| name.contains(k)) {
                    internal = true;
                } else {
                    return false;
                }
            }
        }
        internal
    } else {
        use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, HORZSIZE};
        unsafe {
            let dc = GetDC(null_mut());
            let mm = GetDeviceCaps(dc, HORZSIZE as i32);
            ReleaseDC(null_mut(), dc);
            mm > 0 && mm < SMALL_SCREEN_MM
        }
    }
}

unsafe fn c(b: &'static [u8]) -> &'static CStr {
    CStr::from_bytes_with_nul_unchecked(b)
}

/// Вызывается в главном потоке после загрузки игры.
pub unsafe fn install(mono: &'static MonoApi, log: fn(&str)) {
    let cls = mono.find_class(c(b"\0"), c(b"ExamineViewCardHolder\0"));
    let tr = mono.find_class(c(b"UnityEngine\0"), c(b"Transform\0"));
    let comp = mono.find_class(c(b"UnityEngine\0"), c(b"Component\0"));
    let cdc = mono.find_class(c(b"\0"), c(b"BASE_CDC\0"));
    // `LayoutNow` унаследован, а поиск метода в Mono родителей не просматривает
    let base = mono.find_class(c(b"\0"), c(b"CardHolderBase\0"));
    let bx = mono.find_class(c(b"UnityEngine\0"), c(b"BoxCollider\0"));
    if [cls, tr, comp, cdc, bx, base].iter().any(|p| p.is_null()) {
        return log("лупа: классы игры не найдены — выключена");
    }
    let m = |k, n: &'static [u8], a| find_method(mono, k, n, a);
    let mut api = Api {
        mono,
        log,
        orig: 0,
        off_model: mono.field_offset(cls, c(b"_sourceModel\0")).unwrap_or(0),
        off_anchor: mono.field_offset(cls, c(b"_leftMostAnchorPoint\0")).unwrap_or(0),
        m_dismiss: m(cls, b"Dismiss\0", 0),
        m_layout: m(base, b"LayoutNow\0", 0),
        m_card: m(cls, b"get_ClonedCardView\0", 0),
        m_collider: m(cdc, b"get_Collider\0", 0),
        m_size: m(bx, b"get_size\0", 0),
        m_transform: m(comp, b"get_transform\0", 0),
        m_pos: m(tr, b"get_position\0", 0),
        m_set_pos: m(tr, b"set_position\0", 1),
        m_scale: m(tr, b"get_localScale\0", 0),
        m_set_scale: m(tr, b"set_localScale\0", 1),
        m_lossy: m(tr, b"get_lossyScale\0", 0),
        m_up: m(tr, b"get_up\0", 0),
        m_local_pos: m(tr, b"get_localPosition\0", 0),
        m_to_world: m(tr, b"TransformPoint\0", 1),
        saved: None,
        tried: false,
        can_zoom: true,
        logged: 0,
    };
    let update = m(cls, b"Update\0", 0);
    let close = [("Update", update), ("Dismiss", api.m_dismiss)];
    let zoom = [
        ("LayoutNow", api.m_layout), ("ClonedCardView", api.m_card), ("Collider", api.m_collider), ("size", api.m_size),
        ("transform", api.m_transform), ("position", api.m_pos), ("set_position", api.m_set_pos),
        ("localScale", api.m_scale), ("set_localScale", api.m_set_scale), ("lossyScale", api.m_lossy), ("up", api.m_up),
        ("localPosition", api.m_local_pos), ("TransformPoint", api.m_to_world),
    ];
    let missing = |l: &[(&'static str, *mut MonoMethod)]| -> Vec<&'static str> {
        l.iter().filter(|(_, p)| p.is_null()).map(|(n, _)| *n).collect()
    };
    let mut lost = missing(&close);
    if api.off_model == 0 {
        lost.push("_sourceModel");
    }
    if !lost.is_empty() {
        return log(&format!("лупа: окно карты в игре изменилось ({}) — выключена", lost.join(", ")));
    }
    // Без лупы кнопка B всё равно должна закрывать карту
    let mut lost = missing(&zoom);
    if api.off_anchor == 0 {
        lost.push("_leftMostAnchorPoint");
    }
    if !lost.is_empty() {
        api.can_zoom = false;
        log(&format!("лупа: увеличение недоступно ({}), закрытие по B работает", lost.join(", ")));
    }
    let ptr = (mono.compile_method)(update);
    if ptr.is_null() {
        return log("лупа: метод не скомпилирован — выключена");
    }
    match Detour::new(ptr as *const (), hook_update as *const ()) {
        Ok(d) => {
            api.orig = d.trampoline() as usize;
            *(&raw mut API) = Some(api);
            if d.enable().is_ok() {
                *(&raw mut DETOUR) = Some(d);
                log(&format!("лупа: подключена, сейчас {}", if ZOOM_ON.load(Ordering::Acquire) { "вкл" } else { "выкл" }));
            }
        }
        Err(e) => log(&format!("лупа: выключена ({e})")),
    }
}

unsafe extern "C" fn hook_update(this: *mut MonoObject) {
    let Some(api) = (*(&raw mut API)).as_mut() else { return };
    let orig: unsafe extern "C" fn(*mut MonoObject) = core::mem::transmute(api.orig);
    orig(this);
    if this.is_null() {
        return;
    }
    if DISMISS.swap(false, Ordering::AcqRel) && api.is_shown(this) {
        api.mono.invoke_no_args(api.m_dismiss, this);
    }
    let open = api.is_shown(this);
    if open != OPEN.swap(open, Ordering::AcqRel) {
        api.tried = false;
        crate::focus_ui::refresh_hint();
    }
    let want = open && api.can_zoom && ZOOM_ON.load(Ordering::Acquire);
    if want && api.saved.is_none() && !api.tried {
        api.tried = true;
        let ok = api.zoom_in(this);
        if api.logged < 5 {
            api.logged += 1;
            (api.log)(&format!("лупа: карта увеличена: {ok:?}"));
        }
    } else if !want && api.saved.is_some() {
        api.zoom_out(this);
        api.tried = false;
    }
}

impl Api {
    unsafe fn is_shown(&self, this: *mut MonoObject) -> bool {
        !(*((this as *const u8).add(self.off_model) as *const *mut MonoObject)).is_null()
    }

    unsafe fn v3(&self, m: *mut MonoMethod, obj: *mut MonoObject) -> Option<V3> {
        self.unbox(self.mono.invoke_no_args(m, obj))
    }

    unsafe fn unbox(&self, b: *mut MonoObject) -> Option<V3> {
        if b.is_null() {
            return None;
        }
        let v = *(self.mono.object_unbox?(b) as *const V3);
        (v.x.is_finite() && v.y.is_finite() && v.z.is_finite()).then_some(v)
    }

    unsafe fn set(&self, m: *mut MonoMethod, obj: *mut MonoObject, mut v: V3) {
        invoke_args(self.mono, m, obj, &mut [&mut v as *mut V3 as *mut c_void]);
    }

    /// Возвращает половину высоты карты в единицах сцены или `None`, если что-то не прочиталось.
    unsafe fn zoom_in(&mut self, this: *mut MonoObject) -> Option<f32> {
        let mono = self.mono;
        let card = mono.invoke_no_args(self.m_card, this);
        if card.is_null() {
            return None;
        }
        let col = mono.invoke_no_args(self.m_collider, card);
        if col.is_null() {
            return None;
        }
        let size = self.v3(self.m_size, col)?;
        let t = mono.invoke_no_args(self.m_transform, this);
        let anchor = *((this as *const u8).add(self.off_anchor) as *const *mut MonoObject);
        if t.is_null() || anchor.is_null() {
            return None;
        }
        let half = size.y * 0.5 * self.v3(self.m_lossy, t)?.y;
        if !(half > 0.05 && half < 1000.0) {
            return None;
        }
        let (pos, scale) = (self.v3(self.m_pos, t)?, self.v3(self.m_scale, t)?);
        // Как в игре: локальная точка опоры отсчитывается от самого окна, даже если объект вложен глубже
        let mut local = self.v3(self.m_local_pos, anchor)?;
        let left = self.unbox(invoke_args(mono, self.m_to_world, t, &mut [&mut local as *mut V3 as *mut c_void]))?;
        let pivot = left.zip(self.v3(self.m_up, t)?, |a, u| a + u * half);
        self.set(self.m_set_scale, t, scale.mul(ZOOM));
        self.set(self.m_set_pos, t, pivot.zip(pos, |v, p| v + (p - v) * ZOOM));
        self.saved = Some((pos, scale));
        if self.logged < 5 {
            let ct = mono.invoke_no_args(self.m_transform, card);
            let show = |p: Option<V3>| p.map(|p| format!("({:.1}, {:.1}, {:.1})", p.x, p.y, p.z)).unwrap_or_default();
            (self.log)(&format!(
                "лупа: держатель {} масштаб {}, опора {}, объект опоры {}, карта {}",
                show(Some(pos)), show(Some(scale)), show(Some(pivot)), show(self.v3(self.m_pos, anchor)),
                show(if ct.is_null() { None } else { self.v3(self.m_pos, ct) })
            ));
        }
        // Цели анимации и пояснения рядом с картой игра считает от держателя — пересчитать под новый размер
        mono.invoke_no_args(self.m_layout, this);
        Some(half)
    }

    unsafe fn zoom_out(&mut self, this: *mut MonoObject) {
        let Some((pos, scale)) = self.saved.take() else { return };
        let t = self.mono.invoke_no_args(self.m_transform, this);
        if t.is_null() {
            return;
        }
        // После смены матча держатель новый и не увеличен — его не трогаем
        if self.v3(self.m_scale, t).map(|s| s.near(scale.mul(ZOOM))).unwrap_or(false) {
            self.set(self.m_set_scale, t, scale);
            self.set(self.m_set_pos, t, pos);
            self.mono.invoke_no_args(self.m_layout, this);
        }
    }
}
