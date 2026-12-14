#[cfg(any(windows, target_os = "macos"))]
mod agent;
#[cfg(target_arch = "x86_64")]
mod detour;
#[cfg(any(windows, target_os = "macos"))]
mod mono;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod proxy_win;
#[cfg(all(windows, target_arch = "x86_64"))]
mod focus_ui;
#[cfg(all(windows, target_arch = "x86_64"))]
mod gamepad_win;
#[cfg(all(windows, target_arch = "x86_64"))]
mod touch_win;

#[cfg(all(windows, target_arch = "x86_64"))]
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "system" fn DllMain(
    hinst: windows_sys::Win32::Foundation::HMODULE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls(hinst);
        let (ok, cnt, same) = proxy_win::init_real_winhttp(hinst);
        agent::set_proxy_diag(ok, cnt, same);
        agent::spawn_agent();
    }
    1
}

#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static MACOS_INIT: extern "C" fn() = macos_ctor;

#[cfg(target_os = "macos")]
extern "C" fn macos_ctor() {
    agent::spawn_agent();
}
