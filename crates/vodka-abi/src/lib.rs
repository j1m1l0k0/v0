//! Stable Windows x64 C-ABI contract between `vodka_core.dll` and the stateless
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

/// Monotonic C-ABI contract version exposed by `vodka_core.dll!vodka_ABI_Version`.
pub const VODKA_ABI_VERSION: u32 = 1;

/// Win32 `DLL_PROCESS_ATTACH` notification code (`DllMain` `fdwReason`).
pub const VODKA_DLL_PROCESS_ATTACH: u32 = 1;

/// 32-bit COM / Win32 `HRESULT` status code.
pub type VodkaHresult = i32;

/// 32-bit Win32 `BOOL` (`0` = `FALSE`, non-zero = `TRUE`), distinct from 1-byte C++ `bool`.
pub type VodkaBool = i32;

/// Raw Win32 `HANDLE` / `HMODULE`.
pub type VodkaHandle = *mut c_void;

pub const VODKA_S_OK: VodkaHresult = 0;
pub const VODKA_S_FALSE: VodkaHresult = 1;
pub const VODKA_E_NOTIMPL: VodkaHresult = 0x8000_4001_u32 as i32;
pub const VODKA_E_NOINTERFACE: VodkaHresult = 0x8000_4002_u32 as i32;
pub const VODKA_E_POINTER: VodkaHresult = 0x8000_4003_u32 as i32;
pub const VODKA_E_FAIL: VodkaHresult = 0x8000_4005_u32 as i32;
pub const VODKA_E_OUTOFMEMORY: VodkaHresult = 0x8007_000E_u32 as i32;
pub const VODKA_E_INVALIDARG: VodkaHresult = 0x8007_0057_u32 as i32;

/// 16-byte COM `GUID` / `IID` in standard Windows little-endian layout.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VodkaGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl VodkaGuid {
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

const _: () = assert!(size_of::<VodkaGuid>() == 16);
const _: () = assert!(align_of::<VodkaGuid>() == 4);

/// `IID_ID3D12Device` (`189819f1-1db6-4b57-be54-1821339b85f7`), exported as a
/// 16-byte `DATA` symbol by `d3d12_xs.dll` and `vodka_core.dll`.
pub const VODKA_IID_ID3D12DEVICE: VodkaGuid = VodkaGuid::new(
    0x1898_19f1,
    0x1db6,
    0x4b57,
    [0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7],
);

// ---------------------------------------------------------------------------
// Opaque C-ABI handles owned exclusively inside `vodka_core.dll`
// ---------------------------------------------------------------------------

/// Opaque COM-like runtime object (`ID3D12Device`, `IGameInput`, `IDStorageFactory`, etc.).
#[repr(C)]
pub struct VodkaComObject {
    _private: [u8; 0],
}

/// Opaque `XGTextureComputer` instance (`xg_xs.dll`).
#[repr(C)]
pub struct VodkaXgComputer {
    _private: [u8; 0],
}

/// Opaque `XApu` decoder connection (`xapu.dll`).
#[repr(C)]
pub struct VodkaXApuConnection {
    _private: [u8; 0],
}

/// Opaque `IAcpHal` instance (`AcpHal.dll`).
#[repr(C)]
pub struct VodkaAcpHal {
    _private: [u8; 0],
}

/// Opaque `XDsp` connection handle (`chad.dll`).
#[repr(C)]
pub struct VodkaXDsp {
    _private: [u8; 0],
}

/// Opaque `XDsp` active stream handle (`chad.dll`).
#[repr(C)]
pub struct VodkaXDspStream {
    _private: [u8; 0],
}

// ---------------------------------------------------------------------------
// `d3d12_xs.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Parameter block for `D3D12ConfigureVirtualMemoryX` (`0x20` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaD3d12VirtualMemory {
    pub flags: u32,
    pub page_table_pages: u32,
    pub preserved_bytes: u32,
    pub _pad: u32,
    pub lowest: u64,
    pub highest: u64,
}

const _: () = assert!(size_of::<VodkaD3d12VirtualMemory>() == 0x20);
const _: () = assert!(align_of::<VodkaD3d12VirtualMemory>() == 8);
const _: () = assert!(offset_of!(VodkaD3d12VirtualMemory, lowest) == 0x10);
const _: () = assert!(offset_of!(VodkaD3d12VirtualMemory, highest) == 0x18);

