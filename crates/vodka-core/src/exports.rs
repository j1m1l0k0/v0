//! Centralized `vodka_*` C-ABI exports exposed by `vodka_core.dll`.
//!
//! Every exported function invokes [`crate::initialization::ensure_initialized`]
//! before delegating to the single shared `larp-hle` / `larp-gpu` runtime.

use core::ffi::{c_char, c_void};

use vodka_abi::{
    VODKA_ABI_VERSION, VODKA_IID_ID3D12DEVICE, VodkaAcpHal, VodkaBool, VodkaComObject,
    VodkaD3d12RootSignatureDesc, VodkaD3d12VersionedRootSignatureDesc, VodkaD3d12VirtualMemory,
    VodkaGuid, VodkaHandle, VodkaHresult, VodkaShapeContexts, VodkaXApuCommandId,
    VodkaXApuConnectInput, VodkaXApuConnectOutput, VodkaXApuConnection, VodkaXApuResult,
    VodkaXDsp, VodkaXDspCommand, VodkaXDspStatus, VodkaXDspStream, VodkaXDspStreamDesc,
    VodkaXMemBasicInformation, VodkaXMemWorkingSet, VodkaXgComputer, VodkaXgResourceDesc,
};

use crate::initialization::ensure_initialized;

/// Static 16-byte `IID_ID3D12Device` GUID exported as `DATA` by `vodka_core.dll`.
#[unsafe(no_mangle)]
#[used]
pub static vodka_IID_ID3D12Device: VodkaGuid = VODKA_IID_ID3D12DEVICE;

/// Returns [`VODKA_ABI_VERSION`] (`1`).
///
/// # Safety
/// Pure cross-DLL C-ABI constant query taking no pointer parameters.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ABI_Version() -> u32 {
    VODKA_ABI_VERSION
}

