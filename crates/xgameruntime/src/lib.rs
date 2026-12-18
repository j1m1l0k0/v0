//! Stateless `xgameruntime.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::{c_char, c_void};

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaGuid, JuliaHandle, JuliaHresult,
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
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XGameRuntimeInitialize`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGameRuntimeInitialize() -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XGameRuntimeInitialize() }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XGameRuntimeUninitialize`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XGameRuntimeUninitialize() {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XGameRuntimeUninitialize() };
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_InitializeApiImpl`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeApiImpl(version: u64, build: u64) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_InitializeApiImpl(version, build) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_InitializeApiImplEx`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeApiImplEx(
    version: u64,
    build: u64,
    flags: u64,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_InitializeApiImplEx(version, build, flags) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_InitializeApiImplEx2`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeApiImplEx2(
    version: u64,
    build: u64,
    flags: u64,
    options: *const c_void,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_InitializeApiImplEx2(version, build, flags, options) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_UninitializeApiImpl`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UninitializeApiImpl() {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_UninitializeApiImpl() };
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_QueryApiImpl`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn QueryApiImpl(
    provider: *const JuliaGuid,
    iid: *const JuliaGuid,
    out: *mut *mut c_void,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_QueryApiImpl(provider, iid, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XErrorReport`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XErrorReport(hr: JuliaHresult, message: *const c_char) {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XErrorReport(hr, message) };
}
