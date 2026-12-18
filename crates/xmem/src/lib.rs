//! Stateless `xmem.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaHandle, JuliaXMemBasicInformation,
    JuliaXMemWorkingSet,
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
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemAlloc`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemAlloc(size: usize, attributes: u64) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemAlloc(size, attributes) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemFree`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemFree(address: *mut c_void, attributes: u64) {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemFree(address, attributes) };
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemAllocDefault`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemAllocDefault(size, attributes) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemFreeDefault`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemFreeDefault(address: *mut c_void, attributes: u64) {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemFreeDefault(address, attributes) };
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemIsToolsMemAvailable`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemIsToolsMemAvailable() -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemIsToolsMemAvailable() }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemAllocatePhysicalPages`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemAllocatePhysicalPages(
    flags: u64,
    count: *mut usize,
    pages: *mut usize,
) -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemAllocatePhysicalPages(flags, count, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemFreePhysicalPages`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemFreePhysicalPages(n: usize, pages: *const usize) -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemFreePhysicalPages(n, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemMapPhysicalPages`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemMapPhysicalPages(
    address: *mut c_void,
    n: usize,
    pages: *const usize,
) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemMapPhysicalPages(address, n, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemMapPhysicalPagesScatter`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemMapPhysicalPagesScatter(
    addresses: *const *mut c_void,
    n: usize,
    pages: *const usize,
) -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemMapPhysicalPagesScatter(addresses, n, pages) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemVirtualAlloc`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemVirtualAlloc(
    base: *mut c_void,
    size: usize,
    kind: u32,
    flags: u64,
    protect: u32,
) -> *mut c_void {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemVirtualAlloc(base, size, kind, flags, protect) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemVirtualQuery`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemVirtualQuery(
    process: JuliaHandle,
    address: *const c_void,
    out: *mut JuliaXMemBasicInformation,
) -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemVirtualQuery(process, address, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemGetWorkingSetStatistics`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemGetWorkingSetStatistics(
    which: u32,
    out: *mut JuliaXMemWorkingSet,
) -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemGetWorkingSetStatistics(which, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XMemTransferMemory`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XMemTransferMemory(kind: u32, size: usize) -> JuliaBool {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XMemTransferMemory(kind, size) }
}
