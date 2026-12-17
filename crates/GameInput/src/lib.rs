//! Stateless `GameInput.dll` compatibility shim forwarding ordinal `#1`
//! (`GameInputCreate`) to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaComObject, VodkaHandle, VodkaHresult,
};

/// Minimal loader-lock-safe `DllMain`.
///
/// # Safety
/// Invoked by the Windows PE loader.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst_dll: VodkaHandle,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> VodkaBool {
    if fdw_reason == VODKA_DLL_PROCESS_ATTACH {
        // SAFETY: valid `HMODULE` passed to `DllMain`.
        unsafe {
            let _ = vodka_abi::DisableThreadLibraryCalls(hinst_dll);
        }
    }
    1
}

/// # Safety
/// Stateless C-ABI trampoline exported at ordinal `#1` (`GameInputCreate`)
/// forwarding to `vodka_core.dll!vodka_GameInputCreate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GameInputCreate(out: *mut *const VodkaComObject) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_GameInputCreate(out) }
}
