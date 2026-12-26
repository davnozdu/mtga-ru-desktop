// macOS: игра на IL2CPP (arm64) — там работает нативный C++-агент из native-agent/.
// Этот крейт — агент для Mono-сборки Windows (и Wine/Proton на SteamOS).
#[cfg(windows)]
mod agent;
#[cfg(all(windows, target_arch = "x86_64"))]
mod detour;
#[cfg(windows)]
mod mono;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod proxy_win;
#[cfg(all(windows, target_arch = "x86_64"))]
mod focus_ui;
#[cfg(all(windows, target_arch = "x86_64"))]
mod gamepad_win;
#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod nav_dirs;
#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod smart_nav;
#[cfg(all(windows, target_arch = "x86_64"))]
mod overlay_win;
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

#[cfg(all(windows, target_arch = "x86_64"))]
mod magnifier;
