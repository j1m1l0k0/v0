//! `julia_core.dll`: centralized native Windows x64 runtime owning all
//! `larp-hle`, `larp-gpu`, `larp-shader`, memory/page-mapping, VFS cache,
//! `ram_pressure`, worker-pool, and standalone hook state.
//!
//! All compatibility shim DLLs (`d3d12_xs.dll`, `xg_xs.dll`, `xapu.dll`,
//! `AcpHal.dll`, `chad.dll`, `xmem.dll`, `GameInput.dll`, `XCRDAPI.dll`, and
//! `xgameruntime.dll`) are stateless C-ABI trampolines forwarding into this
//! single shared runtime instance.
#![allow(non_snake_case)]

pub mod configuration;
pub mod exports;
pub mod initialization;
pub mod standalone;

use core::ffi::c_void;
use core::mem::{align_of, size_of};
use std::sync::atomic::{AtomicUsize, Ordering};

use julia_abi::{JULIA_DLL_PROCESS_ATTACH, JuliaBool, JuliaHandle};

/// Single shared Rust global allocator (`mimalloc` v3) inside `julia_core.dll`.
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static HEAP: larp_gpu::Counting<mimalloc::MiMalloc> = larp_gpu::Counting(mimalloc::MiMalloc);

/// `julia_core.dll`'s own `HMODULE`, captured atomically during `DLL_PROCESS_ATTACH`.
static CORE_HMODULE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn core_hmodule() -> usize {
    CORE_HMODULE.load(Ordering::Acquire)
}

/// Minimal loader-lock-safe `DllMain`.
///
/// Performs **no** D3D12 initialization, Agility SDK setup, GPU enumeration,
/// thread creation, MMCSS calls, file I/O, configuration parsing, logging, or
/// mutex acquisition during `DLL_PROCESS_ATTACH`. All runtime setup happens
/// lazily on the first `julia_*` API invocation via `OnceLock`.
///
/// # Safety
/// Entry point invoked by the Windows PE loader under the loader lock.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst_dll: JuliaHandle,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> JuliaBool {
    if fdw_reason == JULIA_DLL_PROCESS_ATTACH {
        CORE_HMODULE.store(hinst_dll as usize, Ordering::Release);
        // SAFETY: valid `HMODULE` passed to `DllMain(DLL_PROCESS_ATTACH)`.
        unsafe {
            let _ = julia_abi::DisableThreadLibraryCalls(hinst_dll);
        }
    }
    1
}

// Compile-time ABI layout parity assertions between `julia-abi` and `larp-hle` / `larp-gpu`.
const _: () = {
    assert!(
        size_of::<julia_abi::JuliaGuid>()
            == size_of::<larp_hle::modules::xgameruntime::Guid>()
    );
    assert!(
        align_of::<julia_abi::JuliaGuid>()
            == align_of::<larp_hle::modules::xgameruntime::Guid>()
    );
    assert!(
        size_of::<julia_abi::JuliaD3d12VirtualMemory>()
            == size_of::<larp_gpu::device::VirtualMemory>()
    );
    assert!(
        align_of::<julia_abi::JuliaD3d12VirtualMemory>()
            == align_of::<larp_gpu::device::VirtualMemory>()
    );
    assert!(
        size_of::<julia_abi::JuliaD3d12RootSignatureDesc>()
            == size_of::<larp_gpu::root::Desc>()
    );
    assert!(
        size_of::<julia_abi::JuliaD3d12VersionedRootSignatureDesc>()
            == size_of::<larp_gpu::root::VersionedDesc>()
    );
    assert!(
        size_of::<julia_abi::JuliaXgResourceDesc>()
            == size_of::<larp_hle::modules::xg::ResourceDesc>()
    );
    assert!(
        size_of::<julia_abi::JuliaXApuConnectInput>()
            == size_of::<larp_hle::modules::apu::ConnectInput>()
    );
    assert!(
        size_of::<julia_abi::JuliaXApuConnectOutput>()
            == size_of::<larp_hle::modules::apu::ConnectOutput>()
    );
    assert!(
        size_of::<julia_abi::JuliaXApuCommandId>()
            == size_of::<larp_hle::modules::apu::CommandId>()
    );
    assert!(
        size_of::<julia_abi::JuliaXApuResult>()
            == size_of::<larp_hle::modules::apu::ApuResult>()
    );
    assert!(
        size_of::<julia_abi::JuliaShapeContexts>()
            == size_of::<larp_hle::modules::audio::ShapeContexts>()
    );
    assert!(
        size_of::<julia_abi::JuliaXDspStreamDesc>()
            == size_of::<larp_hle::modules::dsp::StreamDesc>()
    );
    assert!(
        size_of::<julia_abi::JuliaXDspStatus>()
            == size_of::<larp_hle::modules::dsp::Status>()
    );
    assert!(
        size_of::<julia_abi::JuliaXDspCommand>()
            == size_of::<larp_hle::modules::dsp::Command>()
    );
    assert!(
        size_of::<julia_abi::JuliaXMemBasicInformation>()
            == size_of::<larp_hle::modules::xmem::BasicInformation>()
    );
    assert!(
        size_of::<julia_abi::JuliaXMemWorkingSet>()
            == size_of::<larp_hle::modules::xmem::WorkingSet>()
    );
};
