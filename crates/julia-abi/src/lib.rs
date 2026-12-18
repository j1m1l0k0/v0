//! Stable Windows x64 C-ABI contract between `julia_core.dll` and the stateless
//! Xbox GDK / Scarlett compatibility shim DLLs (`d3d12_xs.dll`, `xg_xs.dll`,
//! `xapu.dll`, `AcpHal.dll`, `chad.dll`, `xmem.dll`, `GameInput.dll`,
//! `XCRDAPI.dll`, and `xgameruntime.dll`).
//!
//! No Rust-specific types (`String`, `Vec`, slices, trait objects, references,
//! or Rust smart pointers) cross this boundary. Every exported symbol uses the
//! Windows x64 calling convention (`extern "system"`).
#![deny(improper_ctypes, improper_ctypes_definitions)]
#![allow(non_snake_case)]

use core::ffi::{c_char, c_void};
use core::mem::{align_of, offset_of, size_of};

/// Monotonic C-ABI contract version exposed by `julia_core.dll!julia_ABI_Version`.
pub const JULIA_ABI_VERSION: u32 = 1;

/// Win32 `DLL_PROCESS_ATTACH` notification code (`DllMain` `fdwReason`).
pub const JULIA_DLL_PROCESS_ATTACH: u32 = 1;

/// 32-bit COM / Win32 `HRESULT` status code.
pub type JuliaHresult = i32;

/// 32-bit Win32 `BOOL` (`0` = `FALSE`, non-zero = `TRUE`), distinct from 1-byte C++ `bool`.
pub type JuliaBool = i32;

/// Raw Win32 `HANDLE` / `HMODULE`.
pub type JuliaHandle = *mut c_void;

pub const JULIA_S_OK: JuliaHresult = 0;
pub const JULIA_S_FALSE: JuliaHresult = 1;
pub const JULIA_E_NOTIMPL: JuliaHresult = 0x8000_4001_u32 as i32;
pub const JULIA_E_NOINTERFACE: JuliaHresult = 0x8000_4002_u32 as i32;
pub const JULIA_E_POINTER: JuliaHresult = 0x8000_4003_u32 as i32;
pub const JULIA_E_FAIL: JuliaHresult = 0x8000_4005_u32 as i32;
pub const JULIA_E_OUTOFMEMORY: JuliaHresult = 0x8007_000E_u32 as i32;
pub const JULIA_E_INVALIDARG: JuliaHresult = 0x8007_0057_u32 as i32;

/// 16-byte COM `GUID` / `IID` in standard Windows little-endian layout.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JuliaGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl JuliaGuid {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self {
            data1,
            data2,
            data3,
            data4,
        }
    }

    pub const fn to_bytes(self) -> [u8; 16] {
        let a = self.data1.to_le_bytes();
        let b = self.data2.to_le_bytes();
        let c = self.data3.to_le_bytes();
        let d = self.data4;
        [
            a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5],
            d[6], d[7],
        ]
    }
}

const _: () = assert!(size_of::<JuliaGuid>() == 16);
const _: () = assert!(align_of::<JuliaGuid>() == 4);

/// `IID_ID3D12Device` (`189819f1-1db6-4b57-be54-1821339b85f7`), exported as a
/// 16-byte `DATA` symbol by `d3d12_xs.dll` and `julia_core.dll`.
pub const JULIA_IID_ID3D12DEVICE: JuliaGuid = JuliaGuid::new(
    0x1898_19f1,
    0x1db6,
    0x4b57,
    [0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7],
);

// ---------------------------------------------------------------------------
// Opaque C-ABI handles owned exclusively inside `julia_core.dll`
// ---------------------------------------------------------------------------

/// Opaque COM-like runtime object (`ID3D12Device`, `IGameInput`, `IDStorageFactory`, etc.).
#[repr(C)]
pub struct JuliaComObject {
    _private: [u8; 0],
}

