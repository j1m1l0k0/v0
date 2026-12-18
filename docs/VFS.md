QPRINCIPAL RUST ENGINEERING TASK
HIGH-PERFORMANCE VFS, BLOB STORAGE, SHADER CACHE, PACK STORAGE, STREAMING PIPELINE, DATA INTEGRITY & NATIVE IN-GAME COMPILATION PROGRESS

Repository: E:\rs\julia-ng

Primary implementation targets:

crates/larp-shader/
crates/larp-pipeline/

Additional integration targets:

Existing Virtual File System (VFS).
Existing blob storage implementation.
Existing filesystem and asset management infrastructure.
Existing game core, hooks, UI, HUD, and rendering infrastructure.
Existing shared storage and runtime crates.

Role: Principal Rust Systems Engineer, VFS Architect, Storage Engine Engineer, GPU Pipeline Engineer, Performance Engineer, Data Integrity Engineer, and Game Engine Integration Engineer.

MISSION

Analyze, implement, integrate, test, and benchmark a production-grade unified storage and asset delivery architecture consisting of:

High-performance Virtual File System (VFS).
High-performance blob storage.
Optional append-only PACK storage backend.
Optimized persistent shader cache.
Asynchronous streaming pipeline.
End-to-end CRC32 data integrity.
Native core-hook compilation lifecycle reporting.
Real-time shader compilation progress bar rendered inside the actual game.
Unified diagnostics, recovery, and performance benchmarking.

This is a real implementation task.

Do not merely provide recommendations, architecture diagrams, example code, or implementation plans.

Implement changes directly in the existing repository, respecting its architecture, ownership model, public APIs, compatibility contracts, and runtime behavior.

The existing storage architecture is authoritative. Do not create duplicate VFS, blob storage, cache, or asset management systems.

1. PRIMARY OBJECTIVES
A. Virtual File System — Unified Storage Layer

Inspect and integrate the existing VFS/filesystem abstraction.

The VFS must provide unified access to:

Blob storage.
Shader cache artifacts.
Compiled shader binaries.
PACK storage, if compatible.
Legacy sharded cache entries.
Runtime assets.
Streaming payloads.
Storage metadata.
Integrity information.

Requirements:

Preserve existing VFS architecture.
Preserve virtual path semantics.
Preserve existing mount precedence.
Preserve public APIs.
Preserve storage ownership.
Avoid duplicate storage implementations.
Support efficient random-access reads.
Support bounded asynchronous writes.
Support immutable shared payload handles.
Support zero-copy reads where safe.
Support backend selection and fallback.
Support integrity validation.
Support safe concurrent reads.
Support deterministic shutdown.
Minimize allocations and copying.

The VFS is the unified access layer, not a replacement for the existing storage owner.

B. Blob Storage — Actual Existing Storage Implementation

Identify where blobs are actually owned, indexed, serialized, and persisted.

Optimize:

Blob creation.
Allocation.
Serialization.
Persistence.
Indexing.
Retrieval.
Payload integrity.
Compression.
Deduplication.
Buffer reuse.
Memory ownership.
Concurrent access.
Recovery from incomplete writes.

Evaluate an append-only PACK-based VFS backend if compatible.

Avoid creating duplicate blob registries or storage implementations.

C. Shader Cache — crates/larp-shader/

Implement:

Efficient cache lookup.
Persistent compiled artifacts.
Fast hit/miss handling.
Concurrent request deduplication.
Prevention of redundant shader compilation.
Efficient artifact serialization.
Efficient artifact retrieval.
CRC32 corruption protection.
Backward compatibility.
Reduced allocation and copying overhead.
Safe concurrent access.
Reliable cache recovery.
Integration with VFS and blob storage.

Preserve all existing shader cache keys, compiler identifiers, feature masks, and compatibility semantics.

D. Streaming Pipeline — crates/larp-pipeline/

Implement a high-performance asynchronous streaming architecture.

Optimize:

Producer-consumer operations.
VFS-backed asset delivery.
Blob transfers.
Shader artifact delivery.
Queue management.
Buffer reuse.
Backpressure.
Asynchronous scheduling.
Concurrent transfers.
Cancellation.
Error propagation.
Memory ownership.
Runtime consumption.

Transport cached or newly compiled artifacts without unnecessary blocking, allocations, or memory copies.

E. Native In-Game Compilation Progress

Integrate a detailed real-time shader compilation progress bar directly into the actual game.

Requirements:

Appear inside the actual game viewport.
Use existing core hooks.
Use existing UI/HUD components.
Use existing game rendering infrastructure.
Follow native visual conventions.
Display actual compilation progress.
Support multiple simultaneous shader compilations.
Update in real time.
Never block the rendering thread.
Display actual cache, integrity, storage, and streaming states.

External overlays, desktop windows, browser interfaces, terminal progress bars, and independent GUI frameworks do not satisfy this requirement.

2. MANDATORY REPOSITORY ANALYSIS

Before modifying any files, inspect the actual repository:

E:\rs\julia-ng

Analyze the workspace and identify relevant crates, dependencies, APIs, ownership boundaries, execution paths, and compatibility contracts.

Do not modify files until the analysis and compatibility gate are complete.

2.1 Inspect VFS and Filesystem Infrastructure

Identify:

Existing VFS implementation.
Filesystem abstraction traits.
Mount manager.
Mount registration and removal.
Virtual path resolution.
Asset managers.
File handles.
Blob storage ownership.
PACK/archive readers and writers.
Memory-mapped file abstractions.
Asynchronous filesystem interfaces.
Cache storage backends.
Runtime asset retrieval.
Storage metadata.
Existing fallback mechanisms.
Existing concurrency model.

Determine the actual owner of filesystem operations.

Do not assume the VFS belongs to larp-shader or larp-pipeline.

