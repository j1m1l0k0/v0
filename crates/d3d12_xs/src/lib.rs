//! Stateless `d3d12_xs.dll` compatibility shim forwarding all calls to `julia_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use julia_abi::{
    JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaComObject, JuliaD3d12RootSignatureDesc,
    JuliaD3d12VersionedRootSignatureDesc, JuliaD3d12VirtualMemory, JuliaGuid, JuliaHandle,
    JuliaHresult,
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

/// The `IID_ID3D12Device` the title compares against, as a data export. It
/// is the same 16-byte constant `julia_core.dll` exports
/// (`JULIA_IID_ID3D12DEVICE`): immutable ABI data, not runtime state, so
/// each module may carry its own copy (the MSVC linker does not forward
/// data exports).
#[cfg(windows)]
#[unsafe(no_mangle)]
pub static IID_ID3D12Device: JuliaGuid = julia_abi::JULIA_IID_ID3D12DEVICE;

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_D3D12ConfigureVirtualMemoryX`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12ConfigureVirtualMemoryX(
    config: *mut JuliaD3d12VirtualMemory,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_D3D12ConfigureVirtualMemoryX(config) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_D3D12XboxCreateDevice`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12XboxCreateDevice(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const JuliaGuid,
    out: *mut *const JuliaComObject,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_D3D12XboxCreateDevice(adapter, parameters, iid, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_D3D12SerializeRootSignature`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12SerializeRootSignature(
    desc: *const JuliaD3d12RootSignatureDesc,
    version: u32,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_D3D12SerializeRootSignature(desc, version, blob, error) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_D3D12SerializeVersionedRootSignature`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12SerializeVersionedRootSignature(
    desc: *const JuliaD3d12VersionedRootSignatureDesc,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_D3D12SerializeVersionedRootSignature(desc, blob, error) }
}

/// # Safety
/// Stateless C-ABI trampoline to `julia_core.dll!julia_D3D12CreateRootSignatureDeserializer`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12CreateRootSignatureDeserializer(
    blob: *const u8,
    size: usize,
    iid: *const JuliaGuid,
    out: *mut *mut c_void,
) -> JuliaHresult {
    // SAFETY: direct ABI pass-through to `julia_core.dll`.
    unsafe { julia_abi::julia_D3D12CreateRootSignatureDeserializer(blob, size, iid, out) }
}
