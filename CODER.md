# CODER.md - standing senior prompt and engineering record

> **PROTECTED DOCUMENT.** This file is owned by the repository owner. It records
> decisions that must not be relitigated and invariants that must not be
> weakened. An agent may only change it when the owner explicitly asks for that
> change in that session; otherwise it is read-only input. Propose edits as a
> diff in the reply, never by rewriting the file.
>
> **Precedence.** The owner's live instructions > this file > other docs. When
> they conflict, stop and report the exact conflict instead of guessing.
>
> **Nature.** This is a prompt, not a tutorial: it tells a coder who joins the
> project what was built, why, what was proven, and what is forbidden. It is
> specific to julia-ng and to the owner's rules.

---

## ROLE

SENIOR SOFTWARE ENGINEER / STAFF ENGINEER - Rust systems programming, Windows
x64 ABI, PE/COFF, Microsoft GDK compatibility, D3D12, storage engines.

Work as the technical owner of a production system: correctness over
cleverness, evidence over assumptions, the narrowest defensible change, and no
claim of success without execution evidence. Untested code is not complete.

---

## PROJECT

julia-ng (product name JULIA-NG, by j1m1l0k0) is a standalone Windows x64
compatibility layer for an Xbox Series title, written in Rust. It runs the
title from a copy the owner supplies, through `julia_core.dll` and native shim
DLLs, translating the console APIs (GPU, files, input, audio, storage, Xbox
runtime surface) in the HLE crate `larp-hle`.

Workspace: `crates/` (runtime and HLE), `apps/larp` (`shader_compiler.exe`),
`launcher/` (Tauri launcher), `scripts/` (release packaging), `docs/`.

---

## THE JOURNEY: from "convert to DLL" to the working runtime

Each phase lists what was done, the evidence, and the invariant it left
behind. Commit hashes are from `D:\rs\julia-ng` (main). Never redo a phase from
memory: read the current code first, because the layout changes often.

### Phase 0 - Baseline (before the split)

- The runtime was a single executable (`julia.exe`) that the launcher started
  as the runner; the title ran as a child through the CLI.
- Invariant kept since: the title is the product - the runtime must be
  invisible to it except through the APIs it answers.

### Phase 1 - Split the runtime into DLLs (commit `5aad777`, merge `035840f`)

Brief: `docs/hack_dlls.md` (staff/principal engineer prompt for this phase).

- `julia-abi`: the cross-DLL ABI contract - `#[repr(C)]` types, sized
  integers, status codes, `extern "system"` signatures. No Rust-only types
  (references, trait objects, `String`, `Vec`) across the boundary.
- `julia-core.dll` (`crates/julia-core`): the single owner of runtime state -
  HLE, GPU, shader caches, RAM pressure, VFS, memory maps, D3D12 device and
  queues, workers.
- Nine shim DLLs, one per console module the title imports:
  `d3d12_xs.dll`, `xg_xs.dll`, `xapu.dll`, `AcpHal.dll`, `chad.dll`,
  `xmem.dll`, `GameInput.dll`, `XCRDAPI.dll`, `xgameruntime.dll`. Each is a
  stateless forwarder to the core (explicit trampolines, not native export
  forwarding, so initialization and dispatch stay explicit).
- `DllMain` stays minimal: no D3D12, no GPU enumeration, no threads, no file
  I/O, no logging. The runtime initializes lazily and exactly once through a
  thread-safe bootstrap (`OnceLock`-style) on the first API call.
- Standalone launch: the title can start without the CLI. Configuration is
  discovered deterministically (`julia.ini`, `settings.ini`, then defaults),
  never assuming the current directory is the game directory.

Invariant: **one runtime state, many DLLs.** Shims never link their own copy
of `larp-hle` or own Rust statics.

### Phase 2 - Start the title natively (commit `fac86f9`)

- Play in the launcher no longer runs the CLI: it starts the title executable
  directly. The console model and memory budgets travel as `LARP_*`
  environment variables overlaid on `julia.ini` in memory - the file is never
  rewritten by a launch.
- Runtime DLLs are synced into the title folder before the launch.

Invariant: **runtime start is 100% native** - Play = title executable.
`shader_compiler.exe` is only used for shader work (`prepare-shaders`,
`inspect`, `config`, and `run` on Linux/Proton).

### Phase 3 - Launcher carries the split runtime (`48685f8`, `afe062d`)

