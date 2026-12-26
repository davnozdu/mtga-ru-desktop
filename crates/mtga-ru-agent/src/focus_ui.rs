//! Навигация фокуса геймпада по реальным целям экрана MTG Arena (`EventSystem.RaycastAll` + `Selectable`).
//!
//! Работает в главном потоке Unity через перехват `EventSystem.Update`:
//! - Стоимость в простое: 2 атомарных чтения за кадр (~1 нс).
//! - По запросу крестовины/бамперов: сканирует экран сеткой рейкастов (пробивая до 3 слоёв
//!   `RaycastResult`, чтобы декоративные подписи/рамки без обработчика не перекрывали карты и кнопки),
//!   уточняет края выбранной кнопки/карты двоичным поиском и отдаёт точный прямоугольник
//!   внешнему слою отрисовки (`overlay_win` на Windows 11 / `mtga_focus_overlay.py` на SteamOS).
//! - По запросу `DIR_PROBE`: за 1 рейкаст (~0.05 мс) проверяет объект под аналоговым курсором левого стика
//!   (чтобы короткое нажатие `A` на карте в руке делало двойной клик, а на кнопках — одиночный).

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::{c_char, c_void, CStr};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::io::{Seek, SeekFrom, Write};
use std::sync::{Mutex, OnceLock};

use crate::detour::Detour;
use crate::mono::{MonoApi, MonoClass, MonoMethod, MonoObject, MonoString};
use crate::smart_nav::{self, Cand, Class, Stage};

pub use crate::nav_dirs::{DIR_DOWN, DIR_LEFT, DIR_RIGHT, DIR_UP};
/// Без направления: выделить цель, ближайшую к текущей точке (первое нажатие, обновление экрана).
pub const DIR_NEAREST: u8 = 5;
/// Кнопка «Главная» верхнего меню (двойное B).
pub const DIR_HOME: u8 = 6;
/// Верхнее меню: ближайший по горизонтали пункт верхней полосы экрана (LB), а в матче — рука.
pub const DIR_TOPBAR: u8 = 7;
/// Главная кнопка экрана: Играть / Продолжить / Готово / кнопка хода (RB).
pub const DIR_MAIN: u8 = 8;
/// Снова показать рамку на текущей цели (после автоскрытия), из кэша.
pub const DIR_SHOW: u8 = 9;
/// Точечная проверка объекта под аналоговым курсором стика (без отрисовки рамки).
pub const DIR_PROBE: u8 = 10;
/// Первое нажатие направления: в матче — предсказанная цель, вне матча — ближайшая к текущей точке.
pub const DIR_FIRST: u8 = 11;

/// Предсказание: переносить фокус, только если игра просит что-то выбрать.
pub const SMART_CHOOSE_ONLY: u8 = 1;
/// Предсказание после действия игрока: ещё и карта для розыгрыша или кнопка хода.
pub const SMART_ALL: u8 = 2;
/// Проверка одним рейкастом, что предсказанная карта не уехала во время анимации.
pub const SMART_VERIFY: u8 = 3;

/// Сколько времени кадра можно тратить на фоновый скан (экран обходится за несколько кадров без рывка).
const SCAN_SLICE: std::time::Duration = std::time::Duration::from_micros(4000);
/// То же, когда игрок уже нажал направление и ждёт ответа.
const NAV_SLICE: std::time::Duration = std::time::Duration::from_micros(10000);
/// Внутренние режимы скана: ответ на нажатие и тихое обновление кэша целей.
const MODE_NAV: u8 = 100;
const MODE_REFRESH: u8 = 101;

/// Верхняя граница зоны руки в долях высоты экрана снизу (при наведении карта в руке приподнимается до ~0.26).
const HAND_ZONE_TOP: f32 = 0.28;

/// Когда игра последний раз обновляла подсветку матча (мс); 0 — матча ещё не было.
static DUEL_SEEN_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Идёт ли сейчас матч (для потока геймпада).
pub fn in_match() -> bool {
    let t = DUEL_SEEN_MS.load(Ordering::Relaxed);
    t != 0 && crate::touch_win::monotonic_ms().saturating_sub(t) < 1000
}

static NAV_DIR: AtomicU8 = AtomicU8::new(0);
static BACK_REQ: AtomicBool = AtomicBool::new(false);
static CACHE_DIRTY: AtomicBool = AtomicBool::new(true);
static CUR_NX_BITS: AtomicU32 = AtomicU32::new(0);
static CUR_NY_BITS: AtomicU32 = AtomicU32::new(0);

static RES_SEQ: AtomicU32 = AtomicU32::new(0);
static RES_FOUND: AtomicBool = AtomicBool::new(false);
static RES_NX_BITS: AtomicU32 = AtomicU32::new(0);
static RES_NY_BITS: AtomicU32 = AtomicU32::new(0);
static RES_W_BITS: AtomicU32 = AtomicU32::new(0);
static RES_H_BITS: AtomicU32 = AtomicU32::new(0);
/// Вид выбранной цели: 0 — обычная кнопка/элемент, 1 — карта на столе (`CardInput`), 2 — карта в руке (двойной клик).
static RES_KIND: AtomicU8 = AtomicU8::new(0);

// Атомарный снимок состояния рамки для нативного Win32-оверлея (`overlay_win.rs`) без чтения диска
static FOCUS_SEQ: AtomicU32 = AtomicU32::new(0);
static FOCUS_VIS: AtomicBool = AtomicBool::new(false);
static FOCUS_X_BITS: AtomicU32 = AtomicU32::new(0);
static FOCUS_Y_BITS: AtomicU32 = AtomicU32::new(0);
static FOCUS_W_BITS: AtomicU32 = AtomicU32::new(0);
static FOCUS_H_BITS: AtomicU32 = AtomicU32::new(0);

// Кэш прямоугольников интерактивных целей (0..1, сверху вниз) для мягкого «магнитного» замедления стик-курсора
static MAG_RECTS: OnceLock<Mutex<Vec<[f32; 4]>>> = OnceLock::new();

/// Находится ли точка `(nx, ny)` (0..1, сверху вниз) над известной кнопкой или картой (без блокировки потока).
pub fn is_over_target(nx: f32, ny: f32) -> bool {
    let Some(m) = MAG_RECTS.get() else { return false };
    let Ok(rects) = m.try_lock() else { return false };
    rects.iter().any(|r| nx >= r[0] && nx <= r[2] && ny >= r[1] && ny <= r[3])
}

fn publish_mag_rects(ts: &[Target], sw: f32, sh: f32) {
    if sw < 1.0 || sh < 1.0 {
        return;
    }
    let m = MAG_RECTS.get_or_init(|| Mutex::new(Vec::with_capacity(64)));
    if let Ok(mut guard) = m.try_lock() {
        guard.clear();
        for t in ts.iter().take(64) {
            let x0 = (t.x0 / sw).clamp(0.0, 1.0);
            let x1 = (t.x1 / sw).clamp(0.0, 1.0);
            let y0 = (1.0 - t.y1 / sh).clamp(0.0, 1.0);
            let y1 = (1.0 - t.y0 / sh).clamp(0.0, 1.0);
            guard.push([x0, y0, x1, y1]);
        }
    }
}

// Отдельный канал предсказания: его результат нельзя спутать с ответом на нажатие кнопки.
static PROMPT_GEN: AtomicU32 = AtomicU32::new(0);
/// Счётчик открытий окон: карты в них вылетают с анимацией, поэтому цель ищем несколько раз
static OPENING_GEN: AtomicU32 = AtomicU32::new(0);
static mut ORIG_QUESTION: usize = 0;
static mut DETOUR_QUESTION: Option<Detour> = None;
static mut ORIG_OPENING: usize = 0;
static mut DETOUR_OPENING: Option<Detour> = None;

pub fn opening_gen() -> u32 {
    OPENING_GEN.load(Ordering::Acquire)
}

static SMART_REQ: AtomicU8 = AtomicU8::new(0);
static SMART_CX: AtomicU32 = AtomicU32::new(0);
static SMART_CY: AtomicU32 = AtomicU32::new(0);
static SMART_SEQ: AtomicU32 = AtomicU32::new(0);
/// Подсказка кнопок для текущей цели (0 — нет).
static HINT: AtomicU8 = AtomicU8::new(0);
static HINTS_ON: AtomicBool = AtomicBool::new(true);
/// Что игра ждёт сейчас: 0 — ничего, 1 — ход игрока, 2 — выбор.
static STAGE_NOW: AtomicU8 = AtomicU8::new(0);

pub fn stage_now() -> u8 {
    STAGE_NOW.load(Ordering::Relaxed)
}

pub fn set_hints(on: bool) {
    HINTS_ON.store(on, Ordering::Relaxed);
}

fn publish_stage(s: Stage) {
    STAGE_NOW.store(s as u8, Ordering::Relaxed);
}

static SMART_OUT: Mutex<Option<SmartPick>> = Mutex::new(None);

/// Предсказанная цель: центр и рамка в долях окна (начало — левый верхний угол).
#[derive(Clone, Copy)]
pub struct SmartPick {
    pub nx: f32,
    pub ny: f32,
    frame: [f32; 4],
    kind: u8,
    hint: u8,
}

/// Счётчик «вопросов» игры: растёт, когда меняется набор допустимых целей.
pub fn prompt_gen() -> u32 {
    PROMPT_GEN.load(Ordering::Acquire)
}

pub fn request_smart(mode: u8, nx: f32, ny: f32) -> u32 {
    let seq = SMART_SEQ.load(Ordering::Acquire);
    SMART_CX.store(nx.to_bits(), Ordering::Relaxed);
    SMART_CY.store(ny.to_bits(), Ordering::Relaxed);
    SMART_REQ.store(mode, Ordering::Release);
    seq
}

/// `None` — ещё считается; `Some(None)` — фокус оставить на месте.
pub fn poll_smart(prev_seq: u32) -> Option<Option<SmartPick>> {
    if SMART_SEQ.load(Ordering::Acquire) == prev_seq {
        return None;
    }
    Some(SMART_OUT.lock().ok().and_then(|g| *g))
}

/// Принять предсказание: показать рамку и запомнить вид цели.
pub fn accept_smart(p: &SmartPick) {
    RES_KIND.store(p.kind, Ordering::Release);
    HINT.store(p.hint, Ordering::Relaxed);
    write_focus(true, p.frame[0], p.frame[1], p.frame[2], p.frame[3]);
}

fn finish_smart(p: Option<SmartPick>) {
    if let Ok(mut g) = SMART_OUT.lock() {
        *g = p;
    }
    SMART_SEQ.fetch_add(1, Ordering::Release);
}

static INSTALLED: AtomicBool = AtomicBool::new(false);

static mut ORIG_ES_UPDATE: usize = 0;
static mut DETOUR_ES_UPDATE: Option<Detour> = None;
static mut ORIG_HL_UPDATE: usize = 0;
static mut DETOUR_HL_UPDATE: Option<Detour> = None;
static mut LOG_FN: Option<fn(&str)> = None;
static mut STATE: Option<UiState> = None;

pub fn focused_kind() -> u8 {
    RES_KIND.load(Ordering::Acquire)
}

/// Текущее состояние золотой рамки `(seq, visible, x, y, w, h)` в долях окна (0..1, начало — левый верхний угол).
pub fn focus_snapshot() -> (u32, bool, f32, f32, f32, f32) {
    let seq = FOCUS_SEQ.load(Ordering::Acquire);
    let vis = FOCUS_VIS.load(Ordering::Relaxed);
    let x = f32::from_bits(FOCUS_X_BITS.load(Ordering::Relaxed));
    let y = f32::from_bits(FOCUS_Y_BITS.load(Ordering::Relaxed));
    let w = f32::from_bits(FOCUS_W_BITS.load(Ordering::Relaxed));
    let h = f32::from_bits(FOCUS_H_BITS.load(Ordering::Relaxed));
    (seq, vis, x, y, w, h)
}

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

struct UiState {
    mono: &'static MonoApi,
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
    cls_rt: *mut MonoClass,
    cls_vec3: *mut MonoClass,
    cached_ptr_off: usize,
    h_corners: usize,
    logged_first_nav: bool,
    rc: Option<RaycastApi>,
    logged_scan: u8,
    targets: Vec<Target>,
    scan_at: Option<std::time::Instant>,
    scan_size: (f32, f32),
    duel: Option<DuelApi>,
    job: Option<SmartJob>,
    smart_key: usize,
    logged_smart: u8,
    frames: u32,
    perf: Perf,
}

/// Замер для журнала: частота кадров игры и доля времени, которую тратит навигация.
#[derive(Default)]
struct Perf {
    since: Option<std::time::Instant>,
    frames: u32,
    busy: std::time::Duration,
    worst: std::time::Duration,
    lines: u8,
}

/// На каком кадре подключать данные матча: в главном потоке и после загрузки, чтобы не мешать старту Unity.
const DUEL_INIT_FRAME: u32 = 300;

