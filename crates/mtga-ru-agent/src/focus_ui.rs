//! Native Unity UI Focus Navigator + Lightweight Golden Focus Frame (4-bar Overlay Canvas).
//!
//! Runs 100% on Unity's main thread via a zero-overhead hook on `EventSystem.Update`:
//! - Idle cost: 1 atomic load per frame (~1 ns).
//! - On D-Pad press: scans `UnityEngine.UI.Selectable.allSelectablesArray` (only active,
//!   interactable buttons on screen), picks the best neighbor in the pressed direction,
//!   snaps the cursor to its exact center, and wraps a crisp 4px MTG-gold frame around it!
//! - Falls back cleanly to a box around the cursor on 3D board/hand where no UI Selectable exists.
//! - Automatically hides when Touch Mode detects a finger tap.

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::{c_char, c_void, CStr};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use crate::detour::Detour;
use crate::mono::{MonoApi, MonoClass, MonoMethod, MonoObject};

pub const DIR_UP: u8 = 1;
pub const DIR_DOWN: u8 = 2;
pub const DIR_LEFT: u8 = 3;
pub const DIR_RIGHT: u8 = 4;

static NAV_DIR: AtomicU8 = AtomicU8::new(0);
static BACK_REQ: AtomicBool = AtomicBool::new(false);
static CUR_NX_BITS: AtomicU32 = AtomicU32::new(0);
static CUR_NY_BITS: AtomicU32 = AtomicU32::new(0);

static RES_SEQ: AtomicU32 = AtomicU32::new(0);
static RES_FOUND: AtomicBool = AtomicBool::new(false);
static RES_NX_BITS: AtomicU32 = AtomicU32::new(0);
static RES_NY_BITS: AtomicU32 = AtomicU32::new(0);
static RES_W_BITS: AtomicU32 = AtomicU32::new(0);
static RES_H_BITS: AtomicU32 = AtomicU32::new(0);

static FALLBACK_DIRTY: AtomicBool = AtomicBool::new(false);
static FALLBACK_NX_BITS: AtomicU32 = AtomicU32::new(0);
static FALLBACK_NY_BITS: AtomicU32 = AtomicU32::new(0);
static FALLBACK_W_BITS: AtomicU32 = AtomicU32::new(0);
static FALLBACK_H_BITS: AtomicU32 = AtomicU32::new(0);

static HIDE_REQ: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);