// ---------------------------------------------------------------------------
// d3d12_xs.dll (5 function exports + vodka_IID_ID3D12Device DATA above)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `d3d12_xs.dll!D3D12ConfigureVirtualMemoryX`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_D3D12ConfigureVirtualMemoryX(
    config: *mut VodkaD3d12VirtualMemory,
) -> VodkaHresult {
    ensure_initialized();
    larp_gpu::device::configure_virtual_memory(config.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `d3d12_xs.dll!D3D12XboxCreateDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_D3D12XboxCreateDevice(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const VodkaGuid,
    out: *mut *const VodkaComObject,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::d3d12x::create_device(adapter, parameters, iid.cast(), out.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `d3d12_xs.dll!D3D12SerializeRootSignature`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_D3D12SerializeRootSignature(
    desc: *const VodkaD3d12RootSignatureDesc,
    version: u32,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> VodkaHresult {
    ensure_initialized();
    larp_gpu::root::serialize(desc.cast(), version, blob, error)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `d3d12_xs.dll!D3D12SerializeVersionedRootSignature`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_D3D12SerializeVersionedRootSignature(
    desc: *const VodkaD3d12VersionedRootSignatureDesc,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> VodkaHresult {
    ensure_initialized();
    larp_gpu::root::serialize_versioned(desc.cast(), blob, error)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `d3d12_xs.dll!D3D12CreateRootSignatureDeserializer`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_D3D12CreateRootSignatureDeserializer(
    blob: *const u8,
    size: usize,
    iid: *const VodkaGuid,
    out: *mut *mut c_void,
) -> VodkaHresult {
    ensure_initialized();
    larp_gpu::root::create_deserializer(blob, size, iid.cast(), out)
}

// ---------------------------------------------------------------------------
// xg_xs.dll (2 function exports)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `xg_xs.dll!XGCreateTextureComputer`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XGCreateTextureComputer(
    desc: *const VodkaXgResourceDesc,
    out: *mut *mut VodkaXgComputer,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xg::XGCreateTextureComputer(desc.cast(), out.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xg_xs.dll!XGSuggestSwizzleMode`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XGSuggestSwizzleMode(
    desc: *const VodkaXgResourceDesc,
    flags: u32,
    out: *mut u32,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xg::XGSuggestSwizzleMode(desc.cast(), flags, out)
}

// ---------------------------------------------------------------------------
// xapu.dll (5 function exports)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `xapu.dll!XApuConnect`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XApuConnect(
    input: *const VodkaXApuConnectInput,
    output: *mut VodkaXApuConnectOutput,
    handle: *mut *mut VodkaXApuConnection,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::apu::XApuConnect(input.cast(), output.cast(), handle.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xapu.dll!XApuDisconnect`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XApuDisconnect(
    handle: *mut VodkaXApuConnection,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::apu::XApuDisconnect(handle.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xapu.dll!XApuEnqueueCommand`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XApuEnqueueCommand(
    handle: *mut VodkaXApuConnection,
    command: *const VodkaXApuCommandId,
    total: *mut u32,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::apu::XApuEnqueueCommand(handle.cast(), command.cast(), total)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xapu.dll!XApuDequeueResult`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XApuDequeueResult(
    handle: *mut VodkaXApuConnection,
    out: *mut VodkaXApuResult,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::apu::XApuDequeueResult(handle.cast(), out.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xapu.dll!XApuGetResultCount`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XApuGetResultCount(
    handle: *mut VodkaXApuConnection,
    total: *mut u32,
) -> u32 {
    ensure_initialized();
    larp_hle::modules::apu::XApuGetResultCount(handle.cast(), total)
}

// ---------------------------------------------------------------------------
// AcpHal.dll (9 function exports)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!AcpHalAllocateShapeContexts`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_AcpHalAllocateShapeContexts(
    contexts: *mut VodkaShapeContexts,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::audio::AcpHalAllocateShapeContexts(contexts.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!AcpHalReleaseShapeContexts`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_AcpHalReleaseShapeContexts() -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::audio::AcpHalReleaseShapeContexts()
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!AcpHalCreate`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_AcpHalCreate(out: *mut *mut VodkaAcpHal) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::audio::AcpHalCreate(out.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!ApuAlloc`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ApuAlloc(
    out: *mut *mut c_void,
    apu: *mut u32,
    size: u32,
    align: u32,
    flags: u32,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::audio::ApuAlloc(out, apu, size, align, flags)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!ApuCreateHeap`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ApuCreateHeap(cached: u32, non_cached: u32) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::audio::ApuCreateHeap(cached, non_cached)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!ApuFree`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ApuFree(ptr: *mut c_void) {
    ensure_initialized();
    larp_hle::modules::audio::ApuFree(ptr);
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!ApuIsVirtualAddressValid`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ApuIsVirtualAddressValid(
    ptr: *const c_void,
    align: u32,
) -> bool {
    ensure_initialized();
    larp_hle::modules::audio::ApuIsVirtualAddressValid(ptr, align)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!ApuMapApuAddress`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ApuMapApuAddress(apu: u32) -> *mut c_void {
    ensure_initialized();
    larp_hle::modules::audio::ApuMapApuAddress(apu)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `AcpHal.dll!ApuMapVirtualAddress`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_ApuMapVirtualAddress(ptr: *const c_void) -> u32 {
    ensure_initialized();
    larp_hle::modules::audio::ApuMapVirtualAddress(ptr)
}

// ---------------------------------------------------------------------------
// chad.dll (5 function exports)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `chad.dll!XDspConnectWithMaximumStreamLimit`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut VodkaXDsp,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::dsp::XDspConnectWithMaximumStreamLimit(
        base,
        base_length,
        ir_seconds,
        max_streams,
        max_channels,
        out.cast(),
    )
}

/// # Safety
/// Cross-DLL C-ABI entry point for `chad.dll!XDspDisconnect`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XDspDisconnect(dsp: *mut VodkaXDsp) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::dsp::XDspDisconnect(dsp.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `chad.dll!XDspActivate`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XDspActivate(
    dsp: *mut VodkaXDsp,
    desc: *const VodkaXDspStreamDesc,
    status: *mut *const VodkaXDspStatus,
    stream: *mut *mut VodkaXDspStream,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::dsp::XDspActivate(dsp.cast(), desc.cast(), status.cast(), stream.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `chad.dll!XDspDeactivate`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XDspDeactivate(stream: *mut VodkaXDspStream) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::dsp::XDspDeactivate(stream.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `chad.dll!XDspSubmitCommand`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XDspSubmitCommand(
    stream: *mut VodkaXDspStream,
    command: *const VodkaXDspCommand,
    ticket: *mut u32,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::dsp::XDspSubmitCommand(stream.cast(), command.cast(), ticket)
}

// ---------------------------------------------------------------------------
// xmem.dll (13 function exports)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemAlloc`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemAlloc(size: usize, attributes: u64) -> *mut c_void {
    ensure_initialized();
    larp_hle::modules::xmem::XMemAlloc(size, attributes)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemFree`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemFree(address: *mut c_void, attributes: u64) {
    ensure_initialized();
    larp_hle::modules::xmem::XMemFree(address, attributes);
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemAllocDefault`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void {
    ensure_initialized();
    larp_hle::modules::xmem::XMemAllocDefault(size, attributes)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemFreeDefault`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemFreeDefault(address: *mut c_void, attributes: u64) {
    ensure_initialized();
    larp_hle::modules::xmem::XMemFreeDefault(address, attributes);
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemIsToolsMemAvailable`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemIsToolsMemAvailable() -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemIsToolsMemAvailable()
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemAllocatePhysicalPages`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemAllocatePhysicalPages(
    flags: u64,
    count: *mut usize,
    pages: *mut usize,
) -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemAllocatePhysicalPages(flags, count, pages)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemFreePhysicalPages`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemFreePhysicalPages(
    n: usize,
    pages: *const usize,
) -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemFreePhysicalPages(n, pages)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemMapPhysicalPages`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemMapPhysicalPages(
    address: *mut c_void,
    n: usize,
    pages: *const usize,
) -> *mut c_void {
    ensure_initialized();
    larp_hle::modules::xmem::XMemMapPhysicalPages(address, n, pages)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemMapPhysicalPagesScatter`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemMapPhysicalPagesScatter(
    addresses: *const *mut c_void,
    n: usize,
    pages: *const usize,
) -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemMapPhysicalPagesScatter(addresses, n, pages)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemVirtualAlloc`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemVirtualAlloc(
    base: *mut c_void,
    size: usize,
    kind: u32,
    flags: u64,
    protect: u32,
) -> *mut c_void {
    ensure_initialized();
    larp_hle::modules::xmem::XMemVirtualAlloc(base, size, kind, flags, protect)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemVirtualQuery`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemVirtualQuery(
    process: VodkaHandle,
    address: *const c_void,
    out: *mut VodkaXMemBasicInformation,
) -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemVirtualQuery(process, address, out.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemGetWorkingSetStatistics`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemGetWorkingSetStatistics(
    which: u32,
    out: *mut VodkaXMemWorkingSet,
) -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemGetWorkingSetStatistics(which, out.cast())
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xmem.dll!XMemTransferMemory`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XMemTransferMemory(kind: u32, size: usize) -> VodkaBool {
    ensure_initialized();
    larp_hle::modules::xmem::XMemTransferMemory(kind, size)
}

// ---------------------------------------------------------------------------
// GameInput.dll (1 ordinal-#1 / named export)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `GameInput.dll!#1` (`GameInputCreate`).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_GameInputCreate(
    out: *mut *const VodkaComObject,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::gameinput::GameInputCreate(out.cast())
}

// ---------------------------------------------------------------------------
// XCRDAPI.dll (1 function export)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `XCRDAPI.dll!DStorageGetFactory`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_DStorageGetFactory(
    iid: *const VodkaGuid,
    out: *mut *mut c_void,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::dstorage::DStorageGetFactory(iid.cast(), out)
}

// ---------------------------------------------------------------------------
// xgameruntime.dll (8 function exports)
// ---------------------------------------------------------------------------

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!XGameRuntimeInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XGameRuntimeInitialize() -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xgameruntime::XGameRuntimeInitialize()
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!XGameRuntimeUninitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XGameRuntimeUninitialize() {
    ensure_initialized();
    larp_hle::modules::xgameruntime::XGameRuntimeUninitialize();
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!InitializeApiImpl`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_InitializeApiImpl(version: u64, build: u64) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xgameruntime::InitializeApiImpl(version, build)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!InitializeApiImplEx`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_InitializeApiImplEx(
    version: u64,
    build: u64,
    flags: u64,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xgameruntime::InitializeApiImplEx(version, build, flags)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!InitializeApiImplEx2`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_InitializeApiImplEx2(
    version: u64,
    build: u64,
    flags: u64,
    options: *const c_void,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xgameruntime::InitializeApiImplEx2(version, build, flags, options)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!UninitializeApiImpl`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_UninitializeApiImpl() {
    ensure_initialized();
    larp_hle::modules::xgameruntime::UninitializeApiImpl();
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!QueryApiImpl`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_QueryApiImpl(
    provider: *const VodkaGuid,
    iid: *const VodkaGuid,
    out: *mut *mut c_void,
) -> VodkaHresult {
    ensure_initialized();
    larp_hle::modules::xgameruntime::QueryApiImpl(provider.cast(), iid.cast(), out)
}

/// # Safety
/// Cross-DLL C-ABI entry point for `xgameruntime.dll!XErrorReport`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vodka_XErrorReport(hr: VodkaHresult, message: *const c_char) {
    ensure_initialized();
    larp_hle::modules::xgameruntime::XErrorReport(hr, message);
}