/// Доступ к данным матча: чем игра подсвечивает сущности и какого решения ждёт.
struct DuelApi {
    m_cdc_id: *mut MonoMethod,
    m_cdc_model: *mut MonoMethod,
    m_avatar_id: *mut MonoMethod,
    m_input_gm: *mut MonoMethod,
    m_gm_interaction: *mut MonoMethod,
    off_cdc_hl: usize,
    off_avatar_sys: usize,
    off_btn_model: usize,
    off_hm_by_id: usize,
    off_hm_user: usize,
    off_hm_browser: usize,
    off_hm_dirty: usize,
    /// Смещения `_entries` / `_count` словаря (0 — ещё не разобран)
    off_dict: (usize, usize),
    /// Подсветка текущего вопроса `InstanceId -> HighlightType` (без временной подсветки от наведения)
    marks: Vec<(u32, u8)>,
    user_active: bool,
    sig: u64,
    last_seen: Option<std::time::Instant>,
}

/// Фоновый скан экрана, растянутый на несколько кадров.
struct ScanJob {
    es_list: (*mut MonoObject, *mut MonoObject, *mut MonoObject),
    sw: f32,
    sh: f32,
    step: f32,
    cols: i32,
    rows: i32,
    next: i32,
    out: Vec<Target>,
    cache: Box<HitCache>,
    dbg: ScanDbg,
}

struct SmartJob {
    scan: ScanJob,
    mode: u8,
    /// Направление (только для `MODE_NAV`)
    dir: u8,
    cx: f32,
    cy: f32,
    frames: u32,
}

struct RaycastApi {
    m_es_current: *mut MonoMethod,
    m_raycast_all: *mut MonoMethod,
    cls_ped: *mut MonoClass,
    m_ped_ctor: *mut MonoMethod,
    m_ped_set_position: *mut MonoMethod,
    off_ped_pos: usize,
    cls_list: *mut MonoClass,
    m_list_ctor: *mut MonoMethod,
    off_items: usize,
    off_size: usize,
    m_go_get_transform: *mut MonoMethod,
    m_go_get_components: *mut MonoMethod,
    m_tr_get_parent: *mut MonoMethod,
    m_comp_get_go: *mut MonoMethod,
    cls_i_click: *mut MonoClass,
    cls_i_down: *mut MonoClass,
    cls_i_up: *mut MonoClass,
    cls_scroll_rect: *mut MonoClass,
    type_monobehaviour: *mut MonoObject,
    rr_elem_size: i32,
    h_ped: usize,
    h_list: usize,
    h_es: usize,
}

#[derive(Default)]
struct ScanDbg {
    want: bool,
    hits: u32,
    exc: u32,
    seen: Vec<usize>,
    nohandler: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
struct Target {
    key: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    sx: f32,
    sy: f32,
    n: u32,
    /// 1 — карта матча (обработчик `CardInput`)
    kind: u8,
    class: Class,
    /// Компонент `DuelScene_CDC` / `DuelScene_AvatarView` и его `InstanceId` (0 — нет)
    view: usize,
    id: u32,
}

impl Target {
    fn center(&self) -> (f32, f32) {
        (self.sx / self.n as f32, self.sy / self.n as f32)
    }
}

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

pub fn request_smart_back() -> u32 {
    if !INSTALLED.load(Ordering::Acquire) {
        return 0;
    }
    let seq = RES_SEQ.load(Ordering::Acquire);
    BACK_REQ.store(true, Ordering::Release);
    seq
}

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

/// Публикует прямоугольник рамки в атомики (`overlay_win` на Windows — 0 обращений к диску!)
/// и под Wine/Proton перезаписывает открытый дескриптор `mtga_ru/focus.bin` (без `open`/`close` на каждый кадр).
fn write_focus(visible: bool, x: f32, y: f32, w: f32, h: f32) {
    FOCUS_VIS.store(visible, Ordering::Relaxed);
    FOCUS_X_BITS.store(x.to_bits(), Ordering::Relaxed);
    FOCUS_Y_BITS.store(y.to_bits(), Ordering::Relaxed);
    FOCUS_W_BITS.store(w.to_bits(), Ordering::Relaxed);
    FOCUS_H_BITS.store(h.to_bits(), Ordering::Relaxed);
    let seq = FOCUS_SEQ.fetch_add(1, Ordering::AcqRel).wrapping_add(1);

    if !crate::overlay_win::is_wine() {
        return; // На нативной Windows оверлей читает атомики напрямую за ~2 нс
    }

    static FILE_CACHE: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
    let mutex = FILE_CACHE.get_or_init(|| {
        let f = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("mtga_ru").join("focus.bin")))
            .and_then(|path| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(false)
                    .open(path)
                    .ok()
            });
        Mutex::new(f)
    });
    if let Ok(mut guard) = mutex.try_lock() {
        if let Some(f) = guard.as_mut() {
            let hint = match HINT.load(Ordering::Relaxed) {
                0 => 0,
                _ if !visible || !HINTS_ON.load(Ordering::Relaxed) => 0,
                _ if crate::magnifier::is_open() => smart_nav::HINT_CLOSE,
                h => h,
            };
            let mut b = [0u8; 28];
            b[24..28].copy_from_slice(&(hint as u32).to_le_bytes());
            b[0..4].copy_from_slice(&seq.to_le_bytes());
            b[4..8].copy_from_slice(&(visible as u32).to_le_bytes());
            for (i, v) in [x, y, w, h].iter().enumerate() {
                b[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
            }
            let _ = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&b));
        }
    }
}

/// Игрок только что действовал сам — см. `stay` в `smart_nav::predict`.
static SMART_STAY: AtomicBool = AtomicBool::new(false);

pub fn set_smart_stay(v: bool) {
    SMART_STAY.store(v, Ordering::Relaxed);
}

/// Окно карты открылось или закрылось — подсказка у той же рамки меняется.
pub fn refresh_hint() {
    let (_, vis, x, y, w, h) = focus_snapshot();
    if vis {
        write_focus(true, x, y, w, h);
    }
}

pub fn hide_frame() {
    write_focus(false, 0.0, 0.0, 0.0, 0.0);
}

/// Помечает кэш целей устаревшим после клика/действия (1 нс, без фриза анимаций на 650 мс).
pub fn invalidate_cache() {
    CACHE_DIRTY.store(true, Ordering::Release);
}

pub(crate) unsafe fn find_method(mono: &MonoApi, cls: *mut MonoClass, name: &[u8], argc: i32) -> *mut MonoMethod {
    if cls.is_null() {
        return null_mut();
    }
    (mono.class_get_method_from_name)(cls, name.as_ptr() as *const c_char, argc)
}

pub(crate) unsafe fn invoke_args(
    mono: &MonoApi,
    method: *mut MonoMethod,
    obj: *mut MonoObject,
    args: &mut [*mut c_void],
) -> *mut MonoObject {
    if method.is_null() {
        return null_mut();
    }
    let mut exc: *mut MonoObject = null_mut();
    let ptr = if args.is_empty() { null_mut() } else { args.as_mut_ptr() };
    let res = (mono.runtime_invoke)(method, obj, ptr, &mut exc);
    if !exc.is_null() { null_mut() } else { res }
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

pub unsafe fn install(mono: &'static MonoApi, log: fn(&str)) -> bool {
    *(&raw mut LOG_FN) = Some(log);
    if mono.object_new.is_none()
        || mono.object_unbox.is_none()
        || mono.array_new.is_none()
        || mono.array_length.is_none()
        || mono.array_addr_with_size.is_none()
        || mono.class_get_type.is_none()
        || mono.type_get_object.is_none()
    {
        log("фокус-навигация: пропущена (нет всех Mono array/unbox символов)");
        return false;
    }

    let cls_es = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine.EventSystems\0"),
        CStr::from_bytes_with_nul_unchecked(b"EventSystem\0"),
    );
    let m_es_update = find_method(mono, cls_es, b"Update\0", 0);
    if m_es_update.is_null() {
        log("фокус-навигация: EventSystem.Update не найден");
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

    let m_all_selectables = find_method(mono, cls_sel, b"get_allSelectablesArray\0", 0);
    let m_get_world_corners = find_method(mono, cls_rt, b"GetWorldCorners\0", 1);
    if m_all_selectables.is_null() || m_get_world_corners.is_null() || cls_go.is_null() {
        log("фокус-навигация: не найдены Selectable/RectTransform/GameObject");
        return false;
    }

    let rc = build_raycast_api(mono, cls_es, cls_go, cls_tr, cls_comp, log);
    let has_rc = rc.is_some();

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
        cached_ptr_off: mono
            .field_offset(cls_obj, CStr::from_bytes_with_nul_unchecked(b"m_CachedPtr\0"))
            .unwrap_or(0x10),
        h_corners: 0,
        logged_first_nav: false,
        rc,
        logged_scan: 0,
        targets: Vec::new(),
        scan_at: None,
        scan_size: (0.0, 0.0),
        duel: None,
        frames: 0,
        perf: Perf::default(),
        job: None,
        smart_key: 0,
        logged_smart: 0,
    };

    let fn_ptr = (mono.compile_method)(m_es_update);
    if fn_ptr.is_null() {
        log("фокус-навигация: compile EventSystem.Update вернул null");
        return false;
    }

    *(&raw mut STATE) = Some(st);
    match Detour::new(fn_ptr as *const (), hook_es_update as *const ()) {
        Ok(d) => {
            *(&raw mut ORIG_ES_UPDATE) = d.trampoline() as usize;
            if let Err(e) = d.enable() {
                *(&raw mut STATE) = None;
                log(&format!("фокус-навигация: detour enable ошибка ({})", e));
                return false;
            }
            *(&raw mut DETOUR_ES_UPDATE) = Some(d);
            INSTALLED.store(true, Ordering::Release);
            log(if has_rc {
                "фокус-навигация: подключена (многослойный рейкаст + золотая рамка + точечный зонд стика)"
            } else {
                "фокус-навигация: подключена в упрощённом режиме (только Selectable)"
            });
            true
        }
        Err(e) => {
            *(&raw mut STATE) = None;
            log(&format!("фокус-навигация: detour ошибка ({})", e));
            false
        }
    }
}

unsafe extern "C" fn hook_es_update(this: *mut MonoObject) {
    let orig: unsafe extern "C" fn(*mut MonoObject) = core::mem::transmute(*(&raw const ORIG_ES_UPDATE));
    orig(this);

    let Some(st) = (*(&raw mut STATE)).as_mut() else { return };
    if st.frames < DUEL_INIT_FRAME {
        st.frames += 1;
        if st.frames == DUEL_INIT_FRAME {
            if let Some(log) = *(&raw const LOG_FN) {
                crate::magnifier::install(st.mono, log);
                install_question_hooks(st.mono, log);
                st.duel = build_duel_api(st.mono, log);
                if st.duel.is_some() {
                    install_highlight_hook(st, log);
                }
            }
        }
    }
    if NAV_DIR.load(Ordering::Acquire) != 0
        || SMART_REQ.load(Ordering::Acquire) != 0
        || BACK_REQ.load(Ordering::Acquire)
        || st.job.is_some()
    {
        let t0 = std::time::Instant::now();
        handle_requests(st);
        let spent = t0.elapsed();
        st.perf.busy += spent;
        st.perf.worst = st.perf.worst.max(spent);
    }
    if st.perf.lines < 40 {
        st.log_perf();
    }
}

