//! Compiled host pipelines kept on disk, one cached blob each.
//!
//! Each host pipeline's own cache, `GetCachedBlob`, is kept in an entry of
//! `blobs/cache.pak`, a VODKAPAK container read and written through
//! `larp_pipeline`'s VFS ([`VfsStore`]), named by a hash of all that its host
//! description holds ([`name`]: kind, root signature, the translated
//! shaders' code, which changes when a translation does, and the graphics
//! state), and handed back at creation as `D3D12_CACHED_PIPELINE_STATE`. A
//! pipeline is written once, when it is made, and nothing written is written
//! again.
//!
//! The host's pipeline library, which this replaced, is written whole at
//! every save: 5.35 GB with the pipelines of earlier translations in it,
//! over 79 s under Proton, and a run that ended before a save did lost all
//! it had compiled (two runs compiled the same 2,500 one after
//! the other).
//!
//! - An entry is a record of `cache.pak`: a header of ours (a tag, the
//!   blob's length and a hash of it), then the host's blob, compressed with
//!   LZ4 when that is smaller (the writer's fallback keeps an
//!   incompressible payload stored). The table of contents carries a CRC32
//!   of each record, checked on read. A record that is short, of another
//!   tag or whose hash does not match is counted as damaged and taken as
//!   absent.
//! - A loose `blobs/<first two hex digits>/<the rest>` file of the layout
//!   before the `.pak` stays readable, and is imported into the `.pak` at
//!   the first open, but is never modified, renamed or removed. The import
//!   runs in the background, one file at a time: each is validated before it
//!   is handed to the writer (a damaged one is counted and skipped), a name
//!   the `.pak` already holds is skipped, and the writer's byte budget
//!   bounds what is queued.
//! - If another process owns the `.pak`'s writer lock, this one keeps the
//!   loose files instead, exactly as before the `.pak`: it reads them, writes
//!   new entries into the fanout (the same [`TAG`] record) and imports
//!   nothing. It never opens the `.pak` for writing; the owner imports the
//!   loose files on its next open.
//! - Entries are handed by sharded workers (at the compiling workers'
//!   priority while the title is held for its pipelines, below normal in
//!   play) to the VFS writer, which appends them to the `.pak` and
//!   atomically compacts it when too much of it is dead space. The locks
//!   shared with creation are the map of blobs still queued, held for a
//!   lookup, an insert or a removal and never over a disk call, and the
//!   count of bytes queued ([`ByteGate`]), which a pipeline worker waits
//!   on, before it takes the map, while the queue is full (at most 256 MiB,
//!   or an eighth of the commit headroom); a title thread does not wait, and
//!   its blob is then not kept. What the queue holds
//!   when the process is killed is lost and compiled again by the next run.
//! - The host refuses a blob of another adapter, driver or vkd3d-proton
//!   build (`D3D12_ERROR_ADAPTER_NOT_FOUND`, `D3D12_ERROR_DRIVER_VERSION_MISMATCH`,
//!   also for a blob it finds damaged) or of another description
//!   (`E_INVALIDARG`): vkd3d-proton's `d3d12_cached_pipeline_state_validate`.
//!   The pipeline is then created without it, the code counted, and the
//!   entry replaced.
//!   Under vkd3d-proton each such host has a folder of its own
//!   ([`vkd3d_host`]), so only a blob it finds damaged is refused there.
//! - Under vkd3d-proton a pipeline made without a library has a
//!   `VkPipelineCache` of its own, and its blob holds that cache's data and
//!   the pipeline's SPIR-V, while vkd3d-proton keeps no cache of its own
//!   ([`prepare_host`]); with its own cache a blob holds no driver data.
//! - The list of the title's creations (`created`) is appended to by the
//!   writer (at most every 20 s, from the sweep), and at the end.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use larp_pipeline::VfsStore;
use larp_pipeline::pak_format::{KIND_PIPELINE, PakEntry};
use larp_pipeline::vfs_writer::VfsError;
use windows::Win32::Graphics::Direct3D12::*;

/// The cache's folder for pipelines: the entries in `blobs/` under it, the
/// lists of the title's creations (`super::created`) beside them.
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keeps compiled pipelines and the lists of the title's creations in
/// `dir` from now on.
pub fn use_pipeline_cache(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// The folder they are kept in, if any.
pub(crate) fn dir() -> Option<&'static PathBuf> {
    DIR.get()
}

/// The entries' folder: one of its own with the GPU capture library in
/// the process, which the host takes no other run's pipelines with
/// (`crate::pix`), and under vkd3d-proton one for each host the blobs are
/// made for ([`vkd3d_host`]).
fn entries() -> Option<&'static Path> {
    static ENTRIES: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get()?;
    Some(
        ENTRIES
            .get_or_init(|| {
                if crate::pix::capturing() {
                    dir.join("blobs-pix")
                } else if let Some(host) = vkd3d_host() {
                    dir.join(format!("blobs-{host}"))
                } else {
                    dir.join("blobs")
                }
            })
            .as_path(),
    )
}

/// Under vkd3d-proton, what it takes a cached blob by, as 16 hex digits:
/// a hash of the blob header's version, vendor and device, its build, its
/// shader interface key and the driver's cache UUID
/// (`struct vkd3d_pipeline_blob`, `d3d12_cached_pipeline_state_validate`:
/// a blob that differs in one of them is refused), read from the blob of
/// a pipeline of our own (`crate::indirect::own_pipeline`). `None` on
/// Windows, where a blob's layout is the driver's own, and if that
/// pipeline or its blob is not to be had.
///
/// The entries of each such host are in a folder of their own, so a run
/// of one neither is refused the other's nor writes its own over them:
/// the interface key differs by `VKD3D_CONFIG` (`fault`,
/// `descriptor_qa_checks`) and by the extensions left to vkd3d-proton
/// (`VKD3D_DISABLE_EXTENSIONS`), the UUID by driver version. In one folder,
/// 818 compute pipelines of one run were refused the blobs an earlier run
/// of another interface key had written under their names, and compiled
/// for 5 s each at the load.
fn vkd3d_host() -> Option<&'static str> {
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(|| {
        if !crate::host::on_wine() {
            return None;
        }
        let Some(pso) = crate::indirect::own_pipeline() else {
            tracing::warn!("pipeline blobs: no pipeline of ours to read the host from, the entries are in `blobs`");
            return None;
        };
        // SAFETY: a live pipeline; the header is copied out before the blob is let go.
        let header = unsafe { pso.GetCachedBlob() }.ok().and_then(|blob| {
            // SAFETY: the blob's own bytes, alive until it is released; guard empty/null blobs.
            let ptr = unsafe { blob.GetBufferPointer() }.cast::<u8>();
            let len = unsafe { blob.GetBufferSize() };
            let bytes = if len == 0 || ptr.is_null() {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(ptr, len) }
            };
            // Version, vendor, device (12 bytes), a checksum of the
            // contents (4), then build, interface key and UUID (32).
            (bytes.len() >= 48).then(|| [&bytes[..12], &bytes[16..48]].concat())
        });
        let Some(header) = header else {
            tracing::warn!("pipeline blobs: no cached blob of our own pipeline to read the host from, the entries are in `blobs`");
            return None;
        };
        // FNV-1a, 64 bits.
        let hash = header.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let word = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap_or_default());
        let host = format!("{hash:016x}");
        tracing::info!(
            folder = %format!("blobs-{host}"),
            build = %format!("{:x}", word(12)),
            interface_key = %format!("{:x}", word(20)),
            cache_uuid = %header[28..44].iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "pipeline blobs: this host's entries (vkd3d-proton's build, its shader interface key and the driver's cache UUID)"
        );
        Some(host)
    })
    .as_deref()
}

/// Appends the title's creations the list on disk lacks
/// (`super::created::save`), and says so.
pub(crate) fn save_created() {
    static CREATED_SAVE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = CREATED_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match super::created::save() {
        Some(Ok((new, listed))) if new > 0 => {
            tracing::debug!(new, listed, "pipeline creations: listed for the next start")
        }
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline creations: the list for the next start is not saved"),
        _ => {}
    }
    match super::manifest::flush() {
        Some(Ok(entries)) => tracing::debug!(entries, "pipeline warm manifest: saved for the next start"),
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline warm manifest: not saved"),
        None => {}
    }
}

/// The option of vkd3d-proton's `VKD3D_CONFIG` that has it keep compiled
/// pipelines in the application's library.
const APP_CACHE: &str = "pipeline_library_app_cache";

/// Called before the host device is made: under Wine (vkd3d-proton), with
/// pipelines kept on disk, asks vkd3d-proton to keep no cache of its own,
/// so that a pipeline's cached blob holds what it is made from.
///
/// vkd3d-proton keeps a shader cache of its own (`vkd3d-proton.cache` in
/// the working folder) and then gives the application a library of names
/// only: it enforces `global_pipeline_cache` (`device_workarounds.c`,
/// "shader_cache is used, global_pipeline_cache is enforced"), with which
/// `CreatePipelineLibrary` stores neither the SPIR-V nor the driver's
/// compiled pipeline (`d3d12_device_CreatePipelineLibrary`). Its own cache
/// on an NVIDIA card holds shader module identifiers only (2,407 entries of
/// 200 bytes in one), which answer only while the driver's cache
/// still has the pipeline; else the DXIL is converted and compiled again.
/// Measured offline under Proton on the RTX 5090 with the driver's cache
/// off, 11 compute pipelines, made by one process and loaded by the next:
/// as before, a library of 1,816 bytes and every load as slow as a compile
/// (1.7-2.6 s for the 300 KB programs); with this option, 4.2 MB and each
/// load 1-23 ms. A pipeline made without a library then has a
/// `VkPipelineCache` of its own, and its cached blob holds that cache's
/// data and the pipeline's SPIR-V (`vkd3d_serialize_pipeline_state`).
/// vkd3d-proton reads `VKD3D_CONFIG` once, when the first
/// device is made, from this process's environment.
pub(crate) fn prepare_host() {
    if DIR.get().is_none() || !crate::host::on_wine() {
        return;
    }
    let config = std::env::var("VKD3D_CONFIG").unwrap_or_default();
    if config.split([',', ';']).any(|o| o.trim() == APP_CACHE) {
        return;
    }
    let config = if config.trim().is_empty() { APP_CACHE.to_owned() } else { format!("{config},{APP_CACHE}") };
    // SAFETY: on Windows the standard library sets the variable under its
    // own lock with SetEnvironmentVariableW, which is safe to call while
    // other threads run; nothing holds a pointer into the environment.
    unsafe { std::env::set_var("VKD3D_CONFIG", &config) };
    tracing::info!(
        config,
        "vkd3d-proton: keeps compiled pipelines in their cached blobs, not in a cache of its own"
    );
}