Determine whether existing VFS functionality can be extended instead of introducing a new subsystem.

2.2 Inspect larp-shader

Identify:

Shader compilation entry points.
Shader cache implementation.
Cache key generation.
Compiler metadata.
Feature compatibility.
Binary artifact formats.
Artifact serialization.
Cache persistence.
Cache lookup and insertion.
Concurrent compilation.
Shader loading and retrieval.
Existing corruption handling.
Existing compiler progress callbacks.
Existing VFS integration.
2.3 Inspect larp-pipeline

Identify:

Pipeline entry points.
Streaming architecture.
Producers and consumers.
Blob handling.
Buffer pools.
Queues and channels.
Scheduling.
Async runtime integration.
Synchronization primitives.
Cancellation and shutdown behavior.
Existing performance bottlenecks.
Existing progress reporting.
Existing VFS integration.
2.4 Inspect Core Hooks and Game UI

Identify:

Core hooks implementation.
Hook registration and dispatch.
Game lifecycle hooks.
UI initialization.
HUD initialization.
UI rendering callbacks.
Render lifecycle.
UI component architecture.
Notification systems.
Existing progress indicators.
Font rendering.
Texture and material systems.
UI scaling and resolution handling.
Main-thread event dispatch.
UI destruction and shutdown.

Determine how native game UI elements are registered, rendered, updated, and removed.

Do not assume shader or pipeline crates own UI rendering.

2.5 Inspect Shared Infrastructure

Inspect:

Workspace Cargo.toml.
Workspace Cargo.lock.
Filesystem abstraction.
VFS ownership.
Blob storage ownership.
Serialization formats.
Compression implementations.
Hashing implementations.
Existing checksums.
Memory allocation strategies.
Existing tests.
Existing benchmarks.
Platform-specific code.
Existing dependencies.
Existing diagnostics systems.
2.6 Produce an Architecture Map

Document actual implementation and ownership:

Component	Required discovery
VFS	Actual implementation, ownership and mount architecture
Blob storage	Persistence and retrieval implementation
PACK storage	Existing archive support and compatibility
Shader cache	Actual implementation and ownership
Shader compilation	Compilation and artifact generation
Streaming	Producer-consumer architecture
Buffer management	Allocation and reuse
Integrity	Existing checksum and validation mechanisms
Core hooks	Registration and event dispatch
Game UI	Native rendering and lifecycle
Shared infrastructure	Runtime, filesystem, compression and hashing
Integration	Actual data flow between subsystems

Trace the real execution paths.

Storage:

Shader Request → Shader Cache → VFS → Blob/PACK/Legacy Backend → Integrity Validation → Artifact Retrieval

Compilation:

Shader Compilation → Artifact Serialization → CRC32 → VFS → Persistent Storage

Streaming:

VFS → Blob Handle → larp-pipeline → Integrity Verification → Runtime Consumer

Progress:

Compilation Events → Core Hooks → Main-thread Event Dispatch → Game UI/HUD → Native Render Loop

Do not assume these diagrams reflect the existing implementation.

3. MANDATORY COMPATIBILITY GATE

Do not implement anything until repository analysis is complete.

Verify:

Existing cache keys remain byte-identical.
Existing shader identifiers remain unchanged.
Existing blob identifiers remain unchanged.
Existing virtual paths remain unchanged.
Existing mount precedence remains unchanged.
Existing compiler compatibility semantics remain unchanged.
Existing serialized formats remain readable.
Existing public APIs remain functional.
Existing runtime behavior is preserved.
Existing cache contents are not destructively modified.
No game data is modified.
No downloaded artifacts are modified.

Do not:

Bump cache key versions to conceal compatibility problems.
Change hashing semantics.
Silently change binary serialization.
Introduce incompatible compression formats.
Delete legacy cache files.
Add external dependencies without approval.
Modify unrelated crates without justification.
Replace the existing VFS architecture.
Replace the existing game UI architecture.
Change asset resolution semantics.

If a mandatory requirement conflicts with an existing contract, STOP and report the exact conflict.

Do not guess unspecified external behavior.

4. VFS — UNIFIED STORAGE ARCHITECTURE

Implementation target: the actual existing VFS/filesystem abstraction discovered in the repository.

4.1 VFS Architecture

If compatible, establish this logical architecture:

VFS

Existing Mount Manager
Virtual Path Resolution
Blob Storage Backend
PACK Storage Backend
Legacy Storage Backend
Shader Artifact Backend
Read Cache
Write Dispatcher
Integrity Validation
Streaming Integration

This is a logical architecture, not a requirement to create these exact modules.

Use the smallest safe implementation surface.

4.2 VFS Responsibilities

Provide repository-compatible access to:

Opening assets.
Reading assets.
Writing assets.
Looking up metadata.
Checking existence.
Validating integrity.
Resolving storage locations.
Accessing immutable payloads.
Acquiring owned buffers when zero-copy is unavailable.

Preserve existing callers and APIs.

Do not introduce an unnecessary new public API.

4.3 VFS Ownership

Maintain:

One authoritative blob identity.
One authoritative storage index per backend.
Shared immutable payload handles.
Explicit ownership and lifetime rules.
Safe mapping lifetime management.
Deduplicated storage operations.
Consistent overwrite semantics.
Consistent integrity metadata.

Do not independently duplicate blob ownership in shader and pipeline crates.

4.4 VFS Mounting

If mounting is supported, investigate integration with:

Legacy cache directories.
PACK archives.
Read-only game assets.
Writable shader cache storage.
Temporary storage.
Runtime-generated artifacts.

Do not modify original game assets.

Do not change mount precedence or virtual path resolution.

4.5 VFS Concurrency

Requirements:

Concurrent readers.
Serialized mutations where required.
Bounded write queues.
Minimal lock contention.
No global mutex on the read hot path.
Reusable scratch buffers.
Minimal metadata allocations.
Efficient backend dispatch.
Safe cancellation.
Deterministic shutdown.

Benchmark VFS dispatch overhead independently from storage latency.

4.6 VFS Diagnostics

Expose lightweight diagnostics where applicable:

vfs_reads
vfs_writes
vfs_cache_hits
vfs_cache_misses
vfs_backend_fallbacks
vfs_mount_operations
vfs_integrity_failures
vfs_bytes_read
vfs_bytes_written
vfs_zero_copy_reads
vfs_allocated_read_buffers
vfs_backend_errors

Use atomic counters where appropriate.

4.7 VFS Tests

Test:

Virtual path resolution.
Backend selection.
Mount registration and removal.
Legacy fallback.
PACK integration.
Blob read/write.
Shader artifact retrieval.
Concurrent reads.
Concurrent writes.
Cancellation.
Integrity validation.
Corruption recovery.
Mapping lifetime.
Resource cleanup.
Backend shutdown.
Streaming integration.
Compatibility with existing filesystem callers.

All tests must use isolated temporary directories.

5. HIGH-PERFORMANCE BLOB STORAGE AND PACK BACKEND

First identify the actual blob storage implementation.

Do not create a new storage subsystem without proving that the existing one cannot satisfy the requirements.

Evaluate an append-only PACK-based VFS backend.

5.1 Target Architecture

If compatible, implement:

cache.pak

Features:

Append-only storage.
Single-writer architecture.
Compact in-memory TOC.
Fast non-cryptographic hashing.
Checksummed payloads.
Efficient random-access reads.
Zero-copy mmap reads.
Single-allocation decompression.
Batched writes.
Reusable scratch buffers.
Bounded command channels.
Atomic compaction.
Recovery from incomplete writes.
Legacy fallback.

Use existing dependencies only.

5.2 Single-Writer Architecture

One writer per PACK file.

The writer:

Owns the writable file handle.
Serializes all mutations.
Appends new payloads.
Updates the TOC.
Writes the footer after each committed batch.
Performs one sync_data() per normal batch.
Performs automatic vacuum after a successful flush when:

dead_bytes > file_size / 4

Do not allow concurrent writers.

5.3 Writer Channel

Use a bounded channel of capacity 1024.

Logical commands:

Write(PakWrite)
Flush(Sender<Result<()>>)
Vacuum(Sender<Result<VacuumOutcome>>)
Prune { live_keys: HashSet<u64>, ack: Sender<Result<VacuumOutcome>> }
Shutdown

Use existing channel implementations.

Do not add dependencies without approval.

5.4 Write Coalescing

Collect up to:

32 Write commands.
Or 500 ms from the first buffered write.

Whichever happens first.

Deduplicate keys within each batch.

Keep the latest write per key.

Discard superseded writes before compression and serialization.

Reuse scratch buffers.

Prefer BufWriter with at least 256 KiB capacity or vectored I/O.

Commit payloads, TOC, and footer in a recoverable order.

Perform one sync_data() per normal committed batch.

Do not acknowledge a durable flush before synchronization succeeds.

5.5 Payload Layout

If approved by the compatibility gate:

16-byte file header.
64-byte payload alignment.
48-byte TOC records.
Little-endian serialization.
xxh3 payload checksums.
Versioned footer.
Bounded footer recovery scanning.

Use explicit to_le_bytes() and from_le_bytes().

Never transmute unaligned mmap data.

All offsets and lengths must use checked arithmetic.

Header:

Magic: 8 bytes.
Version: u32.
Reserved: u32.

Payload:

[stored payload][checksum][zero padding]

Each payload begins at a 64-byte-aligned offset.

TOC:

key: u64
compiler_stamp: u64
feature_mask: u64
offset: u64
stored_size: u32
raw_size: u32
compression: u8
kind: u8
reserved: [u8; 6]

Total: 48 bytes.

Footer:

entry_count: u64
index_offset: u64
index_size: u64
dead_bytes: u64
checksum: u64
version: u32
magic: [u8; 8]

The declared fields sum to 44 bytes.

Resolve the footer size discrepancy explicitly before implementation.

Do not silently assume a size or introduce undocumented padding.

5.6 Compression

Support:

COMPRESSION_NONE = 0
COMPRESSION_LZ4 = 1

Write LZ4 by default.

If compressed output is greater than or equal to raw size, store uncompressed.

Readers must support both formats.

For uncompressed data:

Return a zero-copy handle backed by the mapping.

For LZ4:

Allocate one output buffer.
Decompress directly into it.
Validate output size.
Reject malformed input.

Never trust unverified decompression metadata.

5.7 Atomic Vacuum

Never truncate the active PACK file.

Procedure:

Create sibling temporary file <pak>.tmp.<pid>.
Write live entries.
Rebuild TOC and footer.
Call sync_data() on the temporary file.
Atomically rename over the active PACK.
Sync parent directory on Unix.
Increment generation using Release ordering.
Allow old readers to finish using existing mappings.

Keep old mappings alive through Arc ownership.

Handle interrupted vacuum operations safely.

On platforms where replacement over an active mapping is unsupported, use a bounded safe fallback.

5.8 Reader Architecture

Readers must:

Avoid writer locks.
Use mmap when safe.
Use pread fallback where required.
Use fast TOC lookup.
Validate bounds before reading.
Verify payload checksums.
Remap when generation changes.
Keep mappings alive while returned handles exist.
Retry once after a generation change.
Fall back to legacy storage on failure.

Use ArcSwap if already available.

Otherwise use a read-mostly RwLock<Arc<MappedPack>>.

Never introduce use-after-unmap or unbounded mapping retention.

5.9 VFS and PACK Integration

