//! Binary dictionary (`dict.bin`, format `MTRU` v1) reader & fast lookup engine.
//!
//! 100% compatible with `mtga-ru-launcher` (Android) and `dict_format.h`.
//! Zero-copy `mmap` / `MapViewOfFile` friendly: O(1) hash table probes on UTF-16 slices.

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};

pub const MAGIC: u32 = 0x5552_544D; // "MTRU"
pub const VERSION: u32 = 1;
pub const EMPTY: u32 = 0xFFFF_FFFF;
pub const MAX_LEN: usize = 1500;

pub const FLAG_FIT: u32 = 1;
pub const FLAG_FONT_FIX: u32 = 2;
pub const FLAG_MARQUEE: u32 = 4;
pub const FLAG_ORIGINAL: u32 = 8;
pub const FLAG_TOUCH: u32 = 16;
pub const FLAG_GAMEPAD: u32 = 32;
pub const DEFAULT_FLAGS: u32 = FLAG_FIT | FLAG_FONT_FIX | FLAG_ORIGINAL;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub magic: u32,
    pub version: u32,
    pub flags: u32,
    pub port: u32,
    pub exact_cap: u32,
    pub exact_off: u32,
    pub norm_cap: u32,
    pub norm_off: u32,
    pub rx_count: u32,
    pub rx_off: u32,
    pub pool_off: u32,
    pub pool_size: u32,
    pub pairs: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub hash: u64,
    pub val: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RxPair {
    pub pattern: u32,
    pub replace: u32,
}

const _: () = assert!(core::mem::size_of::<Header>() == 64);
const _: () = assert!(core::mem::size_of::<Entry>() == 16);
const _: () = assert!(core::mem::size_of::<RxPair>() == 8);

/// 64-bit FNV-1a over UTF-16 code units.
#[inline]
pub fn fnv1a_u16(s: &[u16]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &c in s {
        h ^= c as u64;
        h = h.wrapping_mul(0x0100_0000_01B3);
    }
    h
}

