//! Cross-OS x86_64 inline detour wrapper:
//! - Windows x86_64: delegates to `retour::RawDetour`
//! - macOS x86_64: pure-Rust `iced-x86` + `mmap`/`mprotect` 14-byte absolute jump detour

#![cfg(target_arch = "x86_64")]

#[cfg(windows)]
pub struct Detour {
    inner: retour::RawDetour,
}

#[cfg(windows)]
impl Detour {
    pub unsafe fn new(target: *const (), hook: *const ()) -> Result<Self, String> {
        let inner = retour::RawDetour::new(target, hook).map_err(|e| e.to_string())?;
        Ok(Self { inner })
    }
    pub unsafe fn enable(&self) -> Result<(), String> {
        self.inner.enable().map_err(|e| e.to_string())
    }
    pub fn trampoline(&self) -> *const () {
        self.inner.trampoline() as *const ()
    }
}

#[cfg(target_os = "macos")]
pub struct Detour {
    target: *mut u8,
    hook: *const u8,
    trampoline: *mut u8,
    stolen_len: usize,
}

#[cfg(target_os = "macos")]
unsafe impl Send for Detour {}

#[cfg(target_os = "macos")]
impl Detour {
    const JMP_LEN: usize = 14; // FF 25 00 00 00 00 <u64 abs addr>

    pub unsafe fn new(target: *const (), hook: *const ()) -> Result<Self, String> {
        use iced_x86::Decoder;

        let target_ptr = target as *mut u8;
        let code = core::slice::from_raw_parts(target_ptr, 64);
        let mut dec = Decoder::with_ip(64, code, target as u64, 0);
        let mut stolen = 0usize;
        while stolen < Self::JMP_LEN && dec.can_decode() {
            let instr = dec.decode();
            if instr.is_invalid() {
                return Err("не удалось декодировать инструкцию пролога".into());
            }
            stolen += instr.len();
        }
        if stolen < Self::JMP_LEN {
            return Err("слишком короткий метод для хука".into());
        }

        // Allocate executable trampoline page (stolen bytes + 14-byte jump back)
        let tramp = libc::mmap(
            core::ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        );
        if tramp == libc::MAP_FAILED {
            return Err("mmap трамплина не удался".into());
        }
        let tramp_u8 = tramp as *mut u8;
        core::ptr::copy_nonoverlapping(target_ptr, tramp_u8, stolen);
        let ret_addr = (target as u64).wrapping_add(stolen as u64);
        Self::write_abs_jmp(tramp_u8.add(stolen), ret_addr);

        Ok(Self {
            target: target_ptr,
            hook: hook as *const u8,
            trampoline: tramp_u8,
            stolen_len: stolen,
        })
    }

    unsafe fn write_abs_jmp(dst: *mut u8, addr: u64) {
        // jmp qword ptr [rip + 0]
        let stub: [u8; 6] = [0xFF, 0x25, 0x00, 0x00, 0x00, 0x00];
        core::ptr::copy_nonoverlapping(stub.as_ptr(), dst, 6);
        core::ptr::copy_nonoverlapping(addr.to_le_bytes().as_ptr(), dst.add(6), 8);
    }

    pub unsafe fn enable(&self) -> Result<(), String> {
        let page_size = 4096usize;
        let start = (self.target as usize) & !(page_size - 1);
        let end = ((self.target as usize) + self.stolen_len + page_size - 1) & !(page_size - 1);
        let len = end - start;
        if libc::mprotect(
            start as *mut libc::c_void,
            len,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
        ) != 0
        {
            return Err("mprotect RWX не удался".into());
        }
        Self::write_abs_jmp(self.target, self.hook as u64);
        for i in Self::JMP_LEN..self.stolen_len {
            *self.target.add(i) = 0x90; // NOP padding
        }
        let _ = libc::mprotect(
            start as *mut libc::c_void,
            len,
            libc::PROT_READ | libc::PROT_EXEC,
        );
        Ok(())
    }

    pub fn trampoline(&self) -> *const () {
        self.trampoline as *const ()
    }
}