PACK must be integrated as a backend of the existing VFS.

Do not duplicate:

PACK indexing.
Serialization.
Compression.
Checksums.
Recovery.
Blob identity.

Preserve existing identifiers and legacy storage access.

6. CRC32 DATA INTEGRITY — MANDATORY

Implement end-to-end CRC32 protection across:

VFS payloads.
Blob storage.
Shader artifacts.
Streaming payloads.
Relevant metadata where appropriate.

CRC32 is mandatory.

6.1 Algorithm

Use standard CRC32 IEEE (CRC-32/ISO-HDLC).

Preferred existing dependency:

crc32fast

If unavailable, STOP and request approval before adding it.

Reference test vector:

123456789 → 0xCBF43926

Use incremental hashing for large payloads and streaming data.

Define checksum serialization explicitly.

6.2 Blob and VFS Integrity

Every newly stored blob must have a verifiable CRC32 checksum.

Requirements:

Calculate CRC32 over the exact stored representation.
Store checksum with appropriate metadata.
Verify before exposing payload data.
Validate lengths and offsets.
Reject truncated payloads.
Reject checksum mismatches.
Record corruption diagnostics.
Attempt existing fallback mechanisms.

If compressed and decompressed representations both require protection, define separate checksum scopes.

6.3 Shader Integrity

Protect every newly persisted shader artifact.

Requirements:

Calculate CRC32 when storing.
Verify CRC32 when loading.
Validate artifact length.
Reject corrupted binaries.
Prevent corrupted artifacts from reaching runtime.
Trigger recompilation when appropriate.
Preserve existing cache keys.

CRC32 must never become part of shader cache identity.

6.4 Streaming Integrity

Required flow:

Producer obtains or calculates expected checksum.
Checksum travels with payload metadata.
Buffering preserves checksum association.
Consumer verifies received representation.
Corrupted transfers are rejected before consumption.
Integrity failures propagate as structured errors.
Diagnostics are updated.

Avoid recalculating CRC32 unnecessarily when immutable verified data can safely reuse its checksum.

If payload bytes are modified, recompute checksum.

6.5 CRC32 and xxh3 Coexistence

If PACK already requires xxh3, retain it.

Use:

CRC32 for efficient accidental corruption detection.
xxh3 for existing PACK/footer integrity contracts.

Do not silently replace existing checksum fields.

Do not add redundant calculations without a measurable reason.

CRC32 is not cryptographic authentication. Do not describe it as protection against intentional tampering.

6.6 Corruption Recovery

Detect:

Single-byte corruption.
Multiple-byte corruption.
Truncated files.
Invalid headers.
Invalid footers.
Invalid indexes.
Invalid offsets.
Integer overflow.
Payload checksum mismatch.
Invalid CRC32 metadata.
Invalid compression identifiers.
Malformed LZ4 data.
Invalid decompression output.
Interrupted writes.
Partial streaming transfers.
Invalid serialized shader artifacts.

Required behavior:

Detect → Reject → Record Diagnostic → Recover or Recompile → Continue

Corruption must never:

Cause a panic.
Cause undefined behavior.
Cause out-of-bounds access.
Reach runtime consumers.
Silently become valid data.
Cause an unbounded allocation.

Use checked arithmetic and strict bounds validation.

Treat corrupted cache data as a cache miss when the existing API permits it.

Preserve structured errors for non-recoverable operations.

7. LEGACY CACHE AND VFS COMPATIBILITY

Existing sharded cache entries must remain readable.

Legacy paths must not be deleted.

On a PACK miss:

Check existing legacy shard path.
If legacy entry exists, return it immediately.
Enqueue a non-blocking import request.
Use try_send.
Silently drop the import request if bounded queue is full.
Never block the reader on background migration.

Preserve existing u64 cache keys byte-for-byte.

Never change cache key versions to work around storage bugs.

Never destructively migrate legacy data.

If existing cache formats cannot support new integrity metadata, retain compatibility through an explicitly versioned, backward-readable storage format after approval.

Preserve VFS virtual paths and mount precedence.

8. STREAMING PIPELINE OPTIMIZATION

Implementation target:

crates/larp-pipeline/

8.1 Producer-Consumer Architecture

Implement efficient asynchronous data flow.

Requirements:

Bounded queues.
Backpressure.
Minimal copying.
Buffer reuse.
Efficient ownership transfer.
Concurrent transfers.
Cancellation safety.
Deterministic shutdown.
Structured error propagation.
VFS-backed payload access.
8.2 Memory Management

Avoid:

Unbounded buffering.
Repeated serialization.
Unnecessary Vec cloning.
Redundant compression.
Temporary allocations.
Duplicate blob loading.
Unnecessary VFS-to-pipeline copies.

Reuse existing buffer pools and allocation mechanisms.

Do not introduce a second memory management system.

8.3 Streaming and VFS Integration

Integrate larp-shader artifacts with the existing pipeline.

Requirements:

Efficient delivery of cached artifacts.
Efficient delivery of newly compiled artifacts.
Safe VFS/blob ownership.
Integrity verification.
Backpressure under load.
Cancellation propagation.
No corrupted data reaching consumers.
Shared immutable payload handles where appropriate.
No circular crate dependencies.

Respect existing workspace architecture.

8.4 VFS Streaming

The streaming pipeline must consume VFS-backed payloads directly where possible.

Do not independently implement persistent storage.

Avoid unnecessary intermediate buffers and serialization.

9. OS AND MEMORY OPTIMIZATIONS

If PACK mmap is implemented:

On Unix:

Apply MADV_RANDOM to random-access reader mappings.
Apply MADV_SEQUENTIAL during sequential vacuum compaction.

Isolate unsafe calls.

Document all unsafe blocks with // SAFETY:.

Performance hints must not compromise correctness.