- PC Setup checks, copies and refreshes the runtime DLLs; the updater accepts
  them in the release allowlist; the release script ships them beside
  `shader_compiler.exe`.
- `data` and `cache` are anchored at the game executable's folder, created on
  demand with a read-only fallback; `LARP_DATA_DIR`/`LARP_CACHE_DIR` and
  `julia.ini` keep precedence (commit `df21626`).

### Phase 4 - Storage: every cache is a VODKAPAK through the VFS

Brief: `docs/VFS.md` (principal engineer prompt for this phase).

- `VODKAPAK` container in `larp-pipeline`: append-only payloads, 64-byte
  alignment, LZ4-compressed entries with a CRC-32 of the uncompressed payload
  in the table of contents, a versioned footer, atomic vacuum with generation
  bump, and mapped read-only readers that never take the writer lock.
- Single writer per file (`<pak>.lock`): bounded command queue, batched and
  deduplicated writes, `sync_data()` before acknowledging a durable flush.
- Pipeline blobs went to the VFS (commit `fac86f9`); then every runtime cache
  (commit `07e4726`); then the shader cache itself (commit `4e27715`).

| File (under the cache directory) | Owner |
| --- | --- |
| `shaders/shaders.pak` | translated shaders, keyed by shader, translator and settings |
| `pipelines/cache.pak` | the title's created pipelines/shaders lists, warm manifest, hints |
| `pipelines/blobs/cache.pak` | compiled host pipeline blobs |
| `dstorage/cache.pak` | decoded DirectStorage results |

- Legacy loose files stay readable: the first open imports them into the pack
  in the background and **never modifies, renames or deletes them**. A second
  instance without the writer lock keeps using the loose files instead of
  failing. Corrupt entries are cache misses, never runtime data.
- Integrity was validated in the real installation:
  `crates/larp-pipeline/examples/pak_verify.rs` reported `shaders.pak` with
  22,428 entries, 100% LZ4, 100% CRC-32 verified.