unsafe fn handle_requests(st: &mut UiState) {
    let dir = NAV_DIR.swap(0, Ordering::AcqRel);
    let back = BACK_REQ.swap(false, Ordering::AcqRel);
    // Пока игрок ждёт ответа на нажатие, предсказание подождёт в очереди
    let nav_pending = dir == 0 && !back && matches!(&st.job, Some(j) if j.mode == MODE_NAV);
    let smart = if nav_pending { 0 } else { SMART_REQ.swap(0, Ordering::AcqRel) };
    if dir == 0 && !back {
        if smart != 0 {
            st.start_smart(smart);
        } else if st.job.is_some() {
            st.continue_smart();
        }
        return;
    }
    // Нажатие игрока важнее предсказания
    st.job = None;

    if back {
        if let Some((nx, ny, _ux0, _uy0, uw, uh)) = st.find_back_button() {
            RES_NX_BITS.store(nx.to_bits(), Ordering::Relaxed);
            RES_NY_BITS.store(ny.to_bits(), Ordering::Relaxed);
            RES_W_BITS.store(uw.to_bits(), Ordering::Relaxed);
            RES_H_BITS.store(uh.to_bits(), Ordering::Relaxed);
            RES_FOUND.store(true, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        } else if let Some((nx, ny)) = st.back_target() {
            RES_NX_BITS.store(nx.to_bits(), Ordering::Relaxed);
            RES_NY_BITS.store(ny.to_bits(), Ordering::Relaxed);
            RES_FOUND.store(true, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        } else {
            RES_FOUND.store(false, Ordering::Release);
            RES_SEQ.fetch_add(1, Ordering::Release);
        }
    } else if dir == DIR_PROBE {
        let cur_nx = f32::from_bits(CUR_NX_BITS.load(Ordering::Relaxed));
        let cur_ny = f32::from_bits(CUR_NY_BITS.load(Ordering::Relaxed));
        let kind = st.probe_point(cur_nx, cur_ny);
        RES_KIND.store(kind, Ordering::Release);
        RES_NX_BITS.store(cur_nx.to_bits(), Ordering::Relaxed);
        RES_NY_BITS.store(cur_ny.to_bits(), Ordering::Relaxed);
        RES_FOUND.store(kind > 0, Ordering::Release);
        RES_SEQ.fetch_add(1, Ordering::Release);
    } else if dir != 0 {
        let cur_nx = f32::from_bits(CUR_NX_BITS.load(Ordering::Relaxed));
        let cur_ny = f32::from_bits(CUR_NY_BITS.load(Ordering::Relaxed));
        let res = st.navigate(dir, cur_nx, cur_ny);
        // Нужен полный скан — ответ придёт через несколько кадров из `continue_smart`
        if !matches!(&st.job, Some(j) if j.mode == MODE_NAV) {
            st.publish_nav(res);
        }
    }
}

/// O(1) стековая хеш-таблица `hit GO -> (handler GO, is_card)` без аллокаций в куче (512 слотов).
struct HitCache {
    slots: [(usize, usize, u8); 512],
}

impl HitCache {
    #[inline]
    fn new() -> Self {
        Self { slots: [(0, 0, 0); 512] }
    }

    #[inline]
    fn get(&self, key: usize) -> Option<(usize, u8)> {
        let mut idx = (key.wrapping_shr(4).wrapping_mul(2654435761)) & 511;
        for _ in 0..8 {
            let (k, v, kind) = self.slots[idx];
            if k == key {
                return Some((v, kind));
            }
            if k == 0 {
                return None;
            }
            idx = (idx + 1) & 511;
        }
        None
    }

    #[inline]
    fn insert(&mut self, key: usize, val: usize, kind: u8) {
        let mut idx = (key.wrapping_shr(4).wrapping_mul(2654435761)) & 511;
        for _ in 0..8 {
            let k = self.slots[idx].0;
            if k == 0 || k == key {
                self.slots[idx] = (key, val, kind);
                return;
            }
            idx = (idx + 1) & 511;
        }
        self.slots[idx] = (key, val, kind);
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
        let w = unbox_i32(self.mono, self.mono.invoke_no_args(self.m_screen_w, null_mut()));
        let h = unbox_i32(self.mono, self.mono.invoke_no_args(self.m_screen_h, null_mut()));
        (w as f32, h as f32)
    }

    unsafe fn ensure_corners_array(&mut self) -> *mut MonoObject {
        if self.h_corners != 0 {
            let obj = (self.mono.gchandle_get_target)(self.h_corners);
            if !obj.is_null() {
                return obj;
            }
        }
        let Some(arr_new) = self.mono.array_new else { return null_mut() };
        let dom = self.mono.domain();
        if dom.is_null() || self.cls_vec3.is_null() {
            return null_mut();
        }
        let arr = arr_new(dom, self.cls_vec3, 4);
        if !arr.is_null() {
            self.h_corners = (self.mono.gchandle_new)(arr, 0);
        }
        arr
    }

    unsafe fn describe(&self, rc: &RaycastApi, go: *mut MonoObject) -> String {
        let mut out = String::new();
        let mut cur = go;
        for lvl in 0..3 {
            if !self.unity_alive(cur) {
                break;
            }
            if lvl > 0 {
                out += " <- ";
            }
            out += &self.name_of(cur);
            let mut args = [rc.type_monobehaviour as *mut c_void];
            let comps = invoke_args(self.mono, rc.m_go_get_components, cur, &mut args);
            if let (false, Some(arr_len), Some(arr_addr), Some(cname)) = (
                comps.is_null(),
                self.mono.array_length,
                self.mono.array_addr_with_size,
                self.mono.class_get_name,
            ) {
                let n = arr_len(comps).min(6);
                out += ":";
                for i in 0..n {
                    let c = *(arr_addr(comps, core::mem::size_of::<*mut MonoObject>() as i32, i)
                        as *const *mut MonoObject);
                    if c.is_null() {
                        continue;
                    }
                    let nm = cname((self.mono.object_get_class)(c));
                    if !nm.is_null() {
                        out += &CStr::from_ptr(nm).to_string_lossy();
                        out += ",";
                    }
                }
            } else {
                out += ":нет компонентов";
            }
            let tr = self.mono.invoke_no_args(rc.m_go_get_transform, cur);
            if tr.is_null() {
                break;
            }
            let parent = self.mono.invoke_no_args(rc.m_tr_get_parent, tr);
            if !self.unity_alive(parent) {
                break;
            }
            cur = self.mono.invoke_no_args(rc.m_comp_get_go, parent);
        }
        out
    }

    unsafe fn name_of(&self, obj: *mut MonoObject) -> String {
        if obj.is_null() || self.m_obj_get_name.is_null() {
            return "?".into();
        }
        let n = self.mono.invoke_no_args(self.m_obj_get_name, obj);
        if n.is_null() {
            return "?".into();
        }
        String::from_utf16_lossy(self.mono.str_slice(n)).chars().take(40).collect()
    }

    /// Карта матча: на объекте есть компонент `CardInput` (клики по картам MTGA).
    unsafe fn is_card(&self, go: *mut MonoObject) -> bool {
        let Some(rc) = self.rc.as_ref() else { return false };
        let (Some(arr_len), Some(arr_addr), Some(cname)) = (
            self.mono.array_length,
            self.mono.array_addr_with_size,
            self.mono.class_get_name,
        ) else {
            return false;
        };
        let mut args = [rc.type_monobehaviour as *mut c_void];
        let comps = invoke_args(self.mono, rc.m_go_get_components, go, &mut args);
        if comps.is_null() {
            return false;
        }
        for i in 0..arr_len(comps).min(32) {
            let c = *(arr_addr(comps, core::mem::size_of::<*mut MonoObject>() as i32, i)
                as *const *mut MonoObject);
            if c.is_null() {
                continue;
            }
            let nm = cname((self.mono.object_get_class)(c));
            if !nm.is_null() && CStr::from_ptr(nm).to_bytes() == b"CardInput" {
                return true;
            }
        }
        false
    }

    /// `GameObject` с обработчиком нажатия: сам объект или ближайший предок (до 10 уровней), плюс флаг `CardInput`.
    /// Пропускает голый `ScrollRect` (чтобы окно прокрутки не склеивало все вложенные кнопки/карты в одну коробку).
    unsafe fn click_handler(&self, rc: &RaycastApi, go: *mut MonoObject) -> (*mut MonoObject, u8) {
        let Some(assignable) = self.mono.class_is_assignable_from else { return (null_mut(), 0) };
        let (Some(arr_len), Some(arr_addr)) = (self.mono.array_length, self.mono.array_addr_with_size) else {
            return (null_mut(), 0);
        };
        let cname_fn = self.mono.class_get_name;
        let mut cur = go;
        for _ in 0..10 {
            if !self.unity_alive(cur) {
                return (null_mut(), 0);
            }
            let mut args = [rc.type_monobehaviour as *mut c_void];
            let comps = invoke_args(self.mono, rc.m_go_get_components, cur, &mut args);
            if !comps.is_null() {
                let n = arr_len(comps).min(64);
                let mut found_handler = false;
                let mut card_kind = 0u8;
                for i in 0..n {
                    let slot = arr_addr(comps, core::mem::size_of::<*mut MonoObject>() as i32, i)
                        as *const *mut MonoObject;
                    let c = if slot.is_null() { null_mut() } else { *slot };
                    if c.is_null() {
                        continue;
                    }
                    let cls = (self.mono.object_get_class)(c);
                    if card_kind == 0 {
                        if let Some(cname) = cname_fn {
                            let nm = cname(cls);
                            if !nm.is_null() && CStr::from_ptr(nm).to_bytes() == b"CardInput" {
                                card_kind = 1;
                            }
                        }
                    }
                    if !found_handler {
                        if !rc.cls_scroll_rect.is_null() && assignable(rc.cls_scroll_rect, cls) != 0 {
                            continue;
                        }
                        let handles_ptr = (!rc.cls_i_click.is_null() && assignable(rc.cls_i_click, cls) != 0)
                            || (!rc.cls_i_down.is_null() && assignable(rc.cls_i_down, cls) != 0)
                            || (!rc.cls_i_up.is_null() && assignable(rc.cls_i_up, cls) != 0);
                        if handles_ptr
                            && unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_active_enabled, c))
                        {
                            found_handler = true;
                        }
                    }
                }
                if found_handler {
                    return (cur, card_kind);
                }
            }
            let tr = self.mono.invoke_no_args(rc.m_go_get_transform, cur);
            if tr.is_null() {
                return (null_mut(), 0);
            }
            let parent = self.mono.invoke_no_args(rc.m_tr_get_parent, tr);
            if !self.unity_alive(parent) {
                return (null_mut(), 0);
            }
            cur = self.mono.invoke_no_args(rc.m_comp_get_go, parent);
        }
        (null_mut(), 0)
    }

    /// Извлекает первый `GameObject` с живым обработчиком нажатия из `List<RaycastResult>` (проверяя до 3 верхних слоёв).
    unsafe fn pick_hit_handler(
        &self,
        rc: &mut RaycastApi,
        items: *mut MonoObject,
        size: i32,
        cache: &mut HitCache,
    ) -> (*mut MonoObject, usize, u8) {
        let Some(arr_addr) = self.mono.array_addr_with_size else { return (null_mut(), 0, 0) };
        // При первом вызове узнаём точный размер элемента `struct RaycastResult` в массиве
        if rc.rr_elem_size == 0 {
            rc.rr_elem_size = -1;
            if let (Some(get_elem), Some(elem_sz)) =
                (self.mono.class_get_element_class, self.mono.class_array_element_size)
            {
                let arr_cls = (self.mono.object_get_class)(items);
                let elem_cls = if arr_cls.is_null() { null_mut() } else { get_elem(arr_cls) };
                if !elem_cls.is_null() {
                    let first_off = self
                        .mono
                        .field_offset(elem_cls, CStr::from_bytes_with_nul_unchecked(b"m_GameObject\0"))
                        .unwrap_or(0);
                    let sz = elem_sz(elem_cls);
                    if first_off == 0x10 && (32..=256).contains(&sz) {
                        rc.rr_elem_size = sz;
                    }
                }
            }
        }
        let max_depth = if rc.rr_elem_size > 0 { size.min(3) as usize } else { 1 };
        let stride = if rc.rr_elem_size > 0 { rc.rr_elem_size } else { 1 };
        let mut top_hit: *mut MonoObject = null_mut();
        for idx in 0..max_depth {
            let addr = arr_addr(items, stride, idx) as *const *mut MonoObject;
            if addr.is_null() {
                break;
            }
            let hit = *addr;
            if hit.is_null() {
                continue;
            }
            if top_hit.is_null() {
                top_hit = hit;
            }
            let key = hit as usize;
            let (h, kind) = match cache.get(key) {
                Some(pair) => pair,
                None => {
                    let (h_ptr, k) = self.click_handler(rc, hit);
                    let pair = (h_ptr as usize, k);
                    cache.insert(key, pair.0, pair.1);
                    pair
                }
            };
            if h != 0 {
                return (hit, h, kind);
            }
        }
        (top_hit, 0, 0)
    }

    /// Убеждается, что `EventSystem.current`, `PointerEventData` и `List<RaycastResult>` актуальны.
    unsafe fn ensure_raycast_handles(&mut self) -> Option<(*mut MonoObject, *mut MonoObject, *mut MonoObject)> {
        let rc = self.rc.as_mut()?;
        let mono = self.mono;
        let obj_new = mono.object_new?;
        let dom = mono.domain();
        if dom.is_null() {
            return None;
        }
        let es = mono.invoke_no_args(rc.m_es_current, null_mut());
        if es.is_null() {
            return None;
        }
        let es_changed = rc.h_es == 0 || (mono.gchandle_get_target)(rc.h_es) != es;
        if es_changed {
            if rc.h_es != 0 {
                (mono.gchandle_free)(rc.h_es);
            }
            rc.h_es = (mono.gchandle_new)(es, 0);
            if rc.h_ped != 0 {
                (mono.gchandle_free)(rc.h_ped);
                rc.h_ped = 0;
            }
            // На новой сцене (например HomeScene -> DuelScene) логируем один замер скана
            self.logged_scan = self.logged_scan.min(2);
            CACHE_DIRTY.store(true, Ordering::Relaxed);
        }
        let mut ped = if rc.h_ped != 0 { (mono.gchandle_get_target)(rc.h_ped) } else { null_mut() };
        if ped.is_null() {
            ped = obj_new(dom, rc.cls_ped);
            if ped.is_null() {
                return None;
            }
            let mut a = [es as *mut c_void];
            invoke_args(mono, rc.m_ped_ctor, ped, &mut a);
            rc.h_ped = (mono.gchandle_new)(ped, 0);
        }
        let mut list = if rc.h_list != 0 { (mono.gchandle_get_target)(rc.h_list) } else { null_mut() };
        if list.is_null() {
            list = obj_new(dom, rc.cls_list);
            if list.is_null() {
                return None;
            }
            invoke_args(mono, rc.m_list_ctor, list, &mut []);
            rc.h_list = (mono.gchandle_new)(list, 0);
        }
        Some((es, ped, list))
    }

    /// Быстрая проверка одной точки экрана `(nx, ny)` (0..1, сверху вниз): 2 — карта в руке, 1 — карта на столе, 0 — прочее.
    unsafe fn probe_point(&mut self, nx: f32, ny: f32) -> u8 {
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 {
            return 0;
        }
        let px = (nx * sw).clamp(0.0, sw);
        let py = ((1.0 - ny) * sh).clamp(0.0, sh);
        if self.ensure_raycast_handles().is_none() {
            return 0;
        }
        let mut cache = HitCache::new();
        let h = self.hit_handler(px, py, &mut cache);
        if h != 0 && self.is_card(h as *mut MonoObject) {
            if py < sh * HAND_ZONE_TOP { 2 } else { 1 }
        } else {
            0
        }
    }

    unsafe fn pick_named(&self, ts: &[Target], pats: &[&str]) -> Option<Target> {
        let mut names: Vec<(usize, String)> = Vec::with_capacity(ts.len());
        for (idx, t) in ts.iter().enumerate() {
            let obj = t.key as *mut MonoObject;
            if self.unity_alive(obj) {
                names.push((idx, self.name_of(obj).to_lowercase()));
            }
        }
        for p in pats {
            if let Some(&(idx, _)) = names.iter().find(|(_, n)| n.contains(p)) {
                return Some(ts[idx]);
            }
        }
        None
    }

    /// Быстрый поиск не-Selectable кнопки «Назад/Закрыть» без полного 96-мс скана на каждое нажатие B в матче.
    unsafe fn back_target(&mut self) -> Option<(f32, f32)> {
        self.rc.as_ref()?;
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 {
            return None;
        }
        let cache_usable = self
            .scan_at
            .map(|t| t.elapsed() < std::time::Duration::from_millis(6000))
            .unwrap_or(false)
            && self.scan_size == (sw, sh)
            && !self.targets.is_empty();
        if cache_usable {
            if let Some(t) = self.pick_named(&self.targets.clone(), BACK_NAMES) {
                let (cx, cy) = t.center();
                if self.ensure_raycast_handles().is_some() {
                    let mut hc = HitCache::new();
                    if self.hit_handler(cx, cy, &mut hc) == t.key {
                        return Some((cx / sw, 1.0 - cy / sh));
                    }
                }
            } else {
                // В кэше текущего экрана кнопки «Назад» нет (например, идёт матч DuelScene) — сразу отдаём ПКМ без скана!
                return None;
            }
        }
        // Если кэш пуст/устарел — проверяем только углы экрана (верхний левый, верхний правый, нижний левый), где живут кнопки Back/Close
        if self.ensure_raycast_handles().is_none() {
            return None;
        }
        let mut hc = HitCache::new();
        for &(nx, ny) in &[
            (0.035f32, 0.955f32),
            (0.065, 0.955),
            (0.965, 0.955),
            (0.935, 0.955),
            (0.045, 0.055),
            (0.50, 0.14),
        ] {
            let px = nx * sw;
            let py = ny * sh;
            let h = self.hit_handler(px, py, &mut hc);
            if h != 0 && self.unity_alive(h as *mut MonoObject) {
                let nm = self.name_of(h as *mut MonoObject).to_lowercase();
                if BACK_NAMES.iter().any(|p| nm.contains(p)) {
                    return Some((nx, 1.0 - ny));
                }
            }
        }
        None
    }

    unsafe fn hit_handler(&mut self, px: f32, py: f32, cache: &mut HitCache) -> usize {
        let mono = self.mono;
        let (es, ped, list, m_set_pos, off_pos, m_raycast, off_size, off_items) = {
            let Some(rc) = self.rc.as_ref() else { return 0 };
            if rc.h_es == 0 || rc.h_ped == 0 || rc.h_list == 0 {
                return 0;
            }
            (
                (mono.gchandle_get_target)(rc.h_es),
                (mono.gchandle_get_target)(rc.h_ped),
                (mono.gchandle_get_target)(rc.h_list),
                rc.m_ped_set_position,
                rc.off_ped_pos,
                rc.m_raycast_all,
                rc.off_size,
                rc.off_items,
            )
        };
        if es.is_null() || ped.is_null() || list.is_null() {
            return 0;
        }
        let mut pos = Vec2 { x: px, y: py };
        if off_pos != 0 {
            core::ptr::write_unaligned((ped as *mut u8).add(off_pos) as *mut Vec2, pos);
        } else {
            let mut pa = [&mut pos as *mut Vec2 as *mut c_void];
            invoke_args(mono, m_set_pos, ped, &mut pa);
        }
        // EventSystem.RaycastAll сам вызывает raycastResults.Clear() первой строкой внутри Unity
        let mut ra = [ped as *mut c_void, list as *mut c_void];
        let mut exc: *mut MonoObject = null_mut();
        (mono.runtime_invoke)(m_raycast, es, ra.as_mut_ptr(), &mut exc);
        let size = if exc.is_null() {
            *((list as *const u8).add(off_size) as *const i32)
        } else {
            0
        };
        if size <= 0 {
            return 0;
        }
        let items = *((list as *const u8).add(off_items) as *const *mut MonoObject);
        if items.is_null() {
            return 0;
        }
        let mut rc_opt = self.rc.take();
        let h = if let Some(rc) = rc_opt.as_mut() {
            self.pick_hit_handler(rc, items, size, cache).1
        } else {
            0
        };
        self.rc = rc_opt;
        h
    }

    unsafe fn refine_edges(&mut self, t: &mut Target, sw: f32, sh: f32) {
        let (cx, cy) = t.center();
        let mut cache = HitCache::new();
        if self.hit_handler(cx, cy, &mut cache) != t.key {
            return;
        }
        let span = (sw.max(sh) / 40.0).max(16.0) * 1.5;
        let mut edges = [
            (-1.0f32, 0.0f32, t.x0),
            (1.0, 0.0, t.x1),
            (0.0, -1.0, t.y0),
            (0.0, 1.0, t.y1),
        ];
        for e in edges.iter_mut() {
            let (dx, dy, cur) = *e;
            let start = if dx != 0.0 { cx } else { cy };
            let mut inside = start;
            let limit = if dx != 0.0 { sw } else { sh };
            let mut outside = (cur + (dx + dy) * span).clamp(0.0, limit);
            for _ in 0..6 {
                let mid = (inside + outside) * 0.5;
                let (px, py) = if dx != 0.0 { (mid, cy) } else { (cx, mid) };
                if self.hit_handler(px, py, &mut cache) == t.key {
                    inside = mid;
                } else {
                    outside = mid;
                }
            }
            e.2 = inside;
        }
        let (x0, x1, y0, y1) = (edges[0].2, edges[1].2, edges[2].2, edges[3].2);
        if x1 - x0 > 8.0 && y1 - y0 > 8.0 {
            t.x0 = x0;
            t.x1 = x1;
            t.y0 = y0;
            t.y1 = y1;
        }
    }

    unsafe fn begin_scan(&mut self, sw: f32, sh: f32) -> Option<ScanJob> {
        let es_list = self.ensure_raycast_handles()?;
        // Сетка 40x22 (~48 px шаг на 1080p): попадает во все кнопки/карты MTGA (>=52 px),
        // сокращая число рейкастов в 1.7 раза, а refine_edges доводит края до ~1 px за 24 луча.
        let step = (sw.max(sh) / 40.0).max(16.0);
        Some(ScanJob {
            es_list,
            sw,
            sh,
            step,
            cols: (sw / step) as i32,
            rows: (sh / step) as i32,
            next: 0,
            out: Vec::new(),
            cache: Box::new(HitCache::new()),
            dbg: ScanDbg { want: self.logged_scan < 3, ..Default::default() },
        })
    }

    /// Продолжает скан; с `budget` останавливается по времени. Возвращает `true`, когда экран пройден.
    unsafe fn run_scan(&mut self, job: &mut ScanJob, budget: Option<std::time::Duration>) -> bool {
        let (es, ped, list) = job.es_list;
        let mono = self.mono;
        let Some(mut rc) = self.rc.take() else { return true };
        let t0 = std::time::Instant::now();
        let total = job.cols * job.rows;
        while job.next < total {
            if job.next % 8 == 0 && budget.map(|b| t0.elapsed() >= b).unwrap_or(false) {
                break;
            }
            let (r, c) = (job.next / job.cols, job.next % job.cols);
            job.next += 1;
            let step = job.step;
            let px = (c as f32 + 0.5) * step;
            let py = (r as f32 + 0.5) * step;
            let mut pos = Vec2 { x: px, y: py };
            if rc.off_ped_pos != 0 {
                core::ptr::write_unaligned((ped as *mut u8).add(rc.off_ped_pos) as *mut Vec2, pos);
            } else {
                let mut pa = [&mut pos as *mut Vec2 as *mut c_void];
                invoke_args(mono, rc.m_ped_set_position, ped, &mut pa);
            }
            let mut ra = [ped as *mut c_void, list as *mut c_void];
            let mut exc: *mut MonoObject = null_mut();
            (mono.runtime_invoke)(rc.m_raycast_all, es, ra.as_mut_ptr(), &mut exc);
            if !exc.is_null() {
                job.dbg.exc += 1;
                continue;
            }
            let size = *((list as *const u8).add(rc.off_size) as *const i32);
            if size <= 0 {
                continue;
            }
            job.dbg.hits += 1;
            let items = *((list as *const u8).add(rc.off_items) as *const *mut MonoObject);
            if items.is_null() {
                continue;
            }
            let (top_hit, handler, kind) = self.pick_hit_handler(&mut rc, items, size, &mut job.cache);
            if handler == 0 {
                if job.dbg.want && !top_hit.is_null() && job.dbg.nohandler.len() < 10 && !job.dbg.seen.contains(&(top_hit as usize)) {
                    job.dbg.seen.push(top_hit as usize);
                    job.dbg.nohandler.push(self.describe(&rc, top_hit));
                }
                continue;
            }
            if let Some(t) = job.out.iter_mut().find(|t| t.key == handler) {
                t.x0 = t.x0.min(px);
                t.x1 = t.x1.max(px);
                t.y0 = t.y0.min(py);
                t.y1 = t.y1.max(py);
                t.sx += px;
                t.sy += py;
                t.n += 1;
            } else {
                job.out.push(Target {
                    key: handler,
                    x0: px,
                    y0: py,
                    x1: px,
                    y1: py,
                    sx: px,
                    sy: py,
                    n: 1,
                    kind,
                    class: if kind == 1 { Class::Card } else { Class::Other },
                    view: 0,
                    id: 0,
                });
            }
        }
        self.rc = Some(rc);
        job.next >= total
    }

    unsafe fn finish_scan(&mut self, mut job: ScanJob) -> Vec<Target> {

        if job.dbg.want {
            if let Some(log) = *(&raw const LOG_FN) {
                log(&format!(
                    "фокус-навигация: точек {}x{}, попаданий {}, исключений {}, без обработчика: {}",
                    job.cols,
                    job.rows,
                    job.dbg.hits,
                    job.dbg.exc,
                    job.dbg.nohandler.join(" | ")
                ));
            }
        }
        let (sw, sh, step) = (job.sw, job.sh, job.step);
        let half = step * 0.5;
        let area = sw * sh;
        let mut out = core::mem::take(&mut job.out);
        out.retain(|t| {
            let w = t.x1 - t.x0 + step;
            let h = t.y1 - t.y0 + step;
            w * h < area * 0.42
        });
        for t in out.iter_mut() {
            t.x0 -= half;
            t.y0 -= half;
            t.x1 += half;
            t.y1 += half;
        }
        self.classify(&mut out);
        publish_mag_rects(&out, sw, sh);
        CACHE_DIRTY.store(false, Ordering::Release);
        out
    }

    /// Ближайшая по X карта, которую игра разрешает применить: в руке или на своей половине стола.
    unsafe fn usable_card(&self, ts: &[Target], hand: bool, cx: f32, sh: f32) -> Option<Target> {
        if !self.in_duel() {
            return None;
        }
        let cands = self.cands(ts, sh);
        smart_nav::nearest_usable(&cands, hand, sh * 0.62, cx).map(|i| ts[i])
    }

    unsafe fn publish_nav(&self, res: Option<(f32, f32, f32, f32, f32, f32)>) {
        if let Some((nx, ny, ux0, uy0, uw, uh)) = res {
            let (sw, sh) = self.screen_size();
            if sw > 1.0 && sh > 1.0 {
                write_focus(true, ux0 / sw, 1.0 - (uy0 + uh) / sh, uw / sw, uh / sh);
            }
            RES_NX_BITS.store(nx.to_bits(), Ordering::Relaxed);
            RES_NY_BITS.store(ny.to_bits(), Ordering::Relaxed);
            RES_W_BITS.store(uw.to_bits(), Ordering::Relaxed);
            RES_H_BITS.store(uh.to_bits(), Ordering::Relaxed);
        }
        RES_FOUND.store(res.is_some(), Ordering::Release);
        RES_SEQ.fetch_add(1, Ordering::Release);
    }

    unsafe fn hint_for(&self, t: &Target, sh: f32) -> u8 {
        if !self.in_duel() {
            return 0;
        }
        let one = [*t];
        // Этап спрашиваем у самой карты, а для кнопок и портретов — у карт из кэша
        let stage = if t.kind == 1 { self.stage(&one) } else { self.stage(&self.targets) };
        smart_nav::hint(stage, &self.cands(&one, sh)[0])
    }

    /// Выбранная цель → точка наведения и рамка.
    unsafe fn focus_target(&mut self, mut t: Target, sw: f32, sh: f32) -> (f32, f32, f32, f32, f32, f32) {
        self.refine_edges(&mut t, sw, sh);
        self.smart_key = t.key;
        HINT.store(self.hint_for(&t, sh), Ordering::Relaxed);
        let hand = t.kind == 1 && t.center().1 < sh * HAND_ZONE_TOP;
        RES_KIND.store(if hand { 2 } else { t.kind }, Ordering::Release);
        let (cx, cy) = t.center();
        let pad = 2.0;
        (
            (cx / sw).clamp(0.0, 1.0),
            (1.0 - cy / sh).clamp(0.0, 1.0),
            t.x0 - pad,
            t.y0 - pad,
            t.x1 - t.x0 + pad * 2.0,
            t.y1 - t.y0 + pad * 2.0,
        )
    }

    unsafe fn validate_cached_target(&mut self, t: &Target) -> bool {
        if !self.unity_alive(t.key as *mut MonoObject) {
            return false;
        }
        if self.ensure_raycast_handles().is_none() {
            return false;
        }
        let (cx, cy) = t.center();
        let mut hc = HitCache::new();
        self.hit_handler(cx, cy, &mut hc) == t.key
    }

    unsafe fn pick_for_dir(
        &self,
        targets: &[Target],
        dir: u8,
        cur_kind: u8,
        cx_u: f32,
        cy_u: f32,
        sw: f32,
        sh: f32,
    ) -> Option<Target> {
        let in_duel = self.in_duel();
        match dir {
            DIR_FIRST => {
                let predicted = if in_duel {
                    let cands = self.cands(targets, sh);
                    smart_nav::predict(self.stage(targets), &cands, cx_u, cy_u, true).map(|i| targets[i])
                } else {
                    None
                };
                predicted.or_else(|| pick_target(targets, DIR_NEAREST, cx_u, cy_u, sw, sh))
            }
            DIR_MAIN if in_duel => smart_nav::best_action(&self.cands(targets, sh), 1)
                .map(|i| targets[i])
                .or_else(|| self.pick_named(targets, MAIN_NAMES))
                .or_else(|| pick_main_fallback(targets, sw, sh)),
            DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT if in_duel => {
                let stage = self.stage(targets);
                let cands = self.cands(targets, sh);
                // По руке: сначала карты, которые можно разыграть; если таких нет — все подряд
                let hand = if cur_kind == 2 && !stage.choosing() {
                    let playable = if stage == Stage::Actions { smart_nav::hand_step(&cands, dir, cx_u) } else { None };
                    playable
                        .map(|i| targets[i])
                        .or_else(|| pick_hand_neighbor(targets, dir, cx_u, cy_u, sh))
                } else {
                    None
                };
                hand.or_else(|| smart_nav::step(stage, &cands, dir, cx_u, cy_u, sw, sh).map(|i| targets[i]))
                .or_else(|| pick_wrap(targets, dir, cx_u, cy_u, sw, sh))
            }
            DIR_HOME => self.pick_named(targets, &["nav_home", "homebutton", "home_button"]),
            DIR_MAIN => self
                .pick_named(targets, MAIN_NAMES)
                .or_else(|| pick_main_fallback(targets, sw, sh)),
            DIR_TOPBAR => {
                if self.pick_named(targets, &["nav_home", "nav_decks", "nav_profile"]).is_some() {
                    pick_topbar(targets, cx_u, sw, sh)
                } else if let Some(t) = self.usable_card(targets, cur_kind != 2, cx_u, sh) {
                    // Сначала карта, которой сейчас можно сыграть
                    Some(t)
                } else if cur_kind == 2 {
                    // В матче: повторное нажатие LB из руки мгновенно переносит фокус на своё поле боя (Рука ↔ Стол)!
                    pick_my_battlefield(targets, cx_u, sw, sh)
                        .or_else(|| pick_bottom_row(targets, cx_u, sw, sh))
                } else {
                    pick_bottom_row(targets, cx_u, sw, sh)
                }
            }
            DIR_SHOW => pick_target(targets, DIR_NEAREST, cx_u, cy_u, sw, sh),
            DIR_LEFT | DIR_RIGHT if cur_kind == 2 => {
                // Когда карта в руке подсвечена, MTGA приподнимает её вверх на ~150 px:
                // идём строго по соседним картам руки по X, чтобы не выпрыгивать случайно на земли!
                pick_hand_neighbor(targets, dir, cx_u, cy_u, sh)
                    .or_else(|| pick_target(targets, dir, cx_u, cy_u, sw, sh))
                    .or_else(|| pick_wrap(targets, dir, cx_u, cy_u, sw, sh))
            }
            _ => pick_target(targets, dir, cx_u, cy_u, sw, sh)
                .or_else(|| pick_wrap(targets, dir, cx_u, cy_u, sw, sh)),
        }
    }

    unsafe fn navigate(&mut self, dir: u8, cur_nx: f32, cur_ny: f32) -> Option<(f32, f32, f32, f32, f32, f32)> {
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 {
            return None;
        }
        if self.rc.is_some() {
            let cx_u = cur_nx * sw;
            let cy_u = (1.0 - cur_ny) * sh;
            let cur_kind = RES_KIND.load(Ordering::Acquire);
            let fresh = !CACHE_DIRTY.load(Ordering::Acquire)
                && self
                    .scan_at
                    .map(|t| t.elapsed() < std::time::Duration::from_millis(4500))
                    .unwrap_or(false);
            let arrow = matches!(dir, DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT);
            // Стрелкам хватает и устаревшего кэша: цель перед ответом проверяется рейкастом
            if (fresh || arrow)
                && dir != DIR_NEAREST
                && dir != DIR_FIRST
                && self.scan_size == (sw, sh)
                && !self.targets.is_empty()
            {
                let cached = self.targets.clone();
                if let Some(cand) = self.pick_for_dir(&cached, dir, cur_kind, cx_u, cy_u, sw, sh) {
                    if self.validate_cached_target(&cand) {
                        if !fresh {
                            self.start_scan(MODE_REFRESH, 0, cx_u, cy_u, sw, sh);
                        }
                        return Some(self.focus_target(cand, sw, sh));
                    }
                }
            }
            self.start_scan(MODE_NAV, dir, cx_u, cy_u, sw, sh);
            return None;
        }

        // Упрощённый запасной режим по Selectable
        let corners_arr = self.ensure_corners_array();
        if corners_arr.is_null() {
            return None;
        }
        let first_log = !self.logged_first_nav;
        if first_log {
            self.logged_first_nav = true;
            if let Some(log) = *(&raw const LOG_FN) {
                log(&format!(
                    "фокус-навигация (Selectable): старт dir={} screen={}x{}",
                    dir, sw, sh
                ));
            }
        }
        let arr = self.mono.invoke_no_args(self.m_all_selectables, null_mut());
        if arr.is_null() {
            return None;
        }
        let (Some(arr_len), Some(arr_addr)) = (self.mono.array_length, self.mono.array_addr_with_size) else {
            return None;
        };
        let len = arr_len(arr).min(256);
        let main_cam = self.mono.invoke_no_args(self.m_camera_main, null_mut());

        let mut best_score = f32::MAX;
        let mut best: Option<(f32, f32, f32, f32, f32, f32)> = None;

        for i in 0..len {
            let slot = arr_addr(arr, core::mem::size_of::<*mut MonoObject>() as i32, i) as *const *mut MonoObject;
            if slot.is_null() {
                continue;
            }
            let sel = *slot;
            if !self.unity_alive(sel)
                || !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_active_enabled, sel))
                || !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_interactable, sel))
            {
                continue;
            }
            let tr = self.mono.invoke_no_args(self.m_get_transform, sel);
            if !self.unity_alive(tr) || (self.mono.object_get_class)(tr) != self.cls_rt {
                continue;
            }

            let mut c_args = [corners_arr as *mut c_void];
            invoke_args(self.mono, self.m_get_world_corners, tr, &mut c_args);

            let p0 = *(arr_addr(corners_arr, core::mem::size_of::<Vec3>() as i32, 0) as *const Vec3);
            let p2 = *(arr_addr(corners_arr, core::mem::size_of::<Vec3>() as i32, 2) as *const Vec3);

            let mut render_mode = 0i32;
            let mut cam = if self.unity_alive(main_cam) { main_cam } else { null_mut() };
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
                let r0 = invoke_args(self.mono, self.m_world_to_screen, null_mut(), &mut a0);
                let r2 = invoke_args(self.mono, self.m_world_to_screen, null_mut(), &mut a2);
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

            if uw < 16.0 || uh < 14.0 || uw > sw * 0.78 || uh > sh * 0.78 {
                continue;
            }
            if ux1 < 0.0 || ux0 > sw || uy1 < 0.0 || uy0 > sh {
                continue;
            }

            let cx_n = ((ux0 + ux1) * 0.5 / sw).clamp(0.01, 0.99);
            let cy_n = (1.0 - ((uy0 + uy1) * 0.5 / sh)).clamp(0.01, 0.99);

            let dx = cx_n - cur_nx;
            let dy = cy_n - cur_ny;
            let score = match dir {
                DIR_NEAREST | DIR_SHOW | DIR_FIRST => (dx * dx + dy * dy).sqrt(),
                _ => {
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
                    primary + secondary * 2.4
                }
            };
            if score < best_score {
                best_score = score;
                best = Some((cx_n, cy_n, ux0, uy0, uw, uh));
            }
        }
        RES_KIND.store(0, Ordering::Release);
        best
    }

    unsafe fn find_back_button(&mut self) -> Option<(f32, f32, f32, f32, f32, f32)> {
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 {
            return None;
        }
        let corners_arr = self.ensure_corners_array();
        if corners_arr.is_null() {
            return None;
        }
        let arr = self.mono.invoke_no_args(self.m_all_selectables, null_mut());
        if arr.is_null() {
            return None;
        }
        let (Some(arr_len), Some(arr_addr)) = (self.mono.array_length, self.mono.array_addr_with_size) else {
            return None;
        };
        let len = arr_len(arr).min(256);
        let main_cam = self.mono.invoke_no_args(self.m_camera_main, null_mut());

        let mut best_prio: u8 = 0;
        let mut best: Option<(f32, f32, f32, f32, f32, f32)> = None;

        for i in 0..len {
            let slot = arr_addr(arr, core::mem::size_of::<*mut MonoObject>() as i32, i) as *const *mut MonoObject;
            if slot.is_null() {
                continue;
            }
            let sel = *slot;
            if sel.is_null()
                || !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_active_enabled, sel))
                || !unbox_bool(self.mono, self.mono.invoke_no_args(self.m_is_interactable, sel))
            {
                continue;
            }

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
            if tr.is_null() || (self.mono.object_get_class)(tr) != self.cls_rt {
                continue;
            }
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
                        if !wcam.is_null() {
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
                let r0 = invoke_args(self.mono, self.m_world_to_screen, null_mut(), &mut a0);
                let r2 = invoke_args(self.mono, self.m_world_to_screen, null_mut(), &mut a2);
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

/// Имена классов компонентов, по которым распознаются элементы матча.
const MINOR_CLASSES: &[&[u8]] = &[b"PhaseLadderButton", b"AvatarPhaseIcon", b"ButtonPhaseIcon"];

impl UiState {
    /// Раз в 30 секунд (первые 20 минут) — строка о скорости игры и цене навигации.
    unsafe fn log_perf(&mut self) {
        self.perf.frames += 1;
        if self.perf.frames % 64 != 0 {
            return;
        }
        let now = std::time::Instant::now();
        let since = *self.perf.since.get_or_insert(now);
        let secs = now.duration_since(since).as_secs_f32();
        if secs < 30.0 {
            return;
        }
        let (text_ms, text_calls) = crate::agent::take_text_cost();
        if let Some(log) = *(&raw const LOG_FN) {
            log(&format!(
                "скорость: {:.0} кадр/с, перевод {:.3}% времени ({} строк), навигация {:.2}%, худший кадр навигации {:.1} мс, мышь отброшена {} раз, матч: {}",
                self.perf.frames as f32 / secs,
                text_ms / 10.0 / secs,
                text_calls,
                self.perf.busy.as_secs_f32() / secs * 100.0,
                self.perf.worst.as_secs_f32() * 1000.0,
                crate::touch_win::take_mouse_blocked(),
                self.in_duel()
            ));
        }
        self.perf = Perf { since: Some(now), lines: self.perf.lines + 1, ..Default::default() };
    }

    /// Идёт ли матч: менеджер подсветки обновляется каждый кадр, пока открыта сцена боя.
    fn in_duel(&self) -> bool {
        self.duel
            .as_ref()
            .and_then(|d| d.last_seen)
            .map(|t| t.elapsed() < std::time::Duration::from_millis(1000))
            .unwrap_or(false)
    }

    unsafe fn class_name(&self, obj: *mut MonoObject) -> &'static [u8] {
        let Some(cname) = self.mono.class_get_name else { return b"" };
        if obj.is_null() {
            return b"";
        }
        let nm = cname((self.mono.object_get_class)(obj));
        if nm.is_null() { b"" } else { CStr::from_ptr(nm).to_bytes() }
    }

    /// Первый компонент объекта, чьё имя класса подходит под условие.
    unsafe fn find_comp(&self, go: *mut MonoObject, ok: impl Fn(&[u8]) -> bool) -> *mut MonoObject {
        let (Some(rc), Some(arr_len), Some(arr_addr)) =
            (self.rc.as_ref(), self.mono.array_length, self.mono.array_addr_with_size)
        else {
            return null_mut();
        };
        let mut args = [rc.type_monobehaviour as *mut c_void];
        let comps = invoke_args(self.mono, rc.m_go_get_components, go, &mut args);
        if comps.is_null() {
            return null_mut();
        }
        for i in 0..arr_len(comps).min(64) {
            let c = *(arr_addr(comps, core::mem::size_of::<*mut MonoObject>() as i32, i) as *const *mut MonoObject);
            if !c.is_null() && ok(self.class_name(c)) {
                return c;
            }
        }
        null_mut()
    }

    unsafe fn parent_go(&self, go: *mut MonoObject) -> *mut MonoObject {
        let Some(rc) = self.rc.as_ref() else { return null_mut() };
        let tr = self.mono.invoke_no_args(rc.m_go_get_transform, go);
        if tr.is_null() {
            return null_mut();
        }
        let parent = self.mono.invoke_no_args(rc.m_tr_get_parent, tr);
        if !self.unity_alive(parent) {
            return null_mut();
        }
        self.mono.invoke_no_args(rc.m_comp_get_go, parent)
    }

    /// Важность кнопки `StyledButton` по её модели (`Tag`, `Style`, `Enabled`).
    unsafe fn button_prio(&self, d: &DuelApi, btn: *mut MonoObject) -> u8 {
        if d.off_btn_model == 0 {
            return 2;
        }
        let model = *((btn as *const u8).add(d.off_btn_model) as *const *mut MonoObject);
        if model.is_null() {
            return 0;
        }
        let cls = (self.mono.object_get_class)(model);
        let off = |n: &[u8]| self.mono.field_offset(cls, CStr::from_bytes_with_nul_unchecked(n));
        let (Some(t), Some(s), Some(e)) = (off(b"Tag\0"), off(b"Style\0"), off(b"Enabled\0")) else { return 2 };
        let base = model as *const u8;
        let cancel = off(b"ButtonText\0")
            .map(|o| *(base.add(o) as *const *mut MonoObject))
            .filter(|t| !t.is_null())
            .and_then(|t| {
                let k = self.mono.field_offset((self.mono.object_get_class)(t), CStr::from_bytes_with_nul_unchecked(b"Key\0"))?;
                let key = *((t as *const u8).add(k) as *const *mut MonoString);
                (!key.is_null()).then(|| smart_nav::is_cancel_key(&String::from_utf16_lossy(self.mono.str_slice(key))))
            })
            .unwrap_or(false);
        smart_nav::button_prio(*(base.add(t) as *const i32), *(base.add(s) as *const i32), *base.add(e) != 0, cancel)
    }

    /// Определяет, что за элемент найден сканом: карта, портрет, кнопка решения или второстепенное.
    unsafe fn classify(&self, ts: &mut [Target]) {
        let Some(d) = self.duel.as_ref() else { return };
        if !self.in_duel() {
            return;
        }
        for t in ts.iter_mut() {
            let go = t.key as *mut MonoObject;
            if t.kind == 1 {
                let cdc = self.find_comp(go, |n| n == b"DuelScene_CDC");
                if !cdc.is_null() {
                    t.view = cdc as usize;
                    t.id = unbox_i32(self.mono, self.mono.invoke_no_args(d.m_cdc_id, cdc)) as u32;
                }
                continue;
            }
            let mut cur = go;
            for _ in 0..8 {
                if !self.unity_alive(cur) {
                    break;
                }
                let c = self.find_comp(cur, |n| {
                    n == b"StyledButton" || n == b"PromptButton" || n == b"DuelScene_AvatarView" || MINOR_CLASSES.contains(&n)
                });
                if !c.is_null() {
                    match self.class_name(c) {
                        b"StyledButton" => t.class = Class::Action(self.button_prio(d, c)),
                        b"PromptButton" => t.class = Class::Action(2),
                        b"DuelScene_AvatarView" => {
                            t.class = Class::Avatar;
                            t.view = c as usize;
                            t.id = unbox_i32(self.mono, self.mono.invoke_no_args(d.m_avatar_id, c)) as u32;
                        }
                        _ => t.class = Class::Minor,
                    }
                    break;
                }
                cur = self.parent_go(cur);
            }
        }
        // Кнопка друзей, счётчик стопки и шестерёнка видны всегда, но к вопросу игры не относятся
        let (sw, sh) = self.screen_size();
        for t in ts.iter_mut().filter(|t| t.class == Class::Other && t.kind != 1) {
            let (x, y) = t.center();
            let corner = x > sw * 0.96 && y > sh * 0.92;
            if corner || matches!(self.name_of(t.key as *mut MonoObject).as_str(), "Hitbox" | "CdcStackCounterPrefab(Clone)") {
                t.class = Class::Minor;
            }
        }
        // Портрет и счётчик жизней — один и тот же игрок: в приоритете оставляем самый крупный элемент
        for i in 0..ts.len() {
            if ts[i].class != Class::Avatar {
                continue;
            }
            let area = |t: &Target| (t.x1 - t.x0) * (t.y1 - t.y0);
            let smaller = ts.iter().enumerate().any(|(j, o)| {
                j != i
                    && o.class == Class::Avatar
                    && o.view == ts[i].view
                    && (area(o) > area(&ts[i]) || (area(o) == area(&ts[i]) && j < i))
            });
            if smaller {
                ts[i].class = Class::Minor;
            }
        }
    }

    /// Свежая подсветка цели: по снимку вопроса игры, а для окон выбора карт — по самой карте.
    unsafe fn highlight_of(&self, d: &DuelApi, t: &Target) -> u8 {
        if t.id != 0 {
            if let Some(&(_, h)) = d.marks.iter().find(|(id, _)| *id == t.id) {
                return h;
            }
        }
        // Пока действует временная подсветка от наведения, значение на самой карте вопроса не отражает
        if d.user_active || t.view == 0 || !self.unity_alive(t.view as *mut MonoObject) {
            return smart_nav::HL_NONE;
        }
        let base = t.view as *const u8;
        let v = match t.class {
            Class::Card if d.off_cdc_hl != 0 => *(base.add(d.off_cdc_hl) as *const i32),
            Class::Avatar if d.off_avatar_sys != 0 => {
                let sys = *(base.add(d.off_avatar_sys) as *const *mut MonoObject);
                if sys.is_null() {
                    return smart_nav::HL_NONE;
                }
                let cls = (self.mono.object_get_class)(sys);
                match self.mono.field_offset(cls, CStr::from_bytes_with_nul_unchecked(b"_currentHighlightType\0")) {
                    Some(o) => *((sys as *const u8).add(o) as *const i32),
                    None => 0,
                }
            }
            _ => 0,
        };
        if (0..=11).contains(&v) { v as u8 } else { smart_nav::HL_NONE }
    }

    /// Земля ли это. Спрашиваем только подсвеченные карты руки, поэтому вызовов единицы.
    unsafe fn is_land(&self, t: &Target) -> bool {
        let Some(d) = self.duel.as_ref() else { return false };
        if t.view == 0 || d.m_cdc_model.is_null() {
            return false;
        }
        let model = self.mono.invoke_no_args(d.m_cdc_model, t.view as *mut MonoObject);
        if model.is_null() {
            return false;
        }
        let cls = (self.mono.object_get_class)(model);
        [&b"get_IsLandButNotBasic\0"[..], &b"get_IsBasicLand\0"[..]].iter().any(|n| {
            let m = find_method(self.mono, cls, n, 0);
            !m.is_null() && unbox_bool(self.mono, self.mono.invoke_no_args(m, model))
        })
    }

    unsafe fn cands(&self, ts: &[Target], sh: f32) -> Vec<Cand> {
        ts.iter()
            .map(|t| {
                let (x, y) = t.center();
                let hl = self.duel.as_ref().map(|d| self.highlight_of(d, t)).unwrap_or(0);
                let hand = t.kind == 1 && y < sh * HAND_ZONE_TOP;
                Cand {
                    x,
                    y,
                    x0: t.x0,
                    y0: t.y0,
                    x1: t.x1,
                    y1: t.y1,
                    class: t.class,
                    hl,
                    hand,
                    land: hand && t.class == Class::Card && hl == smart_nav::HL_HOT && self.is_land(t),
                }
            })
            .collect()
    }

    /// Имя текущего «рабочего процесса» игры (`SelectTargetsWorkflow`, `ActionsAvailableWorkflow`, …).
    unsafe fn workflow_name(&self, ts: &[Target]) -> Option<&'static [u8]> {
        let d = self.duel.as_ref()?;
        let card = ts.iter().find(|t| t.kind == 1 && self.unity_alive(t.key as *mut MonoObject))?;
        let input = self.find_comp(card.key as *mut MonoObject, |n| n == b"CardInput");
        if input.is_null() {
            return None;
        }
        let gm = self.mono.invoke_no_args(d.m_input_gm, input);
        if !self.unity_alive(gm) {
            return None;
        }
        Some(self.class_name(self.mono.invoke_no_args(d.m_gm_interaction, gm)))
    }

    unsafe fn stage(&self, ts: &[Target]) -> Stage {
        match self.workflow_name(ts) {
            // Без карт на экране спросить игру не у кого: остаются окна выбора и кнопки
            // А если нет и кнопок — это заставка перед матчем, решать ещё нечего
            None if !ts.iter().any(|t| matches!(t.class, Class::Action(p) if p >= 1)) => Stage::Idle,
            None => Stage::Choose,
            Some(n) => smart_nav::stage_of(core::str::from_utf8(n).unwrap_or("?")),
        }
    }

    unsafe fn start_scan(&mut self, mode: u8, dir: u8, cx: f32, cy: f32, sw: f32, sh: f32) {
        self.job = self.begin_scan(sw, sh).map(|scan| SmartJob { scan, mode, dir, cx, cy, frames: 0 });
    }

    unsafe fn log_scan(&mut self, targets: &[Target], frames: u32, sw: f32, sh: f32) {
        if self.logged_scan >= 3 {
            return;
        }
        self.logged_scan += 1;
        let Some(log) = *(&raw const LOG_FN) else { return };
        let mut names = String::new();
        for t in targets.iter().take(40) {
            let (cx, cy) = t.center();
            names += &format!(" [{} @{:.0},{:.0}]", self.name_of(t.key as *mut MonoObject), cx, sh - cy);
        }
        log(&format!("фокус-навигация: скан {}x{} за {} кадров, целей {}:{}", sw, sh, frames, targets.len(), names));
    }

    unsafe fn start_smart(&mut self, mode: u8) {
        self.job = None;
        let (sw, sh) = self.screen_size();
        if sw < 64.0 || sh < 64.0 || self.rc.is_none() || !self.in_duel() {
            return finish_smart(None);
        }
        let cx = f32::from_bits(SMART_CX.load(Ordering::Relaxed)) * sw;
        let cy = (1.0 - f32::from_bits(SMART_CY.load(Ordering::Relaxed))) * sh;
        if mode == SMART_VERIFY {
            let mut hc = HitCache::new();
            if self.ensure_raycast_handles().is_some() && self.hit_handler(cx, cy, &mut hc) == self.smart_key {
                finish_smart(None);
                // «Без атак» появляется с анимацией, уже после первого скана, — дочитываем экран,
                // чтобы первое же нажатие стрелки знало о второй кнопке
                let buttons = self.targets.iter().filter(|t| matches!(t.class, Class::Action(p) if p >= 1)).count();
                if buttons < 2 && self.stage(&self.targets) == Stage::Attack {
                    self.start_scan(MODE_REFRESH, 0, cx, cy, sw, sh);
                }
                return;
            }
        } else if self.workflow_name(&self.targets).is_some() {
            let stage = self.stage(&self.targets);
            publish_stage(stage);
            if stage == Stage::Idle || (mode == SMART_CHOOSE_ONLY && !stage.choosing()) {
                // Решать нечего — экран не сканируем вовсе
                return finish_smart(None);
            }
        }
        match self.begin_scan(sw, sh) {
            Some(scan) => self.job = Some(SmartJob { scan, mode, dir: 0, cx, cy, frames: 0 }),
            None => finish_smart(None),
        }
    }

    unsafe fn continue_smart(&mut self) {
        let Some(mut job) = self.job.take() else { return };
        // Сцена сменилась посреди скана — результат уже не нужен
        if self.ensure_raycast_handles() != Some(job.scan.es_list) {
            match job.mode {
                MODE_NAV => self.publish_nav(None),
                MODE_REFRESH => {}
                _ => finish_smart(None),
            }
            return;
        }
        job.frames += 1;
        let slice = if job.mode == MODE_NAV { NAV_SLICE } else { SCAN_SLICE };
        if !self.run_scan(&mut job.scan, Some(slice)) {
            self.job = Some(job);
            return;
        }
        let SmartJob { scan, mode, dir, cx, cy, frames } = job;
        let (sw, sh) = (scan.sw, scan.sh);
        let targets = self.finish_scan(scan);
        self.targets = targets.clone();
        self.scan_at = Some(std::time::Instant::now());
        self.scan_size = (sw, sh);
        if mode == MODE_REFRESH {
            return;
        }
        if mode == MODE_NAV {
            let kind = RES_KIND.load(Ordering::Acquire);
            let res = self.pick_for_dir(&targets, dir, kind, cx, cy, sw, sh).map(|t| self.focus_target(t, sw, sh));
            self.log_scan(&targets, frames, sw, sh);
            return self.publish_nav(res);
        }

        let stage = self.stage(&targets);
        publish_stage(stage);
        let cands = self.cands(&targets, sh);
        let pick = if mode == SMART_CHOOSE_ONLY && !stage.choosing() {
            None
        } else {
            smart_nav::predict(stage, &cands, cx, cy, SMART_STAY.load(Ordering::Relaxed))
        };
        self.log_smart(stage, &targets, &cands, pick, frames);
        let hint = pick.map(|i| smart_nav::hint(stage, &cands[i])).unwrap_or(0);
        let Some(mut t) = pick.map(|i| targets[i]) else { return finish_smart(None) };
        self.refine_edges(&mut t, sw, sh);
        self.smart_key = t.key;
        let (x, y) = t.center();
        let pad = 2.0;
        finish_smart(Some(SmartPick {
            nx: (x / sw).clamp(0.0, 1.0),
            ny: (1.0 - y / sh).clamp(0.0, 1.0),
            frame: [
                (t.x0 - pad) / sw,
                1.0 - (t.y1 + pad) / sh,
                (t.x1 - t.x0 + pad * 2.0) / sw,
                (t.y1 - t.y0 + pad * 2.0) / sh,
            ],
            kind: if t.kind == 1 && y < sh * HAND_ZONE_TOP { 2 } else { t.kind },
            hint,
        }));
    }

    /// Первые 150 предсказаний пишем в журнал: по нему видно, что игра подсветила и что выбрал агент.
    unsafe fn log_smart(&mut self, stage: Stage, ts: &[Target], cs: &[Cand], pick: Option<usize>, frames: u32) {
        if self.logged_smart >= 150 {
            return;
        }
        self.logged_smart += 1;
        let Some(log) = *(&raw const LOG_FN) else { return };
        let wf = String::from_utf8_lossy(self.workflow_name(ts).unwrap_or(b"?")).into_owned();
        let mut list = String::new();
        for (i, (t, c)) in ts.iter().zip(cs).enumerate().take(40) {
            let mark = match (pick == Some(i), c.land) {
                (true, true) => "=>земля",
                (true, false) => "=>",
                _ => "",
            };
            list += &format!(" {}[{} {:?} hl={}]", mark, self.name_of(t.key as *mut MonoObject), c.class, c.hl);
        }
        log(&format!("предсказание: {} {:?}, кадров {}, целей {}:{}", wf, stage, frames, ts.len(), list));
    }
}

