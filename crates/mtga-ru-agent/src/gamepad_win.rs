//! Геймпад для MTG Arena (ROG Ally / Steam Deck / Xbox / DualSense) — консольное управление без всплывающей мыши:
//!
//! - **Левый стик** и **Крестовина (D-Pad)**: быстрая консольная навигация **золотой рамкой** по картам в руке,
//!   существам/землям на столе и кнопкам меню (`focus_ui`). Системный курсор мыши полностью скрыт!
//!   Лёгкий наклон левого стика — спокойный шаг, полный наклон — быстрый пролёт по руке/колоде.
//! - **Удержание `A` + Левый стик (или крестовина)**: плавное перетаскивание (drag-and-drop) карты или стрелки цели
//!   в 120 Гц **без появления мышиного курсора** (двигается сама карта / прицел, как на консоли).
//! - **Правый стик**: плавная прокрутка по вертикали и горизонтали (коллекция, колоды, кладбище).
//! - **View + Левый стик**: точечный золотой указатель MTG (для редких мелких значков/стопов фаз без рейкаста).
//! - **A**: короткое нажатие на карте в руке — двойной клик (разыграть карту без перетаскивания!), на кнопках/поле — клик.
//! - **X**: правый клик (рассмотреть карту крупно).
//! - **Y**: Space (главное действие / подтвердить атаку / передать приоритет).
//! - **B**: умный «Назад/Закрыть» в окнах или правый клик (отмена в матче); **двойное B** в меню — на «Главную».
//! - **LB**: в меню — к верхней панели; в матче — мгновенное переключение **«Рука ↔ Моё поле боя»**!
//! - **RB**: к главной кнопке экрана («Играть» / «Готово» / «Пас»).
//! - **LT (держать)**: Ctrl (полный контроль); **RT**: Shift+Enter (пас до конца хода).
//! - **L3**: Shift+Ctrl (постоянный полный контроль); **R3**: Z (отменить ману/действие).
//! - **Start (Menu)**: Esc (меню игры); **View (Select)**: РУ ↔ EN, а **View + Y** (или **View + RB**) — окно «Карты соперника» (F8).
//! - **Предсказание цели**: когда игра просит выбрать цель, атакующего, блокирующего и т. п., рамка сама встаёт на
//!   подходящую карту или портрет, а когда выбирать нечего — на кнопку хода (`smart_nav`). Влево/вправо при выборе
//!   цели перебирают только допустимые цели; стопы фаз и меню пропускаются, пока в ту сторону есть что-то важнее.
//! - Автоматически встаёт на паузу, когда окно MTGA не в фокусе (Armoury Crate Command Center на ROG Ally,
//!   оверлей Steam / Decky, окно журнала или Alt-Tab).

#![cfg(all(windows, target_arch = "x86_64"))]

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_CONTROL, VK_DOWN,
    VK_ESCAPE, VK_F8, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetSystemMetrics, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, SetCursorPos, WM_KEYDOWN, WM_KEYUP, WM_MOUSEMOVE,
};

use crate::touch_win::MTGA_PAD_EXTRA;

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

const STICK_DEADZONE: f32 = 0.18;
const STICK_NAV_ENGAGE: f32 = 0.46;
const STICK_NAV_RELEASE: f32 = 0.26;
const SCROLL_DEADZONE: f32 = 0.22;

#[inline]
fn make_lparam(x: i32, y: i32) -> LPARAM {
    (((y as u16) as usize) << 16 | ((x as u16) as usize)) as LPARAM
}

type FnXInputSetState = unsafe extern "system" fn(u32, *const [u16; 2]) -> u32;

/// Вибрация: короткий толчок, когда игра начала ждать игрока. Выключается сама, поток не блокирует.
struct Rumble {
    set: Option<FnXInputSetState>,
    on: bool,
    until: Option<Instant>,
    last: Option<Instant>,
}

impl Rumble {
    const LEN: Duration = Duration::from_millis(130);
    const MIN_GAP: Duration = Duration::from_secs(3);

    unsafe fn send(&self, power: u16) {
        if let Some(f) = self.set {
            for slot in 0..4 {
                f(slot, &[power, power]);
            }
        }
    }
    unsafe fn pulse(&mut self) {
        if self.on && self.set.is_some() && self.last.map(|t| t.elapsed() >= Self::MIN_GAP).unwrap_or(true) {
            self.send(0x7000);
            self.last = Some(Instant::now());
            self.until = Some(Instant::now() + Self::LEN);
        }
    }
    unsafe fn tick(&mut self) {
        if self.until.map(|t| Instant::now() >= t).unwrap_or(false) {
            self.until = None;
            self.send(0);
        }
    }
}

unsafe fn load_xinput_set() -> Option<FnXInputSetState> {
    [b"xinput1_4.dll\0".as_slice(), b"xinput1_3.dll\0", b"xinput9_1_0.dll\0"].iter().find_map(|dll| {
        let h = LoadLibraryA(dll.as_ptr());
        if h.is_null() {
            return None;
        }
        GetProcAddress(h, b"XInputSetState\0".as_ptr()).map(|f| core::mem::transmute(f))
    })
}

/// Настройка «выключено» — пустой файл в папке `mtga_ru`; переключается с геймпада.
fn off_file(name: &str) -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|d| d.join("mtga_ru").join(name))
}

fn is_on(name: &str) -> bool {
    !off_file(name).map(|p| p.exists()).unwrap_or(false)
}

fn save_on(name: &str, on: bool) {
    if let Some(p) = off_file(name) {
        let _ = if on { std::fs::remove_file(p) } else { std::fs::write(p, b"") };
    }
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
                dwExtraInfo: MTGA_PAD_EXTRA,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
}

