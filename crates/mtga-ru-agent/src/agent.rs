//! Cross-OS native MTG Arena translation & Cyrillic font-fix agent (Unity Mono).
//!
//! Runs inside `MTGA.exe` (Windows & SteamOS/Proton via `winhttp.dll`) and
//! inside `MTGA.app` (macOS via `DYLD_INSERT_LIBRARIES=libmtga_ru.dylib`).

use core::ffi::{c_char, c_void, CStr};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(target_arch = "x86_64")]
use crate::detour::Detour;

use mtga_ru_core::dict::{
    fnv1a_u16, Dict, TranslateResult, EMPTY, FLAG_FIT, FLAG_FONT_FIX, FLAG_GAMEPAD, FLAG_MARQUEE,
    FLAG_ORIGINAL, FLAG_TOUCH, MAX_LEN,
};

use crate::mono::{
    MonoApi, MonoClass, MonoMethod, MonoObject, MonoString, MONO_TYPE_BOOLEAN, MONO_TYPE_STRING,
};

const FIT_MIN_SCALE: f32 = 0.7;
const MEMO_SIZE: usize = 16384;
const STR_CACHE_CAP: usize = 32768;
const DYN_CACHE_SIZE: usize = 2048;
const ORIG_MAX: usize = 600;
const MARQ_MAX: usize = 200;
const MAX_HOOKS: usize = 4;

/* ------------------------------------------------------------------ Logging */

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static LOG_MUTEX: Mutex<()> = Mutex::new(());
static START_INSTANT: OnceLock<Instant> = OnceLock::new();
static PROXY_DIAG: OnceLock<(bool, usize, bool)> = OnceLock::new();

#[cfg(windows)]
pub fn set_proxy_diag(ok: bool, cnt: usize, same: bool) {
    let _ = PROXY_DIAG.set((ok, cnt, same));
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe extern "system" fn crash_veh(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    if info.is_null() {
        return 0;
    }
    let rec = &*(*info).ExceptionRecord;
    let code = rec.ExceptionCode as u32;
    // Log only real crashes (skip C++ / CLR / debugger / benign exceptions)
    if !matches!(code, 0xC000_0005 | 0xC000_001D | 0xC000_0094 | 0xC000_00FD | 0xC000_0096) {
        return 0;
    }
    let rip = (*(*info).ContextRecord).Rip;
    let addr = rec.ExceptionAddress as u64;
    let fault = if rec.NumberParameters >= 2 { rec.ExceptionInformation[1] as u64 } else { 0 };
    let mut hmod: *mut c_void = core::ptr::null_mut();
    let mut mod_name = String::from("<JIT/unknown>");
    let mut off = 0u64;
    if GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        rip as *const u16,
        &mut hmod,
    ) != 0
        && !hmod.is_null()
    {
        off = rip.wrapping_sub(hmod as u64);
        let mut buf = [0u16; 260];
        let n = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) as usize;
        if n > 0 {
            let full = String::from_utf16_lossy(&buf[..n]);
            mod_name = full.rsplit('\\').next().unwrap_or(&full).to_string();
        }
    }
    log_line(&format!(
        "CRASH VEH: code=0x{:08X} rip=0x{:X} ({}+0x{:X}) exc_addr=0x{:X} fault=0x{:X} in_hook={}",
        code,
        rip,
        mod_name,
        off,
        addr,
        fault,
        IN_HOOK.load(Ordering::Relaxed)
    ));
    0 // EXCEPTION_CONTINUE_SEARCH
}

fn log_line(msg: &str) {
    let _g = LOG_MUTEX.lock();
    let Some(path) = LOG_PATH.get() else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let ms = START_INSTANT.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
        let _ = writeln!(f, "[+{:6}ms] {}", ms, msg);
    }
}

#[cfg(windows)]
fn resolve_ru_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(core::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name != "mtga.exe" {
        return None;
    }
    Some(path.parent()?.join("mtga_ru"))
}

#[cfg(target_os = "macos")]
fn resolve_ru_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let nm = exe.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !nm.eq_ignore_ascii_case("mtga") {
            return None;
        }
    }
    if let Some(d) = std::env::var_os("MTGA_RU_DIR") {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(home.join("Library/Application Support/MTGA-RU/runtime"))
}

/* ----------------------------------------------------------- Memory Mapping */

#[cfg(windows)]
struct MappedDict {
    dict: Dict,
    _view: *const c_void,
    _mapping: windows_sys::Win32::Foundation::HANDLE,
    _file: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
fn map_dict(path: &Path) -> Result<MappedDict, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileSizeEx, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY};

    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(core::iter::once(0))
        .collect();
    unsafe {
        let file = CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            core::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        );
        if file == INVALID_HANDLE_VALUE || file.is_null() {
            return Err(format!("не найден словарь: {}", path.display()));
        }
        let mut size_i64: i64 = 0;
        if GetFileSizeEx(file, &mut size_i64) == 0 || size_i64 < 64 {
            CloseHandle(file);
            return Err("файл словаря пуст".into());
        }
        let mapping = CreateFileMappingW(file, core::ptr::null(), PAGE_READONLY, 0, 0, core::ptr::null());
        if mapping.is_null() {
            CloseHandle(file);
            return Err("CreateFileMappingW не удался".into());
        }
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            CloseHandle(mapping);
            CloseHandle(file);
            return Err("MapViewOfFile не удался".into());
        }
        match Dict::open_raw(view.Value as *const u8, size_i64 as usize) {
            Ok(dict) => Ok(MappedDict {
                dict,
                _view: view.Value,
                _mapping: mapping,
                _file: file,
            }),
            Err(e) => {
                CloseHandle(mapping);
                CloseHandle(file);
                Err(e)
            }
        }
    }
}

