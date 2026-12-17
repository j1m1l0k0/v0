//! Stateless `xgameruntime.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::{c_char, c_void};

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaGuid, VodkaHandle, VodkaHresult,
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
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XGameRuntimeInitialize`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGameRuntimeInitialize() -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XGameRuntimeInitialize() }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XGameRuntimeUninitialize`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGameRuntimeUninitialize() {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XGameRuntimeUninitialize() };
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_InitializeApiImpl`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeApiImpl(version: u64, build: u64) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_InitializeApiImpl(version, build) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_InitializeApiImplEx`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeApiImplEx(
    version: u64,
    build: u64,
    flags: u64,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_InitializeApiImplEx(version, build, flags) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_InitializeApiImplEx2`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeApiImplEx2(
    version: u64,
    build: u64,
    flags: u64,
    options: *const c_void,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_InitializeApiImplEx2(version, build, flags, options) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_UninitializeApiImpl`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UninitializeApiImpl() {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_UninitializeApiImpl() };
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_QueryApiImpl`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn QueryApiImpl(
    provider: *const VodkaGuid,
    iid: *const VodkaGuid,
    out: *mut *mut c_void,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_QueryApiImpl(provider, iid, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XErrorReport`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XErrorReport(hr: VodkaHresult, message: *const c_char) {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XErrorReport(hr, message) };
}
