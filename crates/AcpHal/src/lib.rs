//! Stateless `AcpHal.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaAcpHal, JuliaBool, JuliaHandle, JuliaHresult,
    JuliaShapeContexts,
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
/// Stateless C-ABI trampoline to `julia_core.dll!julia_AcpHalAllocateShapeContexts`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AcpHalAllocateShapeContexts(
    contexts: *mut JuliaShapeContexts,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_AcpHalAllocateShapeContexts(contexts) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_AcpHalReleaseShapeContexts`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AcpHalReleaseShapeContexts() -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_AcpHalReleaseShapeContexts() }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_AcpHalCreate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AcpHalCreate(out: *mut *mut JuliaAcpHal) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_AcpHalCreate(out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_ApuAlloc`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuAlloc(
    out: *mut *mut c_void,
    apu: *mut u32,
    size: u32,
    align: u32,
    flags: u32,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_ApuAlloc(out, apu, size, align, flags) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_ApuCreateHeap`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuCreateHeap(cached: u32, non_cached: u32) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_ApuCreateHeap(cached, non_cached) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_ApuFree`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuFree(ptr: *mut c_void) {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_ApuFree(ptr) };
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_ApuIsVirtualAddressValid`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuIsVirtualAddressValid(ptr: *const c_void, align: u32) -> bool {
    // SAFETY: direct ABI pass-through to `julia_core.dll` (1-byte `bool` in `AL`).
    unsafe { julia_abi::julia_ApuIsVirtualAddressValid(ptr, align) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_ApuMapApuAddress`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuMapApuAddress(apu: u32) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_ApuMapApuAddress(apu) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_ApuMapVirtualAddress`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuMapVirtualAddress(ptr: *const c_void) -> u32 {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_ApuMapVirtualAddress(ptr) }
}