impl DuelApi {
    unsafe fn dict_raw(&mut self, mono: &MonoApi, dict: *mut MonoObject) -> Option<(*mut MonoObject, usize)> {
        if dict.is_null() {
            return None;
        }
        if self.off_dict.0 == 0 {
            let cls = (mono.object_get_class)(dict);
            self.off_dict = (
                mono.field_offset(cls, CStr::from_bytes_with_nul_unchecked(b"_entries\0"))?,
                mono.field_offset(cls, CStr::from_bytes_with_nul_unchecked(b"_count\0"))?,
            );
        }
        let base = dict as *const u8;
        let entries = *(base.add(self.off_dict.0) as *const *mut MonoObject);
        let count = *(base.add(self.off_dict.1) as *const i32);
        Some((entries, count.clamp(0, 1000) as usize))
    }

    /// Снимок подсветки текущего вопроса. Возвращает `true`, если набор целей изменился.
    unsafe fn snapshot(&mut self, mono: &MonoApi, hm: *mut MonoObject) -> bool {
        let field = |off: usize| *((hm as *const u8).add(off) as *const *mut MonoObject);
        let (by_id, user, browser) = (field(self.off_hm_by_id), field(self.off_hm_user), field(self.off_hm_browser));
        self.user_active = self.dict_raw(mono, user).map(|(_, n)| n > 0).unwrap_or(false);
        let browser_n = self.dict_raw(mono, browser).map(|(_, n)| n).unwrap_or(0);
        self.marks.clear();
        let mut sig = browser_n as u64;
        if let (Some((entries, n)), Some(addr), Some(len), Some(elem), Some(esize)) = (
            self.dict_raw(mono, by_id),
            mono.array_addr_with_size,
            mono.array_length,
            mono.class_get_element_class,
            mono.class_array_element_size,
        ) {
            // Entry { int hashCode; int next; uint key; HighlightType value } = 16 байт
            if n > 0 && !entries.is_null() && esize(elem((mono.object_get_class)(entries))) == 16 {
                for i in 0..n.min(len(entries)) {
                    let e = addr(entries, 16, i) as *const i32;
                    let (hash, key, val) = (*e, *e.add(2) as u32, *e.add(3));
                    if hash >= 0 && (0..=11).contains(&val) {
                        self.marks.push((key, val as u8));
                        let x = ((key as u64) << 8 | val as u64).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                        sig = sig.wrapping_add(x ^ (x >> 29));
                    }
                }
            }
        }
        let changed = sig != self.sig;
        self.sig = sig;
        changed
    }
}

