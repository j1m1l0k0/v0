//! Stateless `xg_xs.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaHandle, VodkaHresult, VodkaXgComputer,
    VodkaXgResourceDesc,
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
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XGCreateTextureComputer`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGCreateTextureComputer(
    desc: *const VodkaXgResourceDesc,
    out: *mut *mut VodkaXgComputer,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XGCreateTextureComputer(desc, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XGSuggestSwizzleMode`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGSuggestSwizzleMode(
    desc: *const VodkaXgResourceDesc,
    flags: u32,
    out: *mut u32,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XGSuggestSwizzleMode(desc, flags, out) }
}