/// `D3D12_ROOT_SIGNATURE_DESC` (`0x28` bytes on x64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaD3d12RootSignatureDesc {
    pub parameter_count: u32,
    pub parameters: *const c_void,
    pub sampler_count: u32,
    pub samplers: *const c_void,
    pub flags: u32,
}

const _: () = assert!(size_of::<VodkaD3d12RootSignatureDesc>() == 0x28);
const _: () = assert!(align_of::<VodkaD3d12RootSignatureDesc>() == 8);

/// `D3D12_VERSIONED_ROOT_SIGNATURE_DESC` header (`0x30` bytes on x64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaD3d12VersionedRootSignatureDesc {
    pub version: u32,
    pub desc: VodkaD3d12RootSignatureDesc,
}

const _: () = assert!(size_of::<VodkaD3d12VersionedRootSignatureDesc>() == 0x30);
const _: () = assert!(offset_of!(VodkaD3d12VersionedRootSignatureDesc, desc) == 0x08);

// ---------------------------------------------------------------------------
// `xg_xs.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Console `D3D12_RESOURCE_DESC` passed to `XGCreateTextureComputer` and
/// `XGSuggestSwizzleMode` (`0x38` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaXgResourceDesc {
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

const _: () = assert!(size_of::<VodkaXgResourceDesc>() == 0x38);
const _: () = assert!(align_of::<VodkaXgResourceDesc>() == 8);
const _: () = assert!(offset_of!(VodkaXgResourceDesc, layout) == 0x2c);
const _: () = assert!(offset_of!(VodkaXgResourceDesc, flags) == 0x30);

// ---------------------------------------------------------------------------
// `xapu.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Connection request passed to `XApuConnect` (`0x18` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaXApuConnectInput {
    pub process: u32,
    pub streams: u32,
    pub commands_per_stream: u32,
    pub memory: u32,
    pub frames_per_output: u32,
    pub options: u32,
}

const _: () = assert!(size_of::<VodkaXApuConnectInput>() == 0x18);

/// Connection buffer and optional notification event returned by `XApuConnect` (`0x10` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaXApuConnectOutput {
    pub memory: *mut c_void,
    pub result_event: VodkaHandle,
}

const _: () = assert!(size_of::<VodkaXApuConnectOutput>() == 0x10);

/// Common 24-byte packed command header for `XApuEnqueueCommand`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct VodkaXApuCommandId {
    pub kind: u32,
    pub stream: u32,
    pub sequence: u32,
    pub options: u32,
    pub context: u64,
}

const _: () = assert!(size_of::<VodkaXApuCommandId>() == 0x18);
const _: () = assert!(align_of::<VodkaXApuCommandId>() == 1);

/// Completed packet result written by `XApuDequeueResult` (`0x50` bytes, packed).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct VodkaXApuResult {
    pub id: VodkaXApuCommandId,
    pub state: u32,
    pub state_data: u64,
    pub usec: u64,
    pub error: VodkaHresult,
    pub frames: u32,
    pub output_length: u32,
    pub output: *mut u8,
    pub pitch: f32,
    pub input_length: u32,
    pub input: *const u8,
}

const _: () = assert!(size_of::<VodkaXApuResult>() == 0x50);
const _: () = assert!(align_of::<VodkaXApuResult>() == 1);

// ---------------------------------------------------------------------------
// `AcpHal.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// SHAPE context allocation table for `AcpHalAllocateShapeContexts` (`0x60` bytes, packed).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct VodkaShapeContexts {
    pub counts: [u32; 6],
    pub arrays: [*mut c_void; 6],
    pub apu: [u32; 6],
}

const _: () = assert!(size_of::<VodkaShapeContexts>() == 0x60);
const _: () = assert!(align_of::<VodkaShapeContexts>() == 1);
const _: () = assert!(offset_of!(VodkaShapeContexts, arrays) == 0x18);
const _: () = assert!(offset_of!(VodkaShapeContexts, apu) == 0x48);

// ---------------------------------------------------------------------------
// `chad.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// Stream activation descriptor for `XDspActivate` (`0x1c` bytes, packed).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct VodkaXDspStreamDesc {
    pub kind: u32,
    pub options: u32,
    pub frames: u32,
    pub channels: u32,
    pub ir_floats: u32,
    pub ir: *const f32,
}