Determine platform-specific rename and mmap behavior.

Never truncate an active mapping.

10. DIAGNOSTICS AND STATISTICS

Expose lightweight diagnostics for the integrated architecture.

Required counters where applicable:

hits
misses
corruptions
bytes_written
vacuum_count
coalesced_batches
crc32_checks
crc32_failures
corrupted_blobs
corrupted_shaders
recovered_entries
rejected_transfers
duplicate_compilations_avoided
vfs_reads
vfs_writes
vfs_cache_hits
vfs_cache_misses
vfs_backend_fallbacks
vfs_integrity_failures
vfs_bytes_read
vfs_bytes_written
vfs_zero_copy_reads
vfs_allocated_read_buffers
vfs_backend_errors

Use atomic counters where appropriate.

Define counter semantics.

Avoid mutexes and allocations for simple diagnostic updates.

Expose snapshot APIs for tests and debugging.

11. CORE HOOKS — COMPILATION PROGRESS INTEGRATION

Integrate shader compilation lifecycle reporting into the existing core hooks architecture.

Inspect actual hook registration, dispatch, threading, and lifecycle mechanisms before implementation.

Do not invent a parallel hook system.

Provide lifecycle events equivalent to:

on_compilation_started
on_compilation_stage_changed
on_compilation_progress
on_compilation_completed
on_compilation_failed
on_compilation_cancelled

Use actual project naming conventions.

Requirements:

Hook callbacks occur at real execution boundaries.
Hook observers cannot corrupt compiler state.
Progress reporting does not block compilation.
Hook failures do not invalidate successful compilation.
All terminal states are reported correctly.
Progress events are bounded.
Concurrent requests are tracked independently.
Completed state is cleaned up appropriately.
11.1 Compilation Stages

Expose detailed lifecycle stages:

INITIALIZING
CACHE_LOOKUP
CACHE_VALIDATION
CACHE_HIT
CACHE_MISS
SOURCE_LOADING
PREPROCESSING
COMPILATION
COMPILER_VALIDATION
OPTIMIZATION
BINARY_GENERATION
ARTIFACT_VALIDATION
BLOB_STORAGE
CRC32_VERIFICATION
PIPELINE_TRANSFER
PIPELINE_READY
COMPLETED

Only report stages corresponding to real operations.

For unsupported operations, use explicit skipped or not-applicable states.

Never simulate compilation stages.

Include VFS/backend lookup and persistence states where they represent real operations.

11.2 Progress Data

Use strongly typed representations compatible with existing project conventions.

Conceptual structure:

rust
pub struct CompilationProgress {
    pub request_id: CompilationRequestId,
    pub shader_id: ShaderId,
    pub stage: CompilationStage,
    pub status: CompilationStatus,
    pub completed_steps: u32,
    pub total_steps: Option<u32>,
    pub progress_percent: Option<f32>,
    pub elapsed: Duration,
    pub bytes_processed: u64,
    pub bytes_total: Option<u64>,
    pub cache_hit: bool,
    pub message: Option<String>,
}


Adapt to actual repository types.

Requirements:

Strong typing.
Explicit transitions.
Monotonic progress.
Accurate elapsed time.
Optional progress when exact percentage is unavailable.
No fabricated ETA.
No unbounded message allocation.
Stable request identification.
No exposure of sensitive shader source contents.
11.3 Progress Calculation

Prioritize:

Actual compiler-reported progress.
Actual completed work units.
Measured stage durations.
Documented configurable weights.
Indeterminate progress when no reliable estimate exists.

Weighted progress must be monotonic.

Cache hits must follow the real cache fast path.

Do not invent percentages.

Distinguish:

Compilation completed.
Artifact persisted.
Artifact integrity verified.
Artifact transferred.
Runtime consumer ready.
12. NATIVE IN-GAME COMPILATION PROGRESS BAR

This requirement is mandatory and non-negotiable.

The progress bar must appear inside the actual game, rendered through the game's own UI, HUD, and rendering hooks.

12.1 Mandatory UI Discovery

Locate:

Core hooks.
UI initialization hooks.
HUD rendering callbacks.
Game render lifecycle.
UI component architecture.
Existing notifications.
Existing progress indicators.
Font rendering.
Texture and material systems.
UI scaling.
Resolution handling.
Main-thread event dispatch.
UI destruction and shutdown.

Determine how native game UI elements are registered, rendered, updated, and removed.

If no existing UI layer is exposed, STOP and report the limitation.

Do not invent an unrelated framework.

12.2 Native Rendering Requirements

Register the progress component using existing game UI/HUD hooks.

The progress bar must:

Render inside the game viewport.
Use existing rendering context.
Use existing UI primitives.
Respect game resolution.
Respect UI scaling.
Follow existing visual styling.
Respect rendering order.
Avoid covering important gameplay elements.
Support resolution changes.
Respect UI visibility rules.
Be removed correctly during shutdown.

Do not introduce another rendering backend.

Do not interfere with gameplay rendering.

12.3 Visual Presentation

Create a polished native-looking compilation indicator.

Display where actual data is available:

Overall compilation progress.
Current shader.
Current compilation stage.
Stage-specific progress.
Completed and total steps.
Cache hit/miss.
CRC32 verification status.
VFS backend status.
Blob storage status.
PACK persistence status when applicable.
Pipeline transfer status.
Elapsed time.
Estimated remaining time only when measurable.

Use the actual game's visual language.

Do not copy an unrelated UI design.

12.4 Native Positioning and Behavior

The indicator must:

Use existing HUD layout rules.
Respect safe areas.
Support scaling.
Avoid clipping.
Avoid obstructing gameplay.
Follow existing notification rules.
Support multiple concurrent compilations.
Avoid unnecessary redraws.
Handle resolution changes.