/// Host pipelines made, and created from their blobs, since the start.
pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static LOADED: AtomicU64 = AtomicU64::new(0);

/// The pipeline creations running now: thread, what (load, make), the
/// pipeline, and since when (`crate::host::now_us`).
type DriverCall = (u32, &'static str, String, u64);
static CALLS: Mutex<Vec<DriverCall>> = Mutex::new(Vec::new());

thread_local! {
    /// The pipeline this thread is making (its shaders), for [`CALLS`].
    static LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Names the pipeline this thread makes next: its shaders.
pub(crate) fn label(text: String) {
    LABEL.with(|l| *l.borrow_mut() = text);
}

/// The pipeline this thread is making ([`label`]).
pub(super) fn label_now() -> String {
    LABEL.with(|l| l.borrow().clone())
}

/// A creation of this thread, listed in [`CALLS`] until dropped.
struct Call(u32, u64, #[allow(dead_code)] larp_tracy::Zone);

fn call(what: &'static str, name: &str) -> Call {
    let (thread, since) = (crate::host::thread_id(), crate::host::now_us());
    let label = LABEL.with(|l| l.borrow().clone());
    let zone = larp_tracy::Zone::at(match what {
        "load" => larp_tracy::location!("pipeline: load"),
        _ => larp_tracy::location!("pipeline: create"),
    });
    zone.text(format_args!("{label}"));
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread, what, format!("{name} {label}"), since));
    Call(thread, since, zone)
}

impl Drop for Call {
    fn drop(&mut self) {
        CALLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| (c.0, c.3) != (self.0, self.1));
    }
}

/// For the report when the host device is removed: the pipeline creations
/// running at that moment.
pub(crate) fn removal_note() -> String {
    let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    describe_calls(&calls, 0)
}

/// The progress thread must not wait on a worker or format under its lock.
pub(super) fn stall_note() -> String {
    stall_snapshot(&CALLS)
}

fn stall_snapshot(registry: &Mutex<Vec<DriverCall>>) -> String {
    let Ok(calls) = registry.try_lock() else {
        return "pipeline calls unavailable".into();
    };
    let visible = calls.len().min(4);
    let omitted = calls.len() - visible;
    let snapshot = calls[..visible].to_vec();
    drop(calls);
    describe_calls(&snapshot, omitted)
}

fn describe_calls(calls: &[DriverCall], omitted: usize) -> String {
    use std::fmt::Write;
    let now = crate::host::now_us();
    let mut text = String::from("pipelines: ");
    if calls.is_empty() {
        text.push_str("no creation running");
    }
    for (i, (thread, what, name, since)) in calls.iter().enumerate() {
        let _ = write!(
            text,
            "{}{what} of {name} running for {:.1} ms on thread {thread}",
            if i == 0 { "" } else { ", " },
            now.saturating_sub(*since) as f64 / 1000.0
        );
    }
    if omitted > 0 {
        let _ = write!(text, ", {omitted} more");
    }
    text
}

/// A pipeline's name on disk: the hash of what its host
/// description holds.
pub(crate) fn name(kind: &str, root: &[u8], code: &[&[u8]], state: &str) -> String {
    let mut h = blake3::Hasher::new();
    for part in [kind.as_bytes(), root].into_iter().chain(code.iter().copied()).chain([state.as_bytes()]) {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.finalize().to_hex()[..32].to_owned()
}

/// The entry's loose file for the pipeline named `name` ([`name`], 32 hex
/// digits), of the layout before the `.pak`.
fn path_of(dir: &Path, name: &str) -> PathBuf {
    let split = name.len().min(2);
    dir.join(&name[..split]).join(&name[split..])
}

/// The VODKAPAK file of the entries folder: new blobs are written here,
/// beside the loose files of the earlier layout.
const PAK: &str = "cache.pak";

/// A blob name's identity in the `.pak`: its 16 bytes, 32 hex digits.
///
/// [`VfsStore`] keys entries by a `u64`, so the first half is the key and
/// both halves are kept as the entry's two metadata words. A read compares
/// them with the name it asked for: two names sharing a key (their first
/// eight bytes) are a miss for each other, never a wrong hit. The later
/// record then wins the table of contents and the earlier one is dead space
/// until a vacuum.
fn key_meta(name: &str) -> Option<(u64, [u64; 2])> {
    parse_hex::<16>(name).map(|bytes| key_meta_bytes(&bytes))
}

fn key_meta_bytes(bytes: &[u8; 16]) -> (u64, [u64; 2]) {
    let head = u64::from_be_bytes(bytes[..8].try_into().expect("eight bytes"));
    let tail = u64::from_be_bytes(bytes[8..].try_into().expect("eight bytes"));
    (head, [head, tail])
}

/// The metadata words an entry was written with ([`key_meta`]).
fn entry_meta(entry: &PakEntry) -> [u64; 2] {
    [entry.feature_mask, entry.compiler_stamp]
}

/// An entry's header: [`TAG`], the blob's length (u64, little-endian) and
/// the first 16 bytes of its blake3 hash; the blob follows.
const TAG: &[u8; 8] = b"VICBLOB1";
const HEADER: usize = 8 + 8 + 16;

fn header(blob: &[u8]) -> [u8; HEADER] {
    let mut header = [0u8; HEADER];
    header[..8].copy_from_slice(TAG);
    header[8..16].copy_from_slice(&(blob.len() as u64).to_le_bytes());
    header[16..].copy_from_slice(&blake3::hash(blob).as_bytes()[..16]);
    header
}

/// The bytes stored for `blob`: the same header a loose file holds, so one
/// validator ([`validated_payload`]) serves both.
fn record(blob: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + blob.len());
    bytes.extend_from_slice(&header(blob));
    bytes.extend_from_slice(blob);
    bytes
}

fn validated_payload(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() <= HEADER || &bytes[..8] != TAG {
        return None;
    }
    let payload = &bytes[HEADER..];
    let expected = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    (expected == payload.len() as u64
        && bytes[16..HEADER] == blake3::hash(payload).as_bytes()[..16])
        .then_some(payload)
}

fn hex_pair(pair: &[u8; 2]) -> Option<u8> {
    let digit = |b: u8| char::from(b).to_digit(16).map(|n| n as u8);
    Some((digit(pair[0])? << 4) | digit(pair[1])?)
}

fn parse_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    if pairs.len() != N || !remainder.is_empty() {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(pairs) {
        *byte = hex_pair(pair)?;
    }
    Some(bytes)
}

/// The 256 pipeline key prefixes. The scan records candidate files from
/// directory metadata; a normal load verifies the header and payload hash.
struct DiskIndex([RwLock<HashSet<[u8; 16]>>; 256]);

impl DiskIndex {
    fn scan(dir: &Path) -> Self {
        let index = Self(std::array::from_fn(|_| RwLock::new(HashSet::new())));
        let Ok(entries) = std::fs::read_dir(dir) else {
            return index;
        };
        let buckets: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                if !entry.file_type().ok()?.is_dir() {
                    return None;
                }
                let [prefix] = parse_hex(entry.file_name().to_str()?)?;
                Some((prefix, entry.path()))
            })
            .collect();

        let next = AtomicUsize::new(0);
        let scan_buckets = || {
            while let Some((prefix, path)) = buckets.get(next.fetch_add(1, Relaxed)) {
                let Ok(entries) = std::fs::read_dir(path) else {
                    continue;
                };
                let keys: Vec<_> = entries
                    .flatten()
                    .filter_map(|entry| {
                        let name = entry.file_name();
                        let suffix: [u8; 15] = parse_hex(name.to_str()?)?;
                        if !entry
                            .metadata()
                            .is_ok_and(|m| m.is_file() && m.len() > HEADER as u64)
                        {
                            return None;
                        }
                        let mut key = [0; 16];
                        key[0] = *prefix;
                        key[1..].copy_from_slice(&suffix);
                        Some(key)
                    })
                    .collect();
                index.0[usize::from(*prefix)]
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend(keys);
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..buckets.len().min(8) {
                let _ = std::thread::Builder::new().spawn_scoped(scope, &scan_buckets);
            }
            scan_buckets();
        });
        index
    }

    fn contains(&self, key: &[u8; 16]) -> bool {
        self.0[usize::from(key[0])]
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    fn insert(&self, key: [u8; 16]) {
        self.0[usize::from(key[0])]
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key);
    }

    fn remove(&self, key: &[u8; 16]) {
        self.0[usize::from(key[0])]
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }
}

static DISK_INDEX: OnceLock<DiskIndex> = OnceLock::new();

fn disk_index(dir: &Path) -> &'static DiskIndex {
    DISK_INDEX.get_or_init(|| DiskIndex::scan(dir))
}

fn invalidate_indexed(name: &str) {
    if let (Some(dir), Some(key)) = (entries(), parse_hex(name)) {
        disk_index(dir).remove(&key);
    }
    if let Some(store) = vfs() {
        forget_entry(store, name);
    }
}

/// How this process keeps the pipeline blobs.
enum Layout {
    /// This process owns the `.pak`'s writer.
    Pak(Box<VfsStore>),
    /// Another process owns it (or it could not be opened): the loose files
    /// of the earlier layout are kept instead.
    Loose,
}

/// Opens `dir`'s `.pak`, or says the loose files are to be used.
///
/// Another instance holding the writer lock is not an error: this process
/// keeps working on the loose files as before the `.pak`. It never opens the
/// `.pak` for writing, never polls for the lock, and imports nothing. The
/// `.pak` is not read in this mode either: the VFS has no reader that opens
/// it without the writer lock.
fn open_layout(dir: &Path) -> Layout {
    let path = dir.join(PAK);
    match VfsStore::open(&path) {
        Ok(store) => Layout::Pak(Box::new(store)),
        Err(e) => {
            if matches!(e, VfsError::Busy { .. }) {
                tracing::info!(
                    path = %path.display(),
                    "pipeline blobs: another instance owns the .pak, keeping the loose files"
                );
            } else {
                tracing::warn!(
                    error = %e,
                    path = %path.display(),
                    "pipeline blobs: the .pak is not opened, keeping the loose files"
                );
            }
            Layout::Loose
        }
    }
}