static mut ORIG_ES_UPDATE: usize = 0;
static mut DETOUR_ES_UPDATE: Option<Detour> = None;
static mut LOG_FN: Option<fn(&str)> = None;
static mut STATE: Option<UiState> = None;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vec2 {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Color {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

struct UiState {
    mono: &'static MonoApi,
    // Methods for scanning Selectables
    m_all_selectables: *mut MonoMethod,
    m_obj_get_name: *mut MonoMethod,
    m_is_interactable: *mut MonoMethod,
    m_is_active_enabled: *mut MonoMethod,
    m_get_transform: *mut MonoMethod,
    m_get_world_corners: *mut MonoMethod,
    m_get_target_graphic: *mut MonoMethod,
    m_get_canvas: *mut MonoMethod,
    m_canvas_render_mode: *mut MonoMethod,
    m_canvas_world_cam: *mut MonoMethod,
    m_camera_main: *mut MonoMethod,
    m_world_to_screen: *mut MonoMethod,
    m_screen_w: *mut MonoMethod,
    m_screen_h: *mut MonoMethod,
    // Classes & methods for the 4-bar Overlay Focus Frame
    cls_rt: *mut MonoClass,
    cls_vec3: *mut MonoClass,
    cls_gameobject: *mut MonoClass,
    cls_canvas: *mut MonoClass,
    cls_image: *mut MonoClass,
    m_go_ctor_str: *mut MonoMethod,
    m_go_set_active: *mut MonoMethod,
    m_go_add_comp: *mut MonoMethod,
    m_dont_destroy: *mut MonoMethod,
    m_set_parent: *mut MonoMethod,
    m_canvas_set_mode: *mut MonoMethod,
    m_canvas_set_order: *mut MonoMethod,
    m_img_set_color: *mut MonoMethod,
    m_img_set_raycast: *mut MonoMethod,
    m_rt_set_anchor_min: *mut MonoMethod,
    m_rt_set_anchor_max: *mut MonoMethod,
    m_rt_set_pivot: *mut MonoMethod,
    m_rt_set_pos: *mut MonoMethod,
    m_rt_set_size: *mut MonoMethod,
    // Pinned GCHandles (64-bit v2)
    cached_ptr_off: usize,
    h_corners: usize,
    h_canvas_go: usize,
    h_bars: [usize; 4], // top, bottom, left, right RectTransforms
    frame_visible: bool,
    frame_init_tried: bool,
    logged_first_nav: bool,
}

/// Request main-thread directional UI button scan. Returns previous sequence number.
pub fn request_nav(dir: u8, cur_nx: f32, cur_ny: f32) -> u32 {
    if !INSTALLED.load(Ordering::Acquire) {
        return 0;
    }
    let seq = RES_SEQ.load(Ordering::Acquire);
    CUR_NX_BITS.store(cur_nx.to_bits(), Ordering::Relaxed);
    CUR_NY_BITS.store(cur_ny.to_bits(), Ordering::Relaxed);
    NAV_DIR.store(dir, Ordering::Release);
    seq
}

/// Request smart "Back / Level Up" button lookup on Unity main thread. Returns previous seq.
pub fn request_smart_back() -> u32 {
    if !INSTALLED.load(Ordering::Acquire) {
        return 0;
    }
    let seq = RES_SEQ.load(Ordering::Acquire);
    BACK_REQ.store(true, Ordering::Release);
    seq
}

/// Poll result of `request_nav` or `request_smart_back`.
/// Returns `Some(Some((nx, ny, w_px, h_px)))` if a real UI button was found.
pub fn poll_nav_result(prev_seq: u32) -> Option<Option<(f32, f32, f32, f32)>> {
    if RES_SEQ.load(Ordering::Acquire) == prev_seq {
        return None;
    }
    if RES_FOUND.load(Ordering::Acquire) {
        let nx = f32::from_bits(RES_NX_BITS.load(Ordering::Relaxed));
        let ny = f32::from_bits(RES_NY_BITS.load(Ordering::Relaxed));
        let w = f32::from_bits(RES_W_BITS.load(Ordering::Relaxed));
        let h = f32::from_bits(RES_H_BITS.load(Ordering::Relaxed));
        Some(Some((nx, ny, w, h)))
    } else {
        Some(None)
    }
}

/// Position the golden focus frame around a fallback area (e.g. card in hand / board / stick).
pub fn set_fallback_box(nx: f32, ny: f32, w_norm: f32, h_norm: f32) {
    if !INSTALLED.load(Ordering::Acquire) {
        return;
    }
    FALLBACK_NX_BITS.store(nx.to_bits(), Ordering::Relaxed);
    FALLBACK_NY_BITS.store(ny.to_bits(), Ordering::Relaxed);
    FALLBACK_W_BITS.store(w_norm.to_bits(), Ordering::Relaxed);
    FALLBACK_H_BITS.store(h_norm.to_bits(), Ordering::Relaxed);
    HIDE_REQ.store(false, Ordering::Relaxed);
    FALLBACK_DIRTY.store(true, Ordering::Release);
}

/// Hide the golden focus frame immediately (called when touching the screen in Touch Mode).
pub fn hide_frame() {
    if INSTALLED.load(Ordering::Acquire) {
        FALLBACK_DIRTY.store(false, Ordering::Relaxed);
        HIDE_REQ.store(true, Ordering::Release);
    }
}

unsafe fn find_method(mono: &MonoApi, cls: *mut MonoClass, name: &[u8], argc: i32) -> *mut MonoMethod {
    if cls.is_null() {
        return core::ptr::null_mut();
    }
    (mono.class_get_method_from_name)(cls, name.as_ptr() as *const c_char, argc)
}

/// Finds a method overload matching exact parameter count and a predicate on parameter MonoTypes.
unsafe fn find_method_checked(
    mono: &MonoApi,
    cls: *mut MonoClass,
    name: &[u8],
    argc: u32,
    want_p0_is_string: Option<bool>,
) -> *mut MonoMethod {
    if cls.is_null() {
        return core::ptr::null_mut();
    }
    let want_name = CStr::from_bytes_with_nul_unchecked(name);
    let mut iter: *mut c_void = core::ptr::null_mut();
    loop {
        let m = (mono.class_get_methods)(cls, &mut iter);
        if m.is_null() {
            break;
        }
        let mname = (mono.method_get_name)(m);
        if mname.is_null() || CStr::from_ptr(mname) != want_name {
            continue;
        }
        let sig = (mono.method_signature)(m);
        if sig.is_null() || (mono.signature_get_param_count)(sig) != argc {
            continue;
        }
        if let Some(expect_str) = want_p0_is_string {
            let mut piter: *mut c_void = core::ptr::null_mut();
            let p0 = (mono.signature_get_params)(sig, &mut piter);
            if p0.is_null() {
                continue;
            }
            let is_str = (mono.type_get_type)(p0) == crate::mono::MONO_TYPE_STRING;
            if is_str != expect_str {
                continue;
            }
        }
        return m;
    }
    core::ptr::null_mut()
}

unsafe fn invoke_args(
    mono: &MonoApi,
    method: *mut MonoMethod,
    obj: *mut MonoObject,
    args: &mut [*mut c_void],
) -> *mut MonoObject {
    if method.is_null() {
        return core::ptr::null_mut();
    }
    let mut exc: *mut MonoObject = core::ptr::null_mut();
    let ptr = if args.is_empty() {
        core::ptr::null_mut()
    } else {
        args.as_mut_ptr()
    };
    let res = (mono.runtime_invoke)(method, obj, ptr, &mut exc);
    if !exc.is_null() {
        core::ptr::null_mut()
    } else {
        res
    }
}

unsafe fn unbox_bool(mono: &MonoApi, obj: *mut MonoObject) -> bool {
    if obj.is_null() {
        return false;
    }
    let Some(unbox) = mono.object_unbox else { return false };
    let p = unbox(obj) as *const u8;
    !p.is_null() && *p != 0
}

unsafe fn unbox_i32(mono: &MonoApi, obj: *mut MonoObject) -> i32 {
    if obj.is_null() {
        return 0;
    }
    let Some(unbox) = mono.object_unbox else { return 0 };
    let p = unbox(obj) as *const i32;
    if p.is_null() { 0 } else { *p }
}

unsafe fn unbox_vec2(mono: &MonoApi, obj: *mut MonoObject) -> Option<Vec2> {
    if obj.is_null() {
        return None;
    }
    let unbox = mono.object_unbox?;
    let p = unbox(obj) as *const Vec2;
    if p.is_null() { None } else { Some(*p) }
}

/// Installs the Unity `EventSystem.Update` hook for real UI focus snapping + golden frame.
pub unsafe fn install(mono: &'static MonoApi, log: fn(&str)) -> bool {
    LOG_FN = Some(log);
    if mono.object_new.is_none()
        || mono.object_unbox.is_none()
        || mono.array_new.is_none()
        || mono.array_length.is_none()
        || mono.array_addr_with_size.is_none()
        || mono.class_get_type.is_none()
        || mono.type_get_object.is_none()
    {
        log("фокус-рамка: пропущена (нет всех Mono array/unbox символов)");
        return false;
    }

    let cls_es = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine.EventSystems\0"),
        CStr::from_bytes_with_nul_unchecked(b"EventSystem\0"),
    );
    let m_es_update = find_method(mono, cls_es, b"Update\0", 0);
    if m_es_update.is_null() {
        log("фокус-рамка: EventSystem.Update не найден");
        return false;
    }

    let cls_sel = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine.UI\0"),
        CStr::from_bytes_with_nul_unchecked(b"Selectable\0"),
    );
    let cls_beh = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Behaviour\0"),
    );
    let cls_comp = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Component\0"),
    );
    let cls_rt = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"RectTransform\0"),
    );
    let cls_tr = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Transform\0"),
    );
    let cls_graphic = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine.UI\0"),
        CStr::from_bytes_with_nul_unchecked(b"Graphic\0"),
    );
    let cls_canvas = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Canvas\0"),
    );
    let cls_cam = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Camera\0"),
    );
    let cls_rtu = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"RectTransformUtility\0"),
    );
    let cls_screen = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Screen\0"),
    );
    let cls_vec3 = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Vector3\0"),
    );
    let cls_go = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"GameObject\0"),
    );
    let cls_obj = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"Object\0"),
    );
    let cls_img = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine.UI\0"),
        CStr::from_bytes_with_nul_unchecked(b"Image\0"),
    );

    let m_all_selectables = find_method(mono, cls_sel, b"get_allSelectablesArray\0", 0);
    let m_get_world_corners = find_method(mono, cls_rt, b"GetWorldCorners\0", 1);
    if m_all_selectables.is_null() || m_get_world_corners.is_null() || cls_go.is_null() || cls_img.is_null() {
        log("фокус-рамка: не найдены Selectable/RectTransform/Image");
        return false;
    }

    // Exact overload matching: AddComponent(System.Type) (NOT obsolete AddComponent(string)!)
    // and GameObject..ctor(string) (NOT GameObject(Type[])!)
    let m_go_add_comp = find_method_checked(mono, cls_go, b"AddComponent\0", 1, Some(false));
    let m_go_ctor_str = find_method_checked(mono, cls_go, b".ctor\0", 1, Some(true));
    if m_go_add_comp.is_null() || m_go_ctor_str.is_null() {
        log("фокус-рамка: не найдены точные перегрузки GameObject..ctor(string) / AddComponent(Type)");
        return false;
    }

    let st = UiState {
        mono,
        m_all_selectables,
        m_obj_get_name: find_method(mono, cls_obj, b"get_name\0", 0),
        m_is_interactable: find_method(mono, cls_sel, b"IsInteractable\0", 0),
        m_is_active_enabled: find_method(mono, cls_beh, b"get_isActiveAndEnabled\0", 0),
        m_get_transform: find_method(mono, cls_comp, b"get_transform\0", 0),
        m_get_world_corners,
        m_get_target_graphic: find_method(mono, cls_sel, b"get_targetGraphic\0", 0),
        m_get_canvas: find_method(mono, cls_graphic, b"get_canvas\0", 0),
        m_canvas_render_mode: find_method(mono, cls_canvas, b"get_renderMode\0", 0),
        m_canvas_world_cam: find_method(mono, cls_canvas, b"get_worldCamera\0", 0),
        m_camera_main: find_method(mono, cls_cam, b"get_main\0", 0),
        m_world_to_screen: find_method(mono, cls_rtu, b"WorldToScreenPoint\0", 2),
        m_screen_w: find_method(mono, cls_screen, b"get_width\0", 0),
        m_screen_h: find_method(mono, cls_screen, b"get_height\0", 0),
        cls_rt,
        cls_vec3,
        cls_gameobject: cls_go,
        cls_canvas,
        cls_image: cls_img,
        m_go_ctor_str,
        m_go_set_active: find_method(mono, cls_go, b"SetActive\0", 1),
        m_go_add_comp,
        m_dont_destroy: find_method(mono, cls_obj, b"DontDestroyOnLoad\0", 1),
        m_set_parent: find_method(mono, cls_tr, b"SetParent\0", 2),
        m_canvas_set_mode: find_method(mono, cls_canvas, b"set_renderMode\0", 1),
        m_canvas_set_order: find_method(mono, cls_canvas, b"set_sortingOrder\0", 1),
        m_img_set_color: find_method(mono, cls_graphic, b"set_color\0", 1),
        m_img_set_raycast: find_method(mono, cls_graphic, b"set_raycastTarget\0", 1),
        m_rt_set_anchor_min: find_method(mono, cls_rt, b"set_anchorMin\0", 1),
        m_rt_set_anchor_max: find_method(mono, cls_rt, b"set_anchorMax\0", 1),
        m_rt_set_pivot: find_method(mono, cls_rt, b"set_pivot\0", 1),
        m_rt_set_pos: find_method(mono, cls_rt, b"set_anchoredPosition\0", 1),
        m_rt_set_size: find_method(mono, cls_rt, b"set_sizeDelta\0", 1),
        cached_ptr_off: mono.field_offset(cls_obj, CStr::from_bytes_with_nul_unchecked(b"m_CachedPtr\0")).unwrap_or(0x10),
        h_corners: 0,
        h_canvas_go: 0,
        h_bars: [0; 4],
        frame_visible: false,
        frame_init_tried: false,
        logged_first_nav: false,
    };

    let fn_ptr = (mono.compile_method)(m_es_update);
    if fn_ptr.is_null() {
        log("фокус-рамка: compile EventSystem.Update вернул null");
        return false;
    }

    STATE = Some(st);
    match Detour::new(fn_ptr as *const (), hook_es_update as *const ()) {
        Ok(d) => {
            ORIG_ES_UPDATE = d.trampoline() as usize;
            if let Err(e) = d.enable() {
                STATE = None;
                log(&format!("фокус-рамка: detour enable ошибка ({})", e));
                return false;
            }
            DETOUR_ES_UPDATE = Some(d);
            INSTALLED.store(true, Ordering::Release);
            log("фокус-рамка Unity (Selectable + золотая рамка): подключена");
            true
        }
        Err(e) => {
            STATE = None;
            log(&format!("фокус-рамка: detour ошибка ({})", e));
            false
        }
    }
}