#[cfg(target_os = "macos")]
struct MappedDict {
    dict: Dict,
    _ptr: *mut c_void,
    _len: usize,
}

#[cfg(target_os = "macos")]
fn map_dict(path: &Path) -> Result<MappedDict, String> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::File::open(path).map_err(|_| format!("не найден словарь: {}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len() as usize;
    if len < 64 {
        return Err("файл словаря пуст".into());
    }
    unsafe {
        let ptr = libc::mmap(
            core::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        if ptr == libc::MAP_FAILED {
            return Err("mmap словаря не удался".into());
        }
        match Dict::open_raw(ptr as *const u8, len) {
            Ok(dict) => Ok(MappedDict { dict, _ptr: ptr, _len: len }),
            Err(e) => {
                libc::munmap(ptr, len);
                Err(e)
            }
        }
    }
}

unsafe impl Send for MappedDict {}
unsafe impl Sync for MappedDict {}

/* -------------------------------------------------------------- Agent State */

#[derive(Clone, Copy)]
struct MemoSlot {
    hash: u64,
    len: u32,
    val: u32,
}

#[derive(Clone, Copy)]
struct StrSlot {
    off: u32,
    handle: usize,
}

#[derive(Clone, Copy)]
struct DynSlot {
    hash: u64,
    len: u32,
    handle: usize,
}

#[derive(Clone, Copy, Default)]
struct FitOffsets {
    auto_sz: usize,
    base: usize,
    size: usize,
    min: usize,
    max: usize,
}

struct OrigEntry {
    weak: usize,
    en: usize,
}

struct MarqEntry {
    weak: usize,
    mode: i32,
}

#[allow(dead_code)]
struct AgentState {
    mono: MonoApi,
    mapped: MappedDict,
    norm_buf: Vec<u16>,
    memo: Vec<MemoSlot>,
    str_cache: Vec<StrSlot>,
    str_count: usize,
    dyn_cache: Vec<DynSlot>,

    fit: bool,
    font_fix: bool,
    marquee: bool,
    original: bool,

    font_off: usize,
    fallback_off: usize,
    obj_get_name: *mut MonoMethod,
    tmp_settings_get_fallbacks: *mut MonoMethod,
    font_done: HashSet<usize>,
    last_fa: usize,
    global_done: bool,
    global_tries: u32,
    global_last: Instant,

    fo: FitOffsets,

    overflow_off: usize,
    page_off: usize,
    text_info_off: usize,
    page_count_off: usize,
    set_page_method: *mut MonoMethod,
    orig_reg: HashMap<usize, OrigEntry>,
    marq_reg: HashMap<usize, MarqEntry>,
    reapply_queue: Vec<usize>,
    reapply_active: bool,
    last_flip: Instant,
    next_tick: Instant,

    #[cfg(target_arch = "x86_64")]
    _detours: Vec<Detour>,
}

unsafe impl Send for AgentState {}

static STATE: OnceLock<Mutex<AgentState>> = OnceLock::new();
static IN_HOOK: AtomicBool = AtomicBool::new(false);
static SHOW_ORIG: AtomicBool = AtomicBool::new(false);
static ORIG_DIRTY: AtomicBool = AtomicBool::new(false);
static TEXT_NS: AtomicU64 = AtomicU64::new(0);
static TEXT_CALLS: AtomicU64 = AtomicU64::new(0);

/// Время (мс) и число вызовов перевода в главном потоке игры с прошлого запроса — для строки «скорость» журнала.
pub fn take_text_cost() -> (f32, u64) {
    (TEXT_NS.swap(0, Ordering::Relaxed) as f32 / 1e6, TEXT_CALLS.swap(0, Ordering::Relaxed))
}

type SetTextFn = unsafe extern "C" fn(*mut MonoObject, *mut MonoString, usize, usize);
type TickFn = unsafe extern "C" fn(*mut c_void, *mut c_void);

static mut ORIG_FNS: [Option<SetTextFn>; MAX_HOOKS] = [None; MAX_HOOKS];
static mut SET_TEXT_ORIG: Option<SetTextFn> = None;
static mut TICK_ORIG: Option<TickFn> = None;

#[inline]
unsafe fn read_at<T: Copy>(obj: *mut c_void, off: usize) -> T {
    core::ptr::read_unaligned((obj as *const u8).add(off) as *const T)
}

#[inline]
unsafe fn write_at<T: Copy>(obj: *mut c_void, off: usize, val: T) {
    core::ptr::write_unaligned((obj as *mut u8).add(off) as *mut T, val);
}

#[allow(dead_code)]
impl AgentState {
    unsafe fn get_or_create_dict_str(&mut self, off: u32) -> *mut MonoString {
        let mask = STR_CACHE_CAP - 1;
        let mut idx = (off.wrapping_mul(2654435761) as usize) & mask;
        for _ in 0..STR_CACHE_CAP {
            let slot = self.str_cache[idx];
            if slot.off == off {
                // Always resolve through GC handle so Mono heap compaction never invalidates pointer
                let target = (self.mono.gchandle_get_target)(slot.handle) as *mut MonoString;
                if !target.is_null() {
                    return target;
                }
            }
            if slot.off == EMPTY {
                let slice = self.mapped.dict.pool_str(off);
                let s = self.mono.new_string_u16(slice);
                if s.is_null() {
                    return core::ptr::null_mut();
                }
                if self.str_count < STR_CACHE_CAP / 2 {
                    let handle = (self.mono.gchandle_new)(s, 0);
                    self.str_cache[idx] = StrSlot { off, handle };
                    self.str_count += 1;
                }
                return s;
            }
            idx = (idx + 1) & mask;
        }
        self.mono.new_string_u16(self.mapped.dict.pool_str(off))
    }

    unsafe fn translate_mono_str(&mut self, src: *mut MonoString) -> *mut MonoString {
        let slice = self.mono.str_slice(src);
        if slice.is_empty() || slice.len() > MAX_LEN {
            return core::ptr::null_mut();
        }
        let h = fnv1a_u16(slice);
        let len32 = slice.len() as u32;
        let slot_idx = (h as usize) & (MEMO_SIZE - 1);
        let memo = self.memo[slot_idx];
        if memo.len == len32 && memo.hash == h {
            return if memo.val == EMPTY {
                core::ptr::null_mut()
            } else {
                self.get_or_create_dict_str(memo.val)
            };
        }
        let dyn_idx = (h as usize) & (DYN_CACHE_SIZE - 1);
        let dslot = self.dyn_cache[dyn_idx];
        if dslot.len == len32 && dslot.hash == h && dslot.handle != 0 {
            let target = (self.mono.gchandle_get_target)(dslot.handle) as *mut MonoString;
            if !target.is_null() {
                return target;
            }
        }
        match self.mapped.dict.translate_hashed(slice, h, &mut self.norm_buf) {
            TranslateResult::None => {
                self.memo[slot_idx] = MemoSlot { hash: h, len: len32, val: EMPTY };
                core::ptr::null_mut()
            }
            TranslateResult::Dict(off) => {
                self.memo[slot_idx] = MemoSlot { hash: h, len: len32, val: off };
                self.get_or_create_dict_str(off)
            }
            TranslateResult::Dynamic(u8s) => {
                let s = self.mono.new_string_utf8(&u8s);
                if !s.is_null() {
                    if dslot.handle != 0 {
                        (self.mono.gchandle_free)(dslot.handle);
                    }
                    let handle = (self.mono.gchandle_new)(s, 0);
                    self.dyn_cache[dyn_idx] = DynSlot { hash: h, len: len32, handle };
                }
                s
            }
        }
    }

    unsafe fn obj_name(&self, obj: *mut MonoObject) -> String {
        if obj.is_null() || self.obj_get_name.is_null() {
            return String::new();
        }
        let res = self.mono.invoke_no_args(self.obj_get_name, obj);
        if res.is_null() {
            return String::new();
        }
        let s = self.mono.str_slice(res);
        String::from_utf16_lossy(&s[..s.len().min(200)])
    }

    fn is_ru_font_name(name: &str) -> bool {
        let up = name.to_ascii_uppercase();
        up.contains("_RU_") || up.ends_with("_RU") || up.contains("RU_DYNAMIC") || up.contains("CYRILLIC")
    }

    unsafe fn reorder_fallback_list(&mut self, list: *mut MonoObject, label: &str, depth: u8) -> bool {
        if list.is_null() {
            return false;
        }
        let cls = (self.mono.object_get_class)(list);
        if cls.is_null() {
            return false;
        }
        let get_count = (self.mono.class_get_method_from_name)(cls, c"get_Count".as_ptr(), 0);
        let get_item = (self.mono.class_get_method_from_name)(cls, c"get_Item".as_ptr(), 1);
        let remove_at = (self.mono.class_get_method_from_name)(cls, c"RemoveAt".as_ptr(), 1);
        let insert = (self.mono.class_get_method_from_name)(cls, c"Insert".as_ptr(), 2);
        if get_count.is_null() || get_item.is_null() || remove_at.is_null() || insert.is_null() {
            return false;
        }
        let cnt_obj = self.mono.invoke_no_args(get_count, list);
        if cnt_obj.is_null() {
            return false;
        }
        let count = if let Some(unbox) = self.mono.object_unbox {
            let p = unbox(cnt_obj) as *const i32;
            if p.is_null() { 0 } else { *p }
        } else {
            read_at::<i32>(cnt_obj, 16)
        };
        if count <= 0 || count > 64 {
            return false;
        }

        let mut items = Vec::with_capacity(count as usize);
        let mut names = Vec::with_capacity(count as usize);
        let mut ru_idx: Option<i32> = None;

        for i in 0..count {
            let mut idx_val = i;
            let mut args: [*mut c_void; 1] = [&mut idx_val as *mut i32 as *mut c_void];
            let mut exc: *mut MonoObject = core::ptr::null_mut();
            let item = (self.mono.runtime_invoke)(get_item, list, args.as_mut_ptr(), &mut exc);
            if !exc.is_null() || item.is_null() {
                items.push(core::ptr::null_mut());
                names.push("?".to_string());
                continue;
            }
            let nm = self.obj_name(item);
            if ru_idx.is_none() && Self::is_ru_font_name(&nm) {
                ru_idx = Some(i);
            }
            items.push(item);
            names.push(nm);
        }

        if let Some(ru) = ru_idx {
            if ru > 0 {
                let ru_item = items[ru as usize];
                let mut exc: *mut MonoObject = core::ptr::null_mut();
                let mut rm_idx = ru;
                let mut rm_args: [*mut c_void; 1] = [&mut rm_idx as *mut i32 as *mut c_void];
                (self.mono.runtime_invoke)(remove_at, list, rm_args.as_mut_ptr(), &mut exc);
                if exc.is_null() {
                    let mut ins_idx: i32 = 0;
                    let mut ins_args: [*mut c_void; 2] = [&mut ins_idx as *mut i32 as *mut c_void, ru_item];
                    (self.mono.runtime_invoke)(insert, list, ins_args.as_mut_ptr(), &mut exc);
                    if exc.is_null() {
                        log_line(&format!(
                            "шрифт-фикс ({}): RU-шрифт '{}' передвинут на 0 (было [{}])",
                            label, names[ru as usize], names.join(", ")
                        ));
                    }
                }
            }
        }

        if depth < 2 {
            for item in items {
                if !item.is_null() {
                    self.fix_font_asset(item, depth + 1);
                }
            }
        }
        true
    }

    unsafe fn fix_font_asset(&mut self, fa: *mut MonoObject, depth: u8) {
        if fa.is_null() || self.fallback_off == 0 || !self.font_done.insert(fa as usize) {
            return;
        }
        let list = read_at::<*mut MonoObject>(fa, self.fallback_off);
        if !list.is_null() {
            let label = self.obj_name(fa);
            self.reorder_fallback_list(list, &label, depth);
        }
    }

    unsafe fn try_fix_font(&mut self, self_obj: *mut MonoObject) {
        if !self.global_done
            && self.global_tries < 30
            && !self.tmp_settings_get_fallbacks.is_null()
            && self.global_last.elapsed() >= Duration::from_secs(2)
        {
            self.global_tries += 1;
            self.global_last = Instant::now();
            let list = self.mono.invoke_no_args(self.tmp_settings_get_fallbacks, core::ptr::null_mut());
            if !list.is_null() && self.reorder_fallback_list(list, "TMP_Settings", 0) {
                self.global_done = true;
            }
        }
        if self.font_off == 0 {
            return;
        }
        let fa = read_at::<*mut MonoObject>(self_obj, self.font_off);
        if fa.is_null() || (fa as usize) == self.last_fa {
            return;
        }
        self.last_fa = fa as usize;
        self.fix_font_asset(fa, 0);
    }

    unsafe fn fit_text(&self, self_obj: *mut MonoObject) {
        if read_at::<u8>(self_obj, self.fo.auto_sz) != 0 {
            let mx = read_at::<f32>(self_obj, self.fo.max);
            let want = mx * FIT_MIN_SCALE;
            if mx > 0.0 && mx < 500.0 && read_at::<f32>(self_obj, self.fo.min) > want {
                write_at::<f32>(self_obj, self.fo.min, want);
            }
            return;
        }
        let mut base = if self.fo.base > 0 { read_at::<f32>(self_obj, self.fo.base) } else { 0.0 };
        if !(base > 0.0) && self.fo.size > 0 {
            base = read_at::<f32>(self_obj, self.fo.size);
        }
        if !(base > 0.0) || base > 500.0 {
            return;
        }
        write_at::<f32>(self_obj, self.fo.max, base);
        write_at::<f32>(self_obj, self.fo.min, base * FIT_MIN_SCALE);
        write_at::<u8>(self_obj, self.fo.auto_sz, 1);
    }

    unsafe fn forget_orig(&mut self, key: usize) {
        if let Some(e) = self.orig_reg.remove(&key) {
            (self.mono.gchandle_free)(e.weak);
            (self.mono.gchandle_free)(e.en);
        }
    }

    unsafe fn forget_marq(&mut self, key: usize) {
        if let Some(e) = self.marq_reg.remove(&key) {
            (self.mono.gchandle_free)(e.weak);
        }
    }

    unsafe fn track_orig(&mut self, self_obj: *mut MonoObject, src: *mut MonoString, translatable: bool) {
        let Some(weak_fn) = self.mono.gchandle_new_weakref else { return };
        let key = self_obj as usize;
        if !translatable {
            self.forget_orig(key);
            return;
        }
        if let Some(e) = self.orig_reg.get_mut(&key) {
            if (self.mono.gchandle_get_target)(e.weak) == self_obj {
                let previous = (self.mono.gchandle_get_target)(e.en) as *mut MonoString;
                if previous == src || (!previous.is_null() && self.mono.str_slice(previous) == self.mono.str_slice(src)) {
                    return;
                }
                let next = (self.mono.gchandle_new)(src, 0);
                if next != 0 {
                    (self.mono.gchandle_free)(e.en);
                    e.en = next;
                }
                return;
            }
            self.forget_orig(key);
        }
        while self.orig_reg.len() >= ORIG_MAX {
            if let Some(&k) = self.orig_reg.keys().next() {
                self.forget_orig(k);
            } else {
                break;
            }
        }
        self.orig_reg.insert(key, OrigEntry { weak: weak_fn(self_obj, 0), en: (self.mono.gchandle_new)(src, 0) });
    }

    unsafe fn track_marquee(&mut self, self_obj: *mut MonoObject, longer: bool) {
        let Some(weak_fn) = self.mono.gchandle_new_weakref else { return };
        let key = self_obj as usize;
        if !longer {
            if let Some(e) = self.marq_reg.remove(&key) {
                write_at::<i32>(self_obj, self.overflow_off, e.mode);
                (self.mono.gchandle_free)(e.weak);
            }
            return;
        }
        if self.marq_reg.contains_key(&key) {
            return;
        }
        let mode = read_at::<i32>(self_obj, self.overflow_off);
        if mode == 5 {
            return;
        }
        while self.marq_reg.len() >= MARQ_MAX {
            if let Some(&k) = self.marq_reg.keys().next() {
                self.forget_marq(k);
            } else {
                break;
            }
        }
        write_at::<i32>(self_obj, self.overflow_off, 5);
        self.marq_reg.insert(key, MarqEntry { weak: weak_fn(self_obj, 0), mode });
    }

    unsafe fn reapply_step(&mut self) {
        let Some(set_text) = SET_TEXT_ORIG else { return };
        if !self.reapply_active {
            self.reapply_queue.clear();
            self.reapply_queue.extend(self.orig_reg.keys().copied());
            self.reapply_active = true;
        }
        let show_orig = SHOW_ORIG.load(Ordering::Relaxed);
        let mut count = 0;
        while let Some(key) = self.reapply_queue.pop() {
            if count >= 48 {
                self.reapply_queue.push(key);
                break;
            }
            let Some(e) = self.orig_reg.get(&key) else { continue };
            let obj = (self.mono.gchandle_get_target)(e.weak);
            let en = (self.mono.gchandle_get_target)(e.en) as *mut MonoString;
            if obj.is_null() || en.is_null() {
                self.forget_orig(key);
                continue;
            }
            let text = if show_orig { core::ptr::null_mut() } else { self.translate_mono_str(en) };
            let target = if !text.is_null() { text } else { en };
            set_text(obj, target, 0, 0);
            if !text.is_null() && self.fit && (self.mono.string_length)(text) > (self.mono.string_length)(en) {
                self.fit_text(obj);
            }
            count += 1;
        }
        if self.reapply_queue.is_empty() {
            self.reapply_active = false;
        }
    }

    unsafe fn flip_pages(&mut self) {
        if self.set_page_method.is_null() {
            return;
        }
        let mut dead = Vec::new();
        for (&key, e) in &self.marq_reg {
            let obj = (self.mono.gchandle_get_target)(e.weak);
            if obj.is_null() {
                dead.push(key);
                continue;
            }
            let info = read_at::<*mut c_void>(obj, self.text_info_off);
            if info.is_null() {
                continue;
            }
            let pages = read_at::<i32>(info, self.page_count_off);
            let cur = read_at::<i32>(obj, self.page_off);
            let next = if pages > 1 && pages < 50 {
                if cur >= pages { 1 } else { cur + 1 }
            } else {
                1
            };
            if next != cur {
                let mut page_arg = next;
                let mut args: [*mut c_void; 1] = [&mut page_arg as *mut i32 as *mut c_void];
                let mut exc: *mut MonoObject = core::ptr::null_mut();
                (self.mono.runtime_invoke)(self.set_page_method, obj, args.as_mut_ptr(), &mut exc);
            }
        }
        for k in dead {
            self.forget_marq(k);
        }
    }

    unsafe fn tick(&mut self) {
        if Instant::now() < self.next_tick {
            return;
        }
        self.next_tick = Instant::now() + Duration::from_millis(250);
        if ORIG_DIRTY.swap(false, Ordering::AcqRel) {
            self.reapply_active = false;
            self.reapply_step();
        } else if self.reapply_active {
            self.reapply_step();
        }
        if self.marquee && self.last_flip.elapsed() >= Duration::from_secs(3) {
            self.last_flip = Instant::now();
            self.flip_pages();
        }
    }

    unsafe fn process_text(&mut self, self_obj: *mut MonoObject, src: *mut MonoString) -> *mut MonoString {
        let ru = self.translate_mono_str(src);
        let longer = !ru.is_null() && (self.mono.string_length)(ru) > (self.mono.string_length)(src);
        if self.original {
            self.track_orig(self_obj, src, !ru.is_null());
        }
        if self.marquee {
            self.track_marquee(self_obj, longer);
        }
        if ru.is_null() || SHOW_ORIG.load(Ordering::Relaxed) {
            return src;
        }
        if self.font_fix {
            self.try_fix_font(self_obj);
        }
        if self.fit && longer {
            self.fit_text(self_obj);
        }
        ru
    }
}

/* ----------------------------------------------------------- Hook Handlers */

#[cfg(target_arch = "x86_64")]
unsafe fn dispatch_text(idx: usize, self_obj: *mut MonoObject, src: *mut MonoString, a2: usize, a3: usize) {
    let Some(orig) = ORIG_FNS[idx] else { return };
    if self_obj.is_null() || src.is_null() || IN_HOOK.swap(true, Ordering::AcqRel) {
        orig(self_obj, src, a2, a3);
        return;
    }
    let t0 = Instant::now();
    let out = if let Some(lock) = STATE.get() {
        if let Ok(mut st) = lock.try_lock() {
            st.process_text(self_obj, src)
        } else {
            src
        }
    } else {
        src
    };
    TEXT_NS.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
    TEXT_CALLS.fetch_add(1, Ordering::Relaxed);
    IN_HOOK.store(false, Ordering::Release);
    orig(self_obj, out, a2, a3);
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C" fn hook_0(s: *mut MonoObject, t: *mut MonoString, a2: usize, a3: usize) { dispatch_text(0, s, t, a2, a3); }
#[cfg(target_arch = "x86_64")]
unsafe extern "C" fn hook_1(s: *mut MonoObject, t: *mut MonoString, a2: usize, a3: usize) { dispatch_text(1, s, t, a2, a3); }
#[cfg(target_arch = "x86_64")]
unsafe extern "C" fn hook_2(s: *mut MonoObject, t: *mut MonoString, a2: usize, a3: usize) { dispatch_text(2, s, t, a2, a3); }
#[cfg(target_arch = "x86_64")]
unsafe extern "C" fn hook_3(s: *mut MonoObject, t: *mut MonoString, a2: usize, a3: usize) { dispatch_text(3, s, t, a2, a3); }

#[cfg(target_arch = "x86_64")]
const HOOK_FNS: [SetTextFn; MAX_HOOKS] = [hook_0, hook_1, hook_2, hook_3];

#[cfg(target_arch = "x86_64")]
unsafe extern "C" fn tick_hook(a0: *mut c_void, a1: *mut c_void) {
    if let Some(orig) = TICK_ORIG {
        orig(a0, a1);
    }
    if IN_HOOK.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(lock) = STATE.get() {
        if let Ok(mut st) = lock.try_lock() {
            st.tick();
        }
    }
    IN_HOOK.store(false, Ordering::Release);
}

/* ----------------------------------------------------- Original Toggle Poll */

fn orig_poller(toggle_file: PathBuf) {
    let mut last_file_state: Option<bool> = None;
    #[cfg(windows)]
    let mut f9_was_down = false;

    loop {
        std::thread::sleep(Duration::from_millis(250));
        if let Ok(text) = std::fs::read_to_string(&toggle_file) {
            let st = text.trim().starts_with('1');
            if last_file_state != Some(st) {
                last_file_state = Some(st);
                if st != SHOW_ORIG.swap(st, Ordering::AcqRel) {
                    ORIG_DIRTY.store(true, Ordering::Release);
                }
            }
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
            let f9_down = unsafe { (GetAsyncKeyState(0x78) as u16 & 0x8000) != 0 };
            if f9_down && !f9_was_down {
                let next = !SHOW_ORIG.load(Ordering::Relaxed);
                SHOW_ORIG.store(next, Ordering::Release);
                ORIG_DIRTY.store(true, Ordering::Release);
            }
            f9_was_down = f9_down;
        }
    }
}

/* ----------------------------------------------------------- Worker Thread */

pub fn spawn_agent() {
    let _ = START_INSTANT.set(Instant::now());
    let _ = std::thread::Builder::new()
        .name("mtga-ru-agent".into())
        .spawn(|| {
            if let Err(e) = run_agent() {
                log_line(&format!("ошибка запуска: {}", e));
            }
        });
}

fn run_agent() -> Result<(), String> {
    let Some(ru_dir) = resolve_ru_dir() else {
        return Ok(()); // not MTGA process
    };
    let _ = std::fs::create_dir_all(&ru_dir);

    let log_file = ru_dir.join("mtga_ru.log");
    let _ = std::fs::write(&log_file, "");
    let _ = LOG_PATH.set(log_file);

    #[cfg(all(windows, target_arch = "x86_64"))]
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(crash_veh));
    }

    log_line("mtga-ru native (Rust) запущен");
    if let Some(&(ok, cnt, same)) = PROXY_DIAG.get() {
        log_line(&format!("winhttp proxy: ok={} exports={} self_loop_guard={}", ok, cnt, same));
    }

    let dict_path = ru_dir.join("dict.bin");
    let mapped = map_dict(&dict_path)?;
    let flags = mapped.dict.header().flags;
    log_line(&format!(
        "словарь загружен (mmap): {} пар, {} КБ, регулярок {} (пропущено {}), flags=0x{:x}",
        mapped.dict.header().pairs,
        mapped.dict.size() / 1024,
        mapped.dict.regex_count(),
        mapped.dict.regex_bad(),
        flags,
    ));

    let t0 = Instant::now();
    let mono = loop {
        if let Some(api) = unsafe { MonoApi::try_load() } {
            break api;
        }
        if t0.elapsed() > Duration::from_secs(180) {
            return Err("Mono runtime не загрузился за 3 минуты".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    log_line("Mono API найден, жду инициализацию домена и TMPro.TMP_Text");

    let dom = loop {
        let d = unsafe { mono.domain() };
        if !d.is_null() {
            break d;
        }
        if t0.elapsed() > Duration::from_secs(180) {
            return Err("Mono root domain не готов".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    unsafe { (mono.thread_attach)(dom) };

    std::thread::sleep(Duration::from_millis(1000));
    let text_cls: *mut MonoClass = loop {
        let cls = unsafe { mono.find_class(c"TMPro", c"TMP_Text") };
        if !cls.is_null() {
            break cls;
        }
        if t0.elapsed() > Duration::from_secs(240) {
            return Err("класс TMPro.TMP_Text не найден".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    };

    let mut fit = (flags & FLAG_FIT) != 0;
    let mut font_fix = (flags & FLAG_FONT_FIX) != 0;
    let mut marquee = (flags & FLAG_MARQUEE) != 0;
    let mut original = (flags & FLAG_ORIGINAL) != 0;
    let touch_mode = (flags & FLAG_TOUCH) != 0;
    let gamepad_mode = (flags & FLAG_GAMEPAD) != 0;

    let mut fo = FitOffsets::default();
    if fit {
        unsafe {
            fo.auto_sz = mono.field_offset(text_cls, c"m_enableAutoSizing").unwrap_or(0);
            fo.base = mono.field_offset(text_cls, c"m_fontSizeBase").unwrap_or(0);
            fo.size = mono.field_offset(text_cls, c"m_fontSize").unwrap_or(0);
            fo.min = mono.field_offset(text_cls, c"m_fontSizeMin").unwrap_or(0);
            fo.max = mono.field_offset(text_cls, c"m_fontSizeMax").unwrap_or(0);
        }
        if fo.auto_sz == 0 || fo.min == 0 || fo.max == 0 || (fo.base == 0 && fo.size == 0) {
            fit = false;
        }
    }

    let mut font_off = 0usize;
    let mut fallback_off = 0usize;
    let mut obj_get_name: *mut MonoMethod = core::ptr::null_mut();
    let mut tmp_settings_get_fallbacks: *mut MonoMethod = core::ptr::null_mut();
    if font_fix {
        unsafe {
            font_off = mono.field_offset(text_cls, c"m_fontAsset").unwrap_or(0);
            let fa_cls = mono.find_class(c"TMPro", c"TMP_FontAsset");
            fallback_off = mono.field_offset(fa_cls, c"m_FallbackFontAssetTable").unwrap_or(0);
            let obj_cls = mono.find_class(c"UnityEngine", c"Object");
            if !obj_cls.is_null() {
                obj_get_name = (mono.class_get_method_from_name)(obj_cls, c"get_name".as_ptr(), 0);
            }
            let set_cls = mono.find_class(c"TMPro", c"TMP_Settings");
            if !set_cls.is_null() {
                tmp_settings_get_fallbacks =
                    (mono.class_get_method_from_name)(set_cls, c"get_fallbackFontAssets".as_ptr(), 0);
            }
        }
        if font_off == 0 || fallback_off == 0 || obj_get_name.is_null() {
            font_fix = false;
        }
    }

    let mut overflow_off = 0usize;
    let mut page_off = 0usize;
    let mut text_info_off = 0usize;
    let mut page_count_off = 0usize;
    let mut set_page_method: *mut MonoMethod = core::ptr::null_mut();
    if marquee {
        unsafe {
            overflow_off = mono.field_offset(text_cls, c"m_overflowMode").unwrap_or(0);
            page_off = mono.field_offset(text_cls, c"m_pageToDisplay").unwrap_or(0);
            text_info_off = mono.field_offset(text_cls, c"m_textInfo").unwrap_or(0);
            let ti_cls = mono.find_class(c"TMPro", c"TMP_TextInfo");
            page_count_off = mono.field_offset(ti_cls, c"pageCount").unwrap_or(0);
            set_page_method = (mono.class_get_method_from_name)(text_cls, c"set_pageToDisplay".as_ptr(), 1);
        }
        if overflow_off == 0 || page_off == 0 || text_info_off == 0 || page_count_off == 0
            || set_page_method.is_null() || mono.gchandle_new_weakref.is_none()
        {
            marquee = false;
        }
    }
    if original && mono.gchandle_new_weakref.is_none() {
        original = false;
    }

    let mut installed = Vec::<String>::new();

    #[cfg(target_arch = "x86_64")]
    let mut detours = Vec::<Detour>::new();
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let mut hooked_addrs = Vec::<usize>::new();
        let targets: &[(&str, u32)] = &[("set_text", 1), ("SetText", 1), ("SetText", 2)];
        for &(want_name, want_argc) in targets {
            let mut iter: *mut c_void = core::ptr::null_mut();
            loop {
                let m = (mono.class_get_methods)(text_cls, &mut iter);
                if m.is_null() { break; }
                let nm_ptr: *const c_char = (mono.method_get_name)(m);
                if nm_ptr.is_null() { continue; }
                if CStr::from_ptr(nm_ptr).to_string_lossy() != want_name { continue; }
                let sig = (mono.method_signature)(m);
                if sig.is_null() || (mono.signature_get_param_count)(sig) != want_argc { continue; }
                let mut p_iter: *mut c_void = core::ptr::null_mut();
                let p0 = (mono.signature_get_params)(sig, &mut p_iter);
                if p0.is_null() || (mono.type_get_type)(p0) != MONO_TYPE_STRING { continue; }
                if want_argc == 2 {
                    let p1 = (mono.signature_get_params)(sig, &mut p_iter);
                    if p1.is_null() || (mono.type_get_type)(p1) != MONO_TYPE_BOOLEAN {
                        continue; // skip SetText(string, float) — float arg lives in XMM2!
                    }
                }
                let code_ptr = (mono.compile_method)(m);
                if code_ptr.is_null() { continue; }
                let addr = code_ptr as usize;
                if hooked_addrs.contains(&addr) || detours.len() >= MAX_HOOKS { continue; }
                let idx = detours.len();
                if let Ok(detour) = Detour::new(code_ptr as *const (), HOOK_FNS[idx] as *const ()) {
                    if detour.enable().is_ok() {
                        let orig_fn: SetTextFn = core::mem::transmute(detour.trampoline());
                        ORIG_FNS[idx] = Some(orig_fn);
                        if want_name == "set_text" && want_argc == 1 {
                            SET_TEXT_ORIG = Some(orig_fn);
                        }
                        hooked_addrs.push(addr);
                        installed.push(format!("{}/{}", want_name, want_argc));
                        detours.push(detour);
                    }
                }
            }
        }

        if (marquee || original) && !detours.is_empty() {
            let mut tick_ptr: *mut c_void = core::ptr::null_mut();
            let um_cls = mono.find_class(c"TMPro", c"TMP_UpdateManager");
            if !um_cls.is_null() {
                let m = (mono.class_get_method_from_name)(um_cls, c"DoRebuilds".as_ptr(), 0);
                if !m.is_null() { tick_ptr = (mono.compile_method)(m); }
            }
            if tick_ptr.is_null() {
                let cv_cls = mono.find_class(c"UnityEngine", c"Canvas");
                if !cv_cls.is_null() {
                    let m = (mono.class_get_method_from_name)(cv_cls, c"SendWillRenderCanvases".as_ptr(), 0);
                    if !m.is_null() { tick_ptr = (mono.compile_method)(m); }
                }
            }
            if !tick_ptr.is_null() {
                if let Ok(d) = Detour::new(tick_ptr as *const (), tick_hook as *const ()) {
                    if d.enable().is_ok() {
                        TICK_ORIG = Some(core::mem::transmute(d.trampoline()));
                        detours.push(d);
                    } else { marquee = false; original = false; }
                } else { marquee = false; original = false; }
            } else { marquee = false; original = false; }
        }
    }

    if original {
        let toggle_file = ru_dir.join("orig");
        let _ = std::thread::Builder::new()
            .name("mtga-ru-orig".into())
            .spawn(move || orig_poller(toggle_file));
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        fn flip_orig_from_input() {
            let next = !SHOW_ORIG.load(Ordering::Relaxed);
            SHOW_ORIG.store(next, Ordering::Release);
            ORIG_DIRTY.store(true, Ordering::Release);
        }
        // Перехват окна: в тач-режиме включает долгий тап = ПКМ и скрытие курсора,
        // а для геймпада даёт скрытие курсора при навигации крестовиной и золотой курсор на левом стике.
        if touch_mode || gamepad_mode {
            let info = unsafe { crate::touch_win::install_touch_mode(touch_mode, flip_orig_from_input, log_line) };
            log_line(&format!("ввод окна (тач={}): {}", touch_mode, info));
        }
        if gamepad_mode {
            let mono_static: &'static MonoApi = Box::leak(Box::new(mono));
            unsafe {
                crate::focus_ui::install(mono_static, log_line);
            }
            crate::overlay_win::spawn_overlay(log_line);
            crate::gamepad_win::spawn_gamepad(flip_orig_from_input, log_line);
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let _ = (touch_mode, gamepad_mode);

    let pairs = mapped.dict.header().pairs;
    let rx_cnt = mapped.dict.regex_count();

    let state = AgentState {
        mono,
        mapped,
        norm_buf: Vec::with_capacity(256),
        memo: vec![MemoSlot { hash: 0, len: u32::MAX, val: EMPTY }; MEMO_SIZE],
        str_cache: vec![StrSlot { off: EMPTY, handle: 0 }; STR_CACHE_CAP],
        str_count: 0,
        dyn_cache: vec![DynSlot { hash: 0, len: u32::MAX, handle: 0 }; DYN_CACHE_SIZE],
        fit,
        font_fix,
        marquee,
        original,
        font_off,
        fallback_off,
        obj_get_name,
        tmp_settings_get_fallbacks,
        font_done: HashSet::new(),
        last_fa: 0,
        global_done: false,
        global_tries: 0,
        global_last: Instant::now() - Duration::from_secs(10),
        fo,
        overflow_off,
        page_off,
        text_info_off,
        page_count_off,
        set_page_method,
        orig_reg: HashMap::new(),
        marq_reg: HashMap::new(),
        reapply_queue: Vec::new(),
        reapply_active: false,
        last_flip: Instant::now(),
        next_tick: Instant::now(),
        #[cfg(target_arch = "x86_64")]
        _detours: detours,
    };

    let _ = STATE.set(Mutex::new(state));

    log_line(&format!(
        "ИТОГ (Rust Mono): {}; словарь {}; регулярок {}; шрифт-фикс {}; умещение {}; листание {}; оригинал {}; за {} мс",
        if installed.is_empty() { "хуки не установлены".into() } else { format!("работают {}", installed.join(", ")) },
        pairs,
        rx_cnt,
        if font_fix { "вкл" } else { "выкл" },
        if fit { "вкл" } else { "выкл" },
        if marquee { "вкл" } else { "выкл" },
        if original { "вкл" } else { "выкл" },
        t0.elapsed().as_millis(),
    ));

    Ok(())
}
