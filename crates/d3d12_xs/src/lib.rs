//! Stateless `d3d12_xs.dll` compatibility shim forwarding all calls to `vodka_core.dll`.
#![allow(non_snake_case)]

use core::ffi::c_void;

use vodka_abi::{
    VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaComObject, VodkaD3d12RootSignatureDesc,
    VodkaD3d12VersionedRootSignatureDesc, VodkaD3d12VirtualMemory, VodkaGuid, VodkaHandle,
    VodkaHresult,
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

/// The `IID_ID3D12Device` the title compares against, as a data export. It
/// is the same 16-byte constant `vodka_core.dll` exports
/// (`VODKA_IID_ID3D12DEVICE`): immutable ABI data, not runtime state, so
/// each module may carry its own copy (the MSVC linker does not forward
/// data exports).
#[cfg(windows)]
#[unsafe(no_mangle)]
pub static IID_ID3D12Device: VodkaGuid = vodka_abi::VODKA_IID_ID3D12DEVICE;

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_D3D12ConfigureVirtualMemoryX`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12ConfigureVirtualMemoryX(
    config: *mut VodkaD3d12VirtualMemory,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_D3D12ConfigureVirtualMemoryX(config) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_D3D12XboxCreateDevice`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12XboxCreateDevice(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const VodkaGuid,
    out: *mut *const VodkaComObject,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_D3D12XboxCreateDevice(adapter, parameters, iid, out) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_D3D12SerializeRootSignature`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12SerializeRootSignature(
    desc: *const VodkaD3d12RootSignatureDesc,
    version: u32,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_D3D12SerializeRootSignature(desc, version, blob, error) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_D3D12SerializeVersionedRootSignature`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12SerializeVersionedRootSignature(
    desc: *const VodkaD3d12VersionedRootSignatureDesc,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_D3D12SerializeVersionedRootSignature(desc, blob, error) }
}

/// # Safety
/// Stateless C-ABI trampoline to `vodka_core.dll!vodka_D3D12CreateRootSignatureDeserializer`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn D3D12CreateRootSignatureDeserializer(
    blob: *const u8,
    size: usize,
    iid: *const VodkaGuid,
    out: *mut *mut c_void,
) -> VodkaHresult {
    // SAFETY: direct ABI pass-through to `vodka_core.dll`.
    unsafe { vodka_abi::vodka_D3D12CreateRootSignatureDeserializer(blob, size, iid, out) }
}