unsafe fn build_duel_api(mono: &'static MonoApi, log: fn(&str)) -> Option<DuelApi> {
    let cls = |ns: &[u8], n: &[u8]| {
        mono.find_class(CStr::from_bytes_with_nul_unchecked(ns), CStr::from_bytes_with_nul_unchecked(n))
    };
    let off = |c: *mut MonoClass, n: &[u8]| mono.field_offset(c, CStr::from_bytes_with_nul_unchecked(n)).unwrap_or(0);
    let c_cdc = cls(b"\0", b"BASE_CDC\0");
    let c_avatar = cls(b"\0", b"DuelScene_AvatarView\0");
    let c_hm = cls(b"Wotc.Mtga.DuelScene\0", b"HighlightManager\0");
    let d = DuelApi {
        m_cdc_id: find_method(mono, c_cdc, b"get_InstanceId\0", 0),
        m_cdc_model: find_method(mono, c_cdc, b"get_Model\0", 0),
        m_avatar_id: find_method(mono, c_avatar, b"get_InstanceId\0", 0),
        m_input_gm: find_method(mono, cls(b"\0", b"CardInput\0"), b"get_GameManager\0", 0),
        m_gm_interaction: find_method(mono, cls(b"\0", b"GameManager\0"), b"get_CurrentInteraction\0", 0),
        off_cdc_hl: off(c_cdc, b"_mostRecentHighlight\0"),
        off_avatar_sys: off(c_avatar, b"_highlightSystem\0"),
        off_btn_model: off(cls(b"\0", b"StyledButton\0"), b"_model\0"),
        off_hm_by_id: off(c_hm, b"_highlightsById\0"),
        off_hm_user: off(c_hm, b"_userHighlights\0"),
        off_hm_browser: off(c_hm, b"_browserHighlights\0"),
        off_hm_dirty: off(c_hm, b"_dirty\0"),
        off_dict: (0, 0),
        marks: Vec::with_capacity(64),
        user_active: false,
        sig: 0,
        last_seen: None,
    };
    if d.m_cdc_id.is_null()
        || d.m_input_gm.is_null()
        || d.m_gm_interaction.is_null()
        || d.off_hm_by_id == 0
        || d.off_hm_user == 0
        || d.off_hm_browser == 0
        || d.off_hm_dirty == 0
    {
        log("предсказание целей: классы матча изменились — работает обычная навигация");
        return None;
    }
    Some(d)
}

