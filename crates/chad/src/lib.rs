//! Stateless `chad.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaHandle, VodkaHresult, VodkaXDsp, VodkaXDspCommand,
    VodkaXDspStatus, VodkaXDspStream, VodkaXDspStreamDesc,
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
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XDspConnectWithMaximumStreamLimit`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut VodkaXDsp,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe {
        vodka_abi::vodka_XDspConnectWithMaximumStreamLimit(
            base,
            base_length,
            ir_seconds,
            max_streams,
            max_channels,
            out,
        )
    }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XDspDisconnect`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspDisconnect(dsp: *mut VodkaXDsp) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XDspDisconnect(dsp) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XDspActivate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspActivate(
    dsp: *mut VodkaXDsp,
    desc: *const VodkaXDspStreamDesc,
    status: *mut *const VodkaXDspStatus,
    stream: *mut *mut VodkaXDspStream,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XDspActivate(dsp, desc, status, stream) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XDspDeactivate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspDeactivate(stream: *mut VodkaXDspStream) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XDspDeactivate(stream) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_XDspSubmitCommand`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspSubmitCommand(
    stream: *mut VodkaXDspStream,
    command: *const VodkaXDspCommand,
    ticket: *mut u32,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_XDspSubmitCommand(stream, command, ticket) }
}
