//! Stateless `xg_xs.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaHandle, JuliaHresult, JuliaXgComputer,
    JuliaXgResourceDesc,
};

/// Minimal loader-lock-safe `DllMain`.
///
/// # Safety
/// Invoked by the Windows PE loader.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst_dll: JuliaHandle,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> JuliaBool {
    if fdw_reason == JULIA_DLL_PROCESS_ATTACH {
        // SAFETY: valid `HMODULE` passed to `DllMain`.
        unsafe {
            let _ = julia_abi::DisableThreadLibraryCalls(hinst_dll);
        }
    }
    1
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XGCreateTextureComputer`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGCreateTextureComputer(
    desc: *const JuliaXgResourceDesc,
    out: *mut *mut JuliaXgComputer,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XGCreateTextureComputer(desc, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XGSuggestSwizzleMode`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGSuggestSwizzleMode(
    desc: *const JuliaXgResourceDesc,
    flags: u32,
    out: *mut u32,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XGSuggestSwizzleMode(desc, flags, out) }
}