fn layout() -> Option<&'static Layout> {
    static LAYOUT: OnceLock<Option<Layout>> = OnceLock::new();
    LAYOUT.get_or_init(|| entries().map(open_layout)).as_ref()
}

/// The `.pak` this process owns, if it owns one. The first success starts the
/// one import of the loose files ([`import_once`]).
fn vfs() -> Option<&'static VfsStore> {
    match layout()? {
        Layout::Pak(store) => {
            import_once(store);
            Some(store)
        }
        Layout::Loose => None,
    }
}

/// Starts the one import of the loose files into the `.pak`.
fn import_once(store: &'static VfsStore) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let Some(dir) = entries() else { return };
    let spawned = std::thread::Builder::new()
        .name("pipeline-blobs-import".to_owned())
        .spawn(move || {
            let found = import_legacy(store, dir);
            if found.imported > 0 || found.corrupt > 0 || found.failed > 0 {
                tracing::info!(
                    imported = found.imported,
                    already = found.present,
                    corrupt = found.corrupt,
                    failed = found.failed,
                    "pipeline blobs: the loose entries are imported into the .pak (the loose files stay)"
                );
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "pipeline blobs: the import thread did not start");
    }
}

/// What an import of the loose files found.
#[derive(Default)]
struct Imported {
    /// Put in the `.pak` now.
    imported: u64,
    /// Already in the `.pak` (an earlier import or a write since).
    present: u64,
    /// Damaged: the header's length or digest does not match the payload.
    corrupt: u64,
    /// Not read, or the writer would not take them.
    failed: u64,
}

/// Imports the loose fanout files into `store`, one at a time.
///
/// Each `VICBLOB1` file is validated (the header's length and the digest over
/// the payload) before it is handed to the writer: a damaged file is counted
/// and left alone. A key the `.pak` already holds - imported by an earlier
/// run or written since - is not written again. The writes go through
/// [`VfsStore::insert`], so the writer's byte budget bounds what is queued
/// and this waits for room instead of reading the whole fanout into memory.
/// Loose files are only read: never rewritten, renamed or removed.
fn import_legacy(store: &VfsStore, dir: &Path) -> Imported {
    let mut found = Imported::default();
    let Ok(entries) = std::fs::read_dir(dir) else { return found };
    'buckets: for bucket in entries.flatten() {
        if !bucket.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some([prefix]) = bucket.file_name().to_str().and_then(parse_hex::<1>) else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(bucket.path()) else { continue };
        for file in files.flatten() {
            if !file.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let Some(suffix) = file.file_name().to_str().and_then(parse_hex::<15>) else {
                continue;
            };
            let mut name = [0u8; 16];
            name[0] = prefix;
            name[1..].copy_from_slice(&suffix);
            let (key, meta) = key_meta_bytes(&name);
            if occupied(store, key) {
                found.present += 1;
                continue;
            }
            let bytes = match std::fs::read(file.path()) {
                Ok(bytes) => bytes,
                Err(_) => {
                    found.failed += 1;
                    continue;
                }
            };
            if validated_payload(&bytes).is_none() {
                found.corrupt += 1;
                continue;
            }
            match store.insert(key, KIND_PIPELINE, meta, bytes) {
                Ok(()) => found.imported += 1,
                Err(_) => {
                    // The writer is gone or refusing: nothing more will import.
                    found.failed += 1;
                    break 'buckets;
                }
            }
        }
    }
    found
}

/// Whether the `.pak` holds anything under `key`, queued or mapped.
fn occupied(store: &VfsStore, key: u64) -> bool {
    store.pending(key).is_some() || store.entry(key).is_some()
}

/// Whether the `.pak` holds this exact name (not merely its key).
fn pak_has(store: &VfsStore, name: &str) -> bool {
    let Some((key, meta)) = key_meta(name) else { return false };
    store.pending(key).is_some_and(|(stored, _)| stored == meta)
        || store.entry(key).is_some_and(|entry| entry_meta(&entry) == meta)
}

/// Forgets the `.pak`'s entry for `name` in memory, if it is this name's: a
/// key collision must not evict the other blob. The record stays in the file
/// until a later write replaces it and a vacuum drops it.
fn forget_entry(store: &VfsStore, name: &str) {
    let Some((key, meta)) = key_meta(name) else { return };
    let ours = store.pending(key).is_some_and(|(stored, _)| stored == meta)
        || store.entry(key).is_some_and(|entry| entry_meta(&entry) == meta);
    if ours {
        store.forget(key);
    }
}

thread_local! {
    /// This thread makes a pipeline only for its blob ([`unless_on_disk`]),
    /// and whether [`pipeline`] passed one over because it had one.
    static WARMING: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    /// The last graphics or mesh pipeline name for the warm manifest
    /// on this thread ([`take_last_name`]).
    static LAST_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Takes the graphics or mesh pipeline name recorded for the warm manifest
/// on this thread, whether made, loaded or passed over.
pub(crate) fn take_last_name() -> Option<String> {
    LAST_NAME.with(|name| name.borrow_mut().take())
}

/// The folder this run's blobs are kept in, if a cache folder is configured.
pub(crate) fn entries_dir() -> Option<&'static Path> {
    entries()
}

/// `make`'s result and whether it was passed over: with `warming`, a
/// graphics or mesh pipeline [`pipeline`] is asked for on this thread
/// meanwhile is not created if its entry is on disk or queued for the
/// writer ([`on_disk`]); `make` then sees the creation fail, and says
/// nothing of it ([`passed_over`]). For a pipeline made at the menu for
/// its blob alone (`super::make`): at a start after the first, every one.
pub(crate) fn unless_on_disk<T>(warming: bool, make: impl FnOnce() -> T) -> (T, bool) {
    WARMING.set((warming, false));
    let made = make();
    let (_, passed) = WARMING.replace((false, false));
    (made, passed)
}

/// Whether [`pipeline`] passed over the creation it was last asked for on
/// this thread ([`unless_on_disk`]): not a failure, and not to be tried
/// another way.
pub(crate) fn passed_over() -> bool {
    WARMING.get().1
}

/// Record the name once for the manifest and check the cache when warming.
/// A compute pipeline always needs its host object and never uses the manifest.
fn pass_over_if_on_disk(kind: &str, name: &str) -> bool {
    if kind == "compute" {
        return false;
    }
    LAST_NAME.with(|last| *last.borrow_mut() = Some(name.to_owned()));
    if WARMING.get().0 && on_disk(name) {
        WARMING.set((true, true));
        return true;
    }
    false
}

/// Whether the entry named `name` is queued for the writer or on disk at
/// its full header's length (a damaged one is found when it is read).
pub(crate) fn on_disk(name: &str) -> bool {
    if COUNTS.queue.load(Acquire) != 0
        && QUEUED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|q| q.contains_key(name))
    {
        return true;
    }
    if parse_hex::<16>(name).is_some() && vfs().is_some_and(|store| pak_has(store, name)) {
        return true;
    }
    let Some(dir) = entries() else { return false };
    if let Some(key) = parse_hex(name) {
        return disk_index(dir).contains(&key);
    }
    std::fs::metadata(path_of(dir, name)).is_ok_and(|m| m.is_file() && m.len() > HEADER as u64)
}

/// What [`read`] found for a pipeline.
enum Found {
    /// The host's blob.
    Blob(Arc<[u8]>),
    /// No entry.
    Absent,
    /// An entry that is short, of another tag or whose hash does not match.
    Damaged,
}

/// The entry named `name`: still in the writer's queue, or on disk in the
/// `.pak` or a loose file.
fn read(name: &str) -> Found {
    if COUNTS.queue.load(Acquire) != 0
        && let Some(blob) = QUEUED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|q| q.get(name))
    {
        return Found::Blob(blob.clone());
    }
    let _zone = larp_tracy::zone!("pipeline blob: read");
    let began = Instant::now();
    let found = read_sources(name);
    COUNTS.read.add(began.elapsed());
    found
}

fn read_sources(name: &str) -> Found {
    read_from(vfs(), entries(), name)
}

fn read_from(store: Option<&VfsStore>, dir: Option<&Path>, name: &str) -> Found {
    let from_pak = store.map_or(Found::Absent, |store| read_pak(store, name));
    if matches!(from_pak, Found::Blob(_)) {
        return from_pak;
    }
    // A loose file of the earlier layout still serves a name the `.pak` lacks
    // (or holds damaged): the transition never loses a readable entry.
    let from_file = dir.map_or(Found::Absent, |dir| read_file(dir, name));
    match from_file {
        Found::Blob(_) => from_file,
        file => match from_pak {
            Found::Damaged => Found::Damaged,
            _ => file,
        },
    }
}

/// The `.pak`'s entry for `name`, validated against the name and its header.
fn read_pak(store: &VfsStore, name: &str) -> Found {
    // A vacuum renames a fresh file over the mapped one: remap first.
    if store.prepare().is_err() {
        return Found::Absent;
    }
    let Some((key, meta)) = key_meta(name) else { return Found::Absent };
    if let Some((stored, bytes)) = store.pending(key)
        && stored == meta
    {
        return match validated_payload(&bytes) {
            Some(blob) => Found::Blob(Arc::from(blob)),
            None => {
                store.forget(key);
                Found::Damaged
            }
        };
    }
    let Some(entry) = store.entry(key) else { return Found::Absent };
    if entry_meta(&entry) != meta {
        // A key collision: this is another blob's record. Never a hit.
        return Found::Absent;
    }
    match store.read(key, &entry) {
        Ok(Some(bytes)) => match validated_payload(&bytes) {
            Some(blob) => Found::Blob(Arc::from(blob)),
            None => {
                store.forget(key);
                Found::Damaged
            }
        },
        Ok(None) => {
            // The mapping moved under the read, or the store forgot a corrupt
            // entry: a miss either way.
            if store.entry(key).is_some_and(|entry| entry_meta(&entry) == meta) {
                Found::Absent
            } else {
                Found::Damaged
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "pipeline blobs: an entry of the .pak is not read");
            Found::Damaged
        }
    }
}

/// A loose file of the earlier layout, validated as it always was.
fn read_file(dir: &Path, name: &str) -> Found {
    match std::fs::read(path_of(dir, name)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Found::Absent,
        Err(_) => Found::Damaged,
        Ok(bytes) => validated_payload(&bytes)
            .map_or(Found::Damaged, |payload| Found::Blob(Arc::from(payload))),
    }
}