If the game already has a progress or notification component, extend or reuse it.

Do not duplicate existing UI systems.

12.5 Main-Thread Synchronization

Use existing main-thread or UI-thread event mechanisms.

Compilation workers must not directly mutate UI objects unless explicitly supported by the engine.

The render callback must only consume prepared progress state and draw the interface.

Never perform the following inside render hooks:

Shader compilation.
Filesystem operations.
VFS operations.
Blob loading.
PACK reads.
CRC32 calculation.
Decompression.
Blocking channel receives.
Blocking synchronization.
12.6 Multiple Concurrent Compilations

Support:

Individual shader progress.
Current active compilation.
Overall batch progress when total work is known.
Completed compilation count.
Failed compilation count.
Pending compilation count.
Current compilation stage.

Use bounded state.

When requests are deduplicated, distinguish the underlying compilation from individual observers.

Do not count duplicate observers as independent compiler executions.

12.7 UI Lifecycle

Integrate with:

Game initialization.
UI initialization.
HUD initialization.
Compilation start.
Progress update.
Compilation completion.
Compilation failure.
Compilation cancellation.
UI destruction.
Game shutdown.

Prevent:

Dangling UI references.
Cross-thread UI mutation.
Render-thread blocking.
Unbounded event queues.
Repeated widget registration.
Resource leaks.
12.8 Performance

The progress bar must have negligible gameplay impact.

Requirements:

No blocking render operations.
No per-frame filesystem access.
No per-frame VFS access.
No per-frame checksum computation.
No unnecessary allocations per frame.
No excessive redraws.
No global lock held during rendering.
Bounded event delivery.
Reuse existing UI resources.
Reuse existing rendering infrastructure.
Coalesce frequent progress events.
12.9 Required UI Tests

Test:

Native UI registration.
Rendering through actual game hooks.
Compilation progress updates.
Cache-hit visualization.
Cache-miss visualization.
CRC32 verification status.
VFS backend status.
Blob storage status.
Pipeline transfer status.
Concurrent shader compilations.
UI-thread synchronization.
Resolution and scaling.
UI destruction and recreation.
Cancellation.
Compilation failure.
Game shutdown cleanup.
No blocking render callbacks.

If automated rendering tests are unavailable, implement the strongest available tests and document an in-game verification procedure.

12.10 Non-Negotiable Acceptance Criteria
Progress bar appears inside the actual game.
Uses existing core hooks.
Uses existing UI/HUD infrastructure.
Uses existing game rendering.
Looks native to the game.
No external overlay.
No desktop window.
No separate GUI framework.
Real compilation progress.
Detailed stage information.
Multiple compilations supported.
Correct UI-thread synchronization.
Non-blocking render callbacks.
Correct lifecycle cleanup.
No gameplay rendering regressions.
In-game verification documented.
13. TESTING REQUIREMENTS

All tests must use isolated temporary directories.

Never access real user or game cache directories.

13.1 VFS Tests

Test:

Existing VFS compatibility.
Virtual path resolution.
Mount registration.
Mount precedence.
Mount removal.
Backend selection.
Backend fallback.
Concurrent access.
Read/write behavior.
Blob integration.
PACK integration.
Shader integration.
Streaming integration.
Integrity validation.
Corruption recovery.
Resource cleanup.
Shutdown.
13.2 Shader Tests

Test:

Cache hit.
Cache miss.
Existing key compatibility.
Concurrent identical requests.
Compilation deduplication.
Artifact serialization round-trip.
CRC32 verification.
Single-byte corruption.
Multiple-byte corruption.
Truncated artifacts.
Invalid metadata.
Recovery and recompilation.
Concurrent artifact loading.
13.3 Blob and PACK Tests

Test:

Write/read round-trip.
LZ4 compression.
Uncompressed storage.
Automatic compression fallback.
CRC32 known test vector.
Valid payload checksum.
Corrupted payload.
Corrupted checksum field.
Truncated blob.
Invalid offsets.
Overwrite behavior.
Deduplication.
Torn-tail recovery.
Concurrent readers.
Vacuum correctness.
Mapping lifetime.
Resource cleanup.
Interrupted vacuum recovery.
Legacy fallback.
13.4 Streaming Tests

Test:

Producer-consumer correctness.
Bounded queue behavior.
Backpressure.
Concurrent transfers.
Buffer reuse.
Cancellation.
Error propagation.
CRC32 preservation across buffering.
CRC32 verification at receiving boundary.
Corrupted payload rejection.
Truncated transfer rejection.
VFS-backed payload delivery.
Shutdown without leaks.
13.5 Integration Tests

Test complete paths:

Shader Request → larp-shader → Cache Lookup → VFS → Blob/PACK/Legacy Storage → CRC32 Verification → larp-pipeline → Streaming → Runtime Consumer

And:

Compilation Events → Core Hooks → VFS/Storage/Integrity Status → Main-thread Dispatch → Native Game UI

Verify:

Cache hits avoid recompilation.
Duplicate requests reuse work.
Blob payloads remain correct.
VFS resolves the correct backend.
Streaming preserves integrity.
Corrupted artifacts are rejected.
Recovery works where supported.
No deadlocks occur.
No memory or resource leaks occur.
Existing asset resolution remains unchanged.
13.6 Compilation Progress Tests

Test:

Core hook registration.
Lifecycle stage transitions.
Monotonic progress.
Cache-hit progress.
Cache-miss progress.
Compiler-reported progress.
Indeterminate progress.
Concurrent compilation tracking.
Duplicate observers.
Failure.
Cancellation.
CRC32 failure reporting.
VFS errors.
Blob storage failure reporting.
Pipeline backpressure reporting.
UI rendering updates.
UI lifecycle cleanup.
Bounded progress event delivery.
14. PERFORMANCE BENCHMARKS