unsafe fn send_wheel(delta: i32, horizontal: bool) {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL },
                time: 0,
                dwExtraInfo: MTGA_PAD_EXTRA,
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
                dwExtraInfo: MTGA_PAD_EXTRA,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
    if !hwnd.is_null() {
        let lp: LPARAM = if up {
            ((1usize) | ((scan as usize) << 16) | (1usize << 30) | (1usize << 31)) as LPARAM
        } else {
            ((1usize) | ((scan as usize) << 16)) as LPARAM
        };
        PostMessageW(hwnd, if up { WM_KEYUP } else { WM_KEYDOWN }, vk as usize, lp);
    }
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

#[inline]
fn merge_axis(dst: &mut i16, cand: i16) {
    if cand.unsigned_abs() > dst.unsigned_abs() {
        *dst = cand;
    }
}

fn merge_pad(dst: &mut XInputGamepad, src: &XInputGamepad) {
    dst.buttons |= src.buttons;
    dst.left_trigger = dst.left_trigger.max(src.left_trigger);
    dst.right_trigger = dst.right_trigger.max(src.right_trigger);
    merge_axis(&mut dst.thumb_lx, src.thumb_lx);
    merge_axis(&mut dst.thumb_ly, src.thumb_ly);
    merge_axis(&mut dst.thumb_rx, src.thumb_rx);
    merge_axis(&mut dst.thumb_ry, src.thumb_ry);
}

/// Читатель моста `mtga_ru/gamepad.bin` с постоянным дескриптором файла и защитой от зависших кнопок.
struct BridgeReader {
    path: PathBuf,
    file: Option<std::fs::File>,
    booted: bool,
    last_seq: u32,
    last_change: Instant,
}

impl BridgeReader {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            booted: false,
            last_seq: 0,
            last_change: Instant::now() - Duration::from_secs(10),
        }
    }

    fn read_into(&mut self, out: &mut XInputGamepad) -> bool {
        if self.file.is_none() {
            self.file = std::fs::File::open(&self.path).ok();
        }
        let Some(f) = self.file.as_mut() else {
            return false;
        };
        let mut buf = [0u8; 16];
        if f.seek(SeekFrom::Start(0)).is_err() || f.read_exact(&mut buf).is_err() {
            self.file = None;
            return false;
        }
        let seq = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if seq == 0 {
            return false;
        }

        let now = Instant::now();
        if !self.booted {
            self.booted = true;
            self.last_seq = seq;
            let fresh_file = f
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|d| d < Duration::from_millis(1500))
                .unwrap_or(false);
            if fresh_file {
                self.last_change = now;
            }
        } else if seq != self.last_seq {
            self.last_seq = seq;
            self.last_change = now;
        }

        // Если мост замолчал дольше 1.5 с (геймпад отпущен или плагин остановлен), не держим старые кнопки зажатыми
        if now.duration_since(self.last_change) > Duration::from_millis(1500) {
            return false;
        }

        let pad = XInputGamepad {
            buttons: u16::from_le_bytes([buf[4], buf[5]]),
            left_trigger: buf[6],
            right_trigger: buf[7],
            thumb_lx: i16::from_le_bytes([buf[8], buf[9]]),
            thumb_ly: i16::from_le_bytes([buf[10], buf[11]]),
            thumb_rx: i16::from_le_bytes([buf[12], buf[13]]),
            thumb_ry: i16::from_le_bytes([buf[14], buf[15]]),
        };
        merge_pad(out, &pad);
        true
    }
}

/// Радиальная мёртвая зона, нелинейная кривая 120 Гц и мягкое «магнитное» притормаживание над кнопками/картами.
fn stick_cursor_delta(lx_raw: i16, ly_raw: i16, screen_w: f32, dt: f32, over_target: bool) -> Option<(f32, f32)> {
    let x = (lx_raw as f32 / 32767.0).clamp(-1.0, 1.0);
    let y = (ly_raw as f32 / 32767.0).clamp(-1.0, 1.0);
    let mag = x.hypot(y);
    if mag < STICK_DEADZONE {
        return None;
    }
    let norm = ((mag - STICK_DEADZONE) / (1.0 - STICK_DEADZONE)).clamp(0.0, 1.0);
    let friction = if over_target && norm < 0.78 {
        0.62 + 0.38 * (norm / 0.78)
    } else {
        1.0
    };
    let px_per_sec = (norm * 0.25 + norm * norm * norm * 0.75)
        * 1580.0
        * friction
        * (screen_w / 1920.0).clamp(0.65, 2.2);
    let step = px_per_sec * dt;
    let ux = x / mag;
    let uy = -y / mag;
    Some((ux * step, uy * step))
}

/// Превращает наклон левого стика в чёткое направление золотой рамки с гистерезисом (без ложных диагоналей) и величиной наклона.
fn stick_nav_direction(lx_raw: i16, ly_raw: i16, prev_stick_dir: u8) -> (u8, f32) {
    let x = (lx_raw as f32 / 32767.0).clamp(-1.0, 1.0);
    let y = (ly_raw as f32 / 32767.0).clamp(-1.0, 1.0);
    let mag = x.hypot(y);
    let thresh = if prev_stick_dir != 0 { STICK_NAV_RELEASE } else { STICK_NAV_ENGAGE };
    if mag < thresh {
        return (0, 0.0);
    }
    // Небольшой запас в пользу уже выбранной оси, чтобы большой палец на ROG Ally не сбивался на диагонали
    let bias_x = if matches!(prev_stick_dir, crate::focus_ui::DIR_LEFT | crate::focus_ui::DIR_RIGHT) {
        1.18
    } else {
        1.0
    };
    let bias_y = if matches!(prev_stick_dir, crate::focus_ui::DIR_UP | crate::focus_ui::DIR_DOWN) {
        1.18
    } else {
        1.0
    };
    let dir = if x.abs() * bias_x >= y.abs() * bias_y {
        if x > 0.0 { crate::focus_ui::DIR_RIGHT } else { crate::focus_ui::DIR_LEFT }
    } else if y > 0.0 {
        crate::focus_ui::DIR_UP
    } else {
        crate::focus_ui::DIR_DOWN
    };
    (dir, mag)
}