/// `HighlightManager.UpdateHighlights` вызывается каждый кадр матча, но работает только при `_dirty`;
/// вне изменений наша добавка — одно чтение поля и отметка времени.
unsafe fn install_highlight_hook(st: &mut UiState, log: fn(&str)) {
    let mono = st.mono;
    let cls = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"Wotc.Mtga.DuelScene\0"),
        CStr::from_bytes_with_nul_unchecked(b"HighlightManager\0"),
    );
    let m = find_method(mono, cls, b"UpdateHighlights\0", 2);
    let ptr = if m.is_null() { null_mut() } else { (mono.compile_method)(m) };
    let res = if ptr.is_null() {
        Err("метод не найден".to_string())
    } else {
        Detour::new(ptr as *const (), hook_hl_update as *const ()).and_then(|d| {
            *(&raw mut ORIG_HL_UPDATE) = d.trampoline() as usize;
            d.enable()?;
            *(&raw mut DETOUR_HL_UPDATE) = Some(d);
            Ok(())
        })
    };
    match res {
        Ok(()) => log("предсказание целей: подключено (подсветка игры, без опроса)"),
        Err(e) => {
            st.duel = None;
            log(&format!("предсказание целей: выключено ({})", e));
        }
    }
}

/// Каждый вопрос игры проходит через `WorkflowBase.ApplyInteraction`, каждое окно — через `BrowserManager.OpenBrowser`.
/// Ловим эти события, а не опрашиваем: у многих вопросов («Да / Нет», цвет, стартовая рука) подсветки нет вовсе.
unsafe fn install_question_hooks(mono: &'static MonoApi, log: fn(&str)) {
    let code = |ns: &[u8], c: &[u8], m: &[u8], argc: i32| {
        let cls = mono.find_class(CStr::from_bytes_with_nul_unchecked(ns), CStr::from_bytes_with_nul_unchecked(c));
        let m = find_method(mono, cls, m, argc);
        if m.is_null() { null_mut() } else { (mono.compile_method)(m) }
    };
    let set = |ptr: *mut c_void, hook: *const (), orig: *mut usize, slot: *mut Option<Detour>| -> Result<(), String> {
        if ptr.is_null() {
            return Err("метод не найден".into());
        }
        let d = Detour::new(ptr as *const (), hook)?;
        *orig = d.trampoline() as usize;
        d.enable()?;
        *slot = Some(d);
        Ok(())
    };
    let q = set(
        code(b"Wotc.Mtga.DuelScene.Interactions\0", b"WorkflowBase\0", b"ApplyInteraction\0", 0),
        hook_question as *const (),
        &raw mut ORIG_QUESTION,
        &raw mut DETOUR_QUESTION,
    );
    let w = set(
        code(b"Wotc.Mtga.DuelScene.Browsers\0", b"BrowserManager\0", b"OpenBrowser\0", 1),
        hook_opening as *const (),
        &raw mut ORIG_OPENING,
        &raw mut DETOUR_OPENING,
    );
    let show = |r: &Result<(), String>| r.as_ref().err().cloned().unwrap_or_else(|| "ок".into());
    log(&format!("вопросы игры: решения — {}, окна — {}", show(&q), show(&w)));
}

