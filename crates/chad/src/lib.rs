//! Stateless `chad.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaHandle, JuliaHresult, JuliaXDsp, JuliaXDspCommand,
    JuliaXDspStatus, JuliaXDspStream, JuliaXDspStreamDesc,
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
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XDspConnectWithMaximumStreamLimit`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut JuliaXDsp,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe {
        julia_abi::julia_XDspConnectWithMaximumStreamLimit(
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
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XDspDisconnect`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspDisconnect(dsp: *mut JuliaXDsp) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XDspDisconnect(dsp) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XDspActivate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspActivate(
    dsp: *mut JuliaXDsp,
    desc: *const JuliaXDspStreamDesc,
    status: *mut *const JuliaXDspStatus,
    stream: *mut *mut JuliaXDspStream,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XDspActivate(dsp, desc, status, stream) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XDspDeactivate`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspDeactivate(stream: *mut JuliaXDspStream) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XDspDeactivate(stream) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_XDspSubmitCommand`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XDspSubmitCommand(
    stream: *mut JuliaXDspStream,
    command: *const JuliaXDspCommand,
    ticket: *mut u32,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_XDspSubmitCommand(stream, command, ticket) }
}