Establish baseline before implementation.

Compare original and optimized behavior using equivalent workloads.

14.1 VFS

Measure:

Virtual path resolution latency.
Backend dispatch overhead.
Mount lookup latency.
Read latency.
Write latency.
Concurrent read throughput.
Cache hit rate.
Fallback frequency.
Allocation count.
14.2 Shader Cache

Measure:

Lookup latency.
Hit rate.
Compilation avoidance.
Concurrent request throughput.
Artifact loading latency.
14.3 Blob Storage

Measure:

Random read throughput.
Sequential write throughput.
p50 latency.
p95 latency.
p99 latency.
Bytes written per logical operation.
Filesystem syscall count.
Vacuum duration.
14.4 Streaming

Measure:

End-to-end throughput.
Transfer latency.
Queue saturation.
Backpressure behavior.
Peak memory consumption.
Concurrent throughput.
14.5 Memory and Integrity

Measure:

Allocation count.
Bytes copied.
Zero-copy read allocation count.
Decompression allocation count.
CRC32 overhead.
Peak resident memory.
14.6 Game UI

Measure:

Progress event dispatch overhead.
UI update overhead.
Render callback duration.
Additional allocations per frame.
Frame-time impact during heavy compilation.
Event queue saturation.
14.7 Mandatory Performance Invariants
Uncompressed PACK reads perform zero payload heap allocations.
Compressed PACK reads use one final output allocation.
Writer scratch buffers are reused.
Queues remain bounded.
CRC32 remains enabled during benchmarks.
Readers never acquire the writer lock.
No unnecessary global lock exists on the hot read path.
UI rendering never blocks on compilation.
VFS dispatch does not introduce unnecessary hot-path allocations.
Progress reporting does not introduce significant frame-time spikes.

Do not fabricate benchmark results.

Clearly separate measured results from expected improvements.

15. RUST SAFETY AND CODE QUALITY

All implementation code must:

Follow existing repository conventions.
Preserve idiomatic Rust ownership.
Use checked arithmetic.
Minimize unnecessary cloning.
Avoid unbounded allocations.
Avoid detached threads.
Avoid unnecessary synchronization.
Handle poisoned locks appropriately.
Handle I/O failures explicitly.
Isolate unsafe code.
Document every unsafe block with // SAFETY:.
Never panic on corrupted persistent data.
Never perform unsafe UI cross-thread mutations.
Never block the render thread.
Preserve VFS and storage lifetime guarantees.

Do not sacrifice memory safety for performance.

Do not introduce speculative optimizations without evidence.

16. EXECUTION WORKFLOW

Follow this exact sequence.

Phase 1 — Repository Analysis

Inspect:

crates/larp-shader/
crates/larp-pipeline/
Existing VFS.
Blob storage owner.
PACK/archive infrastructure.
Relevant shared crates.
Core hooks.
Native UI/HUD.
Game rendering infrastructure.
Workspace dependencies.
Existing tests.
Existing benchmarks.

Produce an architecture map.

Do not modify files.

Phase 2 — Design

Identify:

Actual VFS implementation.
Actual blob storage owner.
Actual PACK capabilities.
Actual shader cache implementation.
Actual streaming implementation.
Existing data ownership.
Existing integrity mechanisms.
Existing dependencies.
Existing core hooks.
Actual native UI integration point.
Actual render lifecycle.

Choose the smallest safe implementation surface.

Phase 3 — Compatibility Gate

Verify:

Cache key compatibility.
Blob identifier compatibility.
VFS path compatibility.
Mount precedence.
Persistent format compatibility.
Public API compatibility.
Dependency availability.
Game UI compatibility.
Threading constraints.

Resolve footer size ambiguity.

Resolve checksum serialization and coexistence.

STOP if a breaking change or new dependency requires approval.

Phase 4 — Implementation

Implement in this priority order:

Existing VFS analysis and safe improvements.
Blob integrity and storage improvements.
PACK backend integration if compatible.
Shader cache optimization and VFS integration.
Streaming pipeline optimization.
CRC32 end-to-end integration.
Core compilation progress hooks.
Native in-game progress UI.
Unified diagnostics.
Tests and benchmarks.

Only modify files justified by the actual architecture.

Phase 5 — Verification

Execute:

bash
cargo fmt --all -- --check

cargo check -p larp-shader
cargo check -p larp-pipeline

cargo test -p larp-shader
cargo test -p larp-pipeline

cargo check --workspace
cargo test --workspace


Verify actual package names before executing package-specific commands.

Run relevant integration tests and benchmarks.

Fix regressions introduced by implementation.

Phase 6 — In-Game Verification

Launch the actual game using the repository's supported development procedure.

Verify:

Game starts normally.
Native progress UI registers correctly.
Shader compilation triggers the progress indicator.
Progress bar updates during real compilation.
Cache hits display correctly.
Cache misses display compilation stages.
CRC32 verification status is accurate.
VFS backend status is accurate.
Blob storage progress is accurate.
Pipeline delivery status is accurate.
Multiple concurrent compilations display correctly.
Errors and cancellations display correctly.
Progress indicator disappears or transitions correctly after completion.
Gameplay rendering remains unaffected.

Do not claim in-game verification if the game could not actually be launched.

Phase 7 — Final Report

Document implementation details and verification results.