/// Opaque `XGTextureComputer` instance (`xg_xs.dll`).
#[repr(C)]
pub struct JuliaXgComputer {
    _private: [u8; 0],
}

/// Opaque `XApu` decoder connection (`xapu.dll`).
#[repr(C)]
pub struct JuliaXApuConnection {
    _private: [u8; 0],
}

/// Opaque `IAcpHal` instance (`AcpHal.dll`).
#[repr(C)]
pub struct JuliaAcpHal {
    _private: [u8; 0],
}

/// Opaque `XDsp` connection handle (`chad.dll`).
#[repr(C)]
pub struct JuliaXDsp {
    _private: [u8; 0],
}

/// Opaque `XDsp` active stream handle (`chad.dll`).
#[repr(C)]
pub struct JuliaXDspStream {
    _private: [u8; 0],
}

// ---------------------------------------------------------------------------
// `d3d12_xs.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Parameter block for `D3D12ConfigureVirtualMemoryX` (`0x20` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaD3d12VirtualMemory {
    pub flags: u32,
    pub page_table_pages: u32,
    pub preserved_bytes: u32,
    pub _pad: u32,
    pub lowest: u64,
    pub highest: u64,
}

const _: () = assert!(size_of::<JuliaD3d12VirtualMemory>() == 0x20);
const _: () = assert!(align_of::<JuliaD3d12VirtualMemory>() == 8);
const _: () = assert!(offset_of!(JuliaD3d12VirtualMemory, lowest) == 0x10);
const _: () = assert!(offset_of!(JuliaD3d12VirtualMemory, highest) == 0x18);

/// `D3D12_ROOT_SIGNATURE_DESC` (`0x28` bytes on x64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaD3d12RootSignatureDesc {
    pub parameter_count: u32,
    pub parameters: *const c_void,
    pub sampler_count: u32,
    pub samplers: *const c_void,
    pub flags: u32,
}

const _: () = assert!(size_of::<JuliaD3d12RootSignatureDesc>() == 0x28);
const _: () = assert!(align_of::<JuliaD3d12RootSignatureDesc>() == 8);

/// `D3D12_VERSIONED_ROOT_SIGNATURE_DESC` header (`0x30` bytes on x64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaD3d12VersionedRootSignatureDesc {
    pub version: u32,
    pub desc: JuliaD3d12RootSignatureDesc,
}

const _: () = assert!(size_of::<JuliaD3d12VersionedRootSignatureDesc>() == 0x30);
const _: () = assert!(offset_of!(JuliaD3d12VersionedRootSignatureDesc, desc) == 0x08);

// ---------------------------------------------------------------------------
// `xg_xs.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Console `D3D12_RESOURCE_DESC` passed to `XGCreateTextureComputer` and
/// `XGSuggestSwizzleMode` (`0x38` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaXgResourceDesc {
    pub dimension: u32,
    pub alignment: u64,
    pub width: u64,
    pub height: u32,
    pub depth_or_array: u16,
    pub mips: u16,
    pub format: u32,
    pub samples: u32,
    pub quality: u32,
    pub layout: u32,
    pub flags: u32,
}

const _: () = assert!(size_of::<JuliaXgResourceDesc>() == 0x38);
const _: () = assert!(align_of::<JuliaXgResourceDesc>() == 8);
const _: () = assert!(offset_of!(JuliaXgResourceDesc, layout) == 0x2c);
const _: () = assert!(offset_of!(JuliaXgResourceDesc, flags) == 0x30);

// ---------------------------------------------------------------------------
// `xapu.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Connection request passed to `XApuConnect` (`0x18` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaXApuConnectInput {
    pub process: u32,
    pub streams: u32,
    pub commands_per_stream: u32,
    pub memory: u32,
    pub frames_per_output: u32,
    pub options: u32,
}

const _: () = assert!(size_of::<JuliaXApuConnectInput>() == 0x18);

/// Connection buffer and optional notification event returned by `XApuConnect` (`0x10` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaXApuConnectOutput {
    pub memory: *mut c_void,
    pub result_event: JuliaHandle,
}