/// The offline preparation hint needs a valid payload, not just a filename.
/// Never use this as a substitute for driver validation when loading a PSO.
pub(super) fn valid_payload(name: &str) -> bool {
    if let Some(store) = vfs() {
        let _ = store.prepare();
        let Some((key, meta)) = key_meta(name) else { return false };
        if let Some((stored, bytes)) = store.pending(key)
            && stored == meta
            && validated_payload(&bytes).is_some()
        {
            return true;
        }
        if let Some(entry) = store.entry(key)
            && entry_meta(&entry) == meta
            && matches!(store.read(key, &entry), Ok(Some(bytes)) if validated_payload(&bytes).is_some())
        {
            return true;
        }
    }
    valid_file_payload(name)
}

/// The loose file checked in place, without building a second, resident PSO.
fn valid_file_payload(name: &str) -> bool {
    use std::io::Read;
    let Some(dir) = entries() else { return false };
    let Ok(mut file) = std::fs::File::open(path_of(dir, name)) else { return false };
    let mut header = [0u8; HEADER];
    if file.read_exact(&mut header).is_err() || &header[..8] != TAG {
        return false;
    }
    let len = u64::from_le_bytes(header[8..16].try_into().unwrap());
    if len == 0 || file.metadata().ok().and_then(|m| m.len().checked_sub(HEADER as u64)) != Some(len) {
        return false;
    }
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file).is_ok() && hash.count() == len && header[16..] == hash.finalize().as_bytes()[..16]
}

/// A time measured many times: how many, the total and the longest, in
/// microseconds.
struct Timed([AtomicU64; 3]);

impl Timed {
    const fn new() -> Timed {
        Timed([const { AtomicU64::new(0) }; 3])
    }

    fn add(&self, took: Duration) {
        let us = took.as_micros() as u64;
        self.0[0].fetch_add(1, Relaxed);
        self.0[1].fetch_add(us, Relaxed);
        self.0[2].fetch_max(us, Relaxed);
    }

    fn n(&self) -> u64 {
        self.0[0].load(Relaxed)
    }

    /// "<n> in <total> ms, longest <longest> ms".
    fn text(&self) -> String {
        let ms = |i: usize| self.0[i].load(Relaxed) as f64 / 1e3;
        format!("{} in {:.1} ms, longest {:.1} ms", self.n(), ms(1), ms(2))
    }
}

/// The kinds of pipeline [`pipeline`] is given.
const KINDS: [&str; 3] = ["compute", "graphics", "mesh"];

struct Counts {
    /// Pipelines whose entry was not on disk, was damaged, or was refused
    /// by the host (and created without it).
    absent: AtomicU64,
    damaged: AtomicU64,
    /// Entries written, and their bytes (header included); writes that
    /// failed; `GetCachedBlob` calls that failed.
    written: AtomicU64,
    written_bytes: AtomicU64,
    write_failed: AtomicU64,
    blob_failed: AtomicU64,
    /// Entries in the writer's queue now, and the most at once.
    queue: AtomicU64,
    queue_peak: AtomicU64,
    /// The most bytes queued at once ([`QUEUED_BYTES`]); blobs not kept
    /// for want of room; the workers' waits for room (of a millisecond or
    /// more).
    queue_bytes_peak: AtomicU64,
    no_room: AtomicU64,
    room_wait: Timed,
    write: Timed,
    get_blob: Timed,
    read: Timed,
    /// Creation by kind ([`KINDS`]): with a blob (accepted), and without.
    with_blob: [Timed; 3],
    without: [Timed; 3],
    /// The bytes of the blobs pipelines were created with, by kind: what a
    /// pipeline kept alive holds on the host's side is about its blob.
    blob_bytes: [AtomicU64; 3],
}

impl Counts {
    const fn new() -> Self {
        Self {
            absent: AtomicU64::new(0),
            damaged: AtomicU64::new(0),
            written: AtomicU64::new(0),
            written_bytes: AtomicU64::new(0),
            write_failed: AtomicU64::new(0),
            blob_failed: AtomicU64::new(0),
            queue: AtomicU64::new(0),
            queue_peak: AtomicU64::new(0),
            queue_bytes_peak: AtomicU64::new(0),
            no_room: AtomicU64::new(0),
            room_wait: Timed::new(),
            write: Timed::new(),
            get_blob: Timed::new(),
            read: Timed::new(),
            with_blob: [const { Timed::new() }; 3],
            without: [const { Timed::new() }; 3],
            blob_bytes: [const { AtomicU64::new(0) }; 3],
        }
    }

    fn cache_summary(
        &self,
        shader: (u64, u64, u64),
        loaded_with_blob: u64,
        made_without: u64,
        refused: &Mutex<BTreeMap<i32, u64>>,
    ) -> CacheSummary {
        let refused: u64 = refused.lock().unwrap_or_else(|e| e.into_inner()).values().sum();
        CacheSummary {
            shader_hits: shader.0,
            shader_misses: shader.1,
            shader_store_failures: shader.2,
            loaded_with_blob,
            made_without,
            no_entry: self.absent.load(Relaxed),
            damaged: self.damaged.load(Relaxed),
            refused,
            written: self.written.load(Relaxed),
            pending_writes: self.queue.load(Relaxed),
            write_failed: self.write_failed.load(Relaxed),
            no_blob_from_host: self.blob_failed.load(Relaxed),
            not_kept_no_room: self.no_room.load(Relaxed),
        }
    }
}

static COUNTS: Counts = Counts::new();

/// Blobs the host refused at creation, by result code.
static REFUSED: Mutex<BTreeMap<i32, u64>> = Mutex::new(BTreeMap::new());

/// Pipelines not created because their entry was there ([`unless_on_disk`]).
pub(crate) static PASSED_OVER: AtomicU64 = AtomicU64::new(0);

/// Blobs handed to the writer and not on disk yet, by name: a second
/// pipeline of the same name meanwhile is given this one.
static QUEUED: Mutex<Option<HashMap<String, Arc<[u8]>>>> = Mutex::new(None);

/// Both a cached load and a fresh compilation can enter the driver compiler.
/// Keep the guard inside the attempt so a refused load still takes the usual
/// fresh path and only a successful creation can replace its blob.
pub(super) struct Attempt<'a> {
    name: &'a str,
    pub(super) cached: Option<&'a [u8]>,
}

impl Attempt<'_> {
    /// The descriptor and everything it references must outlive this call.
    pub(super) unsafe fn create(
        &self,
        desc: larp_shader::emit::host::PipelineDesc<'_>,
    ) -> windows::core::Result<ID3D12PipelineState> {
        let mode = if self.cached.is_some() { "load" } else { "make" };
        // SAFETY: the caller supplies a live descriptor for this attempt.
        unsafe { super::host::compiler_guard::create(desc, self.name, mode) }
    }
}

/// The pipeline named `name`, of `kind`: by `create` with its cached blob
/// if there is one, else (or if the host refuses it) by a fresh attempt,
/// its blob then queued for the writer. Returned once made; queuing waits
/// only on a pipeline worker while the writers' queue is full ([`queue`]),
/// at most [`ROOM_PATIENCE`], and never on a title thread.
pub(super) fn pipeline(
    name: &str,
    kind: &str,
    create: impl Fn(Attempt<'_>) -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    if pass_over_if_on_disk(kind, name) {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT));
    }
    let kind = KINDS.iter().position(|&k| k == kind).unwrap_or(KINDS.len() - 1);
    let began = Instant::now();
    let (found, replace) = match read(name) {
        Found::Blob(blob) => {
            let created = Instant::now();
            let made = {
                let _call = call("load", name);
                create(Attempt { name, cached: Some(&blob) })
            };
            match made {
                Ok(pso) => {
                    COUNTS.with_blob[kind].add(created.elapsed());
                    COUNTS.blob_bytes[kind].fetch_add(blob.len() as u64, Relaxed);
                    LOADED.fetch_add(1, Relaxed);
                    crate::host::trail(|| {
                        format!(
                            "pipeline blobs: created {} from its blob in {:.1} ms",
                            label_now(),
                            began.elapsed().as_secs_f64() * 1e3
                        )
                    });
                    return Ok(pso);
                }
                Err(e) => {
                    invalidate_indexed(name);
                    let first = {
                        let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
                        let first = refused.is_empty();
                        *refused.entry(e.code().0).or_default() += 1;
                        first
                    };
                    if first {
                        tracing::debug!(
                            error = %e,
                            "pipeline blobs: the host refused a cached blob (another driver, adapter or vkd3d-proton \
                             build, or a damaged blob), the pipeline is made without it and its entry replaced; the \
                             counts line has them by code"
                        );
                    }
                    (format!("its blob refused: {e}"), true)
                }
            }
        }
        Found::Absent => {
            if let (Some(index), Some(key)) = (DISK_INDEX.get(), parse_hex(name)) {
                index.remove(&key);
            }
            COUNTS.absent.fetch_add(1, Relaxed);
            ("no blob".to_owned(), false)
        }
        Found::Damaged => {
            invalidate_indexed(name);
            COUNTS.damaged.fetch_add(1, Relaxed);
            ("its blob damaged".to_owned(), true)
        }
    };
    let created = Instant::now();
    let pso = {
        let _call = call("make", name);
        create(Attempt { name, cached: None })?
    };
    COUNTS.without[kind].add(created.elapsed());
    MADE.fetch_add(1, Relaxed);
    crate::drivercache::uncached_pipeline_created();
    crate::host::trail(|| {
        format!(
            "pipeline blobs: made {} in {:.1} ms ({found})",
            label_now(),
            began.elapsed().as_secs_f64() * 1e3
        )
    });
    if DIR.get().is_none() {
        return Ok(pso);
    }
    let asked = Instant::now();
    let getting = larp_tracy::zone!("pipeline blob: get from the host");
    // SAFETY: a live pipeline; the blob is copied out before it is let go.
    let blob = unsafe { pso.GetCachedBlob() }.map(|blob| {
        // SAFETY: the blob's own bytes, alive until it is released; guard empty/null blobs.
        let ptr = unsafe { blob.GetBufferPointer() }.cast::<u8>();
        let len = unsafe { blob.GetBufferSize() };
        let bytes = if len == 0 || ptr.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(ptr, len) }
        };
        Arc::<[u8]>::from(bytes)
    });
    drop(getting);
    COUNTS.get_blob.add(asked.elapsed());
    match blob {
        Ok(blob) if !blob.is_empty() => queue(name, blob, replace),
        Ok(_) => {
            COUNTS.blob_failed.fetch_add(1, Relaxed);
        }
        Err(e) => {
            if COUNTS.blob_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, "pipeline blobs: the host gave none for a pipeline, it is compiled again by the next run");
            }
        }
    }
    Ok(pso)
}