const _: () = assert!(size_of::<VodkaXDspStreamDesc>() == 0x1c);
const _: () = assert!(align_of::<VodkaXDspStreamDesc>() == 1);
const _: () = assert!(offset_of!(VodkaXDspStreamDesc, ir) == 0x14);

/// Polled completion status block returned by `XDspActivate` (`0x10` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaXDspStatus {
    pub submitted: u32,
    pub completed: u32,
    pub reserved: u32,
    pub result: VodkaHresult,
}

const _: () = assert!(size_of::<VodkaXDspStatus>() == 0x10);

/// Per-block processing command passed to `XDspSubmitCommand` (`0x20` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaXDspCommand {
    pub gains: [f32; 2],
    pub input: *const f32,
    pub output: *mut f32,
    pub reserved: u64,
}

const _: () = assert!(size_of::<VodkaXDspCommand>() == 0x20);
const _: () = assert!(offset_of!(VodkaXDspCommand, input) == 0x08);
const _: () = assert!(offset_of!(VodkaXDspCommand, output) == 0x10);

// ---------------------------------------------------------------------------
// `xmem.dll` C-ABI structures
// ---------------------------------------------------------------------------

/// x64 Win32 `MEMORY_BASIC_INFORMATION` (`0x30` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaWin32MemoryBasicInfo {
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
const _: () = assert!(size_of::<VodkaWin32MemoryBasicInfo>() == 0x30);

/// Output buffer for `XMemVirtualQuery` (`0x40` bytes on x64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VodkaXMemBasicInformation {
    pub host: VodkaWin32MemoryBasicInfo,
    pub flags: u64,
    pub tag_code: u32,
    pub tag: [u8; 4],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VodkaXMemBasicInformation>() == 0x40);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(offset_of!(VodkaXMemBasicInformation, flags) == 0x30);

/// Output statistics block for `XMemGetWorkingSetStatistics` (`0x50` bytes on x64).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct VodkaXMemWorkingSet {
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
const _: () = assert!(size_of::<VodkaXMemWorkingSet>() == 0x50);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(offset_of!(VodkaXMemWorkingSet, gpu_optimal_limit) == 0x28);

// ---------------------------------------------------------------------------
// Loader-lock safe Win32 helper for minimal shim `DllMain` implementations
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Suppresses `DLL_THREAD_ATTACH` / `DLL_THREAD_DETACH` notifications for a
    /// stateless shim DLL (`kernel32.dll!DisableThreadLibraryCalls`).
    pub fn DisableThreadLibraryCalls(module: VodkaHandle) -> VodkaBool;
}

