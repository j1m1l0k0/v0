ROLE: STAFF / PRINCIPAL RUST SYSTEMS ENGINEER
Windows x64 ABI • PE/COFF • GDK Compatibility • DLL Architecture • Runtime Integration

PROJECT: vodka-ng
CORE SUBSYSTEM: larp-hle
PRIMARY OBJECTIVE: Modularize larp-hle into independently compilable native Windows DLLs using a centralized runtime and thin forwarded-shim architecture.

TARGET EXECUTABLE: E:\jogos\gta6\game_scarlett_master.exe

TARGET PLATFORM: Windows x64 / Microsoft GDK / Xbox Series X compatibility layer.

TARGET DLLs:

vodka_core.dll
d3d12_xs.dll
xg_xs.dll
xapu.dll
AcpHal.dll
chad.dll
xmem.dll
GameInput.dll
1. PRIMARY ENGINEERING OBJECTIVE

Refactor and extend the existing vodka-ng Rust workspace so that every required Xbox GDK compatibility DLL can be compiled independently as a native Windows x64 DLL.

The resulting architecture must consist of:

One centralized runtime: vodka_core.dll.
Seven independent compatibility shims: one DLL per original imported module.
One shared ABI contract: a dedicated crate defining the cross-DLL interfaces.
Exact PE export compatibility: preserve the original export names, ordinals, calling conventions and applicable forwarding semantics expected by the target executable.

The architecture must preserve existing shader_compiler.exe launcher functionality and must not introduce regressions into existing workspace applications.

This is a binary compatibility engineering task, not an opportunity to redesign or rewrite unrelated subsystems.

2. NON-NEGOTIABLE ARCHITECTURAL INVARIANTS
2.1. Single Shared Runtime State

All runtime-owned state MUST exist exclusively inside vodka_core.dll.

This includes:

larp-hle runtime state.
larp-gpu state.
larp-shader caches.
RAM Pressure management.
LZ4 VFS state.
Memory maps and allocation tracking.
XMemAlloc-to-D3D12 heap integration.
GPU device and queue state.
Fence synchronization.
Global locks and synchronization primitives.
Configuration and initialization state.
Worker threads and background services.

Forbidden:

Linking independent copies of runtime subsystems into individual shim DLLs.
Replicating global statics across DLL boundaries.
Creating independent GPU devices or memory managers in different shims.
Maintaining duplicated caches or synchronization state.
Using Rust statics inside shims to own application runtime state.

The shims must be stateless compatibility layers.

2.2. Centralized ABI

Create a dedicated vodka-abi crate containing:

Shared #[repr(C)] structures.
Explicitly sized integer types.
ABI constants and status codes.
Shared interface definitions.
Correct pointer and handle representations.
Function signatures using extern "system".
Explicit structure alignment where required.
Versioned interfaces where appropriate.

Avoid Rust-specific types across the DLL boundary.

Do not expose Rust references, trait objects, generic types, String, Vec, or Rust-owned smart pointers through the public ABI.

Every cross-DLL function must have an explicitly documented ABI contract.

2.3. Windows Loader Lock Safety

DllMain MUST remain minimal.

Never perform the following operations during DLL_PROCESS_ATTACH:

Direct3D 12 initialization.
Agility SDK initialization.
GPU adapter enumeration.
Worker-thread creation.
MMCSS initialization.
Configuration parsing.
File I/O.
Logging initialization.
Complex synchronization initialization.
Runtime subsystem initialization.

Perform runtime initialization lazily through a thread-safe central bootstrap mechanism.

Use std::sync::OnceLock or an equivalent carefully designed synchronization mechanism inside vodka_core.dll.

The first API invocation must safely initialize the runtime exactly once.

All subsequent calls must reuse the same runtime instance.

2.4. Standalone Launch Compatibility

The DLL architecture must work when the executable is launched without shader_compiler.exe.

Configuration discovery must support:

vodka.ini.
settings.ini.
Existing configuration mechanisms already implemented by the repository.

Configuration discovery must use a deterministic precedence policy and must not assume the current working directory is the game directory.

Preserve compatibility with existing launcher workflows.

3. MANDATORY EXECUTION PHASES
PHASE 1 — REPOSITORY AND BINARY RECONNAISSANCE

MODE: STRICTLY READ-ONLY

Do not create, modify, delete, rename, or format any files.

3.1. Workspace Inventory

Inspect:

Root Cargo.toml.
Workspace members.
crates/*.
apps/larp/*.
Existing larp-hle modules.
Existing export registration and dispatch mechanisms.
Existing Windows-specific build configuration.
Existing linker scripts and build scripts.
Existing launcher initialization logic.

Identify the precise implementation locations for the following DLL modules:

DLL	Required investigation
d3d12_xs.dll	D3D12 exports and GPU integration
xg_xs.dll	Xbox graphics compatibility
xapu.dll	Audio compatibility
AcpHal.dll	HAL compatibility
chad.dll	Existing module implementation
xmem.dll	Memory allocation and management
GameInput.dll	Game input compatibility

For each module, report:

Source file paths.
Relevant functions.
Export registration mechanisms.
Dispatch implementation.
Existing stubs.
Dependencies.
Global state ownership.
Current ABI declarations.

Provide exact path:line references.

3.2. Executable Import Table Analysis

Check whether the following executable is accessible:

E:\jogos\gta6\game_scarlett_master.exe

If accessible, inspect its PE/COFF import information using available tools such as:

powershell
dumpbin /imports "E:\jogos\gta6\game_scarlett_master.exe"


Or:

powershell
llvm-readobj --coff-imports "E:\jogos\gta6\game_scarlett_master.exe"


Extract every import associated with the seven target DLLs.

For each import, identify:

Original DLL name.
Imported symbol name.
Ordinal, when applicable.
Name-based versus ordinal-based import.
Hint, when available.
Import descriptor.
Whether the import is forwarded, delayed, or otherwise represented differently.

Do not assume that every imported symbol is implemented merely because a corresponding Rust function exists.

3.3. Import-to-Implementation Audit

Cross-reference every discovered import against the actual larp-hle implementation.

Classify each symbol as:

IMPLEMENTED: verified handler exists.
PARTIAL: handler exists but behavior is incomplete.
STUB: placeholder implementation.
MISSING: no corresponding implementation.
ABI_UNVERIFIED: implementation exists but signature or calling convention is unverified.
ORDINAL_UNRESOLVED: ordinal cannot yet be mapped confidently.

Produce a complete import matrix.

Do not invent function signatures, export names, ordinals, or forwarding targets.

If the executable is inaccessible, explicitly report that binary-level verification could not be performed. Do not substitute assumptions for evidence.

3.4. Baseline Build Assessment

Inspect the existing build configuration and determine:

Supported Rust targets.
Current MSVC or GNU toolchain requirements.
Existing crate types.
Workspace build behavior.
Existing linker dependencies.
Windows SDK dependencies.
Whether the current workspace already builds for x86_64-pc-windows-msvc.

Do not run destructive build operations or modify generated project configuration.

3.5. Phase 1 Deliverable

Provide:

Workspace architecture inventory.
Source-level export inventory.
PE import inventory, if accessible.
Complete import-to-handler mapping.
Missing symbols and incomplete implementations.
ABI uncertainties.
Current build limitations.
Exact file and line references.
A list of unresolved engineering decisions.

STOP AFTER PHASE 1.

4. PHASE 2 — ARCHITECTURE AND IMPLEMENTATION PLAN

WAIT FOR EXPLICIT USER APPROVAL.

Do not modify or create files during this phase.

Present a complete implementation proposal.

4.1. Proposed Workspace Topology

Evaluate the following target structure against the existing repository:

text
vodka-ng/
│
├── Cargo.toml
│
├── crates/
│   │
│   ├── vodka-abi/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       └── lib.rs
│   │
│   ├── vodka-core/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── exports/
│   │       ├── runtime/
│   │       ├── initialization/
│   │       └── configuration/
│   │
│   ├── d3d12_xs/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   ├── exports.def
│   │   └── src/lib.rs
│   │
│   ├── xg_xs/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   ├── exports.def
│   │   └── src/lib.rs
│   │
│   ├── xapu/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   ├── exports.def
│   │   └── src/lib.rs
│   │
│   ├── AcpHal/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   ├── exports.def
│   │   └── src/lib.rs
│   │
│   ├── chad/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   ├── exports.def
│   │   └── src/lib.rs
│   │
│   ├── xmem/
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   ├── exports.def
│   │   └── src/lib.rs
│   │
│   └── GameInput/
│       ├── Cargo.toml
│       ├── build.rs
│       ├── exports.def
│       └── src/lib.rs
│
└── apps/
    └── existing applications preserved


This is a proposed topology, not permission to restructure the repository indiscriminately.

4.2. Central Runtime

vodka-core must compile as:

toml
[lib]
crate-type = ["cdylib"]


Expected output:

text
vodka_core.dll


The core must expose stable C-compatible functions:

rust
#[no_mangle]
pub unsafe extern "system" fn vodka_<Symbol>(/* verified ABI */) {
    // Existing centralized implementation.
}


The actual function signatures must come from verified source implementations and binary evidence.

Do not introduce placeholder signatures as production ABI definitions.

4.3. Independent Shim DLLs

Each shim must compile independently using:

toml
[lib]
crate-type = ["cdylib"]


Expected output filenames:

text
d3d12_xs.dll
xg_xs.dll
xapu.dll
AcpHal.dll
chad.dll
xmem.dll
GameInput.dll


Cargo package naming, library naming, and output casing must be explicitly verified.

Each shim must:

Contain no duplicated runtime state.
Depend on the shared ABI crate.
Forward its public API to vodka_core.dll.
Preserve the original public ABI.
Avoid initializing subsystems independently.
Avoid linking complete copies of larp-hle.
Remain independently compilable.
4.4. Export Forwarding Strategy

Evaluate two implementation strategies.

Strategy A — Native PE export forwarding

Use module-definition files:

def
EXPORT_NAME = vodka_core.vodka_EXPORT_NAME @ORDINAL


The actual names and ordinals must be extracted from the target executable or another authoritative export specification.

Generate deterministic .def files through build.rs when necessary.

For MSVC, evaluate the appropriate linker argument:

text
/DEF:path/to/exports.def


Verify the final PE export table rather than assuming the linker interpreted the file correctly.

Strategy B — Explicit ABI trampolines

Implement thin:

rust
extern "system"


functions that invoke the centralized runtime.

Use this approach when native forwarding cannot preserve the required ABI or when initialization and dispatch semantics require explicit handling.

Do not mix forwarding mechanisms arbitrarily.

Document which mechanism is selected for each export and why.

4.5. Initialization Contract

Define:

Core DLL loading policy.
Runtime bootstrap ownership.
Thread-safe initialization.
Configuration