/// What the writer is given.
enum Job {
    /// An entry: written unless one is there already, or over it
    /// (`replace`: the one there was refused or damaged).
    Entry { name: String, blob: Arc<[u8]>, replace: bool },
    /// Wakes a writer to save the list of the title's creations, and say
    /// the counts' line after it ([`CREATED_WANTED`], [`run_writer`]).
    Created,
}

/// The bytes of the blobs handed to the writers and not written yet, and
/// the creating threads waiting for room among them ([`queue`]).
///
/// Unbounded, the queue outgrew the writers: up to 24 compiling workers at
/// normal priority against 2 to 4 writers below it, each blob held in
/// memory until written, and the commit charge rose with them (issue #129).
struct ByteGate {
    bytes: Mutex<u64>,
    room: Condvar,
}

impl ByteGate {
    const fn new() -> ByteGate {
        ByteGate { bytes: Mutex::new(0), room: Condvar::new() }
    }

    /// Counts `len` bytes in once they fit under `cap`, waiting up to
    /// `patience` for the writers to make room: whether they were. A blob
    /// larger than `cap` goes when nothing else is queued, so no blob waits
    /// for room that can never be.
    fn acquire(&self, len: u64, cap: u64, patience: Duration) -> bool {
        let deadline = Instant::now() + patience;
        let mut bytes = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if *bytes == 0 || bytes.saturating_add(len) <= cap {
                *bytes += len;
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            bytes = self.room.wait_timeout(bytes, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// `len` bytes were written (or will never be): room for those waiting.
    fn release(&self, len: u64) {
        let mut bytes = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        *bytes = bytes.saturating_sub(len);
        self.room.notify_all();
    }

    fn queued(&self) -> u64 {
        *self.bytes.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The blobs' bytes queued for the writers ([`ByteGate`]).
static QUEUED_BYTES: ByteGate = ByteGate::new();

/// The most bytes queued for the writers at once, and at least what an
/// eighth of the commit headroom allows ([`queue_cap`]).
const QUEUE_CAP: u64 = 256 << 20;
const QUEUE_FLOOR: u64 = 16 << 20;

/// How long a pipeline worker (`super::make`) waits for room before its
/// blob is not kept. Bounds the wait where a writer has stopped or the
/// disk does not answer. A blob not kept is compiled again: by the next
/// run, and in this one too for a graphics pipeline made only for its
/// blob and released (`super::make`), at its first draw.
const ROOM_PATIENCE: Duration = Duration::from_secs(5);

thread_local! {
    /// This thread is a pipeline worker, which waits for room ([`waits_for_room`]).
    static WAITS_FOR_ROOM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Called by each pipeline worker as it starts: its blobs wait up to
/// [`ROOM_PATIENCE`] for room in the writers' queue. Every other thread
/// (the title's, making a pipeline a draw waits for) waits for none: with
/// the queue full, its blob is not kept.
pub(crate) fn waits_for_room() {
    WAITS_FOR_ROOM.set(true);
}

/// How long this thread's blobs wait for room ([`waits_for_room`]).
fn room_patience() -> Duration {
    if WAITS_FOR_ROOM.get() { ROOM_PATIENCE } else { Duration::ZERO }
}

/// What the writers' queue may hold: an eighth of the effective host RAM and
/// commit headroom (`crate::ram_pressure::effective_headroom`), between
/// [`QUEUE_FLOOR`] and [`QUEUE_CAP`]; the cap if the headroom is not known.
fn queue_cap(headroom: Option<u64>) -> u64 {
    headroom.map_or(QUEUE_CAP, |h| (h / 8).clamp(QUEUE_FLOOR, QUEUE_CAP))
}

fn queue_cap_for_pressure(headroom: Option<u64>, critical: bool) -> u64 {
    if critical {
        QUEUE_FLOOR
    } else {
        queue_cap(headroom)
    }
}

/// Set by [`save_soon`]: the next writer to take a job appends the list of
/// the title's creations first, ahead of the entries queued before it.
static CREATED_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A writer's loop: each job, and before it the list's save if one is
/// wanted (`created`), once for all writers. On shard 0's channel the save
/// waited behind every entry queued there before it, and the title's
/// creations noted meanwhile stayed in memory (`super::created`); a
/// [`Job::Created`] now only wakes an idle writer. Ends when the channel's
/// senders are gone.
fn run_writer(
    jobs: std::sync::mpsc::Receiver<Job>,
    created: &std::sync::atomic::AtomicBool,
    mut entry: impl FnMut(String, Arc<[u8]>, bool),
    mut save: impl FnMut(),
) {
    for job in jobs {
        if created.swap(false, AcqRel) {
            save();
        }
        if let Job::Entry { name, blob, replace } = job {
            entry(name, blob, replace);
        }
    }
}

static FLUSH: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());
static CREATED_DIRS: OnceLock<RwLock<HashSet<PathBuf>>> = OnceLock::new();
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn writer_count(logical: usize) -> usize {
    (logical / 4).clamp(2, 4)
}

fn shard(name: &str, count: usize) -> usize {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    name.hash(&mut hash);
    hash.finish() as usize % count
}

fn created_dirs() -> &'static RwLock<HashSet<PathBuf>> {
    CREATED_DIRS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn ensure_parent_dir(parent: &Path) -> std::io::Result<()> {
    let cache = created_dirs();
    if !cache
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(parent)
    {
        std::fs::create_dir_all(parent)?;
        cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(parent.to_path_buf());
    }
    Ok(())
}

/// Hands `blob` to the writer, once the writers' queue has room for it
/// ([`QUEUED_BYTES`]): waited for here, before [`QUEUED`] is taken, so the
/// lookups of other creating threads go on meanwhile. A blob that finds no
/// room in this thread's patience ([`room_patience`]: a worker's
/// [`ROOM_PATIENCE`], none for a title thread) is not kept.
fn queue(name: &str, blob: Arc<[u8]>, replace: bool) {
    let len = blob.len() as u64;
    let critical = crate::ram_pressure::is_critical();
    let headroom = (!critical).then(crate::ram_pressure::effective_headroom).flatten();
    let cap = queue_cap_for_pressure(headroom, critical);
    let patience = room_patience();
    let began = Instant::now();
    let room = QUEUED_BYTES.acquire(len, cap, patience);
    let waited = began.elapsed();
    if waited >= Duration::from_millis(1) {
        COUNTS.room_wait.add(waited);
    }
    if !room {
        if COUNTS.no_room.fetch_add(1, Relaxed) == 0 {
            tracing::warn!(
                queued_mb = QUEUED_BYTES.queued() / 1_000_000,
                cap_mb = cap / 1_000_000,
                waited_ms = patience.as_millis() as u64,
                "pipeline blobs: the writers' queue had no room for a blob, it is not kept and is compiled again \
                 (the first; the counts line has them all)"
            );
        }
        return;
    }
    COUNTS.queue_bytes_peak.fetch_max(QUEUED_BYTES.queued(), Relaxed);
    let mut queued = QUEUED.lock().unwrap_or_else(|e| e.into_inner());
    COUNTS
        .queue_peak
        .fetch_max(COUNTS.queue.fetch_add(1, AcqRel) + 1, Relaxed);
    queued
        .get_or_insert_with(HashMap::new)
        .insert(name.to_owned(), Arc::clone(&blob));
    // Keep insertion and submission in the same order for jobs sharing a key.
    let sent = send(Job::Entry {
        name: name.to_owned(),
        blob: Arc::clone(&blob),
        replace,
    });
    drop(queued);
    if !sent {
        forget(name, &blob);
    }
}

/// Removes a finished job's entry if a later job has not replaced it, and
/// gives its bytes back to the queue ([`QUEUED_BYTES`]): by its own blob,
/// which a replacement under the same name does not change.
fn forget(name: &str, blob: &Arc<[u8]>) {
    QUEUED_BYTES.release(blob.len() as u64);
    {
        let mut guard = QUEUED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(queued) = guard.as_mut()
            && queued
                .get(name)
                .is_some_and(|entry| Arc::ptr_eq(entry, blob))
        {
            queued.remove(name);
        }
    }
    if COUNTS.queue.fetch_sub(1, AcqRel) == 1 {
        let (lock, done) = &FLUSH;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
}

/// Sends `job` to a writer shard, starting the pool on first use.
fn send(job: Job) -> bool {
    static WRITERS: OnceLock<Vec<Sender<Job>>> = OnceLock::new();
    let writers = WRITERS.get_or_init(|| {
        let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
        let count = writer_count(logical);
        let mut writers = Vec::with_capacity(count);
        for i in 0..count {
            let (sender, jobs) = channel();
            let worker = std::thread::Builder::new().name(format!("larp-pipeline-blobs-{i}")).spawn(move || {
                // At the compiling workers' priority while the title is held
                // for its pipelines, so the queue they fill is written as
                // fast; below the title's threads in play
                // (`super::make::sync_worker_priority`).
                let mut current_bulk = None;
                super::make::sync_worker_priority(super::make::bulk_building(), &mut current_bulk);
                run_writer(
                    jobs,
                    &CREATED_WANTED,
                    |name, blob, replace| {
                        super::make::sync_worker_priority(super::make::bulk_building(), &mut current_bulk);
                        if let Some(dir) = entries() {
                            match vfs() {
                                Some(store) => write(store, dir, disk_index(dir), &name, &blob, replace),
                                // Another instance owns the `.pak`: the loose
                                // fanout, exactly as before it.
                                None => write_loose(dir, disk_index(dir), &name, &blob, replace),
                            }
                        }
                        forget(&name, &blob);
                    },
                    || {
                        save_created();
                        say("a save of the list");
                    },
                );
            });
            match worker {
                Ok(_) => writers.push(sender),
                Err(error) => tracing::warn!(%error, worker = i, "pipeline blobs: writer thread did not start"),
            }
        }
        writers
    });
    if writers.is_empty() {
        return false;
    }
    let index = match &job {
        Job::Entry { name, .. } => shard(name, writers.len()),
        Job::Created => 0,
    };
    writers[index].send(job).is_ok()
}

/// Hands the blob to the `.pak` unless it is there already (or, with
/// `replace`, over the entry that was refused or damaged).
///
/// The record keeps the loose file's header, so the digest is still checked
/// on every read. The VFS writer compresses it (LZ4 when that shrinks it) and
/// atomically compacts the file when too much of it is dead.
fn write(store: &VfsStore, dir: &Path, index: &DiskIndex, name: &str, blob: &[u8], replace: bool) {
    let _zone = larp_tracy::zone!("pipeline blob: write");
    let Some((key, meta)) = key_meta(name) else { return };
    if !replace {
        let path = path_of(dir, name);
        if std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > HEADER as u64) {
            if let Some(bytes) = parse_hex(name) {
                index.insert(bytes);
            }
            return;
        }
        if pak_has(store, name) {
            return;
        }
    }
    let began = Instant::now();
    let bytes = record(blob);
    let stored = bytes.len() as u64;
    let result = store.insert(key, KIND_PIPELINE, meta, bytes);
    COUNTS.write.add(began.elapsed());
    match result {
        Ok(()) => {
            COUNTS.written.fetch_add(1, Relaxed);
            COUNTS.written_bytes.fetch_add(stored, Relaxed);
        }
        Err(e) => {
            if COUNTS.write_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, name, "pipeline blobs: an entry was not written");
            }
        }
    }
}

/// Writes a loose entry of the earlier layout, for the process that does not
/// own the `.pak` ([`Layout::Loose`]): a unique temporary file beside it,
/// renamed when whole, so a file under an entry's name is always whole. The
/// fanout is the only thing it writes; the `.pak` is never opened.
fn write_loose(dir: &Path, index: &DiskIndex, name: &str, blob: &[u8], replace: bool) {
    let _zone = larp_tracy::zone!("pipeline blob: write");
    let path = path_of(dir, name);
    let key = parse_hex(name);
    if !replace && std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > HEADER as u64) {
        if let Some(key) = key {
            index.insert(key);
        }
        return;
    }
    let began = Instant::now();
    let seq = TMP_SEQ.fetch_add(1, Relaxed);
    let tmp = path.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let parent = path.parent().expect("blob path has a parent");
        ensure_parent_dir(parent)?;
        let mut file = match std::fs::File::create(&tmp) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                created_dirs()
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(parent);
                ensure_parent_dir(parent)?;
                std::fs::File::create(&tmp)?
            }
            result => result?,
        };
        use std::io::Write;
        file.write_all(&record(blob))?;
        drop(file);
        std::fs::rename(&tmp, &path)
    })();
    COUNTS.write.add(began.elapsed());
    match written {
        Ok(()) => {
            if let Some(key) = key {
                index.insert(key);
            }
            COUNTS.written.fetch_add(1, Relaxed);
            COUNTS.written_bytes.fetch_add((HEADER + blob.len()) as u64, Relaxed);
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if COUNTS.write_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, path = %path.display(), "pipeline blobs: an entry was not written");
            }
        }
    }
}