17. FINAL ACCEPTANCE CRITERIA
VFS
Actual VFS implementation identified.
Existing storage ownership preserved.
No duplicate VFS introduced.
Backend integration completed where compatible.
Existing virtual paths preserved.
Mount precedence preserved.
Blob storage integrated.
Shader cache integrated.
Streaming integrated.
Legacy fallback retained.
CRC32 validation integrated.
Bounded resource usage verified.
Performance overhead measured.
Blob and PACK Storage
Actual blob storage owner identified.
Storage optimized.
Existing blob identifiers preserved.
CRC32 verification implemented.
Existing xxh3 contracts preserved.
Truncated data rejected.
Corruption recovery tested.
Bounded resource usage verified.
PACK integrated if compatible.
Shader Cache
Actual shader cache optimized.
Existing cache keys preserved.
Concurrent request deduplication implemented.
Shader artifacts integrity-protected.
Corrupted artifacts rejected.
Recovery and recompilation tested.
Streaming Pipeline
Actual streaming path optimized.
Bounded queues implemented or preserved.
Backpressure verified.
Buffer reuse implemented.
CRC32 preserved across transfers.
Corrupted transfers rejected.
Cancellation and shutdown verified.
Core Hooks and Native In-Game UI
Existing core hooks inspected.
Compilation lifecycle events integrated.
Real progress tracking implemented.
Native progress UI registered.
Progress bar appears inside the game.
Existing game UI/HUD reused.
Existing game rendering reused.
Detailed compilation stages displayed.
Multiple concurrent compilations supported.
UI-thread synchronization verified.
Render callbacks remain non-blocking.
UI lifecycle and cleanup verified.
No external overlay or GUI.
No gameplay rendering regressions.
In-game verification documented.
Cross-System Integration
larp-shader integrated with VFS.
VFS integrated with blob storage.
PACK integrated as a backend if compatible.
Blob storage integrated with larp-pipeline.
Core hooks receive compilation events.
Native UI consumes real progress events.
No circular dependencies.
Existing runtime behavior preserved.
No unnecessary external dependencies.
No corrupted data reaches runtime consumers.
Performance and Safety
Zero-copy behavior verified where applicable.
Allocation behavior measured.
CRC32 overhead measured.
Concurrent access tested.
No resource leaks.
No unsafe memory access.
UI rendering overhead measured.
Existing tests pass.
New tests pass.
Benchmarks documented.
18. REQUIRED FINAL ENGINEERING REPORT

Provide the following sections.

A. Repository Findings

Explain original architecture and actual ownership of:

VFS.
Blob storage.
PACK storage.
Shader cache.
Streaming.
Core hooks.
Game UI.
B. Modified Files

List every modified file, grouped by crate.

Explain changes for each file.

C. Architecture

Explain how VFS, shader cache, blob storage, PACK, streaming, and native game UI work together.

D. Data Integrity

Document:

CRC32 algorithm.
Checksum coverage.
Checksum serialization.
Verification boundaries.
Corruption handling.
Recovery behavior.
Existing xxh3 compatibility.
E. VFS Architecture

Document:

Existing VFS implementation.
Actual storage ownership.
Mount integration.
Backend selection.
PACK integration.
Legacy fallback.
Virtual path compatibility.
Read/write architecture.
Concurrency.
Memory ownership.
Diagnostics.
F. Core Hooks Integration

Document:

Actual hooks used.
Registration lifecycle.
Event dispatch.
Thread synchronization.
Progress data model.
Native UI rendering integration.
G. Native In-Game Progress UI

Provide:

In-game screenshots if available.
UI component location.
Rendering integration details.
Compilation stages.
Multiple compilation behavior.
Performance impact.
H. Compatibility

Confirm whether:

Cache keys.
Blob identifiers.
VFS paths.
Mount precedence.
Serialization formats.
Public APIs.
Game runtime behavior.

Remain compatible.

I. Testing

List all tests added and commands executed.

Include actual results.

J. Performance

Provide baseline and optimized measurements.

Include methodology and workload descriptions.

K. Limitations

Document unresolved platform issues and unimplemented requirements.

L. Final Status

Choose exactly one:

COMPLETE: All mandatory requirements implemented and verified.

PARTIAL: Implementation exists but some requirements remain incomplete or unverified.

BLOCKED: A compatibility conflict, specification ambiguity, or dependency restriction prevented safe implementation.

Never report COMPLETE when critical tests have not been executed.

Never claim that the in-game UI works without actual verification.

FINAL EXECUTION DIRECTIVE

Work directly in:

E:\rs\julia-ng

Primary implementation targets:

crates/larp-shader/
crates/larp-pipeline/

Additional integration targets:

Existing VFS.
Existing blob storage.
Existing filesystem and asset infrastructure.
Existing game core.
Existing hooks.
Existing UI/HUD.
Existing rendering infrastructure.

Implement a fully integrated, high-performance architecture connecting VFS, blob storage, PACK storage where compatible, shader cache, and streaming pipeline.

Additionally, implement a detailed shader compilation progress bar rendered natively inside the game through its existing core hooks and UI rendering system.

Mandatory priorities:

Correctness.
Backward compatibility.
Existing VFS ownership preservation.
CRC32 corruption detection.
Memory safety.
Concurrent execution.
Bounded resources.
Zero-copy and allocation reduction.
Native in-game UI integration.
Accurate real-time compilation progress.
Measurable performance.

Do not create disconnected prototypes.

Do not fabricate implementation details.

Do not duplicate existing storage systems.

Do not modify unrelated systems.

Do not use external UI overlays.

Do not block the game rendering thread.

Do not modify user game data or downloaded artifacts.

Do not add dependencies without approval.

Do not silently change persistent formats.

Do not report unverified results as completed.

ANALYZE FIRST. MAP THE EXISTING VFS. IDENTIFY STORAGE OWNERSHIP. RESOLVE COMPATIBILITY CONSTRAINTS. IMPLEMENT DIRECTLY. INTEGRATE VFS, BLOBS, SHADERS AND PIPELINES. INTEGRATE WITH EXISTING GAME HOOKS. RENDER THE PROGRESS BAR INSIDE THE GAME. TEST THOROUGHLY. BENCHMARK HONESTLY. REPORT PRECISELY.