// ---------------------------------------------------------------------------
// Cross-DLL `vodka_core.dll` C-ABI Import Surface (`raw-dylib`)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[link(name = "vodka_core", kind = "raw-dylib")]
unsafe extern "system" {
    /// Returns [`VODKA_ABI_VERSION`] without triggering heavy GPU initialization.
    pub fn vodka_ABI_Version() -> u32;

    // --- d3d12_xs.dll (5 function exports; IID_ID3D12Device is a 16-byte DATA symbol) ---

    /// ABI contract: `d3d12_xs.dll!D3D12ConfigureVirtualMemoryX`.
    /// Lazily initializes `vodka_core` on first call and populates `[lowest, highest]`.
    pub fn vodka_D3D12ConfigureVirtualMemoryX(
        config: *mut VodkaD3d12VirtualMemory,
    ) -> VodkaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12XboxCreateDevice`.
    /// Lazily initializes `vodka_core`, wires `XMemAlloc`/`XMemFree`, and writes `*out`.
    pub fn vodka_D3D12XboxCreateDevice(
        adapter: *const c_void,
        parameters: *const u32,
        iid: *const VodkaGuid,
        out: *mut *const VodkaComObject,
    ) -> VodkaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12SerializeRootSignature`.
    /// Strips Xbox-specific root flags (`0xff00_0000`) and forwards to host `d3d12.dll`.
    pub fn vodka_D3D12SerializeRootSignature(
        desc: *const VodkaD3d12RootSignatureDesc,
        version: u32,
        blob: *mut *mut c_void,
        error: *mut *mut c_void,
    ) -> VodkaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12SerializeVersionedRootSignature`.
    /// Strips Xbox-specific root flags and forwards to host `d3d12.dll`.
    pub fn vodka_D3D12SerializeVersionedRootSignature(
        desc: *const VodkaD3d12VersionedRootSignatureDesc,
        blob: *mut *mut c_void,
        error: *mut *mut c_void,
    ) -> VodkaHresult;

    /// ABI contract: `d3d12_xs.dll!D3D12CreateRootSignatureDeserializer`.
    /// Forwards root signature blob deserialization to host `d3d12.dll`.
    pub fn vodka_D3D12CreateRootSignatureDeserializer(
        blob: *const u8,
        size: usize,
        iid: *const VodkaGuid,
        out: *mut *mut c_void,
    ) -> VodkaHresult;

    // --- xg_xs.dll (2 function exports) ---

    /// ABI contract: `xg_xs.dll!XGCreateTextureComputer`.
    /// Allocates a COM-counted `XGTextureComputer` on `vodka_core`'s heap.
    pub fn vodka_XGCreateTextureComputer(
        desc: *const VodkaXgResourceDesc,
        out: *mut *mut VodkaXgComputer,
    ) -> VodkaHresult;

    /// ABI contract: `xg_xs.dll!XGSuggestSwizzleMode`.
    /// Computes `0x100 | swizzle_mode` into `*out`.
    pub fn vodka_XGSuggestSwizzleMode(
        desc: *const VodkaXgResourceDesc,
        flags: u32,
        out: *mut u32,
    ) -> VodkaHresult;

    // --- xapu.dll (5 function exports) ---

    /// ABI contract: `xapu.dll!XApuConnect`.
    /// Opens an Opus hardware-decoder stream group owned by `vodka_core`.
    pub fn vodka_XApuConnect(
        input: *const VodkaXApuConnectInput,
        output: *mut VodkaXApuConnectOutput,
        handle: *mut *mut VodkaXApuConnection,
    ) -> VodkaHresult;

    /// ABI contract: `xapu.dll!XApuDisconnect`.
    /// Drains in-flight worker jobs and releases `handle`.
    pub fn vodka_XApuDisconnect(handle: *mut VodkaXApuConnection) -> VodkaHresult;

    /// ABI contract: `xapu.dll!XApuEnqueueCommand`.
    /// Enqueues an Opus stream command header/payload.
    pub fn vodka_XApuEnqueueCommand(
        handle: *mut VodkaXApuConnection,
        command: *const VodkaXApuCommandId,
        total: *mut u32,
    ) -> VodkaHresult;

    /// ABI contract: `xapu.dll!XApuDequeueResult`.
    /// Pops the next completed result in submission order (`0x8AC8_1001` while pending).
    pub fn vodka_XApuDequeueResult(
        handle: *mut VodkaXApuConnection,
        out: *mut VodkaXApuResult,
    ) -> VodkaHresult;

    /// ABI contract: `xapu.dll!XApuGetResultCount`.
    /// Returns the ready-prefix result count and optionally writes `*total`.
    pub fn vodka_XApuGetResultCount(handle: *mut VodkaXApuConnection, total: *mut u32) -> u32;

    // --- AcpHal.dll (9 function exports) ---

    /// ABI contract: `AcpHal.dll!AcpHalAllocateShapeContexts`.
    pub fn vodka_AcpHalAllocateShapeContexts(contexts: *mut VodkaShapeContexts) -> VodkaHresult;

    /// ABI contract: `AcpHal.dll!AcpHalReleaseShapeContexts`.
    pub fn vodka_AcpHalReleaseShapeContexts() -> VodkaHresult;

    /// ABI contract: `AcpHal.dll!AcpHalCreate`.
    pub fn vodka_AcpHalCreate(out: *mut *mut VodkaAcpHal) -> VodkaHresult;

    /// ABI contract: `AcpHal.dll!ApuAlloc`.
    pub fn vodka_ApuAlloc(
        out: *mut *mut c_void,
        apu: *mut u32,
        size: u32,
        align: u32,
        flags: u32,
    ) -> VodkaHresult;

    /// ABI contract: `AcpHal.dll!ApuCreateHeap`.
    pub fn vodka_ApuCreateHeap(cached: u32, non_cached: u32) -> VodkaHresult;

    /// ABI contract: `AcpHal.dll!ApuFree`.
    pub fn vodka_ApuFree(ptr: *mut c_void);

    /// ABI contract: `AcpHal.dll!ApuIsVirtualAddressValid`.
    /// Note: Microsoft GDK `acphal.h` returns 1-byte C++ `bool` in `AL` (not 4-byte `BOOL`).
    pub fn vodka_ApuIsVirtualAddressValid(ptr: *const c_void, align: u32) -> bool;

    /// ABI contract: `AcpHal.dll!ApuMapApuAddress`.
    pub fn vodka_ApuMapApuAddress(apu: u32) -> *mut c_void;

    /// ABI contract: `AcpHal.dll!ApuMapVirtualAddress`.
    pub fn vodka_ApuMapVirtualAddress(ptr: *const c_void) -> u32;

    // --- chad.dll (5 function exports) ---

    /// ABI contract: `chad.dll!XDspConnectWithMaximumStreamLimit`.
    pub fn vodka_XDspConnectWithMaximumStreamLimit(
        base: *mut c_void,
        base_length: u32,
        ir_seconds: u32,
        max_streams: u32,
        max_channels: u32,
        out: *mut *mut VodkaXDsp,
    ) -> VodkaHresult;

    /// ABI contract: `chad.dll!XDspDisconnect`.
    pub fn vodka_XDspDisconnect(dsp: *mut VodkaXDsp) -> VodkaHresult;

    /// ABI contract: `chad.dll!XDspActivate`.
    pub fn vodka_XDspActivate(
        dsp: *mut VodkaXDsp,
        desc: *const VodkaXDspStreamDesc,
        status: *mut *const VodkaXDspStatus,
        stream: *mut *mut VodkaXDspStream,
    ) -> VodkaHresult;

    /// ABI contract: `chad.dll!XDspDeactivate`.
    pub fn vodka_XDspDeactivate(stream: *mut VodkaXDspStream) -> VodkaHresult;

    /// ABI contract: `chad.dll!XDspSubmitCommand`.
    pub fn vodka_XDspSubmitCommand(
        stream: *mut VodkaXDspStream,
        command: *const VodkaXDspCommand,
        ticket: *mut u32,
    ) -> VodkaHresult;

    // --- xmem.dll (13 function exports) ---

    /// ABI contract: `xmem.dll!XMemAlloc`.
    pub fn vodka_XMemAlloc(size: usize, attributes: u64) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemFree`.
    pub fn vodka_XMemFree(address: *mut c_void, attributes: u64);

    /// ABI contract: `xmem.dll!XMemAllocDefault`.
    pub fn vodka_XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemFreeDefault`.
    pub fn vodka_XMemFreeDefault(address: *mut c_void, attributes: u64);

    /// ABI contract: `xmem.dll!XMemIsToolsMemAvailable`.
    pub fn vodka_XMemIsToolsMemAvailable() -> VodkaBool;

    /// ABI contract: `xmem.dll!XMemAllocatePhysicalPages`.
    pub fn vodka_XMemAllocatePhysicalPages(
        flags: u64,
        count: *mut usize,
        pages: *mut usize,
    ) -> VodkaBool;

    /// ABI contract: `xmem.dll!XMemFreePhysicalPages`.
    pub fn vodka_XMemFreePhysicalPages(n: usize, pages: *const usize) -> VodkaBool;

    /// ABI contract: `xmem.dll!XMemMapPhysicalPages`.
    pub fn vodka_XMemMapPhysicalPages(
        address: *mut c_void,
        n: usize,
        pages: *const usize,
    ) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemMapPhysicalPagesScatter`.
    pub fn vodka_XMemMapPhysicalPagesScatter(
        addresses: *const *mut c_void,
        n: usize,
        pages: *const usize,
    ) -> VodkaBool;

    /// ABI contract: `xmem.dll!XMemVirtualAlloc`.
    pub fn vodka_XMemVirtualAlloc(
        base: *mut c_void,
        size: usize,
        kind: u32,
        flags: u64,
        protect: u32,
    ) -> *mut c_void;

    /// ABI contract: `xmem.dll!XMemVirtualQuery`.
    pub fn vodka_XMemVirtualQuery(
        process: VodkaHandle,
        address: *const c_void,
        out: *mut VodkaXMemBasicInformation,
    ) -> VodkaBool;

    /// ABI contract: `xmem.dll!XMemGetWorkingSetStatistics`.
    pub fn vodka_XMemGetWorkingSetStatistics(
        which: u32,
        out: *mut VodkaXMemWorkingSet,
    ) -> VodkaBool;

    /// ABI contract: `xmem.dll!XMemTransferMemory`.
    pub fn vodka_XMemTransferMemory(kind: u32, size: usize) -> VodkaBool;

    // --- GameInput.dll (1 ordinal-#1 / named export) ---

    /// ABI contract: `GameInput.dll!#1` (`GameInputCreate`).
    pub fn vodka_GameInputCreate(out: *mut *const VodkaComObject) -> VodkaHresult;

    // --- XCRDAPI.dll (1 function export) ---

    /// ABI contract: `XCRDAPI.dll!DStorageGetFactory`.
    pub fn vodka_DStorageGetFactory(
        iid: *const VodkaGuid,
        out: *mut *mut c_void,
    ) -> VodkaHresult;

    // --- xgameruntime.dll (8 function exports) ---

    /// ABI contract: `xgameruntime.dll!XGameRuntimeInitialize`.
    pub fn vodka_XGameRuntimeInitialize() -> VodkaHresult;

    /// ABI contract: `xgameruntime.dll!XGameRuntimeUninitialize`.
    pub fn vodka_XGameRuntimeUninitialize();

    /// ABI contract: `xgameruntime.dll!InitializeApiImpl`.
    pub fn vodka_InitializeApiImpl(version: u64, build: u64) -> VodkaHresult;

    /// ABI contract: `xgameruntime.dll!InitializeApiImplEx`.
    pub fn vodka_InitializeApiImplEx(version: u64, build: u64, flags: u64) -> VodkaHresult;

    /// ABI contract: `xgameruntime.dll!InitializeApiImplEx2`.
    pub fn vodka_InitializeApiImplEx2(
        version: u64,
        build: u64,
        flags: u64,
        options: *const c_void,
    ) -> VodkaHresult;

    /// ABI contract: `xgameruntime.dll!UninitializeApiImpl`.
    pub fn vodka_UninitializeApiImpl();

    /// ABI contract: `xgameruntime.dll!QueryApiImpl`.
    pub fn vodka_QueryApiImpl(
        provider: *const VodkaGuid,
        iid: *const VodkaGuid,
        out: *mut *mut c_void,
    ) -> VodkaHresult;

    /// ABI contract: `xgameruntime.dll!XErrorReport`.
    pub fn vodka_XErrorReport(hr: VodkaHresult, message: *const c_char);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iid_id3d12device_bytes_match_pc_and_xbox_guid() {
        assert_eq!(
            VODKA_IID_ID3D12DEVICE.to_bytes(),
            [
                0xf1, 0x19, 0x98, 0x18, 0xb6, 0x1d, 0x57, 0x4b, 0xbe, 0x54, 0x18, 0x21, 0x33,
                0x9b, 0x85, 0xf7,
            ]
        );
    }

    #[test]
    fn packed_and_aligned_struct_layouts_match_gdk_contracts() {
        assert_eq!(size_of::<VodkaD3d12VirtualMemory>(), 0x20);
        assert_eq!(size_of::<VodkaD3d12RootSignatureDesc>(), 0x28);
        assert_eq!(size_of::<VodkaD3d12VersionedRootSignatureDesc>(), 0x30);
        assert_eq!(size_of::<VodkaXgResourceDesc>(), 0x38);
        assert_eq!(size_of::<VodkaXApuConnectInput>(), 0x18);
        assert_eq!(size_of::<VodkaXApuConnectOutput>(), 0x10);
        assert_eq!(size_of::<VodkaXApuCommandId>(), 0x18);
        assert_eq!(size_of::<VodkaXApuResult>(), 0x50);
        assert_eq!(size_of::<VodkaShapeContexts>(), 0x60);
        assert_eq!(size_of::<VodkaXDspStreamDesc>(), 0x1c);
        assert_eq!(size_of::<VodkaXDspStatus>(), 0x10);
        assert_eq!(size_of::<VodkaXDspCommand>(), 0x20);
        assert_eq!(size_of::<VodkaXMemBasicInformation>(), 0x40);
        assert_eq!(size_of::<VodkaXMemWorkingSet>(), 0x50);
    }
}