unsafe extern "C" fn hook_es_update(this: *mut MonoObject) {
    let orig: unsafe extern "C" fn(*mut MonoObject) = core::mem::transmute(ORIG_ES_UPDATE);
    orig(this);

    let dir = NAV_DIR.swap(0, Ordering::AcqRel);
    let back = BACK_REQ.swap(false, Ordering::AcqRel);
    let hide = HIDE_REQ.swap(false, Ordering::AcqRel);
    let fb = FALLBACK_DIRTY.swap(false, Ordering::AcqRel);
    if dir == 0 && !back && !hide && !fb {
        return;
    }

    let Some(st) = STATE.as_mut() else { return };

    if hide {
        st.set_frame_visible(false);
        return;
    }

    if back {
        if let Some((nx, ny, _ux0, _uy0, uw, uh)) = st.find_back_button() {
            RES_NX_BITS.store(nx.to_bits(), Ordering::Relaxed);
            RES_NY_BITS.store(ny.to_bits(), Ordering::Relaxed);
            RES_W_BITS.store(uw.to_bits(), Ordering::Relaxed);
            RES_H_BITS.store(uh.to_bits(), Ordering::Relaxed);
            RES_FOUND.store(true, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        } else {
            RES_FOUND.store(false, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        }
    } else if dir != 0 {
        let cur_nx = f32::from_bits(CUR_NX_BITS.load(Ordering::Relaxed));
        let cur_ny = f32::from_bits(CUR_NY_BITS.load(Ordering::Relaxed));
        if let Some((nx, ny, _ux0, _uy0, uw, uh)) = st.navigate(dir, cur_nx, cur_ny) {
            RES_NX_BITS.store(nx.to_bits(), Ordering::Relaxed);
            RES_NY_BITS.store(ny.to_bits(), Ordering::Relaxed);
            RES_W_BITS.store(uw.to_bits(), Ordering::Relaxed);
            RES_H_BITS.store(uh.to_bits(), Ordering::Relaxed);
            RES_FOUND.store(true, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        } else {
            RES_FOUND.store(false, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        }
    }
}

impl UiState {
    #[inline]
    unsafe fn unity_alive(&self, obj: *mut MonoObject) -> bool {
        if obj.is_null() {
            return false;
        }
        let ptr = *((obj as *const u8).add(self.cached_ptr_off) as *const usize);
        ptr != 0
    }

    unsafe fn screen_size(&self) -> (f32, f32) {
        let w = unbox_i32(self.mono, self.mono.invoke_no_args(self.m_screen_w, core::ptr::null_mut()));
        let h = unbox_i32(self.mono, self.mono.invoke_no_args(self.m_screen_h, core::ptr::null_mut()));
        (w as f32, h as f32)
    }

    unsafe fn ensure_corners_array(&mut self) -> *mut MonoObject {
        if self.h_corners != 0 {
            let obj = (self.mono.gchandle_get_target)(self.h_corners);
            if !obj.is_null() {
                return obj;
            }
        }
        let Some(arr_new) = self.mono.array_new else { return core::ptr::null_mut() };
        let dom = self.mono.domain();
        if dom.is_null() || self.cls_vec3.is_null() {
            return core::ptr::null_mut();
        }
        let arr = arr_new(dom, self.cls_vec3, 4);
        if !arr.is_null() {
            self.h_corners = (self.mono.gchandle_new)(arr, 0);
        }
        arr
    }

    unsafe fn create_go(&self, name: &str) -> *mut MonoObject {
        let Some(obj_new) = self.mono.object_new else { return core::ptr::null_mut() };
        let dom = self.mono.domain();
        if dom.is_null() {
            return core::ptr::null_mut();
        }
        let go = obj_new(dom, self.cls_gameobject);
        if go.is_null() {
            return core::ptr::null_mut();
        }
        let s = self.mono.new_string_utf8(name);
        let mut args = [s as *mut c_void];
        invoke_args(self.mono, self.m_go_ctor_str, go, &mut args);
        go
    }

    unsafe fn add_component(&self, go: *mut MonoObject, cls: *mut MonoClass) -> *mut MonoObject {
        let (Some(get_ty), Some(ty_obj)) = (self.mono.class_get_type, self.mono.type_get_object) else {
            return core::ptr::null_mut();
        };
        let dom = self.mono.domain();
        if dom.is_null() || go.is_null() || cls.is_null() {
            return core::ptr::null_mut();
        }
        let mty = get_ty(cls);
        if mty.is_null() {
            return core::ptr::null_mut();
        }
        let sys_type = ty_obj(dom, mty);
        if sys_type.is_null() {
            return core::ptr::null_mut();
        }
        let mut args = [sys_type as *mut c_void];
        invoke_args(self.mono, self.m_go_add_comp, go, &mut args)
    }

    unsafe fn ensure_frame(&mut self) -> bool {
        if self.h_canvas_go != 0 {
            let go = (self.mono.gchandle_get_target)(self.h_canvas_go);
            if !go.is_null() {
                return true;
            }
        }
        if self.frame_init_tried {
            return false;
        }
        self.frame_init_tried = true;
        if let Some(log) = LOG_FN {
            log("фокус-рамка: создаю Canvas...");
        }

        let canvas_go = self.create_go("MTGARU_FocusCanvas");
        if !self.unity_alive(canvas_go) {
            return false;
        }
        let mut dd_args = [canvas_go as *mut c_void];
        invoke_args(self.mono, self.m_dont_destroy, core::ptr::null_mut(), &mut dd_args);

        let canvas_comp = self.add_component(canvas_go, self.cls_canvas);
        if canvas_comp.is_null() {
            return false;
        }
        let mut mode: i32 = 0; // RenderMode.ScreenSpaceOverlay
        let mut m_args = [&mut mode as *mut i32 as *mut c_void];
        invoke_args(self.mono, self.m_canvas_set_mode, canvas_comp, &mut m_args);

        let mut order: i32 = 32760;
        let mut o_args = [&mut order as *mut i32 as *mut c_void];
        invoke_args(self.mono, self.m_canvas_set_order, canvas_comp, &mut o_args);

        let canvas_tr = self.mono.invoke_no_args(self.m_get_transform, canvas_go);
        if canvas_tr.is_null() {
            return false;
        }

        let bar_names = ["Top", "Bottom", "Left", "Right"];
        let mut zero = Vec2 { x: 0.0, y: 0.0 };
        let mut gold = Color { r: 1.0, g: 0.82, b: 0.22, a: 0.96 };
        let mut raycast: u8 = 0;

        for (i, bname) in bar_names.iter().enumerate() {
            let bgo = self.create_go(bname);
            if bgo.is_null() {
                return false;
            }
            let img = self.add_component(bgo, self.cls_image);
            if img.is_null() {
                return false;
            }
            let mut c_args = [&mut gold as *mut Color as *mut c_void];
            invoke_args(self.mono, self.m_img_set_color, img, &mut c_args);
            let mut r_args = [&mut raycast as *mut u8 as *mut c_void];
            invoke_args(self.mono, self.m_img_set_raycast, img, &mut r_args);

            let rt = self.mono.invoke_no_args(self.m_get_transform, bgo);
            if rt.is_null() {
                return false;
            }
            let mut stay: u8 = 0;
            let mut p_args = [canvas_tr as *mut c_void, &mut stay as *mut u8 as *mut c_void];
            invoke_args(self.mono, self.m_set_parent, rt, &mut p_args);

            let mut v_args = [&mut zero as *mut Vec2 as *mut c_void];
            invoke_args(self.mono, self.m_rt_set_anchor_min, rt, &mut v_args);
            invoke_args(self.mono, self.m_rt_set_anchor_max, rt, &mut v_args);
            invoke_args(self.mono, self.m_rt_set_pivot, rt, &mut v_args);

            self.h_bars[i] = (self.mono.gchandle_new)(rt, 0);
        }

        self.h_canvas_go = (self.mono.gchandle_new)(canvas_go, 0);
        self.frame_visible = true;
        if let Some(log) = LOG_FN {
            log("фокус-рамка Unity: золотая рамка создана (ScreenSpaceOverlay)");
        }
        true
    }

    unsafe fn set_frame_visible(&mut self, vis: bool) {
        if self.h_canvas_go == 0 || self.frame_visible == vis {
            return;
        }
        let go = (self.mono.gchandle_get_target)(self.h_canvas_go);
        if go.is_null() {
            return;
        }
        let mut v: u8 = if vis { 1 } else { 0 };
        let mut args = [&mut v as *mut u8 as *mut c_void];
        invoke_args(self.mono, self.m_go_set_active, go, &mut args);
        self.frame_visible = vis;
    }

    unsafe fn set_bar(&self, idx: usize, x: f32, y: f32, w: f32, h: f32) {
        if self.h_bars[idx] == 0 {
            return;
        }
        let rt = (self.mono.gchandle_get_target)(self.h_bars[idx]);
        if rt.is_null() {
            return;
        }
        let mut pos = Vec2 { x, y };
        let mut sz = Vec2 { x: w, y: h };
        let mut p_args = [&mut pos as *mut Vec2 as *mut c_void];
        let mut s_args = [&mut sz as *mut Vec2 as *mut c_void];
        invoke_args(self.mono, self.m_rt_set_pos, rt, &mut p_args);
        invoke_args(self.mono, self.m_rt_set_size, rt, &mut s_args);
    }

    /// Draws 4px golden border around Unity screen rect `(ux0, uy0, uw, uh)` (origin = bottom-left).
    unsafe fn draw_frame(&mut self, ux0: f32, uy0: f32, uw: f32, uh: f32) {
        if !self.ensure_frame() {
            return;
        }
        self.set_frame_visible(true);
        let pad = 3.0f32;
        let t = 4.0f32;
        let x = ux0 - pad;
        let y = uy0 - pad;
        let w = uw + pad * 2.0;
        let h = uh + pad * 2.0;
        // Top, Bottom, Left, Right bars
        self.set_bar(0, x, y + h - t, w, t);
        self.set_bar(1, x, y, w, t);
        self.set_bar(2, x, y, t, h);
        self.set_bar(3, x + w - t, y, t, h);
    }

    /// Scans active interactable `UnityEngine.UI.Selectable` elements and finds best neighbor in `dir`.
    /// Returns `(win_nx, win_ny, unity_x0, unity_y0, unity_w, unity_h)`.
    unsafe fn navigate(&mut self, dir: u8, cur_nx: f32, cur_ny: f32) -> Option<(f32, f32, f32, f32, f32, f32)> {
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 {
            return None;
        }
        let corners_arr = self.ensure_corners_array();
        if corners_arr.is_null() {
            return None;
        }
        let first_log = !self.logged_first_nav;
        if first_log {
            self.logged_first_nav = true;
            if let Some(log) = LOG_FN {
                log(&format!("фокус-рамка: старт скана dir={} screen={}x{} cached_ptr_off=0x{:x}", dir, sw, sh, self.cached_ptr_off));
            }
        }
        let arr = self.mono.invoke_no_args(self.m_all_selectables, core::ptr::null_mut());
        if arr.is_null() {
            return None;
        }
        let (Some(arr_len), Some(arr_addr)) = (self.mono.array_length, self.mono.array_addr_with_size) else {
            return None;
        };
        let len = arr_len(arr).min(256);
        if first_log {
            if let Some(log) = LOG_FN {
                log(&format!("фокус-рамка: найдено Selectables={}", len));
            }
        }
        let main_cam = self.mono.invoke_no_args(self.m_camera_main, core::ptr::null_mut());

        let mut best_score = f32::MAX;
        let mut best: Option<(f32, f32, f32, f32, f32, f32)> = None;

        for i in 0..len {
            let slot = arr_addr(arr, core::mem::size_of::<*mut MonoObject>() as i32, i) as *const *mut MonoObject;
            if slot.is_null() {
                continue;
            }
            let sel = *slot;
            if !self.unity_alive(sel) {
                continue;
            }
            if !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_active_enabled, sel)) {
                continue;
            }
            if !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_interactable, sel)) {
                continue;
            }
            let tr = self.mono.invoke_no_args(self.m_get_transform, sel);
            if !self.unity_alive(tr) || (self.mono.object_get_class)(tr) != self.cls_rt {
                continue;
            }

            // Get world corners into reusable Vector3[4]
            let mut c_args = [corners_arr as *mut c_void];
            invoke_args(self.mono, self.m_get_world_corners, tr, &mut c_args);

            let p0 = *(arr_addr(corners_arr, core::mem::size_of::<Vec3>() as i32, 0) as *const Vec3);
            let p2 = *(arr_addr(corners_arr, core::mem::size_of::<Vec3>() as i32, 2) as *const Vec3);

            // Determine Canvas render mode (0 = ScreenSpaceOverlay -> corners already in screen pixels)
            let mut render_mode = 0i32;
            let mut cam = if self.unity_alive(main_cam) { main_cam } else { core::ptr::null_mut() };
            let graphic = self.mono.invoke_no_args(self.m_get_target_graphic, sel);
            if self.unity_alive(graphic) {
                let canvas = self.mono.invoke_no_args(self.m_get_canvas, graphic);
                if self.unity_alive(canvas) {
                    render_mode = unbox_i32(self.mono, self.mono.invoke_no_args(self.m_canvas_render_mode, canvas));
                    if render_mode != 0 {
                        let wcam = self.mono.invoke_no_args(self.m_canvas_world_cam, canvas);
                        if self.unity_alive(wcam) {
                            cam = wcam;
                        }
                    }
                }
            }

            let (s0, s2) = if render_mode == 0 {
                (Vec2 { x: p0.x, y: p0.y }, Vec2 { x: p2.x, y: p2.y })
            } else {
                let mut v0 = p0;
                let mut v2 = p2;
                let mut a0 = [cam as *mut c_void, &mut v0 as *mut Vec3 as *mut c_void];
                let mut a2 = [cam as *mut c_void, &mut v2 as *mut Vec3 as *mut c_void];
                let r0 = invoke_args(self.mono, self.m_world_to_screen, core::ptr::null_mut(), &mut a0);
                let r2 = invoke_args(self.mono, self.m_world_to_screen, core::ptr::null_mut(), &mut a2);
                match (unbox_vec2(self.mono, r0), unbox_vec2(self.mono, r2)) {
                    (Some(a), Some(b)) => (a, b),
                    _ => continue,
                }
            };

            let ux0 = s0.x.min(s2.x);
            let ux1 = s0.x.max(s2.x);
            let uy0 = s0.y.min(s2.y);
            let uy1 = s0.y.max(s2.y);
            let uw = ux1 - ux0;
            let uh = uy1 - uy0;

            // Skip invisible, tiny, off-screen, or full-screen background panels
            if uw < 16.0 || uh < 14.0 || uw > sw * 0.78 || uh > sh * 0.78 {
                continue;
            }
            if ux1 < 0.0 || ux0 > sw || uy1 < 0.0 || uy0 > sh {
                continue;
            }

            let cx_n = ((ux0 + ux1) * 0.5 / sw).clamp(0.01, 0.99);
            let cy_n = (1.0 - ((uy0 + uy1) * 0.5 / sh)).clamp(0.01, 0.99); // Win32 top-down Y

            let dx = cx_n - cur_nx;
            let dy = cy_n - cur_ny;
            let (primary, secondary) = match dir {
                DIR_UP => (-dy, dx.abs()),
                DIR_DOWN => (dy, dx.abs()),
                DIR_LEFT => (-dx, dy.abs()),
                DIR_RIGHT => (dx, dy.abs()),
                _ => continue,
            };

            if primary < 0.018 {
                continue;
            }
            // Standard console cone: prefer elements aligned with the direction
            let score = primary + secondary * 2.4;
            if score < best_score {
                best_score = score;
                best = Some((cx_n, cy_n, ux0, uy0, uw, uh));
            }
        }

        best
    }

    /// Finds the best "Back / Close / Cancel / Home" button currently active on screen.
    /// Priority: Close/Cancel/Dismiss (3) > Back/Return (2) > Top-Left Home tab (1).
    unsafe fn find_back_button(&mut self) -> Option<(f32, f32, f32, f32, f32, f32)> {
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 {
            return None;
        }
        let corners_arr = self.ensure_corners_array();
        if corners_arr.is_null() {
            return None;
        }
        let arr = self.mono.invoke_no_args(self.m_all_selectables, core::ptr::null_mut());
        if arr.is_null() {
            return None;
        }
        let (Some(arr_len), Some(arr_addr)) = (self.mono.array_length, self.mono.array_addr_with_size) else {
            return None;
        };
        let len = arr_len(arr).min(256);
        let main_cam = self.mono.invoke_no_args(self.m_camera_main, core::ptr::null_mut());

        let mut best_prio: u8 = 0;
        let mut best: Option<(f32, f32, f32, f32, f32, f32)> = None;

        for i in 0..len {
            let slot = arr_addr(arr, core::mem::size_of::<*mut MonoObject>() as i32, i) as *const *mut MonoObject;
            if slot.is_null() { continue; }
            let sel = *slot;
            if sel.is_null() { continue; }
            if !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_active_enabled, sel)) { continue; }
            if !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_interactable, sel)) { continue; }

            let name_obj = self.mono.invoke_no_args(self.m_obj_get_name, sel);
            let name = if !name_obj.is_null() {
                String::from_utf16_lossy(self.mono.str_slice(name_obj)).to_lowercase()
            } else {
                String::new()
            };

            let prio: u8 = if name.contains("close") || name.contains("cancel") || name.contains("dismiss") {
                3
            } else if name.contains("back") || name.contains("return") {
                2
            } else if name.contains("home") {
                1
            } else {
                0
            };
            if prio <= best_prio {
                continue;
            }

            let tr = self.mono.invoke_no_args(self.m_get_transform, sel);
            if tr.is_null() || (self.mono.object_get_class)(tr) != self.cls_rt { continue; }
            let mut c_args = [corners_arr as *mut c_void];
            invoke_args(self.mono, self.m_get_world_corners, tr, &mut c_args);
            let p0 = *(arr_addr(corners_arr, core::mem::size_of::<Vec3>() as i32, 0) as *const Vec3);
            let p2 = *(arr_addr(corners_arr, core::mem::size_of::<Vec3>() as i32, 2) as *const Vec3);

            let mut render_mode = 0i32;
            let mut cam = main_cam;
            let graphic = self.mono.invoke_no_args(self.m_get_target_graphic, sel);
            if !graphic.is_null() {
                let canvas = self.mono.invoke_no_args(self.m_get_canvas, graphic);
                if !canvas.is_null() {
                    render_mode = unbox_i32(self.mono, self.mono.invoke_no_args(self.m_canvas_render_mode, canvas));
                    if render_mode != 0 {
                        let wcam = self.mono.invoke_no_args(self.m_canvas_world_cam, canvas);
                        if !wcam.is_null() { cam = wcam; }
                    }
                }
            }
            let (s0, s2) = if render_mode == 0 {
                (Vec2 { x: p0.x, y: p0.y }, Vec2 { x: p2.x, y: p2.y })
            } else {
                let mut v0 = p0;
                let mut v2 = p2;
                let mut a0 = [cam as *mut c_void, &mut v0 as *mut Vec3 as *mut c_void];
                let mut a2 = [cam as *mut c_void, &mut v2 as *mut Vec3 as *mut c_void];
                let r0 = invoke_args(self.mono, self.m_world_to_screen, core::ptr::null_mut(), &mut a0);
                let r2 = invoke_args(self.mono, self.m_world_to_screen, core::ptr::null_mut(), &mut a2);
                match (unbox_vec2(self.mono, r0), unbox_vec2(self.mono, r2)) {
                    (Some(a), Some(b)) => (a, b),
                    _ => continue,
                }
            };
            let ux0 = s0.x.min(s2.x);
            let ux1 = s0.x.max(s2.x);
            let uy0 = s0.y.min(s2.y);
            let uy1 = s0.y.max(s2.y);
            let uw = ux1 - ux0;
            let uh = uy1 - uy0;
            if uw < 14.0 || uh < 14.0 || ux1 < 0.0 || ux0 > sw || uy1 < 0.0 || uy0 > sh {
                continue;
            }
            let cx_n = ((ux0 + ux1) * 0.5 / sw).clamp(0.01, 0.99);
            let cy_n = (1.0 - ((uy0 + uy1) * 0.5 / sh)).clamp(0.01, 0.99);
            best_prio = prio;
            best = Some((cx_n, cy_n, ux0, uy0, uw, uh));
        }

        best
    }
}
