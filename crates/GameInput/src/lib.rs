//! Stateless `GameInput.dll` compatibility shim forwarding ordinal `#1`
//! (`GameInputCreate`) to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaComObject, JuliaHandle, JuliaHresult,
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
/// Stateless C-ABI trampoline exported at ordinal `#1` (`GameInputCreate`)
/// forwarding to `julia_core.dll!julia_GameInputCreate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GameInputCreate(out: *mut *const JuliaComObject) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_GameInputCreate(out) }
}