unsafe extern "C" fn hook_question(this: *mut MonoObject) {
    let orig: unsafe extern "C" fn(*mut MonoObject) = core::mem::transmute(*(&raw const ORIG_QUESTION));
    orig(this);
    CACHE_DIRTY.store(true, Ordering::Release);
    PROMPT_GEN.fetch_add(1, Ordering::Release);
}

unsafe extern "C" fn hook_opening(this: *mut MonoObject, provider: *mut MonoObject) -> *mut MonoObject {
    let orig: unsafe extern "C" fn(*mut MonoObject, *mut MonoObject) -> *mut MonoObject =
        core::mem::transmute(*(&raw const ORIG_OPENING));
    let res = orig(this, provider);
    CACHE_DIRTY.store(true, Ordering::Release);
    OPENING_GEN.fetch_add(1, Ordering::Release);
    res
}

unsafe extern "C" fn hook_hl_update(this: *mut MonoObject, cards: *mut MonoObject, avatars: *mut MonoObject) {
    let orig: unsafe extern "C" fn(*mut MonoObject, *mut MonoObject, *mut MonoObject) =
        core::mem::transmute(*(&raw const ORIG_HL_UPDATE));
    if let Some(st) = (*(&raw mut STATE)).as_mut() {
        let mono = st.mono;
        if let (Some(d), false) = (st.duel.as_mut(), this.is_null()) {
            d.last_seen = Some(std::time::Instant::now());
            DUEL_SEEN_MS.store(crate::touch_win::monotonic_ms().max(1), Ordering::Relaxed);
            if *(this as *const u8).add(d.off_hm_dirty) != 0 && d.snapshot(mono, this) {
                CACHE_DIRTY.store(true, Ordering::Release);
                PROMPT_GEN.fetch_add(1, Ordering::Release);
            }
        }
    }
    orig(this, cards, avatars);
}

