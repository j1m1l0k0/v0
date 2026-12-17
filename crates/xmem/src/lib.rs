//! Stateless `xmem.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaHandle, VodkaXMemBasicInformation,
    VodkaXMemWorkingSet,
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
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemAlloc`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemAlloc(size: usize, attributes: u64) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemAlloc(size, attributes) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemFree`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemFree(address: *mut c_void, attributes: u64) {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemFree(address, attributes) };
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemAllocDefault`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemAllocDefault(size, attributes) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemFreeDefault`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemFreeDefault(address: *mut c_void, attributes: u64) {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemFreeDefault(address, attributes) };
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemIsToolsMemAvailable`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemIsToolsMemAvailable() -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemIsToolsMemAvailable() }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemAllocatePhysicalPages`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemAllocatePhysicalPages(
    flags: u64,
    count: *mut usize,
    pages: *mut usize,
) -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemAllocatePhysicalPages(flags, count, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemFreePhysicalPages`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemFreePhysicalPages(n: usize, pages: *const usize) -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemFreePhysicalPages(n, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemMapPhysicalPages`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemMapPhysicalPages(
    address: *mut c_void,
    n: usize,
    pages: *const usize,
) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemMapPhysicalPages(address, n, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemMapPhysicalPagesScatter`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemMapPhysicalPagesScatter(
    addresses: *const *mut c_void,
    n: usize,
    pages: *const usize,
) -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemMapPhysicalPagesScatter(addresses, n, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemVirtualAlloc`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemVirtualAlloc(
    base: *mut c_void,
    size: usize,
    kind: u32,
    flags: u64,
    protect: u32,
) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemVirtualAlloc(base, size, kind, flags, protect) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemVirtualQuery`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemVirtualQuery(
    process: VodkaHandle,
    address: *const c_void,
    out: *mut VodkaXMemBasicInformation,
) -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemVirtualQuery(process, address, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemGetWorkingSetStatistics`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemGetWorkingSetStatistics(
    which: u32,
    out: *mut VodkaXMemWorkingSet,
) -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemGetWorkingSetStatistics(which, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XMemTransferMemory`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemTransferMemory(kind: u32, size: usize) -> VodkaBool {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XMemTransferMemory(kind, size) }
}