#[inline]
fn is_js_ws(c: u16) -> bool {
    matches!(
        c,
        0x0020
            | 0x0009..=0x000D
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

#[inline]
fn lower_u16(c: u16) -> u16 {
    if (0x0041..=0x005A).contains(&c) {
        c + 32
    } else if (0x00C0..=0x00DE).contains(&c) && c != 0x00D7 {
        c + 32
    } else {
        c
    }
}

/// Strips `<...>` tags (1..=120 chars), collapses JS `\s`, trims edges, lowercases ASCII & Latin-1.
pub fn normalize_u16(s: &[u16], out: &mut Vec<u16>) {
    out.clear();
    let mut pend = false;
    let n = s.len();
    let mut i = 0;
    while i < n {
        let c = s[i];
        if c == b'<' as u16 {
            let mut m = 0usize;
            let limit = (i + 121).min(n - 1);
            let mut j = i + 1;
            while j <= limit {
                if s[j] == b'>' as u16 {
                    if j > i + 1 {
                        m = j;
                    }
                    break;
                }
                if s[j] == b'<' as u16 {
                    break;
                }
                j += 1;
            }
            if m != 0 {
                i = m + 1;
                continue;
            }
        }
        if is_js_ws(c) {
            pend = !out.is_empty();
            i += 1;
            continue;
        }
        if pend {
            out.push(b' ' as u16);
            pend = false;
        }
        out.push(lower_u16(c));
        i += 1;
    }
}

fn convert_replacement(rep: &str) -> String {
    let bytes = rep.as_bytes();
    let mut out = String::with_capacity(rep.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        if (bytes[i] == b'\\' || bytes[i] == b'$')
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
        {
            out.push_str("${");
            out.push(bytes[i + 1] as char);
            out.push('}');
            i += 2;
            continue;
        }
        let ch = rep[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

const BUILTIN_RX: &[(&str, &str)] = &[
    (r"^Starts in (.+)$", "Начало через ${1}"),
    (r"^Sign-up ends in (.+)$", "Регистрация завершится через ${1}"),
    (r"^Signups? close in (.+)$", "Регистрация закроется через ${1}"),
    (r"^Ends in (.+)$", "Закончится через ${1}"),
    (r"^(.+) ends in (.+)$", "${1} закончится через ${2}"),
    (r"^(.+) starts in (.+)$", "${1} начнётся через ${2}"),
    (r"^Time left[: ]+(.+)$", "Осталось: ${1}"),
    (r"^(\d+)\s+days? left$", "Осталось дней: ${1}"),
    (r"^(\d+)\s+hours? left$", "Осталось часов: ${1}"),
    (r"^(\d+)\s+minutes? left$", "Осталось минут: ${1}"),
];

#[derive(Debug, PartialEq, Eq)]
pub enum TranslateResult {
    None,
    Dict(u32),
    Dynamic(String),
}

struct CompiledRx {
    re: Regex,
    repl: String,
}

pub struct Dict {
    _base: *const u8,
    size: usize,
    header: Header,
    exact_ptr: *const Entry,
    norm_ptr: *const Entry,
    pool_ptr: *const u8,
    rx: Vec<CompiledRx>,
    rx_set: Option<RegexSet>,
    rx_bad: usize,
}

unsafe impl Send for Dict {}
unsafe impl Sync for Dict {}

impl Dict {
    /// # Safety
    /// `base..base+size` must remain valid and immutable for the lifetime of `Dict`.
    pub unsafe fn open_raw(base: *const u8, size: usize) -> Result<Self, String> {
        if base.is_null() || size < core::mem::size_of::<Header>() {
            return Err("файл словаря пуст".into());
        }
        let header = core::ptr::read_unaligned(base as *const Header);
        if header.magic != MAGIC || header.version != VERSION {
            return Err("неизвестный формат словаря".into());
        }
        let inside = |off: u64, len: u64| off <= size as u64 && len <= (size as u64) - off;
        let pow2 = |c: u32| c >= 16 && (c & (c - 1)) == 0;
        let entry_sz = core::mem::size_of::<Entry>() as u64;
        let rx_sz = core::mem::size_of::<RxPair>() as u64;

        if !pow2(header.exact_cap)
            || !pow2(header.norm_cap)
            || !inside(header.exact_off as u64, header.exact_cap as u64 * entry_sz)
            || !inside(header.norm_off as u64, header.norm_cap as u64 * entry_sz)
            || !inside(header.pool_off as u64, header.pool_size as u64)
            || !inside(header.rx_off as u64, header.rx_count as u64 * rx_sz)
            || (header.exact_off & 7) != 0
            || (header.norm_off & 7) != 0
        {
            return Err("словарь повреждён (заголовок)".into());
        }

        let exact_ptr = base.add(header.exact_off as usize) as *const Entry;
        let norm_ptr = base.add(header.norm_off as usize) as *const Entry;
        let pool_ptr = base.add(header.pool_off as usize);

        let ok_str = |off: u32| -> bool {
            if off >= header.pool_size || header.pool_size - off < 4 || (off & 3) != 0 {
                return false;
            }
            let len = core::ptr::read_unaligned(pool_ptr.add(off as usize) as *const u32);
            len <= (header.pool_size - off - 4) / 2
        };

        for i in 0..header.exact_cap as usize {
            let e = core::ptr::read_unaligned(exact_ptr.add(i));
            if e.val != EMPTY && !ok_str(e.val) {
                return Err("словарь повреждён (ключи)".into());
            }
        }
        for i in 0..header.norm_cap as usize {
            let e = core::ptr::read_unaligned(norm_ptr.add(i));
            if e.val != EMPTY && !ok_str(e.val) {
                return Err("словарь повреждён (норм. ключи)".into());
            }
        }

        let mut dict = Dict {
            _base: base,
            size,
            header,
            exact_ptr,
            norm_ptr,
            pool_ptr,
            rx: Vec::with_capacity(header.rx_count as usize + BUILTIN_RX.len()),
            rx_set: None,
            rx_bad: 0,
        };

        let mut set_pats = Vec::with_capacity(header.rx_count as usize + BUILTIN_RX.len());
        let rx_ptr = base.add(header.rx_off as usize) as *const RxPair;
        for i in 0..header.rx_count as usize {
            let rp = core::ptr::read_unaligned(rx_ptr.add(i));
            if !ok_str(rp.pattern) || !ok_str(rp.replace) {
                dict.rx_bad += 1;
                continue;
            }
            let pat = String::from_utf16_lossy(dict.pool_str(rp.pattern));
            let rep = String::from_utf16_lossy(dict.pool_str(rp.replace));
            match RegexBuilder::new(&pat).size_limit(2 * 1024 * 1024).build() {
                Ok(re) => {
                    set_pats.push(pat);
                    dict.rx.push(CompiledRx {
                        re,
                        repl: convert_replacement(&rep),
                    });
                }
                Err(_) => dict.rx_bad += 1,
            }
        }

        for &(pat, rep) in BUILTIN_RX {
            if let Ok(re) = RegexBuilder::new(pat).case_insensitive(true).build() {
                set_pats.push(format!("(?i){}", pat));
                dict.rx.push(CompiledRx {
                    re,
                    repl: rep.to_string(),
                });
            }
        }

        if !set_pats.is_empty() {
            dict.rx_set = RegexSetBuilder::new(&set_pats)
                .size_limit(16 * 1024 * 1024)
                .dfa_size_limit(16 * 1024 * 1024)
                .build()
                .ok();
        }

        Ok(dict)
    }

    #[inline]
    pub fn header(&self) -> &Header {
        &self.header
    }

    #[inline]
    pub fn size(&self) -> usize {
        self.size
    }

    #[inline]
    pub fn regex_count(&self) -> usize {
        self.rx.len()
    }

    #[inline]
    pub fn regex_bad(&self) -> usize {
        self.rx_bad
    }

    #[inline]
    pub fn pool_str(&self, off: u32) -> &[u16] {
        unsafe {
            let p = self.pool_ptr.add(off as usize);
            let len = core::ptr::read_unaligned(p as *const u32) as usize;
            core::slice::from_raw_parts(p.add(4) as *const u16, len)
        }
    }

    #[inline]
    fn probe(table: *const Entry, cap: u32, hash: u64) -> u32 {
        let mask = cap - 1;
        let mut idx = (hash as u32) & mask;
        for _ in 0..cap {
            let e = unsafe { &*table.add(idx as usize) };
            if e.val == EMPTY {
                return EMPTY;
            }
            if e.hash == hash {
                return e.val;
            }
            idx = (idx + 1) & mask;
        }
        EMPTY
    }

    #[inline]
    pub fn translate(&self, s: &[u16], norm_buf: &mut Vec<u16>) -> TranslateResult {
        if s.is_empty() || s.len() > MAX_LEN {
            return TranslateResult::None;
        }
        self.translate_hashed(s, fnv1a_u16(s), norm_buf)
    }

    pub fn translate_hashed(&self, s: &[u16], exact_hash: u64, norm_buf: &mut Vec<u16>) -> TranslateResult {
        if s.is_empty() || s.len() > MAX_LEN {
            return TranslateResult::None;
        }
        let mut has_latin = false;
        for &c in s {
            if (0x0400..=0x04FF).contains(&c) {
                return TranslateResult::None;
            }
            let lc = c | 0x20;
            if (b'a' as u16..=b'z' as u16).contains(&lc) {
                has_latin = true;
            }
        }
        if !has_latin {
            return TranslateResult::None;
        }

        let mut val = Self::probe(self.exact_ptr, self.header.exact_cap, exact_hash);
        if val == EMPTY {
            normalize_u16(s, norm_buf);
            if !norm_buf.is_empty() {
                val = Self::probe(self.norm_ptr, self.header.norm_cap, fnv1a_u16(norm_buf));
            }
        }
        if val != EMPTY {
            let target = self.pool_str(val);
            if target == s {
                return TranslateResult::None;
            }
            return TranslateResult::Dict(val);
        }

        let u8s = String::from_utf16_lossy(s);
        if let Some(tl) = crate::typeline::translate_typeline(&u8s) {
            if tl != u8s {
                return TranslateResult::Dynamic(tl);
            }
        }
        if self.rx.is_empty() {
            return TranslateResult::None;
        }

        // Однопроходный DFA (RegexSet) проверяет все регулярки разом за O(N) вместо цикла по сотне паттернов
        if let Some(set) = &self.rx_set {
            if let Some(idx) = set.matches(&u8s).into_iter().next() {
                let item = &self.rx[idx];
                let replaced = item.re.replace(&u8s, item.repl.as_str());
                if replaced.as_ref() != u8s.as_str() {
                    return TranslateResult::Dynamic(replaced.into_owned());
                }
            }
            return TranslateResult::None;
        }

        for item in &self.rx {
            if item.re.is_match(&u8s) {
                let replaced = item.re.replace(&u8s, item.repl.as_str());
                if replaced.as_ref() != u8s.as_str() {
                    return TranslateResult::Dynamic(replaced.into_owned());
                }
                return TranslateResult::None;
            }
        }
        TranslateResult::None
    }
}
