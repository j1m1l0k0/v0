//! `vodka_core.dll`: centralized native Windows x64 runtime owning all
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

use vodka_abi::{VODKA_DLL_PROCESS_ATTACH, VodkaBool, VodkaHandle};

/// Single shared Rust global allocator (`mimalloc` v3) inside `vodka_core.dll`.
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static HEAP: larp_gpu::Counting<mimalloc::MiMalloc> = larp_gpu::Counting(mimalloc::MiMalloc);

/// `vodka_core.dll`'s own `HMODULE`, captured atomically during `DLL_PROCESS_ATTACH`.
static CORE_HMODULE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn core_hmodule() -> usize {
    CORE_HMODULE.load(Ordering::Acquire)
}

/// Minimal loader-lock-safe `DllMain`.
///
/// Performs **no** D3D12 initialization, Agility SDK setup, GPU enumeration,
/// thread creation, MMCSS calls, file I/O, configuration parsing, logging, or
/// mutex acquisition during `DLL_PROCESS_ATTACH`. All runtime setup happens
/// lazily on the first `vodka_*` API invocation via `OnceLock`.
///
/// # Safety
/// Entry point invoked by the Windows PE loader under the loader lock.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst_dll: VodkaHandle,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> VodkaBool {
    if fdw_reason == VODKA_DLL_PROCESS_ATTACH {
        CORE_HMODULE.store(hinst_dll as usize, Ordering::Release);
        // SAFETY: valid `HMODULE` passed to `DllMain(DLL_PROCESS_ATTACH)`.
        unsafe {
            let _ = vodka_abi::DisableThreadLibraryCalls(hinst_dll);
        }
    }
    1
}

// Compile-time ABI layout parity assertions between `vodka-abi` and `larp-hle` / `larp-gpu`.
const _: () = {
    assert!(
        size_of::<vodka_abi::VodkaGuid>()
            == size_of::<larp_hle::modules::xgameruntime::Guid>()
    );
    assert!(
        align_of::<vodka_abi::VodkaGuid>()
            == align_of::<larp_hle::modules::xgameruntime::Guid>()
    );
    assert!(
        size_of::<vodka_abi::VodkaD3d12VirtualMemory>()
            == size_of::<larp_gpu::device::VirtualMemory>()
    );
    assert!(
        align_of::<vodka_abi::VodkaD3d12VirtualMemory>()
            == align_of::<larp_gpu::device::VirtualMemory>()
    );
    assert!(
        size_of::<vodka_abi::VodkaD3d12RootSignatureDesc>()
            == size_of::<larp_gpu::root::Desc>()
    );
    assert!(
        size_of::<vodka_abi::VodkaD3d12VersionedRootSignatureDesc>()
            == size_of::<larp_gpu::root::VersionedDesc>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXgResourceDesc>()
            == size_of::<larp_hle::modules::xg::ResourceDesc>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXApuConnectInput>()
            == size_of::<larp_hle::modules::apu::ConnectInput>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXApuConnectOutput>()
            == size_of::<larp_hle::modules::apu::ConnectOutput>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXApuCommandId>()
            == size_of::<larp_hle::modules::apu::CommandId>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXApuResult>()
            == size_of::<larp_hle::modules::apu::ApuResult>()
    );
    assert!(
        size_of::<vodka_abi::VodkaShapeContexts>()
            == size_of::<larp_hle::modules::audio::ShapeContexts>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXDspStreamDesc>()
            == size_of::<larp_hle::modules::dsp::StreamDesc>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXDspStatus>()
            == size_of::<larp_hle::modules::dsp::Status>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXDspCommand>()
            == size_of::<larp_hle::modules::dsp::Command>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXMemBasicInformation>()
            == size_of::<larp_hle::modules::xmem::BasicInformation>()
    );
    assert!(
        size_of::<vodka_abi::VodkaXMemWorkingSet>()
            == size_of::<larp_hle::modules::xmem::WorkingSet>()
    );
};