const _: () = assert!(size_of::<JuliaXApuConnectOutput>() == 0x10);

/// Common 24-byte packed command header for `XApuEnqueueCommand`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JuliaXApuCommandId {
    pub kind: u32,
    pub stream: u32,
    pub sequence: u32,
    pub options: u32,
    pub context: u64,
}

const _: () = assert!(size_of::<JuliaXApuCommandId>() == 0x18);
const _: () = assert!(align_of::<JuliaXApuCommandId>() == 1);

/// Completed packet result written by `XApuDequeueResult` (`0x50` bytes, packed).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JuliaXApuResult {
    pub id: JuliaXApuCommandId,
    pub state: u32,
    pub state_data: u64,
    pub usec: u64,
    pub error: JuliaHresult,
    pub frames: u32,
    pub output_length: u32,
    pub output: *mut u8,
    pub pitch: f32,
    pub input_length: u32,
    pub input: *const u8,
}

const _: () = assert!(size_of::<JuliaXApuResult>() == 0x50);
const _: () = assert!(align_of::<JuliaXApuResult>() == 1);

// ---------------------------------------------------------------------------
// `AcpHal.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// SHAPE context allocation table for `AcpHalAllocateShapeContexts` (`0x60` bytes, packed).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JuliaShapeContexts {
    pub counts: [u32; 6],
    pub arrays: [*mut c_void; 6],
    pub apu: [u32; 6],
}

const _: () = assert!(size_of::<JuliaShapeContexts>() == 0x60);
const _: () = assert!(align_of::<JuliaShapeContexts>() == 1);
const _: () = assert!(offset_of!(JuliaShapeContexts, arrays) == 0x18);
const _: () = assert!(offset_of!(JuliaShapeContexts, apu) == 0x48);

// ---------------------------------------------------------------------------
// `chad.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Stream activation descriptor for `XDspActivate` (`0x1c` bytes, packed).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct JuliaXDspStreamDesc {
    pub kind: u32,
    pub options: u32,
    pub frames: u32,
    pub channels: u32,
    pub ir_floats: u32,
    pub ir: *const f32,
}

const _: () = assert!(size_of::<JuliaXDspStreamDesc>() == 0x1c);
const _: () = assert!(align_of::<JuliaXDspStreamDesc>() == 1);
const _: () = assert!(offset_of!(JuliaXDspStreamDesc, ir) == 0x14);

/// Polled completion status block returned by `XDspActivate` (`0x10` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaXDspStatus {
    pub submitted: u32,
    pub completed: u32,
    pub reserved: u32,
    pub result: JuliaHresult,
}

const _: () = assert!(size_of::<JuliaXDspStatus>() == 0x10);

/// Per-block processing command passed to `XDspSubmitCommand` (`0x20` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaXDspCommand {
    pub gains: [f32; 2],
    pub input: *const f32,
    pub output: *mut f32,
    pub reserved: u64,
}

const _: () = assert!(size_of::<JuliaXDspCommand>() == 0x20);
const _: () = assert!(offset_of!(JuliaXDspCommand, input) == 0x08);
const _: () = assert!(offset_of!(JuliaXDspCommand, output) == 0x10);

// ---------------------------------------------------------------------------
// `xmem.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// x64 Win32 `MEMORY_BASIC_INFORMATION` (`0x30` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaWin32MemoryBasicInfo {
    pub base_address: *mut c_void,
    pub allocation_base: *mut c_void,
    pub allocation_protect: u32,
    pub partition_id: u16,
    pub _pad0: u16,
    pub region_size: usize,
    pub state: u32,
    pub protect: u32,
    pub kind: u32,
    pub _pad1: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<JuliaWin32MemoryBasicInfo>() == 0x30);

