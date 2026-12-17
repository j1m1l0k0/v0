//! Stateless `AcpHal.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaAcpHal, VodkaBool, VodkaHandle, VodkaHresult,
    VodkaShapeContexts,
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
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_AcpHalAllocateShapeContexts`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AcpHalAllocateShapeContexts(
    contexts: *mut VodkaShapeContexts,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_AcpHalAllocateShapeContexts(contexts) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_AcpHalReleaseShapeContexts`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AcpHalReleaseShapeContexts() -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_AcpHalReleaseShapeContexts() }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_AcpHalCreate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn AcpHalCreate(out: *mut *mut VodkaAcpHal) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_AcpHalCreate(out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_ApuAlloc`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuAlloc(
    out: *mut *mut c_void,
    apu: *mut u32,
    size: u32,
    align: u32,
    flags: u32,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_ApuAlloc(out, apu, size, align, flags) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_ApuCreateHeap`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuCreateHeap(cached: u32, non_cached: u32) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_ApuCreateHeap(cached, non_cached) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_ApuFree`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuFree(ptr: *mut c_void) {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_ApuFree(ptr) };
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_ApuIsVirtualAddressValid`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuIsVirtualAddressValid(ptr: *const c_void, align: u32) -> bool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll` (1-byte `bool` in `AL`).
    unsafe { vodka_abi::vodka_ApuIsVirtualAddressValid(ptr, align) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_ApuMapApuAddress`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuMapApuAddress(apu: u32) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_ApuMapApuAddress(apu) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_ApuMapVirtualAddress`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ApuMapVirtualAddress(ptr: *const c_void) -> u32 {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_ApuMapVirtualAddress(ptr) }
}