/// Двухступенчатый выбор соседа: сначала узкий конус по оси (2.2), а если в нём пусто —
/// широкий конус (6.5), чтобы фокус никогда не застревал на отдельно стоящих угловых кнопках («Играть», пас, портрет).
fn pick_target(ts: &[Target], dir: u8, cx: f32, cy: f32, sw: f32, sh: f32) -> Option<Target> {
    let diag = (sw * sw + sh * sh).sqrt().max(1.0);
    if dir == DIR_NEAREST {
        return ts
            .iter()
            .min_by(|a, b| {
                let (ax, ay) = a.center();
                let (bx, by) = b.center();
                let da = (ax - cx).hypot(ay - cy);
                let db = (bx - cx).hypot(by - cy);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .copied();
    }

    for &(cone_ratio, sec_weight) in &[(2.2f32, 2.0f32), (6.5f32, 3.6f32)] {
        let mut best: Option<(f32, Target)> = None;
        for t in ts {
            let inside = cx >= t.x0 && cx <= t.x1 && cy >= t.y0 && cy <= t.y1;
            if inside {
                continue;
            }
            let (tx, ty) = t.center();
            let dx = (tx - cx) / diag;
            let dy = (ty - cy) / diag;
            let (primary, secondary) = match dir {
                DIR_UP => (dy, dx.abs()),
                DIR_DOWN => (-dy, dx.abs()),
                DIR_LEFT => (-dx, dy.abs()),
                DIR_RIGHT => (dx, dy.abs()),
                _ => return None,
            };
            if primary <= 0.004 || secondary > primary * cone_ratio {
                continue;
            }
            let score = primary + secondary * sec_weight;
            if best.map(|(b, _)| score < b).unwrap_or(true) {
                best = Some((score, *t));
            }
        }
        if let Some((_, found)) = best {
            return Some(found);
        }
    }
    None
}

unsafe fn build_raycast_api(
    mono: &'static MonoApi,
    cls_es: *mut MonoClass,
    cls_go: *mut MonoClass,
    cls_tr: *mut MonoClass,
    cls_comp: *mut MonoClass,
    log: fn(&str),
) -> Option<RaycastApi> {
    let (Some(from_type), Some(_), Some(get_ty), Some(ty_obj)) = (
        mono.class_from_mono_type,
        mono.class_is_assignable_from,
        mono.class_get_type,
        mono.type_get_object,
    ) else {
        log("фокус-навигация: нет mono_class_from_mono_type / is_assignable_from — рейкаст выключен");
        return None;
    };
    let es_ns = CStr::from_bytes_with_nul_unchecked(b"UnityEngine.EventSystems\0");
    let ui_ns = CStr::from_bytes_with_nul_unchecked(b"UnityEngine.UI\0");
    let m_raycast_all = find_method(mono, cls_es, b"RaycastAll\0", 2);
    let m_es_current = find_method(mono, cls_es, b"get_current\0", 0);
    let cls_ped = mono.find_class(es_ns, CStr::from_bytes_with_nul_unchecked(b"PointerEventData\0"));
    if m_raycast_all.is_null() || m_es_current.is_null() || cls_ped.is_null() {
        log("фокус-навигация: нет EventSystem.RaycastAll / PointerEventData");
        return None;
    }
    let sig = (mono.method_signature)(m_raycast_all);
    let mut it: *mut c_void = null_mut();
    let _p0 = (mono.signature_get_params)(sig, &mut it);
    let p1 = (mono.signature_get_params)(sig, &mut it);
    let cls_list = if p1.is_null() { null_mut() } else { from_type(p1) };
    let m_list_ctor = find_method(mono, cls_list, b".ctor\0", 0);
    let off_items = mono.field_offset(cls_list, CStr::from_bytes_with_nul_unchecked(b"_items\0"));
    let off_size = mono.field_offset(cls_list, CStr::from_bytes_with_nul_unchecked(b"_size\0"));
    let (Some(off_items), Some(off_size)) = (off_items, off_size) else {
        log("фокус-навигация: не разобран List<RaycastResult>");
        return None;
    };
    if m_list_ctor.is_null() {
        log("фокус-навигация: нет List<RaycastResult>.ctor");
        return None;
    }

    let mut m_go_get_components = null_mut();
    let mut iter: *mut c_void = null_mut();
    loop {
        let m = (mono.class_get_methods)(cls_go, &mut iter);
        if m.is_null() {
            break;
        }
        let nm = (mono.method_get_name)(m);
        if nm.is_null() || CStr::from_ptr(nm).to_bytes() != b"GetComponents" {
            continue;
        }
        let sg = (mono.method_signature)(m);
        if sg.is_null() || (mono.signature_get_param_count)(sg) != 1 {
            continue;
        }
        let mut pit: *mut c_void = null_mut();
        let p = (mono.signature_get_params)(sg, &mut pit);
        if !p.is_null() && (mono.type_get_type)(p) == 0x12 {
            m_go_get_components = m;
            break;
        }
    }
    let cls_mb = mono.find_class(
        CStr::from_bytes_with_nul_unchecked(b"UnityEngine\0"),
        CStr::from_bytes_with_nul_unchecked(b"MonoBehaviour\0"),
    );
    let dom = mono.domain();
    let type_mb = if cls_mb.is_null() || dom.is_null() {
        null_mut()
    } else {
        ty_obj(dom, get_ty(cls_mb))
    };
    let cls_i_click = mono.find_class(es_ns, CStr::from_bytes_with_nul_unchecked(b"IPointerClickHandler\0"));
    let cls_i_down = mono.find_class(es_ns, CStr::from_bytes_with_nul_unchecked(b"IPointerDownHandler\0"));
    let cls_i_up = mono.find_class(es_ns, CStr::from_bytes_with_nul_unchecked(b"IPointerUpHandler\0"));
    let cls_scroll_rect = mono.find_class(ui_ns, CStr::from_bytes_with_nul_unchecked(b"ScrollRect\0"));

    let api = RaycastApi {
        m_es_current,
        m_raycast_all,
        cls_ped,
        m_ped_ctor: find_method(mono, cls_ped, b".ctor\0", 1),
        m_ped_set_position: find_method(mono, cls_ped, b"set_position\0", 1),
        off_ped_pos: mono
            .field_offset(cls_ped, CStr::from_bytes_with_nul_unchecked(b"<position>k__BackingField\0"))
            .unwrap_or(0),
        cls_list,
        m_list_ctor,
        off_items,
        off_size,
        m_go_get_transform: find_method(mono, cls_go, b"get_transform\0", 0),
        m_go_get_components,
        m_tr_get_parent: find_method(mono, cls_tr, b"get_parent\0", 0),
        m_comp_get_go: find_method(mono, cls_comp, b"get_gameObject\0", 0),
        cls_i_click,
        cls_i_down,
        cls_i_up,
        cls_scroll_rect,
        type_monobehaviour: type_mb,
        rr_elem_size: 0,
        h_ped: 0,
        h_list: 0,
        h_es: 0,
    };
    if api.m_ped_ctor.is_null()
        || api.m_ped_set_position.is_null()
        || api.m_go_get_transform.is_null()
        || api.m_go_get_components.is_null()
        || api.m_tr_get_parent.is_null()
        || api.m_comp_get_go.is_null()
        || type_mb.is_null()
        || (cls_i_click.is_null() && cls_i_down.is_null())
    {
        log("фокус-навигация: не найдены методы GameObject/Transform/PointerEventData");
        return None;
    }
    (mono.gchandle_new)(type_mb, 0);
    Some(api)
}

const MAIN_NAMES: &[&str] = &[
    "mainbutton", "continue", "done", "submit", "confirm", "accept", "promptbutton", "endturn",
    "passbutton", "next", "play", "claim", "collect", "openpack", "ok_button", "okbutton",
];
const BACK_NAMES: &[&str] = &[
    "backbutton", "back_button", "btn_back", "closebutton", "close_button", "btn_close", "exitbutton",
    "cancelbutton", "cancel_button", "nav_back", "close", "back", "cancel", "exit",
];

fn pick_main_fallback(ts: &[Target], sw: f32, sh: f32) -> Option<Target> {
    ts.iter()
        .filter(|t| (t.x1 - t.x0) < sw * 0.3 && (t.y1 - t.y0) < sh * 0.25)
        .filter(|t| t.center().1 < sh * 0.3 && t.center().0 > sw * 0.6)
        .max_by(|a, b| {
            let sa = a.center().0 / sw - a.center().1 / sh;
            let sb = b.center().0 / sw - b.center().1 / sh;
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
}

fn pick_topbar(ts: &[Target], cx: f32, _sw: f32, sh: f32) -> Option<Target> {
    ts.iter()
        .filter(|t| t.center().1 > sh * 0.88)
        .min_by(|a, b| {
            (a.center().0 - cx)
                .abs()
                .partial_cmp(&(b.center().0 - cx).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
}

fn pick_wrap(ts: &[Target], dir: u8, cx: f32, cy: f32, sw: f32, sh: f32) -> Option<Target> {
    let band_y = sh * 0.08;
    let band_x = sw * 0.08;
    let inside = |t: &Target| cx >= t.x0 && cx <= t.x1 && cy >= t.y0 && cy <= t.y1;
    let row = ts
        .iter()
        .filter(|t| !inside(t) && (t.center().1 - cy).abs() < band_y.max((t.y1 - t.y0) * 0.5));
    let col = ts
        .iter()
        .filter(|t| !inside(t) && (t.center().0 - cx).abs() < band_x.max((t.x1 - t.x0) * 0.5));
    let cmp = |a: f32, b: f32| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    match dir {
        DIR_RIGHT => row.min_by(|a, b| cmp(a.center().0, b.center().0)).copied(),
        DIR_LEFT => row.max_by(|a, b| cmp(a.center().0, b.center().0)).copied(),
        DIR_UP => col.min_by(|a, b| cmp(a.center().1, b.center().1)).copied(),
        DIR_DOWN => col.max_by(|a, b| cmp(a.center().1, b.center().1)).copied(),
        _ => None,
    }
}

fn pick_bottom_row(ts: &[Target], cx: f32, sw: f32, sh: f32) -> Option<Target> {
    // Сначала ищем именно карты в руке (kind == 1), а если их нет — любой элемент нижнего ряда
    let hand_card = ts
        .iter()
        .filter(|t| t.kind == 1 && t.center().1 < sh * HAND_ZONE_TOP)
        .min_by(|a, b| {
            (a.center().0 - cx)
                .abs()
                .partial_cmp(&(b.center().0 - cx).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied();
    if hand_card.is_some() {
        return hand_card;
    }
    ts.iter()
        .filter(|t| t.center().1 < sh * HAND_ZONE_TOP && (t.x1 - t.x0) < sw * 0.25)
        .min_by(|a, b| {
            (a.center().0 - cx)
                .abs()
                .partial_cmp(&(b.center().0 - cx).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
}

/// Соседняя карта в руке строго по X (не даёт приподнятой от наведения карте перескочить на земли).
fn pick_hand_neighbor(ts: &[Target], dir: u8, cx: f32, cy: f32, sh: f32) -> Option<Target> {
    let inside = |t: &Target| cx >= t.x0 && cx <= t.x1 && cy >= t.y0 && cy <= t.y1;
    let hand_cards = ts
        .iter()
        .filter(|t| t.kind == 1 && t.center().1 < sh * HAND_ZONE_TOP && !inside(t));
    let cmp = |a: f32, b: f32| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    match dir {
        DIR_RIGHT => hand_cards
            .filter(|t| t.center().0 > cx + 10.0)
            .min_by(|a, b| cmp(a.center().0, b.center().0))
            .copied(),
        DIR_LEFT => hand_cards
            .filter(|t| t.center().0 < cx - 10.0)
            .max_by(|a, b| cmp(a.center().0, b.center().0))
            .copied(),
        _ => None,
    }
}

/// Ближайший перманент на своём поле боя (для мгновенного переключения Рука ↔ Поле по LB в матче).
fn pick_my_battlefield(ts: &[Target], cx: f32, sw: f32, sh: f32) -> Option<Target> {
    let my_cards = ts
        .iter()
        .filter(|t| t.kind == 1 && t.center().1 >= sh * HAND_ZONE_TOP && t.center().1 <= sh * 0.62)
        .min_by(|a, b| {
            let da = (a.center().0 - cx).abs() + (a.center().1 - sh * 0.44).abs() * 0.6;
            let db = (b.center().0 - cx).abs() + (b.center().1 - sh * 0.44).abs() * 0.6;
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied();
    if my_cards.is_some() {
        return my_cards;
    }
    ts.iter()
        .filter(|t| {
            t.center().1 >= sh * HAND_ZONE_TOP
                && t.center().1 <= sh * 0.62
                && (t.x1 - t.x0) < sw * 0.30
        })
        .min_by(|a, b| {
            (a.center().0 - cx)
                .abs()
                .partial_cmp(&(b.center().0 - cx).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
}
