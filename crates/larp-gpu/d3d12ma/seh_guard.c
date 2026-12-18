// AMD compiler guard adapted from iceboerg00/larp-amd fdfe2bd (GPL-3.0)
// via VGLALALA/vodka-rdna bbd26617. Keep the complete SEH frame in C:
// an exception must never unwind through a Rust callback.
#define COBJMACROS
#include <windows.h>
#include <d3d12.h>
#include <stdint.h>

typedef struct LarpCompilerFault {
    uintptr_t instruction;
    uintptr_t module_base;
    uintptr_t read_address;
} LarpCompilerFault;

// Also exercised with synthetic records by Rust tests. Only the known
// amdxc64 near-null read (e.g. 0x8) qualifies. Leave writes, execution,
// noncontinuable exceptions and faults in application code to Windows.
int larp_compiler_filter(const EXCEPTION_RECORD *record, HMODULE compiler, LarpCompilerFault *fault) {
    MEMORY_BASIC_INFORMATION region;
    if (!compiler || !record || record->ExceptionCode != EXCEPTION_ACCESS_VIOLATION ||
        record->ExceptionFlags != 0 || record->NumberParameters < 2 ||
        record->ExceptionInformation[0] != 0 || record->ExceptionInformation[1] >= 0x10000 ||
        !VirtualQuery(record->ExceptionAddress, &region, sizeof(region)) ||
        region.Type != MEM_IMAGE || region.AllocationBase != (void *)compiler) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    fault->instruction = (uintptr_t)record->ExceptionAddress;
    fault->module_base = (uintptr_t)compiler;
    fault->read_address = record->ExceptionInformation[1];
    return EXCEPTION_EXECUTE_HANDLER;
}

// Resolve the DLL only on a fault. The driver may load it lazily inside
// the first creation. Do not load a DLL or change its reference count.
int larp_intel_compiler_filter(const EXCEPTION_RECORD *record, HMODULE compiler, LarpCompilerFault *fault) {
    MEMORY_BASIC_INFORMATION region;
    if (!compiler || !record || record->ExceptionFlags != 0) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if (record->ExceptionCode == EXCEPTION_ACCESS_VIOLATION && record->NumberParameters >= 2 &&
        record->ExceptionInformation[0] <= 1 &&
        VirtualQuery(record->ExceptionAddress, &region, sizeof(region)) &&
        region.Type == MEM_IMAGE && region.AllocationBase == (void *)compiler) {
        fault->instruction = (uintptr_t)record->ExceptionAddress;
        fault->module_base = (uintptr_t)compiler;
        fault->read_address = record->ExceptionInformation[1];
        return EXCEPTION_EXECUTE_HANDLER;
    }
    // Win64 MSVC `_CxxThrowException` (`0xE06D7363`): parameter 3 is the throwing module's HMODULE.
    // An uncaught `std::bad_alloc` or internal C++ exception escaping `igc64.dll` / Intel UMD during
    // `Create*PipelineState` turns into `E_FAIL` so `HostPipeline` falls back cleanly instead of aborting.
    if (record->ExceptionCode == (DWORD)0xE06D7363u && record->NumberParameters >= 4 &&
        (record->ExceptionInformation[0] >= 0x19930520u && record->ExceptionInformation[0] <= 0x19930529u) &&
        (HMODULE)record->ExceptionInformation[3] == compiler) {
        fault->instruction = (uintptr_t)compiler;
        fault->module_base = (uintptr_t)compiler;
        fault->read_address = 0;
        return EXCEPTION_EXECUTE_HANDLER;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

static int filter(EXCEPTION_POINTERS *ep, LarpCompilerFault *fault) {
    static const wchar_t *const intel_modules[] = {
        L"igc64.dll",
        L"igd12um64xeh.dll",
        L"igd12um64xe.dll",
        L"igd12um64xel.dll",
        L"igd12umd64.dll",
        L"igd12dxva64.dll",
    };
    const EXCEPTION_RECORD *rec = ep->ExceptionRecord;
    size_t i;
    if (rec->ExceptionCode == EXCEPTION_ACCESS_VIOLATION &&
        larp_compiler_filter(rec, GetModuleHandleW(L"amdxc64.dll"), fault) == EXCEPTION_EXECUTE_HANDLER) {
        return EXCEPTION_EXECUTE_HANDLER;
    }
    for (i = 0; i < sizeof(intel_modules) / sizeof(intel_modules[0]); ++i) {
        HMODULE mod = GetModuleHandleW(intel_modules[i]);
        if (mod && larp_intel_compiler_filter(rec, mod, fault) == EXCEPTION_EXECUTE_HANDLER) {
            return EXCEPTION_EXECUTE_HANDLER;
        }
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

// Only the COM call is protected. Descriptors, cache and error handling
// stay in the caller. A fault may leave a partially initialized output.
#define GUARDED_CREATE(name, device_type, desc_type, method)                     \
    HRESULT name(device_type *device, const desc_type *desc, REFIID iid,        \
                 void **out, LarpCompilerFault *fault) {                        \
        __try {                                                                \
            return method(device, desc, iid, out);                             \
        } __except (filter(GetExceptionInformation(), fault)) {               \
            *out = NULL;                                                       \
            return E_FAIL;                                                     \
        }                                                                      \
    }

GUARDED_CREATE(larp_guard_compute, ID3D12Device, D3D12_COMPUTE_PIPELINE_STATE_DESC,
               ID3D12Device_CreateComputePipelineState)
GUARDED_CREATE(larp_guard_graphics, ID3D12Device, D3D12_GRAPHICS_PIPELINE_STATE_DESC,
               ID3D12Device_CreateGraphicsPipelineState)
GUARDED_CREATE(larp_guard_stream, ID3D12Device2, D3D12_PIPELINE_STATE_STREAM_DESC,
               ID3D12Device2_CreatePipelineState)
