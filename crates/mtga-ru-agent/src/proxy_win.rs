//! Zero-overhead `winhttp.dll` proxy for Windows and SteamOS/Proton.

#![cfg(all(windows, target_arch = "x86_64"))]

use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

unsafe extern "system" fn stub_unimplemented() -> usize {
    0
}

macro_rules! winhttp_exports {
    ($($name:ident),* $(,)?) => {
        #[allow(non_upper_case_globals)]
        mod slots {
            use super::*;
            $(
                #[used]
                pub static $name: AtomicPtr<c_void> = AtomicPtr::new(stub_unimplemented as *mut c_void);
            )*
        }

        pub unsafe fn init_real_winhttp(self_hmod: *mut c_void) -> (bool, usize, bool) {
            let mut dir = [0u16; 260];
            let len = GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) as usize;
            if len == 0 || len + 13 >= dir.len() {
                return (false, 0, false);
            }
            let suffix: Vec<u16> = "\\winhttp.dll\0".encode_utf16().collect();
            dir[len..len + suffix.len()].copy_from_slice(&suffix);

            let hmod = LoadLibraryW(dir.as_ptr());
            if hmod.is_null() {
                return (false, 0, false);
            }
            if hmod == self_hmod {
                // Wine returned our own module — do NOT self-loop!
                return (false, 0, true);
            }
            let mut count = 0usize;
            $(
                {
                    let cname = concat!(stringify!($name), "\0");
                    if let Some(f) = GetProcAddress(hmod, cname.as_ptr()) {
                        slots::$name.store(f as *mut c_void, Ordering::Release);
                        count += 1;
                    }
                }
            )*
            (true, count, false)
        }

        $(
            #[unsafe(no_mangle)]
            #[unsafe(naked)]
            #[allow(non_snake_case)]
            pub unsafe extern "system" fn $name() {
                core::arch::naked_asm!(
                    "jmp qword ptr [rip + {slot}]",
                    slot = sym slots::$name,
                );
            }
        )*
    };
}

winhttp_exports!(
    WinHttpAddRequestHeaders,
    WinHttpAddRequestHeadersEx,
    WinHttpCheckPlatform,
    WinHttpCloseHandle,
    WinHttpConnect,
    WinHttpCrackUrl,
    WinHttpCreateProxyResolver,
    WinHttpCreateUrl,
    WinHttpDetectAutoProxyConfigUrl,
    WinHttpFreeProxyResult,
    WinHttpFreeProxyResultEx,
    WinHttpFreeProxySettings,
    WinHttpGetDefaultProxyConfiguration,
    WinHttpGetIEProxyConfigForCurrentUser,
    WinHttpGetProxyForUrl,
    WinHttpGetProxyForUrlEx,
    WinHttpGetProxyResult,
    WinHttpGetProxyResultEx,
    WinHttpGetProxySettingsEx,
    WinHttpGetProxySettingsVersion,
    WinHttpOpen,
    WinHttpOpenRequest,
    WinHttpQueryAuthSchemes,
    WinHttpQueryDataAvailable,
    WinHttpQueryHeaders,
    WinHttpQueryHeadersEx,
    WinHttpQueryOption,
    WinHttpReadData,
    WinHttpReadProxySettings,
    WinHttpReceiveResponse,
    WinHttpRegisterProxyChangeNotification,
    WinHttpResetAutoProxy,
    WinHttpSendRequest,
    WinHttpSetCredentials,
    WinHttpSetDefaultProxyConfiguration,
    WinHttpSetOption,
    WinHttpSetProxySettingsPerUser,
    WinHttpSetStatusCallback,
    WinHttpSetTimeouts,
    WinHttpTimeFromSystemTime,
    WinHttpTimeToSystemTime,
    WinHttpUnregisterProxyChangeNotification,
    WinHttpWebSocketClose,
    WinHttpWebSocketCompleteUpgrade,
    WinHttpWebSocketQueryCloseStatus,
    WinHttpWebSocketReceive,
    WinHttpWebSocketSend,
    WinHttpWebSocketShutdown,
    WinHttpWriteData,
    WinHttpWriteProxySettings,
);