/// The host's sweep checks once per second. Start a save at most every
/// 20 s here, including a rebuilt manifest that only reused existing blobs.
pub(crate) fn save_soon() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    if now < LAST.load(Relaxed) + 20_000 {
        return;
    }
    let written = COUNTS.written.load(Relaxed);
    if WRITTEN.load(Relaxed) == written && !metadata_pending() {
        return;
    }
    LAST.store(now, Relaxed);
    WRITTEN.store(written, Relaxed);
    request_save();
}

fn metadata_pending() -> bool {
    super::created::waiting() || super::manifest::waiting()
}

/// Cumulative shader-translation and pipeline-blob cache counts since start
/// (`pending_writes` is the live writer queue depth). Non-destructive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheSummary {
    shader_hits: u64,
    shader_misses: u64,
    shader_store_failures: u64,
    loaded_with_blob: u64,
    made_without: u64,
    no_entry: u64,
    damaged: u64,
    refused: u64,
    written: u64,
    pending_writes: u64,
    write_failed: u64,
    no_blob_from_host: u64,
    not_kept_no_room: u64,
}

/// The first drain may occur either before or after the render-phase fence.
/// Report cumulative totals at both, without draining counters or flushing the writer.
pub(super) fn report_cache_reuse(checkpoint: &'static str) {
    let (shader_hits, shader_misses) = crate::shader_cache::counts();
    let summary = COUNTS.cache_summary(
        (shader_hits, shader_misses, crate::shader_cache::store_failures()),
        LOADED.load(Relaxed),
        MADE.load(Relaxed),
        &REFUSED,
    );
    // Normal launcher logs use info. Distinguish a manifest refresh
    // from driver refusals or a cache that cannot be persisted.
    tracing::info!(
        checkpoint,
        shader_hits = summary.shader_hits,
        shader_misses = summary.shader_misses,
        shader_store_failures = summary.shader_store_failures,
        loaded_with_blob = summary.loaded_with_blob,
        made_without = summary.made_without,
        no_entry = summary.no_entry,
        damaged = summary.damaged,
        refused = summary.refused,
        written = summary.written,
        pending_writes = summary.pending_writes,
        write_failed = summary.write_failed,
        no_blob_from_host = summary.no_blob_from_host,
        not_kept_no_room = summary.not_kept_no_room,
        "pipelines: {checkpoint} cache reuse"
    );
}

/// Checkpoint a short startup even if the next sweep or normal exit
/// never happens. The progress thread never waits for disk I/O.
pub(super) fn startup_drained() {
    if metadata_pending() {
        request_save();
    }
    report_cache_reuse("startup");
}

fn request_save() {
    // The flag has the next writer to take a job save first
    // ([`run_writer`]); the job wakes one if all are idle.
    CREATED_WANTED.store(true, Release);
    send(Job::Created);
}

/// At the end (`end_title`): waits up to 2 s for the
/// writer's queue to be written, flushes the `.pak` (which compacts it when
/// too much of it is dead), then says the counts.
pub(crate) fn end() {
    let (lock, done) = &FLUSH;
    let held = lock.lock().unwrap_or_else(|e| e.into_inner());
    drop(
        done.wait_timeout_while(held, Duration::from_secs(2), |_| {
            COUNTS.queue.load(Acquire) > 0
        })
        .unwrap_or_else(|e| e.into_inner()),
    );
    if let Some(store) = vfs() {
        match store.flush() {
            Ok(()) => {
                let stats = store.stats();
                tracing::debug!(
                    entries = stats.entries,
                    pending = stats.pending,
                    writes = stats.writer.entries,
                    flushes = stats.writer.flushes,
                    vacuums = stats.writer.vacuums,
                    written_bytes = stats.writer.bytes_written,
                    dead_bytes = stats.writer.dead_bytes,
                    "pipeline blobs: the .pak is written"
                );
            }
            Err(e) => tracing::warn!(error = %e, "pipeline blobs: the .pak is not flushed"),
        }
    }
    say("the end");
}

/// The counts' line, said `at` a save of the list, the end, or the
/// diagnostics report.
fn say(at: &str) {
    let refused = {
        let refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
        let n: u64 = refused.values().sum();
        let codes: Vec<String> = refused.iter().map(|(code, n)| format!("{n} with {:#x}", *code as u32)).collect();
        if codes.is_empty() { "0".to_owned() } else { format!("{n} ({})", codes.join(", ")) }
    };
    let by_kind = |timed: &[Timed; 3]| {
        KINDS.iter().zip(timed).map(|(kind, t)| format!("{kind} {}", t.text())).collect::<Vec<_>>().join("; ")
    };
    let blob_mb = KINDS
        .iter()
        .zip(&COUNTS.blob_bytes)
        .map(|(kind, b)| format!("{kind} {:.0}", b.load(Relaxed) as f64 / 1e6))
        .collect::<Vec<_>>()
        .join("; ");
    let loaded: u64 = COUNTS.with_blob.iter().map(Timed::n).sum();
    let made: u64 = COUNTS.without.iter().map(Timed::n).sum();
    tracing::debug!(
        at,
        loaded_with_blob = loaded,
        made_without = made,
        no_entry = COUNTS.absent.load(Relaxed),
        damaged = COUNTS.damaged.load(Relaxed),
        refused = %refused,
        written = COUNTS.written.load(Relaxed),
        written_mb = format_args!("{:.1}", COUNTS.written_bytes.load(Relaxed) as f64 / 1e6),
        write_failed = COUNTS.write_failed.load(Relaxed),
        no_blob_from_host = COUNTS.blob_failed.load(Relaxed),
        queue_now = COUNTS.queue.load(Relaxed),
        queue_peak = COUNTS.queue_peak.load(Relaxed),
        queue_peak_mb = format_args!("{:.1}", COUNTS.queue_bytes_peak.load(Relaxed) as f64 / 1e6),
        not_kept_no_room = COUNTS.no_room.load(Relaxed),
        waits_for_room = %COUNTS.room_wait.text(),
        writes = %COUNTS.write.text(),
        get_cached_blob = %COUNTS.get_blob.text(),
        reads = %COUNTS.read.text(),
        create_with_blob = %by_kind(&COUNTS.with_blob),
        create_without = %by_kind(&COUNTS.without),
        blob_mb = %blob_mb,
        "pipeline blobs since the start: pipelines created with their blob and made without one (no entry \
         on disk, a damaged entry, or a blob the host refused, by result code), entries written by the writer \
         thread and their MB, its queue now and at most (entries and MB), blobs not kept for want of room in it, \
         and the times: waits for room, writes, GetCachedBlob, reads, creation with a blob and without by kind, \
         and the MB of the blobs created with by kind"
    );
}

