//! Stateless `xapu.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaHandle, JuliaHresult, JuliaXApuCommandId,
    JuliaXApuConnectInput, JuliaXApuConnectOutput, JuliaXApuConnection, JuliaXApuResult,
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
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XApuConnect`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuConnect(
    input: *const JuliaXApuConnectInput,
    output: *mut JuliaXApuConnectOutput,
    handle: *mut *mut JuliaXApuConnection,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XApuConnect(input, output, handle) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XApuDisconnect`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuDisconnect(handle: *mut JuliaXApuConnection) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XApuDisconnect(handle) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XApuEnqueueCommand`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuEnqueueCommand(
    handle: *mut JuliaXApuConnection,
    command: *const JuliaXApuCommandId,
    total: *mut u32,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XApuEnqueueCommand(handle, command, total) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XApuDequeueResult`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuDequeueResult(
    handle: *mut JuliaXApuConnection,
    out: *mut JuliaXApuResult,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XApuDequeueResult(handle, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XApuGetResultCount`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuGetResultCount(
    handle: *mut JuliaXApuConnection,
    total: *mut u32,
) -> u32 {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XApuGetResultCount(handle, total) }
}