/// Output buffer for `XMemVirtualQuery` (`0x40` bytes on x64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JuliaXMemBasicInformation {
    pub host: JuliaWin32MemoryBasicInfo,
    pub flags: u64,
    pub tag_code: u32,
    pub tag: [u8; 4],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<JuliaXMemBasicInformation>() == 0x40);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(offset_of!(JuliaXMemBasicInformation, flags) == 0x30);

/// Output statistics block for `XMemGetWorkingSetStatistics` (`0x50` bytes on x64).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct JuliaXMemWorkingSet {
    pub title_limit: usize,
    pub title_used: usize,
    pub tools_limit: usize,
    pub tools_used: usize,
    pub stack_used: u32,
    pub physical_pages: u32,
    pub gpu_optimal_limit: usize,
    pub gpu_optimal_used: usize,
    pub tools_gpu_optimal_limit: usize,
    pub tools_gpu_optimal_used: usize,
    pub kernel_pool_used: u32,
    pub kernel_pool_limit: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<JuliaXMemWorkingSet>() == 0x50);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(offset_of!(JuliaXMemWorkingSet, gpu_optimal_limit) == 0x28);

// ---------------------------------------------------------------------------
// Loader-lock safe Win32 helper for minimal shim `DllMain` implementations
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Suppresses `DLL_THREAD_ATTACH` / `DLL_THREAD_DETACH` notifications for a
    /// stateless shim DLL (`kernel32.dll!DisableThreadLibraryCalls`).
    pub fn DisableThreadLibraryCalls(module: JuliaHandle) -> JuliaBool;
}