/// The diagnostics report's line (`copystat`).
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    say("the diagnostics report");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_summary_reads_cumulative_counters_without_resetting() {
        let counts = Counts::new();
        counts.absent.store(2, Relaxed);
        counts.damaged.store(1, Relaxed);
        counts.written.store(3, Relaxed);
        counts.queue.store(1, Relaxed);
        counts.write_failed.store(1, Relaxed);
        counts.blob_failed.store(2, Relaxed);
        counts.no_room.store(1, Relaxed);
        let refused = Mutex::new(BTreeMap::from([(0x8007_0057_u32 as i32, 1), (0x887A_0021_u32 as i32, 2)]));

        let first = counts.cache_summary((1200, 3, 1), 3806, 4, &refused);
        let again = counts.cache_summary((1200, 3, 1), 3806, 4, &refused);
        assert_eq!(first, again);
        assert_eq!(
            first,
            CacheSummary {
                shader_hits: 1200,
                shader_misses: 3,
                shader_store_failures: 1,
                loaded_with_blob: 3806,
                made_without: 4,
                no_entry: 2,
                damaged: 1,
                refused: 3,
                written: 3,
                pending_writes: 1,
                write_failed: 1,
                no_blob_from_host: 2,
                not_kept_no_room: 1,
            }
        );
        assert_eq!(refused.lock().unwrap().len(), 2);

        counts.written.store(4, Relaxed);
        counts.queue.store(0, Relaxed);
        *refused.lock().unwrap().entry(0x887A_0020_u32 as i32).or_default() += 1;
        let after_second_batch = counts.cache_summary((1850, 5, 2), 6035, 6, &refused);
        assert_eq!(after_second_batch.loaded_with_blob, 6035);
        assert_eq!(after_second_batch.made_without, 6);
        assert_eq!(after_second_batch.shader_hits, 1850);
        assert_eq!(after_second_batch.shader_misses, 5);
        assert_eq!(after_second_batch.shader_store_failures, 2);
        assert_eq!(after_second_batch.refused, 4);
        assert_eq!(after_second_batch.written, 4);
        assert_eq!(after_second_batch.pending_writes, 0);
        assert_eq!(refused.lock().unwrap().len(), 3);
    }

    #[test]
    fn stalled_driver_snapshot_is_bounded_and_never_waits_for_the_registry() {
        let calls = Mutex::new((0..6).map(|i| (i, "make", format!("key-{i}"), 0)).collect());
        let held = calls.lock().unwrap();
        assert_eq!(stall_snapshot(&calls), "pipeline calls unavailable");
        drop(held);
        let note = stall_snapshot(&calls);
        assert!(note.contains("key-3") && !note.contains("key-4") && note.ends_with("2 more"));
    }

    #[test]
    fn only_graphics_and_mesh_record_warm_manifest_names() {
        let _ = take_last_name();
        for kind in ["graphics", "mesh", "compute"] {
            let (skipped, passed) = unless_on_disk(false, || pass_over_if_on_disk(kind, "name"));
            assert!(!skipped && !passed);
            assert_eq!(take_last_name().as_deref(), (kind != "compute").then_some("name"));
        }
    }

    /// A fresh folder outside the source tree, removed first if a run of the
    /// same process left it.
    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("larp-blob-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn open_store(root: &Path) -> VfsStore {
        VfsStore::open(root.join(PAK)).unwrap()
    }

    /// A loose file of the earlier layout, as the fanout held it.
    fn loose(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = path_of(root, name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Deterministic incompressible bytes (xorshift64).
    fn noise(seed: u64, len: usize) -> Vec<u8> {
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.extend_from_slice(&state.to_le_bytes());
        }
        out.truncate(len);
        out
    }

    fn read_blob(found: Found) -> Arc<[u8]> {
        match found {
            Found::Blob(bytes) => bytes,
            Found::Absent => panic!("no entry"),
            Found::Damaged => panic!("a damaged entry"),
        }
    }

    #[test]
    fn scan_uses_metadata_and_load_validates_payload() -> std::io::Result<()> {
        let root = scratch("scan");
        let name = "01000000000000000000000000000000";
        let key = parse_hex(name).unwrap();
        let path = path_of(&root, name);
        let other = "02000000000000000000000000000000";
        let other_key = parse_hex(other).unwrap();
        let other_path = path_of(&root, other);
        std::fs::create_dir(path.parent().unwrap())?;
        std::fs::create_dir(other_path.parent().unwrap())?;
        std::fs::write(&path, [0u8; HEADER + 1])?;
        std::fs::write(&other_path, [0u8; HEADER])?;
        let index = DiskIndex::scan(&root);
        assert!(index.contains(&key));
        assert!(!index.contains(&other_key));
        assert!(validated_payload(&std::fs::read(&path)?).is_none());

        index.remove(&key);
        assert!(!index.contains(&key));
        // A whole record is indexed and validated; a flipped payload byte is
        // caught by the digest, not by the scan.
        std::fs::write(&path, record(b"repaired"))?;
        let index = DiskIndex::scan(&root);
        assert!(index.contains(&key));
        let mut bytes = std::fs::read(&path)?;
        assert_eq!(validated_payload(&bytes), Some(b"repaired".as_slice()));
        bytes[HEADER] ^= 1;
        assert!(validated_payload(&bytes).is_none());
        Ok(())
    }

    #[test]
    fn a_blob_round_trips_through_the_pak() {
        let root = scratch("pak-round-trip");
        let store = open_store(&root);
        let index = DiskIndex::scan(&root);
        let name = "ab0102030405060708090a0b0c0d0e0f";
        let blob = vec![0x5A; 8192];
        write(&store, &root, &index, name, &blob, false);
        assert!(pak_has(&store, name));
        assert_eq!(&*read_blob(read_pak(&store, name)), blob.as_slice());

        // A second write of a name the `.pak` holds is skipped.
        let entries = store.stats().writer.entries;
        write(&store, &root, &index, name, &blob, false);
        assert_eq!(store.stats().writer.entries, entries, "an entry there is not written again");

        // A replacement is appended and the newest record wins.
        let newer = b"a newer blob".to_vec();
        write(&store, &root, &index, name, &newer, true);
        store.flush().unwrap();
        assert_eq!(&*read_blob(read_pak(&store, name)), newer.as_slice());
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_writer_compresses_what_it_can_and_stores_the_rest() {
        use larp_pipeline::pak_format::{
            COMPRESSION_LZ4, COMPRESSION_NONE, entry_map, open_toc,
        };
        let root = scratch("pak-compression");
        let store = open_store(&root);
        let index = DiskIndex::scan(&root);
        let compressible = "01010101010101010101010101010101";
        let incompressible = "02020202020202020202020202020202";
        write(&store, &root, &index, compressible, &[0x5A; 8192], false);
        write(&store, &root, &index, incompressible, &noise(7, 4096), false);
        store.flush().unwrap();

        let data = std::fs::read(root.join(PAK)).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        let map = entry_map(&entries);
        let lz4 = map[&key_meta(compressible).unwrap().0];
        assert_eq!(lz4.compression, COMPRESSION_LZ4);
        assert!(lz4.compressed_size < lz4.uncompressed_size);
        let stored = map[&key_meta(incompressible).unwrap().0];
        assert_eq!(stored.compression, COMPRESSION_NONE);
        assert_eq!(stored.compressed_size, stored.uncompressed_size);
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_key_collision_is_a_miss_not_another_blobs_hit() {
        let root = scratch("pak-collision");
        let store = open_store(&root);
        let index = DiskIndex::scan(&root);
        // The same first eight bytes (the `.pak` key), different rest.
        let first = "01020304050607080000000000000000";
        let second = "01020304050607081111111111111111";
        assert_eq!(key_meta(first).unwrap().0, key_meta(second).unwrap().0);
        assert_ne!(key_meta(first).unwrap().1, key_meta(second).unwrap().1);
        write(&store, &root, &index, first, b"first", false);
        write(&store, &root, &index, second, b"second", false);
        store.flush().unwrap();
        assert!(matches!(read_pak(&store, first), Found::Absent), "the evicted name is a miss");
        assert_eq!(&*read_blob(read_pak(&store, second)), b"second");
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pak_record_with_a_wrong_digest_is_a_miss() {
        let root = scratch("pak-damaged");
        let store = open_store(&root);
        let name = "aa0102030405060708090a0b0c0d0e0f";
        let (key, meta) = key_meta(name).unwrap();
        let mut damaged = record(b"payload");
        damaged[HEADER] ^= 1;
        store.insert(key, KIND_PIPELINE, meta, damaged).unwrap();
        store.flush().unwrap();
        assert!(matches!(read_pak(&store, name), Found::Damaged));
        assert!(store.entry(key).is_none(), "the damaged record is forgotten");
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn loose_files_are_imported_once_and_stay_readable() {
        let root = scratch("pak-import");
        let name = "ef0102030405060708090a0b0c0d0e0f";
        let payload = b"a loose blob";
        let loose_bytes = record(payload);
        let path = loose(&root, name, &loose_bytes);
        let bad_name = "ef111111111111111111111111111111";
        let mut bad = record(b"corrupt");
        bad[HEADER] ^= 1;
        let bad_path = loose(&root, bad_name, &bad);

        let store = open_store(&root);
        // The old layout serves reads as it always did.
        assert_eq!(&*read_blob(read_file(&root, name)), payload);

        let imported = import_legacy(&store, &root);
        assert_eq!((imported.imported, imported.corrupt), (1, 1));
        assert_eq!(std::fs::read(&path).unwrap(), loose_bytes, "the loose file is untouched");
        assert_eq!(std::fs::read(&bad_path).unwrap(), bad, "the damaged one is untouched too");
        store.flush().unwrap();
        assert_eq!(&*read_blob(read_pak(&store, name)), payload, "the pak serves it after the import");
        assert!(!pak_has(&store, bad_name), "a damaged loose file is never imported");

        // A second import finds it present and writes nothing.
        let entries = store.stats().writer.entries;
        let again = import_legacy(&store, &root);
        assert_eq!((again.imported, again.present, again.corrupt), (0, 1, 1));
        assert_eq!(store.stats().writer.entries, entries);
        store.shutdown().unwrap();

        // A new open of the same `.pak` does not import it again either.
        let store = open_store(&root);
        let third = import_legacy(&store, &root);
        assert_eq!((third.imported, third.present), (0, 1));
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_busy_pak_lock_falls_back_to_loose_files() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = scratch("pak-busy");
        // The first instance owns the `.pak` and has written one entry.
        let owner = open_store(&root);
        let index = DiskIndex::scan(&root);
        write(&owner, &root, &index, "a00102030405060708090a0b0c0d0e0f", b"the owner's blob", false);
        owner.flush().unwrap();
        owner.shutdown().unwrap();
        let pak = std::fs::read(root.join(PAK)).unwrap();

        // A loose entry the fallback still reads (and must not import).
        let legacy = "b00102030405060708090a0b0c0d0e0f";
        loose(&root, legacy, &record(b"a loose blob"));

        // The second instance cannot take the lock.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .share_mode(0)
            .open(root.join(format!("{PAK}.lock")))
            .unwrap();
        let layout = open_layout(&root);
        assert!(matches!(&layout, Layout::Loose), "a busy lock is the loose fallback, not an error");

        // The `.pak` is neither written nor imported into: not a byte changes.
        assert_eq!(std::fs::read(root.join(PAK)).unwrap(), pak, "the fallback leaves the .pak alone");

        // Reads keep finding the loose entries.
        assert_eq!(&*read_blob(read_from(None, Some(&root), legacy)), b"a loose blob");

        // And new blobs go to the fanout, as before the `.pak`.
        let fresh = "c00102030405060708090a0b0c0d0e0f";
        write_loose(&root, &index, fresh, b"a new loose blob", false);
        assert!(path_of(&root, fresh).is_file());
        assert_eq!(&*read_blob(read_file(&root, fresh)), b"a new loose blob");

        // The owner's pak still holds just its one entry.
        let data = std::fs::read(root.join(PAK)).unwrap();
        let (_, entries) = larp_pipeline::pak_format::open_toc(&data).unwrap();
        assert_eq!(entries.len(), 1);

        drop(layout);
        drop(lock);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pak_entry_is_preferred_and_a_loose_file_is_the_fallback() {
        let root = scratch("pak-precedence");
        let name = "770102030405060708090a0b0c0d0e0f";
        loose(&root, name, &record(b"loose"));
        let store = open_store(&root);
        assert_eq!(&*read_blob(read_from(Some(&store), Some(&root), name)), b"loose");

        let (key, meta) = key_meta(name).unwrap();
        store.insert(key, KIND_PIPELINE, meta, record(b"pak")).unwrap();
        store.flush().unwrap();
        assert_eq!(&*read_blob(read_from(Some(&store), Some(&root), name)), b"pak");

        // A damaged pak record falls back to the loose file, never to a wrong hit.
        let mut damaged = record(b"damaged");
        damaged[HEADER] ^= 1;
        store.insert(key, KIND_PIPELINE, meta, damaged).unwrap();
        store.flush().unwrap();
        assert_eq!(&*read_blob(read_from(Some(&store), Some(&root), name)), b"loose");
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn entries_are_written_to_the_pak_and_read_back() {
        let root = scratch("writers");
        use_pipeline_cache(root.clone());
        let dir = entries().expect("pipeline cache has an entries directory");
        assert!(dir.starts_with(&root));

        // Names as `name` makes them: the first 32 hex digits of a hash, so
        // their first eight bytes are spread over the key space.
        let keys: Vec<_> = (0..32)
            .map(|i: u32| blake3::hash(&i.to_le_bytes()).to_hex()[..32].to_owned())
            .collect();
        for name in &keys {
            queue(name, Arc::from(name.as_bytes()), false);
        }
        let last = &keys[0];
        queue(last, Arc::from(b"replacement".as_slice()), true);
        end();

        assert_eq!(COUNTS.queue.load(Acquire), 0);
        assert!(dir.join(PAK).is_file(), "new entries are in the .pak");
        {
            // With an empty writer queue (`COUNTS.queue == 0`), `on_disk` and
            // `read` must bypass `QUEUED` completely without locking it.
            let _held = QUEUED.lock().unwrap_or_else(|e| e.into_inner());
            let probe = keys[1].clone();
            let (rx, finished) = returns_within(
                move || (on_disk(&probe), read_blob(read(&probe))),
                Duration::from_secs(2),
            );
            assert!(finished, "on_disk and read must not lock QUEUED when empty");
            let (present, bytes) = rx.recv().unwrap();
            assert!(present);
            assert_eq!(&*bytes, keys[1].as_bytes());
        }
        for name in &keys {
            let expected: &[u8] = if name == last { b"replacement" } else { name.as_bytes() };
            assert!(on_disk(name));
            assert!(valid_payload(name));
            assert_eq!(&*read_blob(read(name)), expected);
            assert!(!path_of(dir, name).exists(), "nothing new is written as a loose file");
        }

        // A record whose digest does not match its payload is a miss, not a hit.
        let store = vfs().expect("the .pak is open");
        let (key, meta) = key_meta(last).unwrap();
        let mut damaged = record(b"damaged");
        damaged[HEADER] ^= 1;
        store.insert(key, KIND_PIPELINE, meta, damaged).unwrap();
        store.flush().unwrap();
        assert!(!valid_payload(last));
        assert!(matches!(read(last), Found::Damaged));
    }

    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    /// Whether `f`, run on a thread of its own, returns within `within`.
    fn returns_within<T: Send + 'static>(
        f: impl FnOnce() -> T + Send + 'static,
        within: Duration,
    ) -> (std::sync::mpsc::Receiver<T>, bool) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        match rx.recv_timeout(within) {
            Ok(v) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = tx.send(v);
                (rx, true)
            }
            Err(_) => (rx, false),
        }
    }

    #[test]
    fn producers_wait_for_room_and_go_on_when_writers_drain() {
        let gate = Arc::new(ByteGate::new());
        assert!(gate.acquire(60, 100, Duration::from_secs(5)));
        let waiting = Arc::clone(&gate);
        let (rx, returned) =
            returns_within(move || waiting.acquire(60, 100, Duration::from_secs(10)), Duration::from_millis(200));
        assert!(!returned, "a producer over the cap must wait for room");
        assert_eq!(gate.queued(), 60);
        gate.release(60);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true), "room made, the producer goes on");
        assert_eq!(gate.queued(), 60);
        gate.release(60);
        assert_eq!(gate.queued(), 0);
    }

    #[test]
    fn a_blob_over_the_cap_goes_alone_and_a_wait_is_bounded() {
        let gate = ByteGate::new();
        // Larger than the cap, into an empty queue: never a deadlock.
        assert!(gate.acquire(500, 100, Duration::from_millis(50)));
        // Nothing else fits beside it; the wait ends and the blob is not kept.
        let began = Instant::now();
        assert!(!gate.acquire(1, 100, Duration::from_millis(50)));
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(gate.queued(), 500, "a blob refused room is not counted");
        gate.release(500);
        assert!(gate.acquire(1, 100, Duration::from_millis(50)));
    }

    #[test]
    fn only_pipeline_workers_wait_for_room() {
        // A title thread (any thread not marked) never waits.
        assert_eq!(room_patience(), Duration::ZERO);
        let gate = ByteGate::new();
        assert!(gate.acquire(90, 100, room_patience()));
        let began = Instant::now();
        assert!(!gate.acquire(20, 100, room_patience()));
        assert!(began.elapsed() < Duration::from_secs(1));
        // A pipeline worker does, up to its patience.
        let worker = std::thread::spawn(|| {
            waits_for_room();
            room_patience()
        });
        assert_eq!(worker.join().unwrap(), ROOM_PATIENCE);
        assert_eq!(room_patience(), Duration::ZERO, "marked on the worker's thread only");
    }

    #[test]
    fn queue_cap_tightens_as_commit_headroom_drops() {
        assert_eq!(queue_cap(None), QUEUE_CAP);
        assert_eq!(queue_cap(Some(64 * GIB)), QUEUE_CAP);
        assert_eq!(queue_cap(Some(GIB)), GIB / 8);
        assert_eq!(queue_cap(Some(0)), QUEUE_FLOOR);
        let mut last = 0;
        for headroom in (0..=8 * GIB).step_by(64 * MIB as usize) {
            let cap = queue_cap(Some(headroom));
            assert!(cap >= last && (QUEUE_FLOOR..=QUEUE_CAP).contains(&cap));
            last = cap;
        }
        assert_eq!(queue_cap_for_pressure(None, true), QUEUE_FLOOR);
        assert_eq!(queue_cap_for_pressure(Some(64 * GIB), true), QUEUE_FLOOR);
        assert_eq!(queue_cap_for_pressure(Some(2 * GIB), false), 2 * GIB / 8);
    }

    #[test]
    fn the_list_is_saved_ahead_of_a_backlog_of_entries_and_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        for i in 0..1000 {
            tx.send(Job::Entry { name: format!("{i:032x}"), blob: Arc::from(b"x".as_slice()), replace: false })
                .unwrap();
        }
        let created = std::sync::atomic::AtomicBool::new(false);
        // `save_soon` after the backlog: the flag, and a token to wake an idle writer.
        created.store(true, Relaxed);
        tx.send(Job::Created).unwrap();
        drop(tx);
        let order = std::cell::RefCell::new(Vec::new());
        run_writer(rx, &created, |name, _, _| order.borrow_mut().push(name), || order.borrow_mut().push("save".into()));
        let order = order.into_inner();
        let saves: Vec<_> = order.iter().enumerate().filter(|(_, n)| *n == "save").map(|(i, _)| i).collect();
        assert_eq!(saves, [0], "saved once, before the entries queued ahead of it");
        assert_eq!(order.len(), 1001);
    }

    #[test]
    fn writers_drain_producers_under_the_cap_and_stop_at_shutdown() {
        let gate = Arc::new(ByteGate::new());
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let peak = Arc::new(AtomicU64::new(0));
        let writer = {
            let (gate, peak) = (Arc::clone(&gate), Arc::clone(&peak));
            std::thread::spawn(move || {
                let created = std::sync::atomic::AtomicBool::new(false);
                run_writer(
                    rx,
                    &created,
                    |_, blob, _| {
                        peak.fetch_max(gate.queued(), Relaxed);
                        std::thread::sleep(Duration::from_micros(200));
                        gate.release(blob.len() as u64);
                    },
                    || {},
                );
            })
        };
        let producers: Vec<_> = (0..8)
            .map(|p| {
                let (gate, tx) = (Arc::clone(&gate), tx.clone());
                std::thread::spawn(move || {
                    for i in 0..50 {
                        let blob: Arc<[u8]> = Arc::from(vec![0u8; 1024]);
                        assert!(gate.acquire(1024, 8 * 1024, Duration::from_secs(30)));
                        tx.send(Job::Entry { name: format!("{p}-{i}"), blob, replace: false }).unwrap();
                    }
                })
            })
            .collect();
        for p in producers {
            p.join().unwrap();
        }
        drop(tx);
        let (_, stopped) = returns_within(move || writer.join().is_ok(), Duration::from_secs(30));
        assert!(stopped, "the writer stops once its senders are gone");
        assert_eq!(gate.queued(), 0);
        assert!(peak.load(Relaxed) <= 8 * 1024, "never more queued than the cap");
    }
}