fn scroll_axis(raw: i16) -> f32 {
    let f = (raw as f32 / 32767.0).clamp(-1.0, 1.0);
    if f.abs() < SCROLL_DEADZONE {
        0.0
    } else {
        let s = (f.abs() - SCROLL_DEADZONE) / (1.0 - SCROLL_DEADZONE);
        s * f.signum()
    }
}

/// Переводит курсор в клиентскую точку `(cx, cy)` через системный `SendInput` (чтобы `Input System` игры видел настоящее наведение),
/// помечая активность геймпада, чтобы `WndProc` никогда не показывал системный указатель мыши.
unsafe fn hover_client(hwnd: HWND, cx: f32, cy: f32, left_held: bool) {
    crate::touch_win::mark_gamepad_active();
    let prev_pad = crate::touch_win::set_gamepad_input(true);
    let mut pt = POINT { x: cx as i32, y: cy as i32 };
    ClientToScreen(hwnd, &mut pt);
    crate::touch_win::set_pad_pos((cx as i32, cy as i32), (pt.x, pt.y));
    SetCursorPos(pt.x, pt.y);
    let sw = GetSystemMetrics(0).max(2); // SM_CXSCREEN
    let sh = GetSystemMetrics(1).max(2); // SM_CYSCREEN
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ((pt.x as i64 * 65535 + sw as i64 / 2) / (sw as i64 - 1)) as i32,
                dy: ((pt.y as i64 * 65535 + sh as i64 / 2) / (sh as i64 - 1)) as i32,
                mouseData: 0,
                dwFlags: 0x0001 | 0x8000, // MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
                time: 0,
                dwExtraInfo: MTGA_PAD_EXTRA,
            },
        },
    };
    SendInput(1, &inp, core::mem::size_of::<INPUT>() as i32);
    let mk = if left_held { 0x0001 } else { 0 };
    PostMessageW(hwnd, WM_MOUSEMOVE, mk | crate::touch_win::PAD_POST_FLAG, make_lparam(cx as i32, cy as i32));
    crate::touch_win::set_gamepad_input(prev_pad);
}

/// Плавное перетаскивание между двумя точками при прыжке крестовиной с зажатой `A` (чтобы Unity запустил `OnBeginDrag`/`OnDrag`).
unsafe fn drag_between_client(hwnd: HWND, x0: f32, y0: f32, x1: f32, y1: f32) {
    const STEPS: i32 = 5;
    for s in 1..=STEPS {
        let t = s as f32 / STEPS as f32;
        hover_client(hwnd, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, true);
        if s < STEPS {
            std::thread::sleep(Duration::from_millis(6));
        }
    }
}