// ---------------------------------------------------------------------------
// Cross-DLL `julia_core.dll` C-ABI Import Surface (`raw-dylib`)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[link(name = "julia_core", kind = "raw-dylib")]
unsafe extern "system" {
    /// Returns [`JULIA_ABI_VERSION`] without triggering heavy GPU initialization.
    pub fn julia_ABI_Version() -> u32;

    // --- d3d12_xs.dll (5 function exports; IID_ID3D12Device is a 16-byte DATA symbol) ---

    /// ABI contract: `d3d12_xs.dll!D3D12ConfigureVirtualMemoryX`.
    /// Lazily initializes `julia_core` on first call and populates `[lowest, highest]`.
    pub fn julia_D3D12ConfigureVirtualMemoryX(
        config: *mut JuliaD3d12VirtualMemory,
    ) -> JuliaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12XboxCreateDevice`.
    /// Lazily initializes `julia_core`, wires `XMemAlloc`/`XMemFree`, and writes `*out`.
    pub fn julia_D3D12XboxCreateDevice(
        adapter: *const c_void,
        parameters: *const u32,
        iid: *const JuliaGuid,
        out: *mut *const JuliaComObject,
    ) -> JuliaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12SerializeRootSignature`.
    /// Strips Xbox-specific root flags (`0xff00_0000`) and forwards to host `d3d12.dll`.
    pub fn julia_D3D12SerializeRootSignature(
        desc: *const JuliaD3d12RootSignatureDesc,
        version: u32,
        blob: *mut *mut c_void,
        error: *mut *mut c_void,
    ) -> JuliaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12SerializeVersionedRootSignature`.
    /// Strips Xbox-specific root flags and forwards to host `d3d12.dll`.
    pub fn julia_D3D12SerializeVersionedRootSignature(
        desc: *const JuliaD3d12VersionedRootSignatureDesc,
        blob: *mut *mut c_void,
        error: *mut *mut c_void,
    ) -> JuliaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12CreateRootSignatureDeserializer`.
    /// Forwards root signature blob deserialization to host `d3d12.dll`.
    pub fn julia_D3D12CreateRootSignatureDeserializer(
        blob: *const u8,
        size: usize,
        iid: *const JuliaGuid,
        out: *mut *mut c_void,
    ) -> JuliaHresult;

    // --- xg_xs.dll (2 function exports) ---

    /// ABI contract: `xg_xs.dll!XGCreateTextureComputer`.
    /// Allocates a COM-counted `XGTextureComputer` on `julia_core`'s heap.
    pub fn julia_XGCreateTextureComputer(
        desc: *const JuliaXgResourceDesc,
        out: *mut *mut JuliaXgComputer,
    ) -> JuliaHresult;

    /// ABI contract: `xg_xs.dll!XGSuggestSwizzleMode`.
    /// Computes `0x100 | swizzle_mode` into `*out`.
    pub fn julia_XGSuggestSwizzleMode(
        desc: *const JuliaXgResourceDesc,
        flags: u32,
        out: *mut u32,
    ) -> JuliaHresult;

    // --- xapu.dll (5 function exports) ---

    /// ABI contract: `xapu.dll!XApuConnect`.
    /// Opens an Opus hardware-decoder stream group owned by `julia_core`.
    pub fn julia_XApuConnect(
        input: *const JuliaXApuConnectInput,
        output: *mut JuliaXApuConnectOutput,
        handle: *mut *mut JuliaXApuConnection,
    ) -> JuliaHresult;

    /// ABI contract: `xapu.dll!XApuDisconnect`.
    /// Drains in-flight worker jobs and releases `handle`.
    pub fn julia_XApuDisconnect(handle: *mut JuliaXApuConnection) -> JuliaHresult;

    /// ABI contract: `xapu.dll!XApuEnqueueCommand`.
    /// Enqueues an Opus stream command header/payload.
    pub fn julia_XApuEnqueueCommand(
        handle: *mut JuliaXApuConnection,
        command: *const JuliaXApuCommandId,
        total: *mut u32,
    ) -> JuliaHresult;

    /// ABI contract: `xapu.dll!XApuDequeueResult`.
    /// Pops the next completed result in submission order (`0x8AC8_1001` while pending).
    pub fn julia_XApuDequeueResult(
        handle: *mut JuliaXApuConnection,
        out: *mut JuliaXApuResult,
    ) -> JuliaHresult;

    /// ABI contract: `xapu.dll!XApuGetResultCount`.
    /// Returns the ready-prefix result count and optionally writes `*total`.
    pub fn julia_XApuGetResultCount(handle: *mut JuliaXApuConnection, total: *mut u32) -> u32;

    // --- AcpHal.dll (9 function exports) ---

    /// ABI contract: `AcpHal.dll!AcpHalAllocateShapeContexts`.
    pub fn julia_AcpHalAllocateShapeContexts(contexts: *mut JuliaShapeContexts) -> JuliaHresult;

    /// ABI contract: `AcpHal.dll!AcpHalReleaseShapeContexts`.
    pub fn julia_AcpHalReleaseShapeContexts() -> JuliaHresult;

    /// ABI contract: `AcpHal.dll!AcpHalCreate`.
    pub fn julia_AcpHalCreate(out: *mut *mut JuliaAcpHal) -> JuliaHresult;

    /// ABI contract: `AcpHal.dll!ApuAlloc`.
    pub fn julia_ApuAlloc(
        out: *mut *mut c_void,
        apu: *mut u32,
        size: u32,
        align: u32,
        flags: u32,
    ) -> JuliaHresult;

    /// ABI contract: `AcpHal.dll!ApuCreateHeap`.
    pub fn julia_ApuCreateHeap(cached: u32, non_cached: u32) -> JuliaHresult;

    /// ABI contract: `AcpHal.dll!ApuFree`.
    pub fn julia_ApuFree(ptr: *mut c_void);

    /// ABI contract: `AcpHal.dll!ApuIsVirtualAddressValid`.
    /// Note: Microsoft GDK `acphal.h` returns 1-byte C++ `bool` in `AL` (not 4-byte `BOOL`).
    pub fn julia_ApuIsVirtualAddressValid(ptr: *const c_void, align: u32) -> bool;

    /// ABI contract: `AcpHal.dll!ApuMapApuAddress`.
    pub fn julia_ApuMapApuAddress(apu: u32) -> *mut c_void;

    /// ABI contract: `AcpHal.dll!ApuMapVirtualAddress`.
    pub fn julia_ApuMapVirtualAddress(ptr: *const c_void) -> u32;

    // --- chad.dll (5 function exports) ---

    /// ABI contract: `chad.dll!XDspConnectWithMaximumStreamLimit`.
    pub fn julia_XDspConnectWithMaximumStreamLimit(
        base: *mut c_void,
        base_length: u32,
        ir_seconds: u32,
        max_streams: u32,
        max_channels: u32,
        out: *mut *mut JuliaXDsp,
    ) -> JuliaHresult;

    /// ABI contract: `chad.dll!XDspDisconnect`.
    pub fn julia_XDspDisconnect(dsp: *mut JuliaXDsp) -> JuliaHresult;

    /// ABI contract: `chad.dll!XDspActivate`.
    pub fn julia_XDspActivate(
        dsp: *mut JuliaXDsp,
        desc: *const JuliaXDspStreamDesc,
        status: *mut *const JuliaXDspStatus,
        stream: *mut *mut JuliaXDspStream,
    ) -> JuliaHresult;

    /// ABI contract: `chad.dll!XDspDeactivate`.
    pub fn julia_XDspDeactivate(stream: *mut JuliaXDspStream) -> JuliaHresult;

    /// ABI contract: `chad.dll!XDspSubmitCommand`.
    pub fn julia_XDspSubmitCommand(
        stream: *mut JuliaXDspStream,
        command: *const JuliaXDspCommand,
        ticket: *mut u32,
    ) -> JuliaHresult;

    // --- xmem.dll (13 function exports) ---

    /// ABI contract: `xmem.dll!XMemAlloc`.
    pub fn julia_XMemAlloc(size: usize, attributes: u64) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemFree`.
    pub fn julia_XMemFree(address: *mut c_void, attributes: u64);

    /// ABI contract: `xmem.dll!XMemAllocDefault`.
    pub fn julia_XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemFreeDefault`.
    pub fn julia_XMemFreeDefault(address: *mut c_void, attributes: u64);

    /// ABI contract: `xmem.dll!XMemIsToolsMemAvailable`.
    pub fn julia_XMemIsToolsMemAvailable() -> JuliaBool;

    /// ABI contract: `xmem.dll!XMemAllocatePhysicalPages`.
    pub fn julia_XMemAllocatePhysicalPages(
        flags: u64,
        count: *mut usize,
        pages: *mut usize,
    ) -> JuliaBool;

    /// ABI contract: `xmem.dll!XMemFreePhysicalPages`.
    pub fn julia_XMemFreePhysicalPages(n: usize, pages: *const usize) -> JuliaBool;

    /// ABI contract: `xmem.dll!XMemMapPhysicalPages`.
    pub fn julia_XMemMapPhysicalPages(
        address: *mut c_void,
        n: usize,
        pages: *const usize,
    ) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemMapPhysicalPagesScatter`.
    pub fn julia_XMemMapPhysicalPagesScatter(
        addresses: *const *mut c_void,
        n: usize,
        pages: *const usize,
    ) -> JuliaBool;

    /// ABI contract: `xmem.dll!XMemVirtualAlloc`.
    pub fn julia_XMemVirtualAlloc(
        base: *mut c_void,
        size: usize,
        kind: u32,
        flags: u64,
        protect: u32,
    ) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemVirtualQuery`.
    pub fn julia_XMemVirtualQuery(
        process: JuliaHandle,
        address: *const c_void,
        out: *mut JuliaXMemBasicInformation,
    ) -> JuliaBool;

    /// ABI contract: `xmem.dll!XMemGetWorkingSetStatistics`.
    pub fn julia_XMemGetWorkingSetStatistics(
        which: u32,
        out: *mut JuliaXMemWorkingSet,
    ) -> JuliaBool;

    /// ABI contract: `xmem.dll!XMemTransferMemory`.
    pub fn julia_XMemTransferMemory(kind: u32, size: usize) -> JuliaBool;

    // --- GameInput.dll (1 ordinal-#1 / named export) ---

    /// ABI contract: `GameInput.dll!#1` (`GameInputCreate`).
    pub fn julia_GameInputCreate(out: *mut *const JuliaComObject) -> JuliaHresult;

    // --- XCRDAPI.dll (1 function export) ---

    /// ABI contract: `XCRDAPI.dll!DStorageGetFactory`.
    pub fn julia_DStorageGetFactory(
        iid: *const JuliaGuid,
        out: *mut *mut c_void,
    ) -> JuliaHresult;

    // --- xgameruntime.dll (8 function exports) ---

    /// ABI contract: `xgameruntime.dll!XGameRuntimeInitialize`.
    pub fn julia_XGameRuntimeInitialize() -> JuliaHresult;

    /// ABI contract: `xgameruntime.dll!XGameRuntimeUninitialize`.
    pub fn julia_XGameRuntimeUninitialize();

    /// ABI contract: `xgameruntime.dll!InitializeApiImpl`.
    pub fn julia_InitializeApiImpl(version: u64, build: u64) -> JuliaHresult;

    /// ABI contract: `xgameruntime.dll!InitializeApiImplEx`.
    pub fn julia_InitializeApiImplEx(version: u64, build: u64, flags: u64) -> JuliaHresult;

    /// ABI contract: `xgameruntime.dll!InitializeApiImplEx2`.
    pub fn julia_InitializeApiImplEx2(
        version: u64,
        build: u64,
        flags: u64,
        options: *const c_void,
    ) -> JuliaHresult;

    /// ABI contract: `xgameruntime.dll!UninitializeApiImpl`.
    pub fn julia_UninitializeApiImpl();

    /// ABI contract: `xgameruntime.dll!QueryApiImpl`.
    pub fn julia_QueryApiImpl(
        provider: *const JuliaGuid,
        iid: *const JuliaGuid,
        out: *mut *mut c_void,
    ) -> JuliaHresult;

    /// ABI contract: `xgameruntime.dll!XErrorReport`.
    pub fn julia_XErrorReport(hr: JuliaHresult, message: *const c_char);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iid_id3d12device_bytes_match_pc_and_xbox_guid() {
        assert_eq!(
            JULIA_IID_ID3D12DEVICE.to_bytes(),
            [
                0xf1, 0x19, 0x98, 0x18, 0xb6, 0x1d, 0x57, 0x4b, 0xbe, 0x54, 0x18, 0x21, 0x33,
                0x9b, 0x85, 0xf7,
            ]
        );
    }

    #[test]
    fn packed_and_aligned_struct_layouts_match_gdk_contracts() {
        assert_eq!(size_of::<JuliaD3d12VirtualMemory>(), 0x20);
        assert_eq!(size_of::<JuliaD3d12RootSignatureDesc>(), 0x28);
        assert_eq!(size_of::<JuliaD3d12VersionedRootSignatureDesc>(), 0x30);
        assert_eq!(size_of::<JuliaXgResourceDesc>(), 0x38);
        assert_eq!(size_of::<JuliaXApuConnectInput>(), 0x18);
        assert_eq!(size_of::<JuliaXApuConnectOutput>(), 0x10);
        assert_eq!(size_of::<JuliaXApuCommandId>(), 0x18);
        assert_eq!(size_of::<JuliaXApuResult>(), 0x50);
        assert_eq!(size_of::<JuliaShapeContexts>(), 0x60);
        assert_eq!(size_of::<JuliaXDspStreamDesc>(), 0x1c);
        assert_eq!(size_of::<JuliaXDspStatus>(), 0x10);
        assert_eq!(size_of::<JuliaXDspCommand>(), 0x20);
        assert_eq!(size_of::<JuliaXMemBasicInformation>(), 0x40);
        assert_eq!(size_of::<JuliaXMemWorkingSet>(), 0x50);
    }
}
