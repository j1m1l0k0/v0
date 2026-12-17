//! Stateless `xapu.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaHandle, VodkaHresult, VodkaXApuCommandId,
    VodkaXApuConnectInput, VodkaXApuConnectOutput, VodkaXApuConnection, VodkaXApuResult,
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
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XApuConnect`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuConnect(
    input: *const VodkaXApuConnectInput,
    output: *mut VodkaXApuConnectOutput,
    handle: *mut *mut VodkaXApuConnection,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XApuConnect(input, output, handle) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XApuDisconnect`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuDisconnect(handle: *mut VodkaXApuConnection) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XApuDisconnect(handle) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XApuEnqueueCommand`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuEnqueueCommand(
    handle: *mut VodkaXApuConnection,
    command: *const VodkaXApuCommandId,
    total: *mut u32,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XApuEnqueueCommand(handle, command, total) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XApuDequeueResult`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuDequeueResult(
    handle: *mut VodkaXApuConnection,
    out: *mut VodkaXApuResult,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XApuDequeueResult(handle, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XApuGetResultCount`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XApuGetResultCount(
    handle: *mut VodkaXApuConnection,
    total: *mut u32,
) -> u32 {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XApuGetResultCount(handle, total) }
}