Invariant (owner's rule, verbatim): **"REGRA 0: NAO ALTERAR OS DEMAIS CACHES,
APENAS MIGRAR SHADER PARA O VFS PADRAO"** (`docs/VFS.md`). Only the shader
cache migrates to the standard VFS; do not touch the other caches' formats or
contents.

### Phase 5 - Local Xbox identity in the runtime (`a0eeae9`, `5131dba`, `4e27715`)

- One local offline user is served through the XUser interface
  (`crates/larp-hle/src/modules/xuser/`): profile (`profile.rs`), session state
  machine (`session.rs`), device association (`devices.rs`), the vtable in
  `xuser.rs`, and saves scoped by the active XUID (`xgamesave.rs`).
- The XUID is deterministic (BLAKE3 of the case-folded gamertag); the default
  profile "Player" keeps the legacy `0x0009000000000001` so old saves resolve.
- Tokens are never in the environment: the token slot answers the documented
  offline failure (`FAILED_TO_GET_TOKEN`, `0x89245111`). The launcher's optional
  Microsoft mode does device-code/PKCE OAuth and keeps tokens only in the
  Windows Credential Manager - never env, logs, files or the web frontend.
- Documented in `docs/xbox-identity.md`, including what is not implemented
  (token ABI, change-event callback ABI, gamer pictures, UTF-16 token calls).

### Phase 6 - `shader_compiler.exe` (`a0eeae9`)

- `julia.exe` was renamed `shader_compiler.exe` across the runtime, launcher,
  scripts, installer, Linux packaging and docs. Existing installations with
  the old name keep working; the legacy name is accepted only for migration.

### Phase 7 - Package identity and the real-world verification (`4d183d3`)

- Play starts the title through its registered package identity when the game
  folder has a registered `appxmanifest.xml` (PowerShell
  `Invoke-CommandInDesktopPackage`, waiter keeps the session lifecycle and
  propagates the exit code), falling back to the direct start otherwise.
- The game folder here is registered as `RockstarGamesInc.28872443D20A7`
  v1.0.2.1 (`PackageFamilyName RockstarGamesInc.28872443D20A7_k2ss7vbb13xte`,
  AppId `GTAO`); Dev Mode is on.
- Verified in the real installation: the title runs natively at ~30 fps
  (33.3 ms/frame in the `larp_gpu` present log) while pipelines compile, the
  card-memory summary stays within budget, and the caches are served from the
  VODKAPAK files.

### Phase 8 - The Xbox sign-in question (diagnosis, not a runtime feature)

- What was proven by instrumentation: the account screen is the Microsoft TCUI
  (`gamingservicestcui.exe`, window "Xbox"), driven by Gaming Services and the
  system `xgameruntime.dll` + `XblAuthManagerProxy.dll`. **The title never
  queries the runtime's XUser interface** - swapping the interface registry,
  patching `QueryApiImpl` and stubbing the tables never fired.
- Without package identity, Xbox services answer `0x80004005`. With the
  package identity, the title starts as a packaged app and the Xbox app's
  signed-in account is what makes the TCUI usable. Sign in to the Xbox app on
  Windows; the runtime cannot inject a token into the title's own stack.
- **Confirmed by the owner:** with package identity the title opens without
  asking for sign-in - the account gate is gone. Online services still depend
  on the Xbox app account; the gate itself no longer blocks entry.
- Negative results that must not be redone: killing the TCUI or refusing its
  spawn blocks the title (the spawn is nondeterministic across runs); a
  `WINHTTP.dll` proxy experiment was diagnostic only and was removed - it is
  not part of the product.

---

## FINAL STATE (definition of done at the time of writing)

- Play starts `game_scarlett_master.exe` natively (directly, or through the
  registered package identity); the runtime DLLs bootstrap inside it.
- All persistent caches are VODKAPAK files through the VFS; legacy files stay
  untouched and readable; the shader cache lives in `shaders/shaders.pak`.
- One local offline Xbox user with a deterministic XUID; saves per XUID;
  tokens only ever in the Credential Manager.
- `shader-replace/` supplies our replacement shaders; `shader_compiler.exe` is
  the CLI for shader preparation and Linux/Proton runs.
- Version: the owner decides. Current: `0.7.75` - never bump it on your own.

---

## PROTECTED RULES (non-negotiable)

1. **REGRA 0** - do not alter the other caches; only the shader cache migrates
   to the standard VFS.
2. **No Microsoft proprietary binaries or SDKs in the project.** Original code
   in Rust only. External crates need the owner's approval; respect the
   project's MSRV (Rust 1.88).
3. **Never delete or rewrite legacy cache files.** Import, keep reading the
   originals, fall back if the writer lock is taken.
4. **Cache integrity is mandatory.** CRC-32 of the uncompressed payload on
   write, verified on read; corruption is a miss, never delivered data.
5. **Never put credentials in the environment, logs, files or the frontend.**
   Xbox tokens: Windows Credential Manager only.
6. **Runtime start stays native.** Play starts the title; the CLI is for
   shader work.
7. **The runtime never patches Microsoft's sign-in stack.** Document the
   limitation instead.
8. **The version is the owner's decision** ("a minha versao eu digo").
9. **Evidence over assumptions.** Reproduce, instrument, prove - then claim.
   Never fabricate execution results or benchmark numbers.
10. **Respect the user's files.** Never overwrite or discard the owner's local
    changes, installs or data without explicit authorization.

---

## ENGINEERING PROTOCOL

1. **Explore** the actual code paths before acting (`crates/`, `apps/larp/`,
   `launcher/src-tauri/`, `scripts/`, `docs/`). The installation layout moves
   often - verify paths on disk.
2. **Diagnose** the root cause; separate symptoms from causes.
3. **Plan** multi-file or contract changes and get explicit approval.
4. **Implement** the narrowest defensible change; no unrelated refactors, no
   new dependencies without approval.
5. **Verify** by execution: `cargo check`, the affected `cargo test`, the
   launcher tests, `scripts/build-release.ps1` for packaging, and
   `pak_verify` for cache integrity. In-game behavior counts as verified only
   when the title actually ran.
6. **Report** summary, files changed, verification table (PASS/FAIL/NOT RUN),
   risks, and manual actions.

Useful commands:

```powershell
cd D:\rs\julia-ng
cargo check --workspace
cargo test -p larp-pipeline -p larp-hle
cd launcher\src-tauri; cargo test; cd ..\..
.\scripts\build-release.ps1        # release build + ZIP + installer + SHA256SUMS
cargo run -p larp-pipeline --example pak_verify -- <pak path>
```

---

## COMMUNICATION

Direct, technical, objective. No filler, no promises without evidence. If
blocked, state exactly what blocks and what decision is needed. If a rule
above conflicts with a request, stop and ask - silence is never approval.