fn nav_wait(dir: u8, nx: f32, ny: f32) -> Option<(f32, f32, f32, f32)> {
    let seq = crate::focus_ui::request_nav(dir, nx, ny);
    // Первые 14 мс опрашиваем через 1 мс — отклик крестовины на 120 Гц экране ROG Ally составляет ~1–2 мс!
    // Полный скан разбит на несколько кадров, поэтому ждём до ~0,4 с
    for i in 0..144 {
        std::thread::sleep(Duration::from_millis(if i < 14 { 1 } else { 3 }));
        if let Some(r) = crate::focus_ui::poll_nav_result(seq) {
            return r;
        }
    }
    None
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
            let mut bridge = BridgeReader::new(bridge_path);

            on_log(&format!(
                "геймпад (ROG Ally / Steam Deck / Xbox): активен (XInput={}, мост SteamOS=вкл; левый стик и крестовина — золотая рамка без курсора мыши, A+левый стик — плавное перетаскивание, правый стик — прокрутка, A — клик/розыгрыш, X — карта, Y — Space, B — назад, LB — рука↔стол, RB — главная кнопка, LT/RT/L3/R3 — контроль/пас/отмена, View — РУ/EN, View+Y — карты соперника, View+стик — точечный указатель)",
                xinput_get_state.is_some()
            ));

            let mut nx: f32 = 0.5;
            let mut ny: f32 = 0.5;
            let mut focused = false;
            let mut cursor_mode = false;

            let mut prev_btns: u16 = 0;
            let mut prev_dir: u8 = 0;
            let mut prev_stick_dir: u8 = 0;
            let mut hold_ticks: u16 = 0;
            let mut wheel_y_cd: u8 = 0;
            let mut wheel_x_cd: u8 = 0;

            let mut a_down = false;
            let mut a_press_at = Instant::now();
            let mut a_start = (0.5f32, 0.5f32);
            let mut a_dragged = false;
            let mut a_probe_seq: Option<u32> = None;
            let mut x_down = false;

            let mut lt_held = false;
            let mut rt_held = false;
            let mut back_combo_used = false;

            let mut logged_pad = false;
            let mut logged_bridge = false;
            let mut logged_input = false;
            let mut xinput_live = false;
            let mut last_nav = Instant::now();
            let mut last_active = Instant::now();
            let mut last_tick = Instant::now();
            let mut last_b: Option<Instant> = None;
            const HIDE_AFTER: Duration = Duration::from_millis(5000);

            // Предсказание цели: срабатывает только по событию игры «набор допустимых целей изменился»
            let mut seen_gen = crate::focus_ui::prompt_gen();
            let mut smart_due: Option<(Instant, u8)> = None;
            let mut smart_seq: Option<u32> = None;
            // Вопрос пришёл, пока игрок листал карты: вернёмся к нему, когда он остановится
            let mut smart_later = false;
            let mut smart_stay = false;
            // Окно стартовой руки: карты вылетают с анимацией, кнопка доступна не сразу — пробуем несколько раз
            let mut seen_opening = crate::focus_ui::opening_gen();
            let mut opening_left: u8 = 0;
            const OPENING_FIRST: Duration = Duration::from_millis(500);
            const OPENING_RETRY: Duration = Duration::from_millis(400);
            let mut verify_left: u8 = 0;
            let mut last_step: Option<Instant> = None;
            let mut last_act: Option<Instant> = None;
            let mut auto_jump: Option<Instant> = None;
            /// Пауза после последнего изменения подсветки: ждём, пока игра закончит обновлять вопрос.
            const SMART_SETTLE: Duration = Duration::from_millis(90);
            /// Через сколько проверить, что карта не уехала из-под рамки во время анимации.
            const SMART_VERIFY_AFTER: Duration = Duration::from_millis(350);
            /// `A`, нажатая сразу после самостоятельного прыжка рамки, предназначалась прежней цели — не выполняем.
            const AUTO_JUMP_GUARD: Duration = Duration::from_millis(220);
            /// Столько после последнего шага считаем, что игрок ещё листает карты сам и рамку уводить нельзя.
            const SMART_BROWSE: Duration = Duration::from_millis(2000);
            /// Столько после нажатия рамка не уходит с карты, которую можно применить ещё раз.
            const SMART_STAY_FOR: Duration = Duration::from_millis(3000);
            /// Геймпад давно не трогали — предсказания не считаем, чтобы не тратить батарею.
            const SMART_IDLE_LIMIT: Duration = Duration::from_secs(300);
            /// Игрок не трогал геймпад столько — значит, ждёт хода, и о нём стоит напомнить вибрацией.
            const RUMBLE_AFTER: Duration = Duration::from_millis(1500);
            let mut rumble = Rumble { set: load_xinput_set(), on: is_on("no_rumble"), until: None, last: None };
            let mut hints_on = is_on("no_hints");
            crate::focus_ui::set_hints(hints_on);
            let mut seen_stage = 0u8;
            // Настройки из меню Decky и подключённый экран перечитываем изредка: это чтение нескольких мелких файлов
            const OPTIONS_EVERY: Duration = Duration::from_secs(4);
            let read_mode = || off_file("magnifier").and_then(|p| std::fs::read_to_string(p).ok());
            let mut zoom_on = crate::magnifier::refresh_mode(read_mode().as_deref());
            let mut options_at = Instant::now();
            on_log(&format!(
                "геймпад: вибрация {}, подсказки кнопок {} (View+LB / View+X — переключить)",
                if rumble.set.is_none() { "недоступна" } else if rumble.on { "вкл" } else { "выкл" },
                if hints_on { "вкл" } else { "выкл" }
            ));
            let mut rumble_logged = 0u8;

            loop {
                // Адаптивная частота: 120 Гц (8 мс) во время движения стика/нажатий для идеальной плавности ROG Ally,
                // и энергосберегающие 30 Гц (32 мс) в покое, когда контроллер не трогают > 1.5 с.
                let active_recently = last_active.elapsed() < Duration::from_millis(1500) || a_down || x_down || lt_held;
                std::thread::sleep(Duration::from_millis(if active_recently { 8 } else { 32 }));
                rumble.tick();
                let now_tick = Instant::now();
                let dt = now_tick.duration_since(last_tick).as_secs_f32().clamp(0.001, 0.050);
                last_tick = now_tick;

                let hwnd = get_hwnd();
                if hwnd.is_null() {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }

                // Когда окно игры не активно (открыт Armoury Crate на ROG Ally, Decky, окно F8 или Alt-Tab) —
                // отпускаем зажатые клавиши/кнопки мыши и не перехватываем джойстик!
                if !crate::overlay_win::is_mtga_foreground(hwnd) {
                    if a_down {
                        send_mouse_flag(MOUSEEVENTF_LEFTUP);
                        a_down = false;
                    }
                    if x_down {
                        send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                        x_down = false;
                    }
                    if lt_held {
                        send_key(hwnd, VK_CONTROL, true);
                        lt_held = false;
                    }
                    rt_held = false;
                    prev_btns = 0;
                    prev_dir = 0;
                    prev_stick_dir = 0;
                    hold_ticks = 0;
                    crate::touch_win::set_gamepad_input(false);
                    std::thread::sleep(Duration::from_millis(64));
                    continue;
                }

                let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetClientRect(hwnd, &mut rect) == 0 {
                    continue;
                }
                let w = (rect.right - rect.left).max(1) as f32;
                let h = (rect.bottom - rect.top).max(1) as f32;

                // Опрашиваем ВСЕ подключённые слоты XInput (0..4) — на ROG Ally слот 0 бывает занят
                // виртуальным/встроенным контроллером в покое, пока активный геймпад работает на слоте 1!
                let mut g = XInputGamepad::default();
                let mut any_slot = false;
                if let Some(get_state) = xinput_get_state {
                    let mut st = XInputState::default();
                    for idx in 0..4u32 {
                        if get_state(idx, &mut st) == 0 {
                            merge_pad(&mut g, &st.gamepad);
                            any_slot = true;
                        }
                    }
                    if any_slot && !logged_pad {
                        logged_pad = true;
                        on_log("геймпад: обнаружен XInput-контроллер");
                    }
                }
                if !any_slot {
                    xinput_live = false;
                } else if g.buttons != 0
                    || g.left_trigger > 25
                    || g.right_trigger > 25
                    || g.thumb_lx.unsigned_abs() > 6500
                    || g.thumb_ly.unsigned_abs() > 6500
                    || g.thumb_rx.unsigned_abs() > 6500
                    || g.thumb_ry.unsigned_abs() > 6500
                {
                    xinput_live = true;
                }
                // Если XInput активен — кнопки берём только из XInput (чтобы не удваивать нажатия из-за разницы в 15 мс),
                // НО оси стиков из физического `/dev/input/js0` (`gamepad.bin`) подхватываем, если Steam Input перехватил стик под «мышь»!
                let mut bg = XInputGamepad::default();
                if bridge.read_into(&mut bg) {
                    if !xinput_live {
                        merge_pad(&mut g, &bg);
                        if !logged_bridge {
                            logged_bridge = true;
                            on_log("геймпад: подключён мост SteamOS/CachyOS (gamepad.bin)");
                        }
                    } else {
                        if g.thumb_lx.unsigned_abs() < 4000 && g.thumb_ly.unsigned_abs() < 4000 {
                            g.thumb_lx = bg.thumb_lx;
                            g.thumb_ly = bg.thumb_ly;
                        }
                        if g.thumb_rx.unsigned_abs() < 4000 && g.thumb_ry.unsigned_abs() < 4000 {
                            g.thumb_rx = bg.thumb_rx;
                            g.thumb_ry = bg.thumb_ry;
                        }
                    }
                }

                let mut arrows: u8 = 0;
                if key_down(VK_UP as i32) { arrows |= 1; }
                if key_down(VK_DOWN as i32) { arrows |= 2; }
                if key_down(VK_LEFT as i32) { arrows |= 4; }
                if key_down(VK_RIGHT as i32) { arrows |= 8; }

                let b = g.buttons;
                let mut pressed = b & !prev_btns;
                let released = prev_btns & !b;
                prev_btns = b;
                let sticks_tilted = g.thumb_lx.unsigned_abs() > 6000
                    || g.thumb_ly.unsigned_abs() > 6000
                    || g.thumb_rx.unsigned_abs() > 6000
                    || g.thumb_ry.unsigned_abs() > 6000;
                if sticks_tilted {
                    crate::touch_win::mark_stick_active();
                }
                let any_pad_motion = b != 0
                    || arrows != 0
                    || g.left_trigger > 30
                    || g.right_trigger > 30
                    || sticks_tilted;
                if any_pad_motion {
                    crate::touch_win::lock_mouse();
                    last_active = Instant::now();
                    crate::touch_win::mark_gamepad_active();
                    // Если курсор случайно показался (например от эмуляции мыши Steam Input) — прячем обратно!
                    if !cursor_mode {
                        crate::touch_win::set_cursor_hidden(true);
                    }
                }

                // --- 0. Предсказание: игра задала новый вопрос — рамка сама встаёт на подходящую цель или кнопку ---
                if (pressed & (BTN_A | BTN_B | BTN_X | BTN_Y | BTN_R3)) != 0 || (g.right_trigger > 110 && !rt_held) {
                    last_act = Some(now_tick);
                }
                if pressed != 0 || arrows != 0 || sticks_tilted || a_down || x_down {
                    // Игрок действует сам: незавершённое предсказание и проверка больше не нужны
                    smart_seq = None;
                    verify_left = 0;
                    if smart_due.map(|(_, m)| m == crate::focus_ui::SMART_VERIFY).unwrap_or(false) {
                        smart_due = None;
                    }
                }
                if options_at.elapsed() >= OPTIONS_EVERY && last_active.elapsed() < SMART_IDLE_LIMIT {
                    options_at = Instant::now();
                    let z = crate::magnifier::refresh_mode(read_mode().as_deref());
                    if z != zoom_on {
                        zoom_on = z;
                        on_log(if z { "лупа: включена" } else { "лупа: выключена" });
                    }
                    rumble.on = is_on("no_rumble");
                    hints_on = is_on("no_hints");
                    crate::focus_ui::set_hints(hints_on);
                }
                let stage = crate::focus_ui::stage_now();
                if stage != seen_stage {
                    if seen_stage == 0 && last_active.elapsed() >= RUMBLE_AFTER && crate::focus_ui::in_match() {
                        rumble.pulse();
                        if rumble_logged < 20 {
                            rumble_logged += 1;
                            on_log(if stage == 1 { "вибрация: ваш ход" } else { "вибрация: нужен выбор" });
                        }
                    }
                    seen_stage = stage;
                }
                let gen = crate::focus_ui::prompt_gen();
                if gen != seen_gen {
                    seen_gen = gen;
                    smart_seq = None;
                    verify_left = 2;
                    opening_left = opening_left.max(2);
                    // Карту для розыгрыша и кнопку хода предлагаем только после действия игрока, а не когда он листает стол
                    let acted = (last_act.is_some() && last_act >= last_step)
                        || last_step.map(|t| t.elapsed() > SMART_BROWSE).unwrap_or(false);
                    let mode = if acted { crate::focus_ui::SMART_ALL } else { crate::focus_ui::SMART_CHOOSE_ONLY };
                    smart_later = !acted;
                    smart_stay = last_act.map(|t| t.elapsed() < SMART_STAY_FOR).unwrap_or(false);
                    smart_due = Some((now_tick + SMART_SETTLE, mode));
                }
                if smart_later && smart_due.is_none() && smart_seq.is_none()
                    && last_step.map(|t| t.elapsed() > SMART_BROWSE).unwrap_or(true)
                {
                    if stage != 1 {
                        smart_later = false; // уже не свой ход или игра просит выбрать — это решает SMART_CHOOSE_ONLY
                    } else if !crate::magnifier::is_open() {
                        smart_later = false;
                        smart_stay = true;
                        smart_due = Some((now_tick, crate::focus_ui::SMART_ALL));
                    }
                }
                let opening = crate::focus_ui::opening_gen();
                if opening != seen_opening {
                    seen_opening = opening;
                    opening_left = 10;
                    smart_later = false;
                    smart_stay = false;
                    verify_left = 2;
                    smart_seq = None;
                    smart_due = Some((now_tick + OPENING_FIRST, crate::focus_ui::SMART_ALL));
                } else if opening_left > 0 && (pressed != 0 || arrows != 0 || sticks_tilted) {
                    opening_left = 0; // игрок уже выбирает сам
                }
                if let Some((at, mode)) = smart_due {
                    if !focused || cursor_mode || last_active.elapsed() > SMART_IDLE_LIMIT {
                        smart_due = None;
                    } else if now_tick >= at && b == 0 && arrows == 0 && !sticks_tilted && !a_down && !x_down {
                        smart_due = None;
                        crate::focus_ui::set_smart_stay(smart_stay);
                        smart_seq = Some(crate::focus_ui::request_smart(mode, nx, ny));
                    }
                }
                if let Some(res) = smart_seq.and_then(crate::focus_ui::poll_smart) {
                    smart_seq = None;
                    if res.is_some() || (opening_left <= 2 && crate::focus_ui::stage_now() < 2) {
                        opening_left = 0; // цель найдена или выбирать не просят
                    } else if opening_left > 0 {
                        opening_left -= 1;
                        smart_due = Some((now_tick + OPENING_RETRY, crate::focus_ui::SMART_ALL));
                    }
                    if let Some(p) = res {
                        if ((p.nx - nx) * w).hypot((p.ny - ny) * h) > 12.0 {
                            auto_jump = Some(now_tick);
                        }
                        nx = p.nx;
                        ny = p.ny;
                        last_nav = now_tick;
                        crate::focus_ui::accept_smart(&p);
                        crate::touch_win::set_pad_cursor(false);
                        crate::touch_win::set_cursor_hidden(true);
                        hover_client(hwnd, nx * w, ny * h, false);
                        if verify_left > 0 {
                            verify_left -= 1;
                            smart_due = Some((now_tick + SMART_VERIFY_AFTER, crate::focus_ui::SMART_VERIFY));
                        }
                    }
                }
                if (pressed & BTN_A) != 0 && auto_jump.map(|t| t.elapsed() < AUTO_JUMP_GUARD).unwrap_or(false) {
                    pressed &= !BTN_A;
                }

                let back_held = (b & BTN_BACK) != 0;
                if (pressed & BTN_BACK) != 0 {
                    back_combo_used = false;
                }

                // --- 1. Удержание A + Левый стик (плавный drag-and-drop карты/стрелки БЕЗ показа курсора мыши)
                //        или View + Левый стик (редкий точечный золотой указатель для мелких иконок) ---
                let free_stick_drag = a_down;
                let free_stick_pointer = !a_down && back_held;
                let mut stick_consumed_by_analog = false;
                if free_stick_drag || free_stick_pointer {
                    let over_target = !a_down && (ny > 0.76 || crate::focus_ui::is_over_target(nx, ny));
                    if let Some((dx_px, dy_px)) = stick_cursor_delta(g.thumb_lx, g.thumb_ly, w, dt, over_target) {
                        stick_consumed_by_analog = true;
                        prev_stick_dir = 0;
                        if free_stick_pointer {
                            back_combo_used = true;
                            if !cursor_mode {
                                cursor_mode = true;
                                crate::focus_ui::hide_frame();
                                crate::touch_win::set_pad_cursor(true);
                                crate::touch_win::set_cursor_hidden(false);
                            }
                        } else {
                            // При перетаскивании карты курсор мыши остаётся скрытым, а старую рамку гасим
                            crate::touch_win::set_pad_cursor(false);
                            crate::touch_win::set_cursor_hidden(true);
                        }
                        focused = true;
                        nx = (nx + dx_px / w).clamp(0.004, 0.996);
                        ny = (ny + dy_px / h).clamp(0.004, 0.996);
                        if a_down && (nx - a_start.0).hypot(ny - a_start.1) > 0.016 {
                            if !a_dragged {
                                crate::focus_ui::hide_frame();
                            }
                            a_dragged = true;
                        }
                        hover_client(hwnd, nx * w, ny * h, a_down);
                    }
                }

                // --- 2. Левый стик и Крестовина: консольные прыжки золотой рамки по картам и кнопкам (БЕЗ мыши!) ---
                let (stick_dir, stick_mag) = if !stick_consumed_by_analog && !back_held {
                    let res = stick_nav_direction(g.thumb_lx, g.thumb_ly, prev_stick_dir);
                    prev_stick_dir = res.0;
                    res
                } else {
                    prev_stick_dir = 0;
                    (0, 0.0)
                };

                let dpad_dir = if b & DPAD_UP != 0 || arrows & 1 != 0 {
                    crate::focus_ui::DIR_UP
                } else if b & DPAD_DOWN != 0 || arrows & 2 != 0 {
                    crate::focus_ui::DIR_DOWN
                } else if b & DPAD_LEFT != 0 || arrows & 4 != 0 {
                    crate::focus_ui::DIR_LEFT
                } else if b & DPAD_RIGHT != 0 || arrows & 8 != 0 {
                    crate::focus_ui::DIR_RIGHT
                } else {
                    0
                };

                let dir = if dpad_dir != 0 { dpad_dir } else { stick_dir };
                // На стике скорость автоповтора зависит от отклонения: лёгкий наклон — ~160 мс (20 тиков), полный — ~96 мс (12 тиков)
                let repeat_period: u16 = if dpad_dir == 0 && stick_mag < 0.80 { 20 } else { 12 };
                let repeat_delay: u16 = if dpad_dir == 0 && stick_mag > 0.88 { 28 } else { 34 };

                let mut fire = 0u8;
                if dir != 0 {
                    if dir != prev_dir {
                        hold_ticks = 0;
                        fire = dir;
                    } else {
                        hold_ticks = hold_ticks.saturating_add(1);
                        if hold_ticks >= repeat_delay && (hold_ticks - repeat_delay) % repeat_period == 0 {
                            fire = dir;
                        }
                    }
                }
                prev_dir = dir;

                if fire != 0 {
                    let was_cursor = cursor_mode;
                    cursor_mode = false;
                    last_step = Some(now_tick);
                    let d = if !focused || was_cursor {
                        crate::focus_ui::DIR_FIRST
                    } else if last_nav.elapsed() >= HIDE_AFTER && !crate::focus_ui::in_match() {
                        // В меню первое нажатие возвращает погасшую рамку; в матче сразу делаем шаг, чтобы оно не пропадало
                        crate::focus_ui::DIR_SHOW
                    } else {
                        fire
                    };
                    last_nav = Instant::now();
                    if let Some((rx, ry, _, _)) = nav_wait(d, nx, ny) {
                        let (old_x, old_y) = (nx * w, ny * h);
                        nx = rx;
                        ny = ry;
                        focused = true;
                        crate::touch_win::set_pad_cursor(false);
                        crate::touch_win::set_cursor_hidden(true);
                        if a_down {
                            a_dragged = true;
                            drag_between_client(hwnd, old_x, old_y, nx * w, ny * h);
                        } else {
                            hover_client(hwnd, nx * w, ny * h, false);
                        }
                        if !logged_input {
                            logged_input = true;
                            on_log(&format!("геймпад: цель выбрана ({:.0}, {:.0})", nx * w, ny * h));
                        }
                    }
                }

                // --- 3. View (Back) модификатор: View+Y или View+RB = F8 («Карты соперника»), View+стик = курсор, одиночный View = РУ/EN ---
                let mut suppress_y = false;
                let mut suppress_rb = false;
                if back_held && ((pressed & BTN_Y) != 0 || (pressed & BTN_RB) != 0) {
                    back_combo_used = true;
                    suppress_y = (pressed & BTN_Y) != 0;
                    suppress_rb = (pressed & BTN_RB) != 0;
                    // Глобальное нажатие F8 для окна «Карты соперника» поверх игры
                    send_key(core::ptr::null_mut(), VK_F8, false);
                    std::thread::sleep(Duration::from_millis(24));
                    send_key(core::ptr::null_mut(), VK_F8, true);
                }
                if back_held && (pressed & BTN_X) != 0 {
                    back_combo_used = true;
                    pressed &= !BTN_X;
                    hints_on = !hints_on;
                    crate::focus_ui::set_hints(hints_on);
                    save_on("no_hints", hints_on);
                }
                if back_held && (pressed & BTN_LB) != 0 {
                    back_combo_used = true;
                    pressed &= !BTN_LB;
                    rumble.on = !rumble.on;
                    save_on("no_rumble", rumble.on);
                    rumble.last = None;
                    rumble.pulse(); // толчок подтверждает включение
                }
                if (released & BTN_BACK) != 0 && !back_combo_used {
                    on_toggle_orig();
                }

                // --- 4. Кнопка A: клик, двойной клик по карте в руке или плавный drag-and-drop при удержании ---
                if (pressed & BTN_A) != 0 {
                    if !focused {
                        if let Some((rx, ry, _, _)) = nav_wait(crate::focus_ui::DIR_NEAREST, nx, ny) {
                            nx = rx;
                            ny = ry;
                            focused = true;
                            crate::touch_win::set_pad_cursor(false);
                            crate::touch_win::set_cursor_hidden(true);
                        }
                    }
                    if focused {
                        a_down = true;
                        a_press_at = Instant::now();
                        a_start = (nx, ny);
                        a_dragged = false;
                        a_probe_seq = if cursor_mode {
                            Some(crate::focus_ui::request_nav(crate::focus_ui::DIR_PROBE, nx, ny))
                        } else {
                            None
                        };
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h, false);
                        std::thread::sleep(Duration::from_millis(10));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                    }
                }
                if (released & BTN_A) != 0 && a_down {
                    if let Some(seq) = a_probe_seq.take() {
                        let _ = crate::focus_ui::poll_nav_result(seq);
                    }
                    hover_client(hwnd, nx * w, ny * h, false);
                    send_mouse_flag(MOUSEEVENTF_LEFTUP);

                    // Если это было короткое нажатие без перетаскивания на карте в руке — досылаем второй клик
                    let quick_tap = !a_dragged && a_press_at.elapsed() < Duration::from_millis(280);
                    let played_hand = quick_tap && crate::focus_ui::focused_kind() == 2;
                    if played_hand {
                        std::thread::sleep(Duration::from_millis(24));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                        std::thread::sleep(Duration::from_millis(22));
                        send_mouse_flag(MOUSEEVENTF_LEFTUP);
                    }

                    std::thread::sleep(Duration::from_millis(10));
                    crate::touch_win::set_gamepad_input(false);
                    a_down = false;
                    // Инвалидируем кэш за 1 нс вместо принудительного скана через 650 мс посреди анимации!
                    crate::focus_ui::invalidate_cache();
                    if played_hand || a_dragged {
                        crate::focus_ui::hide_frame();
                    }
                }

                // --- 5. Кнопка X: правый клик (рассмотреть карту) ---
                if (pressed & BTN_X) != 0 {
                    if !focused {
                        if let Some((rx, ry, _, _)) = nav_wait(crate::focus_ui::DIR_NEAREST, nx, ny) {
                            nx = rx;
                            ny = ry;
                            focused = true;
                            crate::touch_win::set_pad_cursor(false);
                            crate::touch_win::set_cursor_hidden(true);
                        }
                    }
                    if focused {
                        x_down = true;
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h, false);
                        std::thread::sleep(Duration::from_millis(10));
                        send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                    }
                }
                if (released & BTN_X) != 0 && x_down {
                    send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                    std::thread::sleep(Duration::from_millis(10));
                    crate::touch_win::set_gamepad_input(false);
                    x_down = false;
                }

                // --- 6. Кнопка Y: Space (пропустить приоритет / атака / главная кнопка) ---
                if (pressed & BTN_Y) != 0 && !suppress_y {
                    tap_key(hwnd, VK_SPACE);
                    crate::focus_ui::invalidate_cache();
                }

                // --- 7. Кнопка B: умный «Назад/Закрыть» или отмена (ПКМ); двойное B в меню — на «Главную» ---
                if (pressed & BTN_B) != 0 && crate::focus_ui::in_match() && crate::magnifier::is_open() {
                    // Правый клик в этом окне означает «рассмотреть ещё раз», поэтому закрываем его напрямую
                    pressed &= !BTN_B;
                    crate::magnifier::request_dismiss();
                }
                let double_b = (pressed & BTN_B) != 0
                    && last_b.map(|t| t.elapsed() < Duration::from_millis(400)).unwrap_or(false);
                if (pressed & BTN_B) != 0 {
                    last_b = if double_b { None } else { Some(Instant::now()) };
                }
                if double_b {
                    if let Some((rx, ry, _, _)) = nav_wait(crate::focus_ui::DIR_HOME, nx, ny) {
                        nx = rx;
                        ny = ry;
                        focused = true;
                        cursor_mode = false;
                        crate::touch_win::set_pad_cursor(false);
                        crate::touch_win::set_cursor_hidden(true);
                        crate::touch_win::set_gamepad_input(true);
                        hover_client(hwnd, nx * w, ny * h, false);
                        std::thread::sleep(Duration::from_millis(12));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                        std::thread::sleep(Duration::from_millis(18));
                        send_mouse_flag(MOUSEEVENTF_LEFTUP);
                        std::thread::sleep(Duration::from_millis(10));
                        crate::touch_win::set_gamepad_input(false);
                        on_log("геймпад: двойное B — переход на «Главную»");
                    } else {
                        // В матче кнопки «Главная» нет — просто повторяем отмену (ПКМ), не открывая меню сдачи (Esc)!
                        send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                        std::thread::sleep(Duration::from_millis(18));
                        send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                    }
                    crate::focus_ui::invalidate_cache();
                } else if (pressed & BTN_B) != 0 {
                    let seq = crate::focus_ui::request_smart_back();
                    let mut back = None;
                    for _ in 0..32 {
                        std::thread::sleep(Duration::from_millis(2));
                        if let Some(r) = crate::focus_ui::poll_nav_result(seq) {
                            back = r;
                            break;
                        }
                    }
                    crate::touch_win::set_gamepad_input(true);
                    if let Some((bx, by, _, _)) = back {
                        hover_client(hwnd, bx * w, by * h, false);
                        std::thread::sleep(Duration::from_millis(12));
                        send_mouse_flag(MOUSEEVENTF_LEFTDOWN);
                        std::thread::sleep(Duration::from_millis(18));
                        send_mouse_flag(MOUSEEVENTF_LEFTUP);
                    } else {
                        send_mouse_flag(MOUSEEVENTF_RIGHTDOWN);
                        std::thread::sleep(Duration::from_millis(18));
                        send_mouse_flag(MOUSEEVENTF_RIGHTUP);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    crate::touch_win::set_gamepad_input(false);
                    crate::focus_ui::invalidate_cache();
                }

                // --- 8. Start (Menu): Esc ---
                if (pressed & BTN_START) != 0 {
                    tap_key(hwnd, VK_ESCAPE);
                    crate::focus_ui::invalidate_cache();
                }

                // --- 9. Бамперы LB / RB: LB = верхнее меню (в матче — Рука ↔ Моё поле боя), RB = главная кнопка ---
                for (btn, d, sup) in [
                    (BTN_LB, crate::focus_ui::DIR_TOPBAR, false),
                    (BTN_RB, crate::focus_ui::DIR_MAIN, suppress_rb),
                ] {
                    if (pressed & btn) != 0 && !sup {
                        if let Some((rx, ry, _, _)) = nav_wait(d, nx, ny) {
                            nx = rx;
                            ny = ry;
                            focused = true;
                            cursor_mode = false;
                            last_nav = Instant::now();
                            crate::touch_win::set_pad_cursor(false);
                            crate::touch_win::set_cursor_hidden(true);
                            hover_client(hwnd, nx * w, ny * h, a_down);
                        }
                    }
                }

                // --- 10. Курки и нажатия стиков: родные горячие клавиши матча MTGA ---
                // LT (держать) — Ctrl (полный контроль на следующее действие);
                // RT — Shift+Enter (передать приоритет до конца хода);
                // L3 — Shift+Ctrl (постоянный полный контроль); R3 — Z (отменить).
                let lt_on = g.left_trigger > 110;
                if lt_on != lt_held {
                    lt_held = lt_on;
                    send_key(hwnd, VK_CONTROL, !lt_on);
                }
                let rt_on = g.right_trigger > 110;
                if rt_on && !rt_held {
                    send_key(hwnd, VK_SHIFT, false);
                    std::thread::sleep(Duration::from_millis(14));
                    tap_key(hwnd, VK_RETURN);
                    std::thread::sleep(Duration::from_millis(14));
                    send_key(hwnd, VK_SHIFT, true);
                    crate::focus_ui::invalidate_cache();
                }
                rt_held = rt_on;

                if (pressed & BTN_L3) != 0 {
                    send_key(hwnd, VK_SHIFT, false);
                    send_key(hwnd, VK_CONTROL, false);
                    std::thread::sleep(Duration::from_millis(36));
                    send_key(hwnd, VK_CONTROL, true);
                    send_key(hwnd, VK_SHIFT, true);
                }
                if (pressed & BTN_R3) != 0 {
                    tap_key(hwnd, 0x5A); // Z — отменить ману/действие
                    crate::focus_ui::invalidate_cache();
                }

                // --- 11. Правый стик: плавная вертикальная и горизонтальная прокрутка (без всплытия мыши!) ---
                let ry = scroll_axis(g.thumb_ry);
                if ry.abs() > 0.01 {
                    last_active = Instant::now();
                }
                if wheel_y_cd > 0 {
                    wheel_y_cd -= 1;
                } else if ry.abs() > 0.01 {
                    if focused {
                        hover_client(hwnd, nx * w, ny * h, a_down);
                    }
                    send_wheel(if ry > 0.0 { 120 } else { -120 }, false);
                    // Под 120 Гц цикл: от 16 до 4 тиков (~130..32 мс между шагами колеса)
                    wheel_y_cd = (16.0 - ry.abs() * 12.0).round().clamp(4.0, 16.0) as u8;
                    crate::focus_ui::invalidate_cache();
                }

                let rx = scroll_axis(g.thumb_rx);
                if rx.abs() > 0.15 {
                    last_active = Instant::now();
                }
                if wheel_x_cd > 0 {
                    wheel_x_cd -= 1;
                } else if rx.abs() > 0.15 && rx.abs() > ry.abs() {
                    if focused {
                        hover_client(hwnd, nx * w, ny * h, a_down);
                    }
                    send_wheel(if rx > 0.0 { 120 } else { -120 }, true);
                    wheel_x_cd = (18.0 - rx.abs() * 12.0).round().clamp(6.0, 18.0) as u8;
                    crate::focus_ui::invalidate_cache();
                }
            }
        });
}
