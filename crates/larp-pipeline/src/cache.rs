use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use dashmap::DashMap;
use memmap2::Mmap;

use crate::Converter;
use crate::pak_format::{
    self, COMPRESSION_LZ4, COMPRESSION_NONE, FOOTER_SIZE, Integrity, KIND_SHADER, PAK_MAGIC,
    PakEntry, PakError, PakFooter,
};
use crate::shader_features::{
    ShaderFeatures, compute_compiler_stamp, compute_compiler_stamp_with_override,
};
use crate::vfs_writer::{PakWrite, VacuumOutcome, VfsError, VfsWriter, WriterStats};

/// Identifies one conversion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl CacheKey {
    pub fn new(converter: &dyn Converter, input: &[u8]) -> Self {
        Self::for_version(converter.id(), converter.version(), input)
    }

    /// The same key for callers that consume their conversion in memory.
    pub fn for_version(id: &str, version: u32, input: &[u8]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(id.as_bytes());
        h.update(&[0]);
        h.update(&version.to_le_bytes());
        h.update(input);
        CacheKey(h.finalize())
    }

    /// The raw digest identifying this conversion.
    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }

    pub fn to_hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}

/// Content-addressed store under the user's cache directory.
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// Opens (creating) a cache at `root`. Refuses locations inside the repo.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        larp_core::ensure_outside_repo(&root)?;
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Cache { root })
    }

    pub fn path_for(&self, key: &CacheKey) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// Returns the cached output for `input`, converting it first if needed.
    pub fn get_or_convert(&self, converter: &dyn Converter, input: &[u8]) -> Result<PathBuf> {
        let looking = larp_tracy::zone!("cache: look up");
        let key = CacheKey::new(converter, input);
        let path = self.path_for(&key);
        let found = path.is_file();
        drop(looking);
        if found {
            tracing::trace!(converter = converter.id(), key = %key.to_hex(), "cache: hit");
            return Ok(path);
        }
        let output = converter
            .convert(input)
            .with_context(|| format!("converter {} v{}", converter.id(), converter.version()))?;
        self.store(&key, &output)?;
        Ok(path)
    }

    /// Atomically publish a completed conversion. The caller retains its output
    /// even on failure. Adapted from Whiskey v0.1.1 by @frizzynero (nerofrizzy),
    /// GPL-3.0-or-later.
    pub fn store(&self, key: &CacheKey, output: &[u8]) -> Result<()> {
        let path = self.path_for(key);
        let _zone = larp_tracy::zone!("cache: write");
        let dir = path.parent().expect("hashed path has a parent");
        std::fs::create_dir_all(dir)?;
        // Write-then-rename so readers never see partial output.
        let tmp = tempfile_in(dir);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let written = file.write_all(output);
        drop(file);
        if let Err(error) = written.and_then(|()| std::fs::rename(&tmp, &path)) {
            let _ = std::fs::remove_file(&tmp);
            // Windows can refuse replacement while another writer's result
            // is open for reading. Only identical contents settle that race.
            if !std::fs::read(&path).is_ok_and(|bytes| bytes == output) {
                return Err(error.into());
            }
        }
        Ok(())
    }
}

fn tempfile_in(dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".tmp-{}-{n}", std::process::id()))
}
/// Counters of a [`VfsShaderCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VfsCacheStats {
    /// Lookups served from the pending map or the mapped `.pak`.
    pub hits: u64,
    /// Lookups that found nothing, or an entry made by another compiler.
    pub misses: u64,
    /// Entries handed to the background writer.
    pub inserts: u64,
    /// Entries in the mapped table of contents.
    pub entries: usize,
    /// Entries written but not yet flushed.
    pub pending: usize,
    /// Counters of the underlying writer.
    pub writer: WriterStats,
    /// Reads whose CRC32 was verified (only entries carrying one).
    pub crc32_checks: u64,
    /// Entries forgotten because their CRC32 did not match their payload.
    pub crc32_failures: u64,
}

/// Byte threshold on `VfsStore::pending` that triggers automatic settling once
/// the background writer has committed a new batch on disk (32 MiB bounds
/// large full-ISA driver PSO blobs such as Intel Arc `zebin` payloads).
const STORE_SETTLE_PENDING_BYTES: u64 = 32 * 1024 * 1024;

/// Entry-count threshold on `VfsStore::pending` that triggers automatic settling.
const SHADER_SETTLE_PENDING_THRESHOLD: usize = 512;

/// One payload queued for the writer, readable before it reaches the file.
#[derive(Clone, Debug)]
struct PendingEntry {
    /// The entry's opaque metadata: `[feature_mask, compiler_stamp]` of the
    /// shader cache, `[0, 0]` for other stores.
    meta: [u64; 2],
    payload: Vec<u8>,
    /// Set to `true` by the background writer only after this entry's batch
    /// TOC and footer have been written to the `.pak` on disk.
    published: Arc<AtomicBool>,
}

/// The shared `.pak` machinery: an append-only file of payloads with a
/// memory-mapped table of contents, a background writer and a map of the
/// payloads that are queued but not yet published.
///
/// Payloads are stored under `u64` keys with two opaque `u64` metadata slots
/// per entry: [`VfsShaderCache`] keeps its feature mask and compiler stamp
/// there; the pipeline blob cache ignores them.
pub struct VfsStore {
    path: PathBuf,
    writer: VfsWriter,
    /// The current mapping of the `.pak`, replaced after every vacuum.
    ///
    /// Readers clone the handle and drop the lock before decompressing, so
    /// a vacuum may swap the mapping while a read is in flight without
    /// unmapping the bytes it borrowed.
    map: RwLock<Option<Arc<Mmap>>>,
    /// Table of contents of the mapping, by key.
    entries: DashMap<u64, PakEntry>,
    /// Entries queued in the writer and not yet flushed.
    pending: DashMap<u64, PendingEntry>,
    /// Approximate uncompressed payload bytes currently held in `pending`.
    pending_bytes: AtomicU64,
    /// `writer.flush_count()` observed at the last `settle()`.
    last_settled_flushes: AtomicU64,
    /// Serializes remappings so an older mapping never replaces a newer one.
    refresh_lock: Mutex<()>,
    /// Writer generation the mapping was made from.
    generation: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    inserts: AtomicU64,
    crc32_checks: AtomicU64,
    crc32_failures: AtomicU64,
}

/// Lock-free read-only reader of a shader cache `.pak` used when another
/// process owns `<pak>.lock`.
///
/// Uses positional reads (`seek_read`/`read_at`) instead of `Mmap` so a
/// read-only reader never takes the writer lock and never blocks the owning
/// writer from atomically replacing the `.pak` during vacuum on Windows.
struct ReadOnlyShaderStore {
    path: PathBuf,
    lock_path: PathBuf,
    file: Option<File>,
    file_len: u64,
    entries: DashMap<u64, PakEntry>,
    hits: AtomicU64,
    misses: AtomicU64,
    crc32_checks: AtomicU64,
    crc32_failures: AtomicU64,
}

enum ShaderBackend {
    ReadWrite {
        store: Arc<VfsStore>,
    },
    ReadOnly(Arc<ReadOnlyShaderStore>),
}

/// Shader translations in a `.pak` VFS store, served only when the stored
/// feature mask is supported and its compiler stamp is still current.
///
/// When another process owns `<pak>.lock`, [`VfsShaderCache::open`] retries
/// briefly and then opens a lock-free read-only reader over the `.pak` instead
/// of falling back to loose shard directories.
pub struct VfsShaderCache {
    backend: ShaderBackend,
}

struct RegisteredShaderCache {
    path: PathBuf,
    writable: bool,
    store: Weak<VfsStore>,
    ro: Weak<ReadOnlyShaderStore>,
}

fn shader_cache_registry() -> &'static Mutex<Vec<RegisteredShaderCache>> {
    static REGISTRY: OnceLock<Mutex<Vec<RegisteredShaderCache>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        norm(a) == norm(b)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn register_rw_shader_cache(path: PathBuf, store: &Arc<VfsStore>) {
    let mut reg = shader_cache_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.retain(|entry| entry.store.strong_count() > 0 || entry.ro.strong_count() > 0);
    reg.push(RegisteredShaderCache {
        path,
        writable: true,
        store: Arc::downgrade(store),
        ro: Weak::new(),
    });
}

fn register_ro_shader_cache(path: PathBuf, ro: &Arc<ReadOnlyShaderStore>) {
    let mut reg = shader_cache_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.retain(|entry| entry.store.strong_count() > 0 || entry.ro.strong_count() > 0);
    reg.push(RegisteredShaderCache {
        path,
        writable: false,
        store: Weak::new(),
        ro: Arc::downgrade(ro),
    });
}

fn unregister_rw_shader_cache(store: &Arc<VfsStore>) {
    let mut reg = shader_cache_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.retain(|entry| {
        let same = entry
            .store
            .upgrade()
            .is_some_and(|existing| Arc::ptr_eq(&existing, store));
        !same && (entry.store.strong_count() > 0 || entry.ro.strong_count() > 0)
    });
}

/// Durably flushes every active writable [`VfsShaderCache`] in this process
/// (`sync_data` + automatic vacuum when dead bytes exceed a quarter of the
/// file). Returns how many stores were flushed.
pub fn flush_shader_caches() -> std::result::Result<usize, VfsError> {
    let stores: Vec<Arc<VfsStore>> = {
        let mut reg = shader_cache_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.retain(|entry| entry.store.strong_count() > 0 || entry.ro.strong_count() > 0);
        reg.iter()
            .filter_map(|entry| entry.store.upgrade())
            .collect()
    };
    let mut flushed = 0usize;
    let mut first_err: Option<VfsError> = None;
    for store in stores {
        match store.flush() {
            Ok(()) => flushed += 1,
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(flushed)
}

/// Reports whether an active [`VfsShaderCache`] registered for `path` owns the
/// writer lock (`Some(true)`), fell back to read-only mode because another
/// writer owns `<pak>.lock` (`Some(false)`), or has no active instance (`None`).
pub fn shader_cache_is_writable(path: &Path) -> Option<bool> {
    let mut reg = shader_cache_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.retain(|entry| entry.store.strong_count() > 0 || entry.ro.strong_count() > 0);
    reg.iter()
        .rev()
        .find(|entry| paths_match(&entry.path, path))
        .map(|entry| entry.writable)
}

/// The key of one cached translation: the shader's content hash, the
/// translator's identity and the screen effects left out of the program.
///
/// The `.pak` stores one `u64` per entry, so the three inputs are folded
/// with XXH3 here; the legacy directory cache instead hashes them into a
/// [`CacheKey`]. Keeping the translator identity in the key is what stops a
/// rebuilt translator from serving old translations (the compiler stamp
/// alone only covers the feature modules).
pub fn cache_key(container_hash: u64, translator_identity: u64, postfx_strips: u64) -> u64 {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    hasher.update(&container_hash.to_le_bytes());
    hasher.update(&translator_identity.to_le_bytes());
    hasher.update(&postfx_strips.to_le_bytes());
    hasher.digest()
}

/// Whether a stored entry can be served to a shader translated by this build.
///
/// The entry is valid when every feature its translation used is still
/// supported (`supported` contains the stored mask) and its stamp is still
/// the stamp of that mask under the current module versions. A version bump
/// of one module therefore invalidates exactly the entries whose mask
/// contains it; entries that never used it keep their stamp and stay hits.
///
/// A newly instrumented feature must bump the base module version
/// ([`ShaderFeatures::GFX10_BASE`], which every translation uses): entries
/// stored before it existed cannot know they should have used it.
pub fn entry_is_valid(entry: &PakEntry, supported: ShaderFeatures) -> bool {
    entry_is_valid_with_override(entry, supported, None)
}

/// [`entry_is_valid`] with one feature's version replaced: QA simulates a
/// module change (like [`compute_compiler_stamp_with_override`]) without
/// editing a module version.
pub fn entry_is_valid_with_override(
    entry: &PakEntry,
    supported: ShaderFeatures,
    override_hash: Option<(ShaderFeatures, u64)>,
) -> bool {
    let used = ShaderFeatures::from_bits_retain(entry.feature_mask);
    supported.contains(used)
        && entry.compiler_stamp == compute_compiler_stamp_with_override(used, override_hash)
}

impl VfsStore {
    /// Opens (creating) the `.pak` at `path` and maps what is there.
    pub fn open(path: impl Into<PathBuf>) -> std::result::Result<Self, VfsError> {
        let path = path.into();
        let writer = VfsWriter::open(&path)?;
        let generation = AtomicU64::new(writer.generation());
        let cache = VfsStore {
            path,
            writer,
            map: RwLock::new(None),
            entries: DashMap::new(),
            pending: DashMap::new(),
            pending_bytes: AtomicU64::new(0),
            last_settled_flushes: AtomicU64::new(0),
            refresh_lock: Mutex::new(()),
            generation,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            inserts: AtomicU64::new(0),
            crc32_checks: AtomicU64::new(0),
            crc32_failures: AtomicU64::new(0),
        };
        cache.refresh()?;
        Ok(cache)
    }

    /// The `.pak` this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Generation of the mapped file: changes after every vacuum.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// A snapshot of the store counters.
    pub fn stats(&self) -> VfsCacheStats {
        VfsCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            inserts: self.inserts.load(Ordering::Relaxed),
            entries: self.entries.len(),
            pending: self.pending.len(),
            writer: self.writer.stats(),
            crc32_checks: self.crc32_checks.load(Ordering::Relaxed),
            crc32_failures: self.crc32_failures.load(Ordering::Relaxed),
        }
    }

    /// Whether `key` is queued or in the mapped table of contents (without
    /// checking that its payload reads back).
    pub fn contains(&self, key: u64) -> bool {
        self.pending.contains_key(&key) || self.entries.contains_key(&key)
    }

    /// The queued payload of `key` and its metadata, if it was not published yet.
    pub fn pending(&self, key: u64) -> Option<([u64; 2], Vec<u8>)> {
        self.pending.get(&key).map(|p| (p.meta, p.payload.clone()))
    }

    /// The mapped table-of-contents record of `key`.
    pub fn entry(&self, key: u64) -> Option<PakEntry> {
        self.entries.get(&key).map(|entry| *entry)
    }

    /// Copies and decompresses the payload of `entry` (a record of `key`).
    ///
    /// `None` when the mapping changed between the lookup and this read (the
    /// entry belongs to an older table of contents), or when the entry is
    /// corrupt: it is forgotten and the caller counts a miss.
    pub fn read(&self, key: u64, entry: &PakEntry) -> std::result::Result<Option<Vec<u8>>, VfsError> {
        let mut out = Vec::new();
        if self.read_into(key, entry, &mut out)? {
            Ok(Some(out))
        } else {
            Ok(None)
        }
    }

    /// [`Self::read`] decompressing into `out`, which keeps its allocation.
    ///
    /// Returns whether a payload was written; a corrupt entry (bad bounds,
    /// undecodable LZ4, CRC32 mismatch) is forgotten and reports `false`
    /// instead of an error.
    pub fn read_into(
        &self,
        key: u64,
        entry: &PakEntry,
        out: &mut Vec<u8>,
    ) -> std::result::Result<bool, VfsError> {
        out.clear();
        // Take an owned handle to the mapping and drop the lock: a vacuum may
        // swap the mapping while the decompression below runs, and the handle
        // keeps the old mapping alive until this read is done with it. The
        // entry is checked against the TOC while the mapping pair is still
        // locked together, so a stale record is a miss, never a wrong read.
        let map = {
            let guard = self
                .map
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(map) = guard.as_ref() else {
                return Ok(false);
            };
            if !self.still_current(key, entry) {
                return Ok(false);
            }
            Arc::clone(map)
        };
        let mapped: &[u8] = &map;
        let stored = match pak_format::entry_payload(mapped, entry) {
            Ok(stored) => stored,
            Err(e) => return self.corrupt_miss(key, out, e.to_string()),
        };
        match entry.compression {
            COMPRESSION_NONE => out.extend_from_slice(stored),
            COMPRESSION_LZ4 => {
                // Same prefix `decompress_size_prepended` reads: u32 LE with
                // the uncompressed size, then the LZ4 block.
                let (size, compressed) = match lz4_flex::block::uncompressed_size(stored) {
                    Ok(parsed) => parsed,
                    Err(e) => return self.corrupt_miss(key, out, e.to_string()),
                };
                // The size prefix is part of the unverified stored bytes: it
                // may not drive the allocation beyond what the TOC record
                // declares. A lying prefix is corruption, like a bad block.
                if size as u64 != u64::from(entry.uncompressed_size) {
                    return self.corrupt_miss(
                        key,
                        out,
                        format!(
                            "lz4 size prefix {size} disagrees with the entry's {}",
                            entry.uncompressed_size
                        ),
                    );
                }
                out.resize(size, 0);
                match lz4_flex::decompress_into(compressed, out) {
                    // `decompress_size_prepended` truncates to the bytes it
                    // actually wrote; a valid block may write fewer than the
                    // declared size.
                    Ok(written) => out.truncate(written),
                    Err(e) => return self.corrupt_miss(key, out, e.to_string()),
                }
            }
            other => {
                return self.corrupt_miss(key, out, format!("unknown compression {other}"));
            }
        }
        // Verify the checksum on the *uncompressed* bytes, after
        // decompression: one 32-bit field then covers the stored bytes, the
        // index that pointed at them and the decompressor's output at once.
        // Legacy entries have no CRC and keep the pre-version-2 behavior.
        match entry.integrity() {
            Integrity::Legacy => {}
            Integrity::Checked(expected) => {
                self.crc32_checks.fetch_add(1, Ordering::Relaxed);
                let actual = pak_format::payload_crc32(out);
                if actual != expected {
                    self.crc32_failures.fetch_add(1, Ordering::Relaxed);
                    return self.corrupt_miss(
                        key,
                        out,
                        format!(
                            "crc32 mismatch: stored {expected:#010x}, computed {actual:#010x}"
                        ),
                    );
                }
            }
            // A damaged flag byte must not silently turn verification off:
            // treat it exactly like a checksum mismatch.
            Integrity::Corrupt => {
                self.crc32_failures.fetch_add(1, Ordering::Relaxed);
                return self.corrupt_miss(
                    key,
                    out,
                    format!("corrupt integrity slot {:02x?}", entry._pad),
                );
            }
        }
        Ok(true)
    }

    /// Drops a damaged entry and reports it as a miss: a corrupt cache record
    /// must never fail the caller's lookup. The caller counts the miss; the
    /// record stays in the file until a later insert replaces it and a vacuum
    /// drops it.
    fn corrupt_miss(
        &self,
        key: u64,
        out: &mut Vec<u8>,
        reason: String,
    ) -> std::result::Result<bool, VfsError> {
        tracing::warn!(key, reason = %reason, "vfs cache: dropping a corrupt entry");
        out.clear();
        self.forget(key);
        Ok(false)
    }

    /// One hit or miss, for the store's counters (the caller decides which).
    pub fn count_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    /// One miss, for the store's counters.
    pub fn count_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    /// Forgets `key` in memory (a damaged or refused entry): the record stays
    /// in the file until a later insert replaces it and a vacuum drops it.
    pub fn forget(&self, key: u64) {
        if let Some((_, old)) = self.pending.remove(&key) {
            self.sub_pending_bytes(old.payload.len() as u64);
        }
        self.entries.remove(&key);
    }

    fn sub_pending_bytes(&self, bytes: u64) {
        let _ = self
            .pending_bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(bytes))
            });
    }

    /// Drops already-flushed entries from `pending` once either the entry count
    /// or resident byte threshold is reached and the writer has published a new
    /// batch footer on disk. Runs for every `VfsStore` (including pipeline PSO
    /// blobs, where Intel `zebin` blobs are tens to hundreds of KiB each).
    fn maybe_settle(&self) {
        if self.pending.len() < SHADER_SETTLE_PENDING_THRESHOLD
            && self.pending_bytes.load(Ordering::Relaxed) < STORE_SETTLE_PENDING_BYTES
        {
            return;
        }
        let flushes = self.writer.flush_count();
        let prev = self.last_settled_flushes.load(Ordering::Relaxed);
        if flushes > prev
            && self
                .last_settled_flushes
                .compare_exchange(prev, flushes, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            let _ = self.settle();
        }
    }

    /// Remaps if a vacuum changed the file since the last mapping.
    pub fn prepare(&self) -> std::result::Result<(), VfsError> {
        self.refresh_if_vacuumed()
    }

    /// [`Self::get`] into a caller-owned buffer.
    /// Queues `payload` under `key` with its metadata; the writer appends it.
    pub fn insert(
        &self,
        key: u64,
        kind: u8,
        meta: [u64; 2],
        payload: Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        let bytes = payload.len() as u64;
        let published = Arc::new(AtomicBool::new(false));
        self.pending_bytes.fetch_add(bytes, Ordering::Relaxed);
        if let Some(old) = self.pending.insert(
            key,
            PendingEntry {
                meta,
                payload: payload.clone(),
                published: Arc::clone(&published),
            },
        ) {
            self.sub_pending_bytes(old.payload.len() as u64);
        }
        let command = PakWrite {
            key,
            compiler_stamp: meta[1],
            feature_mask: meta[0],
            kind,
            payload,
        };
        if let Err(e) = self.writer.write_tracked(command, Arc::clone(&published)) {
            if let Some((_, removed)) = self
                .pending
                .remove_if(&key, |_, cur| Arc::ptr_eq(&cur.published, &published))
            {
                self.sub_pending_bytes(removed.payload.len() as u64);
            }
            return Err(e);
        }
        self.inserts.fetch_add(1, Ordering::Relaxed);
        self.maybe_settle();
        Ok(())
    }

    /// [`Self::insert`] without waiting for room in the writer queue: a
    /// best-effort import is dropped (`Err`) instead of stalling the caller.
    pub fn try_insert(
        &self,
        key: u64,
        kind: u8,
        meta: [u64; 2],
        payload: Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        let bytes = payload.len() as u64;
        let published = Arc::new(AtomicBool::new(false));
        self.pending_bytes.fetch_add(bytes, Ordering::Relaxed);
        if let Some(old) = self.pending.insert(
            key,
            PendingEntry {
                meta,
                payload: payload.clone(),
                published: Arc::clone(&published),
            },
        ) {
            self.sub_pending_bytes(old.payload.len() as u64);
        }
        let command = PakWrite {
            key,
            compiler_stamp: meta[1],
            feature_mask: meta[0],
            kind,
            payload,
        };
        if let Err(e) = self.writer.try_write_tracked(command, Arc::clone(&published)) {
            if let Some((_, removed)) = self
                .pending
                .remove_if(&key, |_, cur| Arc::ptr_eq(&cur.published, &published))
            {
                self.sub_pending_bytes(removed.payload.len() as u64);
            }
            return Err(e);
        }
        self.inserts.fetch_add(1, Ordering::Relaxed);
        self.maybe_settle();
        Ok(())
    }

    /// Waits for the writer to put every queued entry on disk, then remaps.
    pub fn flush(&self) -> std::result::Result<(), VfsError> {
        self.writer.flush()?;
        self.settle_published()
    }

    /// Compacts the `.pak` now and remaps it.
    pub fn vacuum(&self) -> std::result::Result<VacuumOutcome, VfsError> {
        let outcome = self.writer.vacuum()?;
        self.settle_published()?;
        Ok(outcome)
    }

    /// Keeps only `keep`'s entries, compacts the `.pak` and remaps it.
    pub fn prune(&self, keep: &BTreeSet<u64>) -> std::result::Result<VacuumOutcome, VfsError> {
        let outcome = self.writer.prune(keep)?;
        self.settle_published()?;
        Ok(outcome)
    }

    /// Stops the writer thread (flushing what is queued).
    pub fn shutdown(self) -> std::result::Result<(), VfsError> {
        self.writer.shutdown()
    }

    /// Remaps the `.pak` and reloads its table of contents.
    ///
    /// Serialized and published atomically: the mapping and the TOC it
    /// indexes are swapped together under the map write lock, so a reader
    /// holding the read lock always sees a matching pair. A vacuum that lands
    /// mid-refresh bumps the generation and the loop retries.
    pub fn refresh(&self) -> std::result::Result<(), VfsError> {
        let _serial = self
            .refresh_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for _ in 0..4 {
            let target = self.writer.generation();
            let mapped = self.map_file()?;
            let toc = match &mapped {
                Some(map) => match pak_format::open_toc(map) {
                    Ok(toc) => Some(toc),
                    // No intact footer or index: a fresh or fully corrupt
                    // file. The writer appends a new TOC after it, so start
                    // empty instead of failing every reader.
                    Err(
                        PakError::BadMagic
                        | PakError::TooShort { .. }
                        | PakError::TocTruncated { .. }
                        | PakError::IndexOutOfBounds { .. },
                    ) => {
                        tracing::warn!(
                            path = %self.path.display(),
                            "vfs cache: no intact .pak footer, starting empty"
                        );
                        None
                    }
                    Err(e) => return Err(e.into()),
                },
                None => None,
            };
            let mut guard = self
                .map
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.writer.generation() != target {
                // A compaction landed while this mapping was made: remap.
                continue;
            }
            *guard = mapped.map(Arc::new);
            self.entries.clear();
            if let Some((_footer, entries)) = toc {
                for (key, entry) in pak_format::entry_map(&entries) {
                    self.entries.insert(key, entry);
                }
            }
            self.generation.store(target, Ordering::Release);
            return Ok(());
        }
        tracing::debug!(
            path = %self.path.display(),
            "vfs cache: the .pak kept changing, keeping the previous mapping"
        );
        Ok(())
    }

    /// Publishes the entries the writer already put on disk without forcing a
    /// durable flush: the mapping is refreshed and settled pending entries are
    /// dropped. Cheap enough to call when `pending` grows.
    pub fn settle(&self) -> std::result::Result<(), VfsError> {
        self.settle_published()
    }

    /// Whether `entry` is still the mapped record of `key`: a refresh may have
    /// swapped the mapping and the TOC between the lookup and the read.
    fn still_current(&self, key: u64, entry: &PakEntry) -> bool {
        self.entries.get(&key).is_some_and(|current| *current == *entry)
    }

    /// Snapshots pending entries whose batch footer is already on disk,
    /// refreshes the `.pak` mapping + TOC, and drops only the exact pending
    /// handles that were snapshotted (preserving any newer concurrent overwrite).
    fn settle_published(&self) -> std::result::Result<(), VfsError> {
        let ready: Vec<(u64, Arc<AtomicBool>)> = self
            .pending
            .iter()
            .filter(|pending| pending.published.load(Ordering::Acquire))
            .map(|pending| (*pending.key(), Arc::clone(&pending.published)))
            .collect();
        self.refresh()?;
        self.last_settled_flushes
            .store(self.writer.flush_count(), Ordering::Release);
        for (key, flag) in ready {
            if let Some((_, removed)) = self
                .pending
                .remove_if(&key, |_, current| Arc::ptr_eq(&current.published, &flag))
            {
                self.sub_pending_bytes(removed.payload.len() as u64);
            }
        }
        Ok(())
    }

    fn refresh_if_vacuumed(&self) -> std::result::Result<(), VfsError> {
        if self.generation() != self.writer.generation() {
            self.refresh()?;
        }
        Ok(())
    }

    /// Maps the `.pak` read-only, or `None` when it holds no footer yet.
    fn map_file(&self) -> std::result::Result<Option<Mmap>, VfsError> {
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(VfsError::Io(e)),
        };
        let claimed = file.metadata()?.len();
        match map_claimed(&file, claimed) {
            Ok(Some(map)) => Ok(Some(map)),
            Ok(None) if claimed >= pak_format::FOOTER_SIZE as u64 => {
                // A mount can report a length it does not serve (seen on
                // NTFS over FUSE: the size changed between reads while the
                // file grew). Not mapping keeps the process safe; the next
                // published batch maps again.
                tracing::warn!(
                    path = %self.path.display(),
                    len = claimed,
                    "vfs cache: the .pak's reported length cannot be read; not mapping it"
                );
                Ok(None)
            }
            Ok(None) => Ok(None),
            Err(e) => {
                tracing::warn!(
                    path = %self.path.display(),
                    len = claimed,
                    error = %e,
                    "vfs cache: the .pak could not be read at its reported length; not mapping it"
                );
                Ok(None)
            }
        }
    }
}

/// Maps `file` read-only only when its first `claimed` bytes are really
/// there: reading the footer's bytes through the handle proves the mount
/// serves them before the mapping is trusted. A mapping over bytes the mount
/// does not serve faults with an access violation, which Rust cannot catch.
fn map_claimed(file: &File, claimed: u64) -> std::io::Result<Option<Mmap>> {
    if claimed < pak_format::FOOTER_SIZE as u64 {
        return Ok(None);
    }
    let mut tail = [0u8; pak_format::FOOTER_SIZE];
    match read_exact_at(file, &mut tail, claimed - pak_format::FOOTER_SIZE as u64) {
        Ok(()) => {}
        // The file is shorter than it says: map nothing rather than fault.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    // SAFETY: the mapping is read-only. The writer is the only mutator of
    // this file: it only appends past the bytes already published or
    // renames a freshly compacted file over the path, so bytes inside the
    // mapped range never change. A rename leaves this mapping valid on the
    // old file object (Rust opens files with delete sharing on Windows and
    // a rename keeps the inode on Unix); `refresh` drops it once the
    // writer's generation changes. No other process writes the cache.
    let map = unsafe { Mmap::map(file)? };
    // The mapping must cover what was just read through the handle.
    Ok((map.len() as u64 >= claimed).then_some(map))
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut out: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !out.is_empty() {
        match file.seek_read(out, offset)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                out = &mut out[n..];
                offset += n as u64;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_exact_at(file: &File, out: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(out, offset)
}

thread_local! {
    /// Reusable compressed-payload scratch buffer for [`ReadOnlyShaderStore`].
    static RO_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

impl ReadOnlyShaderStore {
    fn open(path: PathBuf, lock_path: PathBuf) -> std::result::Result<Self, VfsError> {
        larp_core::ensure_outside_repo(&path)?;
        let empty = || Self {
            path: path.clone(),
            lock_path: lock_path.clone(),
            file: None,
            file_len: 0,
            entries: DashMap::new(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            crc32_checks: AtomicU64::new(0),
            crc32_failures: AtomicU64::new(0),
        };
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(empty()),
            Err(e) => return Err(VfsError::Io(e)),
        };
        let file_len = file.metadata()?.len();
        if file_len < FOOTER_SIZE as u64 {
            return Ok(empty());
        }
        let Some(footer) = Self::find_footer_in_file(&file, file_len)? else {
            tracing::warn!(
                path = %path.display(),
                "shader cache (read-only): no intact .pak footer, starting empty"
            );
            return Ok(empty());
        };
        let Ok(index_size) = usize::try_from(footer.index_size) else {
            return Ok(empty());
        };
        let mut toc_bytes = vec![0u8; index_size];
        if let Err(e) = read_exact_at(&file, &mut toc_bytes, footer.index_offset) {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "shader cache (read-only): could not read .pak table of contents"
            );
            return Ok(empty());
        }
        let parsed = match pak_format::parse_toc(&toc_bytes, footer.entry_count) {
            Ok(entries) => entries,
            Err(
                PakError::BadMagic
                | PakError::TooShort { .. }
                | PakError::TocTruncated { .. }
                | PakError::IndexOutOfBounds { .. },
            ) => {
                tracing::warn!(
                    path = %path.display(),
                    "shader cache (read-only): truncated .pak table of contents, starting empty"
                );
                return Ok(empty());
            }
            Err(e) => return Err(e.into()),
        };
        let entries = DashMap::with_capacity(parsed.len());
        for (key, entry) in pak_format::entry_map(&parsed) {
            if entry.validate_data(file_len).is_ok() {
                entries.insert(key, entry);
            }
        }
        Ok(Self {
            path,
            lock_path,
            file: Some(file),
            file_len,
            entries,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            crc32_checks: AtomicU64::new(0),
            crc32_failures: AtomicU64::new(0),
        })
    }

    /// Finds the newest valid footer without reading the entire `.pak` into RAM.
    fn find_footer_in_file(file: &File, file_len: u64) -> std::io::Result<Option<PakFooter>> {
        if file_len < FOOTER_SIZE as u64 {
            return Ok(None);
        }
        let mut tail = [0u8; FOOTER_SIZE];
        read_exact_at(file, &mut tail, file_len - FOOTER_SIZE as u64)?;
        if let Ok(footer) = PakFooter::from_bytes(&tail)
            && footer.validate().is_ok()
            && footer.validate_index(file_len).is_ok()
        {
            return Ok(Some(footer));
        }
        // Torn tail recovery: scan backwards in bounded 4 MiB windows.
        const WINDOW: u64 = 4 * 1024 * 1024;
        let overlap = (FOOTER_SIZE - 1) as u64;
        let mut end = file_len;
        let mut buf = Vec::new();
        while end >= FOOTER_SIZE as u64 {
            let start = end.saturating_sub(WINDOW);
            let len = (end - start) as usize;
            buf.resize(len, 0);
            read_exact_at(file, &mut buf, start)?;
            if len >= FOOTER_SIZE {
                for pos in (0..=len - FOOTER_SIZE).rev() {
                    if buf[pos..pos + 8] != PAK_MAGIC {
                        continue;
                    }
                    if let Ok(footer) = PakFooter::from_bytes(&buf[pos..pos + FOOTER_SIZE])
                        && footer.validate().is_ok()
                        && footer.validate_index(file_len).is_ok()
                    {
                        return Ok(Some(footer));
                    }
                }
            }
            if start == 0 {
                break;
            }
            end = start.saturating_add(overlap).min(file_len);
        }
        Ok(None)
    }

    fn stats(&self) -> VfsCacheStats {
        VfsCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            inserts: 0,
            entries: self.entries.len(),
            pending: 0,
            writer: WriterStats::default(),
            crc32_checks: self.crc32_checks.load(Ordering::Relaxed),
            crc32_failures: self.crc32_failures.load(Ordering::Relaxed),
        }
    }

    fn corrupt_miss(&self, key: u64, out: &mut Vec<u8>, reason: String) -> bool {
        tracing::warn!(key, reason = %reason, "vfs cache (read-only): dropping a corrupt entry");
        out.clear();
        self.entries.remove(&key);
        false
    }

    fn read_into(&self, key: u64, entry: &PakEntry, out: &mut Vec<u8>) -> bool {
        out.clear();
        let Some(file) = &self.file else {
            return false;
        };
        if let Err(e) = entry.validate_data(self.file_len) {
            return self.corrupt_miss(key, out, e.to_string());
        }
        match entry.compression {
            COMPRESSION_NONE => {
                let stored_len = entry.compressed_size as usize;
                out.resize(stored_len, 0);
                if let Err(e) = read_exact_at(file, out, entry.data_offset) {
                    return self.corrupt_miss(key, out, e.to_string());
                }
            }
            COMPRESSION_LZ4 => {
                let stored_len = entry.compressed_size as usize;
                let res = RO_SCRATCH.with_borrow_mut(|scratch| -> std::result::Result<(), String> {
                    scratch.resize(stored_len, 0);
                    read_exact_at(file, scratch, entry.data_offset).map_err(|e| e.to_string())?;
                    let (size, compressed) =
                        lz4_flex::block::uncompressed_size(scratch).map_err(|e| e.to_string())?;
                    if size as u64 != u64::from(entry.uncompressed_size) {
                        return Err(format!(
                            "lz4 size prefix {size} disagrees with the entry's {}",
                            entry.uncompressed_size
                        ));
                    }
                    out.resize(size, 0);
                    let written =
                        lz4_flex::decompress_into(compressed, out).map_err(|e| e.to_string())?;
                    out.truncate(written);
                    Ok(())
                });
                if let Err(reason) = res {
                    return self.corrupt_miss(key, out, reason);
                }
            }
            other => {
                return self.corrupt_miss(key, out, format!("unknown compression {other}"));
            }
        }
        match entry.integrity() {
            Integrity::Legacy => {}
            Integrity::Checked(expected) => {
                self.crc32_checks.fetch_add(1, Ordering::Relaxed);
                let actual = pak_format::payload_crc32(out);
                if actual != expected {
                    self.crc32_failures.fetch_add(1, Ordering::Relaxed);
                    return self.corrupt_miss(
                        key,
                        out,
                        format!(
                            "crc32 mismatch: stored {expected:#010x}, computed {actual:#010x}"
                        ),
                    );
                }
            }
            Integrity::Corrupt => {
                self.crc32_failures.fetch_add(1, Ordering::Relaxed);
                return self.corrupt_miss(
                    key,
                    out,
                    format!("corrupt integrity slot {:02x?}", entry._pad),
                );
            }
        }
        true
    }

    fn lookup_into(
        &self,
        key: u64,
        features: ShaderFeatures,
        stamp: Option<u64>,
        out: &mut Vec<u8>,
    ) -> bool {
        let Some(entry) = self.entries.get(&key).map(|entry| *entry) else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            out.clear();
            return false;
        };
        let valid = match stamp {
            None => entry_is_valid(&entry, features),
            Some(stamp) => entry.compiler_stamp == stamp && entry_is_valid(&entry, features),
        };
        if !valid {
            self.misses.fetch_add(1, Ordering::Relaxed);
            out.clear();
            return false;
        }
        let read = self.read_into(key, &entry, out);
        if read {
            self.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        read
    }
}

/// Short bounded retry when opening `shaders.pak.lock`, covering the brief
/// window while a previous process is finishing its exit flush.
const SHADER_LOCK_RETRY_ATTEMPTS: usize = 10;
const SHADER_LOCK_RETRY_DELAY: Duration = Duration::from_millis(50);

fn lock_path_for(path: &Path) -> PathBuf {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    PathBuf::from(lock_path)
}

/// The shader cache's validation over a [`VfsStore`] (or a lock-free read-only
/// reader when another writer owns `<pak>.lock`).
///
/// Keys are content keys combined with the translator's identity
/// ([`VfsShaderCache::cache_key`]), and every entry carries the
/// [`ShaderFeatures`] mask its translation used plus the compiler stamp of
/// that mask. A lookup validates the stored entry against the features this
/// build supports: a change to one module's version only invalidates the
/// shaders whose mask contains that module.
impl VfsShaderCache {
    /// Opens (creating) the shader cache at `path` and maps what is there.
    ///
    /// If another process owns `<pak>.lock`, retries briefly and then opens
    /// `path` in lock-free read-only mode so callers keep serving from the
    /// `.pak` without creating loose entry files on disk.
    pub fn open(path: impl Into<PathBuf>) -> std::result::Result<Self, VfsError> {
        let path = path.into();
        let mut attempt = 0;
        loop {
            match VfsStore::open(&path) {
                Ok(store) => {
                    let store = Arc::new(store);
                    register_rw_shader_cache(path, &store);
                    return Ok(VfsShaderCache {
                        backend: ShaderBackend::ReadWrite { store },
                    });
                }
                Err(VfsError::Busy { .. }) if attempt < SHADER_LOCK_RETRY_ATTEMPTS => {
                    attempt += 1;
                    std::thread::sleep(SHADER_LOCK_RETRY_DELAY);
                }
                Err(VfsError::Busy { path: lock_path }) => {
                    let ro = Arc::new(ReadOnlyShaderStore::open(path.clone(), lock_path.clone())?);
                    tracing::warn!(
                        path = %path.display(),
                        lock = %lock_path.display(),
                        entries = ro.entries.len(),
                        "shader cache: another writer owns the .pak lock; opened read-only (no loose entry files will be written)"
                    );
                    register_ro_shader_cache(path, &ro);
                    return Ok(VfsShaderCache {
                        backend: ShaderBackend::ReadOnly(ro),
                    });
                }
                Err(other) => return Err(other),
            }
        }
    }

    /// Opens an existing shader cache `.pak` strictly read-only without taking
    /// `<pak>.lock`.
    pub fn open_read_only(path: impl Into<PathBuf>) -> std::result::Result<Self, VfsError> {
        let path = path.into();
        let lock_path = lock_path_for(&path);
        let ro = Arc::new(ReadOnlyShaderStore::open(path, lock_path)?);
        Ok(VfsShaderCache {
            backend: ShaderBackend::ReadOnly(ro),
        })
    }

    /// Whether this handle owns the writer lock and accepts inserts.
    pub fn is_writable(&self) -> bool {
        matches!(self.backend, ShaderBackend::ReadWrite { .. })
    }

    /// [`cache_key`] of a translation.
    pub fn cache_key(container_hash: u64, translator_identity: u64, postfx_strips: u64) -> u64 {
        cache_key(container_hash, translator_identity, postfx_strips)
    }

    /// The `.pak` this cache reads and writes.
    pub fn path(&self) -> &Path {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => store.path(),
            ShaderBackend::ReadOnly(ro) => &ro.path,
        }
    }

    /// Generation of the mapped file: changes after every vacuum.
    pub fn generation(&self) -> u64 {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => store.generation(),
            ShaderBackend::ReadOnly(_) => 0,
        }
    }

    /// A snapshot of the cache counters.
    pub fn stats(&self) -> VfsCacheStats {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => store.stats(),
            ShaderBackend::ReadOnly(ro) => ro.stats(),
        }
    }

    #[cfg(test)]
    fn entry_record(&self, key: u64) -> Option<PakEntry> {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => store.entry(key),
            ShaderBackend::ReadOnly(ro) => ro.entries.get(&key).map(|e| *e),
        }
    }

    /// Looks `key` up for a shader that this build may translate with
    /// `features`: the stored entry is validated against the build
    /// ([`entry_is_valid`]), so a shader that used fewer modules stays a hit.
    /// Without a known future mask this is the production lookup.
    pub fn get(
        &self,
        key: u64,
        features: ShaderFeatures,
    ) -> std::result::Result<Option<Vec<u8>>, VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => {
                store.prepare()?;
                if let Some((meta, payload)) = store.pending(key) {
                    let used = ShaderFeatures::from_bits_retain(meta[0]);
                    if features.contains(used) && meta[1] == compute_compiler_stamp(used) {
                        store.count_hit();
                        return Ok(Some(payload));
                    }
                }
                let Some(entry) = store.entry(key) else {
                    store.count_miss();
                    return Ok(None);
                };
                if !entry_is_valid(&entry, features) {
                    store.count_miss();
                    return Ok(None);
                }
                let read = store.read(key, &entry)?;
                match read {
                    Some(_) => store.count_hit(),
                    None => store.count_miss(),
                }
                Ok(read)
            }
            ShaderBackend::ReadOnly(ro) => {
                let mut out = Vec::new();
                if ro.lookup_into(key, features, None, &mut out) {
                    Ok(Some(out))
                } else {
                    Ok(None)
                }
            }
        }
    }

    /// [`Self::get`] with the stamp the instrumented translation returned
    /// beside the feature mask: granular invalidation without
    /// recomputing anything.
    ///
    /// A hit requires the stored entry to be valid for this build ([`Self::get`])
    /// *and* the caller's `compiler_stamp` to match the stored one: a caller
    /// that knows a module changed (QA, or a build with an override) misses
    /// even if the entry would validate on its own.
    pub fn get_with_stamp(
        &self,
        key: u64,
        features: ShaderFeatures,
        compiler_stamp: u64,
    ) -> std::result::Result<Option<Vec<u8>>, VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => {
                store.prepare()?;
                let mask = features.bits();
                if let Some((meta, payload)) = store.pending(key)
                    && meta[0] == mask
                    && meta[1] == compiler_stamp
                {
                    store.count_hit();
                    return Ok(Some(payload));
                }
                let Some(entry) = store.entry(key) else {
                    store.count_miss();
                    return Ok(None);
                };
                if entry.compiler_stamp != compiler_stamp || !entry_is_valid(&entry, features) {
                    store.count_miss();
                    return Ok(None);
                }
                let read = store.read(key, &entry)?;
                match read {
                    Some(_) => store.count_hit(),
                    None => store.count_miss(),
                }
                Ok(read)
            }
            ShaderBackend::ReadOnly(ro) => {
                let mut out = Vec::new();
                if ro.lookup_into(key, features, Some(compiler_stamp), &mut out) {
                    Ok(Some(out))
                } else {
                    Ok(None)
                }
            }
        }
    }

    /// [`Self::get`] into a caller-owned buffer.
    ///
    /// On a hit `out` holds exactly the bytes [`Self::get`] would return and
    /// keeps its allocation for the next lookup; on a miss it is cleared (but
    /// its capacity is kept). Counters are the same as [`Self::get`]'s.
    ///
    /// There is no separate hit flag: a hit is the only case that can leave
    /// `out` non-empty.
    pub fn get_into(
        &self,
        key: u64,
        features: ShaderFeatures,
        out: &mut Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        self.lookup_into(key, features, None, out)?;
        Ok(())
    }

    /// Shared body of [`Self::get_into`] and the exact-stamp variant used by
    /// [`Self::get_with_stamp`]'s tests: validates the pending or mapped entry,
    /// then decompresses it into `out`.
    ///
    /// `stamp` selects the validation policy: `None` validates against this
    /// build ([`entry_is_valid`]), `Some(stamp)` additionally requires the
    /// stored stamp to equal it. Returns whether `out` holds a payload; on a
    /// miss it clears `out` and counts one.
    fn lookup_into(
        &self,
        key: u64,
        features: ShaderFeatures,
        stamp: Option<u64>,
        out: &mut Vec<u8>,
    ) -> std::result::Result<bool, VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => {
                store.prepare()?;
                let mask = features.bits();
                if let Some((meta, payload)) = store.pending(key) {
                    let eligible = match stamp {
                        None => {
                            let used = ShaderFeatures::from_bits_retain(meta[0]);
                            features.contains(used) && meta[1] == compute_compiler_stamp(used)
                        }
                        Some(stamp) => meta[0] == mask && meta[1] == stamp,
                    };
                    if eligible {
                        store.count_hit();
                        out.clear();
                        out.extend_from_slice(&payload);
                        return Ok(true);
                    }
                }
                let Some(entry) = store.entry(key) else {
                    store.count_miss();
                    out.clear();
                    return Ok(false);
                };
                let valid = match stamp {
                    None => entry_is_valid(&entry, features),
                    Some(stamp) => entry.compiler_stamp == stamp && entry_is_valid(&entry, features),
                };
                if !valid {
                    store.count_miss();
                    out.clear();
                    return Ok(false);
                }
                let read = store.read_into(key, &entry, out)?;
                match read {
                    true => store.count_hit(),
                    false => store.count_miss(),
                }
                Ok(read)
            }
            ShaderBackend::ReadOnly(ro) => Ok(ro.lookup_into(key, features, stamp, out)),
        }
    }

    /// Queues a translation; the stamp is computed from `features`.
    pub fn insert(
        &self,
        key: u64,
        features: ShaderFeatures,
        payload: Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        self.insert_with_stamp(key, features, compute_compiler_stamp(features), payload)
    }

    /// [`Self::insert`] with the stamp and mask the instrumented translation
    /// reported, stored as they are so the lookup can compare them exactly.
    pub fn insert_with_stamp(
        &self,
        key: u64,
        features: ShaderFeatures,
        compiler_stamp: u64,
        payload: Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => {
                store.insert(key, KIND_SHADER, [features.bits(), compiler_stamp], payload)
            }
            ShaderBackend::ReadOnly(ro) => Err(VfsError::Busy {
                path: ro.lock_path.clone(),
            }),
        }
    }

    /// [`Self::insert`] without waiting for room in the writer queue: for a
    /// best-effort import that may be dropped.
    pub fn try_insert(
        &self,
        key: u64,
        features: ShaderFeatures,
        payload: Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => store.try_insert(
                key,
                KIND_SHADER,
                [features.bits(), compute_compiler_stamp(features)],
                payload,
            ),
            ShaderBackend::ReadOnly(ro) => Err(VfsError::Busy {
                path: ro.lock_path.clone(),
            }),
        }
    }

    /// Waits for the writer to put every queued entry on disk, then remaps.
    pub fn flush(&self) -> std::result::Result<(), VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => store.flush(),
            ShaderBackend::ReadOnly(ro) => Err(VfsError::Busy {
                path: ro.lock_path.clone(),
            }),
        }
    }

    /// Compacts the `.pak` now and remaps it.
    pub fn vacuum(&self) -> std::result::Result<VacuumOutcome, VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => store.vacuum(),
            ShaderBackend::ReadOnly(ro) => Err(VfsError::Busy {
                path: ro.lock_path.clone(),
            }),
        }
    }

    /// Compacts the `.pak` keeping only the entries this build can still
    /// serve ([`entry_is_valid`]); nothing is dropped when none would
    /// survive, so a version bump never wipes the cache whole.
    pub fn prune_stale(&self) -> std::result::Result<Option<VacuumOutcome>, VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => {
                let keep: BTreeSet<u64> = store
                    .entries
                    .iter()
                    .filter(|entry| entry_is_valid(entry.value(), ShaderFeatures::all()))
                    .map(|entry| *entry.key())
                    .collect();
                if keep.is_empty() {
                    return Ok(None);
                }
                let outcome = store.prune(&keep)?;
                Ok(Some(outcome))
            }
            ShaderBackend::ReadOnly(ro) => Err(VfsError::Busy {
                path: ro.lock_path.clone(),
            }),
        }
    }

    /// Keeps only `keep`'s entries, compacts the `.pak` and remaps it.
    pub fn prune(&self, keep: &BTreeSet<u64>) -> std::result::Result<VacuumOutcome, VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => store.prune(keep),
            ShaderBackend::ReadOnly(ro) => Err(VfsError::Busy {
                path: ro.lock_path.clone(),
            }),
        }
    }

    /// Stops the writer thread (flushing what is queued).
    pub fn shutdown(self) -> std::result::Result<(), VfsError> {
        match self.backend {
            ShaderBackend::ReadWrite { mut store, .. } => {
                unregister_rw_shader_cache(&store);
                for _ in 0..50 {
                    match Arc::try_unwrap(store) {
                        Ok(store) => return store.shutdown(),
                        Err(shared) => {
                            store = shared;
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    }
                }
                let res = store.flush();
                *store
                    .map
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                res
            }
            ShaderBackend::ReadOnly(_) => Ok(()),
        }
    }

    /// Remaps the `.pak` and reloads its table of contents.
    pub fn refresh(&self) -> std::result::Result<(), VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store, .. } => store.refresh(),
            ShaderBackend::ReadOnly(_) => Ok(()),
        }
    }

    /// Publishes what the writer already put on disk and drops settled
    /// pending entries.
    pub fn settle(&self) -> std::result::Result<(), VfsError> {
        match &self.backend {
            ShaderBackend::ReadWrite { store } => store.settle(),
            ShaderBackend::ReadOnly(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod vfs_cache_tests {
    use super::*;
    use crate::shader_features::compute_compiler_stamp_with_override;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "julia-vfs-cache-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        fn pak(&self) -> PathBuf {
            self.0.join("cache.pak")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn features() -> ShaderFeatures {
        ShaderFeatures::GFX10_BASE | ShaderFeatures::IR_OPT
    }

    #[test]
    fn round_trip_through_pending_and_mapped() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        cache.insert(1, features(), b"one".to_vec()).unwrap();
        // Readable from the pending map before the writer flushes.
        assert_eq!(cache.get(1, features()).unwrap(), Some(b"one".to_vec()));
        cache.flush().unwrap();
        // And from the mapping afterwards.
        assert_eq!(cache.get(1, features()).unwrap(), Some(b"one".to_vec()));
        assert_eq!(cache.get(2, features()).unwrap(), None);
        let stats = cache.stats();
        assert_eq!((stats.hits, stats.misses), (2, 1));
    }

    #[test]
    fn one_feature_version_only_invalidates_its_shaders() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        let gfx = features();
        let bvh = gfx | ShaderFeatures::BVH_RAYTRACING;
        let gfx_stamp = compute_compiler_stamp(gfx);
        let bvh_stamp = compute_compiler_stamp(bvh);
        cache
            .insert_with_stamp(10, gfx, gfx_stamp, b"gfx".to_vec())
            .unwrap();
        cache
            .insert_with_stamp(20, bvh, bvh_stamp, b"bvh".to_vec())
            .unwrap();
        cache.flush().unwrap();
        // The BVH module changes: only the BVH shader's stamp moves.
        let bvh_new = compute_compiler_stamp_with_override(
            bvh,
            Some((ShaderFeatures::BVH_RAYTRACING, bvh_stamp ^ 0xdead_beef)),
        );
        assert_ne!(bvh_new, bvh_stamp);
        assert_eq!(
            cache.get_with_stamp(10, gfx, gfx_stamp).unwrap(),
            Some(b"gfx".to_vec())
        );
        assert_eq!(cache.get_with_stamp(20, bvh, bvh_new).unwrap(), None);
    }

    #[test]
    fn lookup_validates_the_entry_against_this_build() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        let gfx = features();
        let bvh = gfx | ShaderFeatures::BVH_RAYTRACING;
        cache
            .insert_with_stamp(10, gfx, compute_compiler_stamp(gfx), b"gfx".to_vec())
            .unwrap();
        cache
            .insert_with_stamp(20, bvh, compute_compiler_stamp(bvh), b"bvh".to_vec())
            .unwrap();
        cache.flush().unwrap();
        // The caller does not know the mask a shader will use before
        // translating it: it passes what this build supports.
        let supported = ShaderFeatures::all();
        assert_eq!(cache.get(10, supported).unwrap(), Some(b"gfx".to_vec()));
        assert_eq!(cache.get(20, supported).unwrap(), Some(b"bvh".to_vec()));
        // A build that dropped BVH cannot serve the BVH translation...
        let without_bvh = ShaderFeatures::all() - ShaderFeatures::BVH_RAYTRACING;
        assert_eq!(cache.get(20, without_bvh).unwrap(), None);
        // ...while the plain graphics one stays a hit.
        assert_eq!(cache.get(10, without_bvh).unwrap(), Some(b"gfx".to_vec()));
    }

    #[test]
    fn prune_stale_drops_only_entries_this_build_cannot_serve() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        let gfx = features();
        let bvh = gfx | ShaderFeatures::BVH_RAYTRACING;
        cache
            .insert_with_stamp(10, gfx, compute_compiler_stamp(gfx), b"gfx".to_vec())
            .unwrap();
        // A stamp no module version produces: a translation of another build.
        cache
            .insert_with_stamp(20, bvh, compute_compiler_stamp(bvh) ^ 1, b"old".to_vec())
            .unwrap();
        cache.flush().unwrap();

        let outcome = cache.prune_stale().unwrap().expect("a prune");
        assert_eq!(outcome.entries_kept, 1);
        assert_eq!(
            cache.get(10, ShaderFeatures::all()).unwrap(),
            Some(b"gfx".to_vec())
        );
        assert_eq!(cache.get(20, ShaderFeatures::all()).unwrap(), None);
        cache.shutdown().unwrap();
    }

    #[test]
    fn a_changed_module_invalidates_only_the_entries_that_used_it() {
        let gfx = features();
        let bvh = gfx | ShaderFeatures::BVH_RAYTRACING;
        let entry = |mask: ShaderFeatures| PakEntry {
            feature_mask: mask.bits(),
            compiler_stamp: compute_compiler_stamp(mask),
            ..PakEntry::default()
        };
        let supported = ShaderFeatures::all();
        let bvh_changed = Some((ShaderFeatures::BVH_RAYTRACING, 0x1234_5678));
        assert!(entry_is_valid_with_override(&entry(gfx), supported, bvh_changed));
        assert!(!entry_is_valid_with_override(&entry(bvh), supported, bvh_changed));
    }

    #[test]
    fn cache_key_folds_all_three_inputs() {
        let base = cache_key(1, 2, 3);
        assert_ne!(base, cache_key(4, 2, 3));
        assert_ne!(base, cache_key(1, 4, 3));
        assert_ne!(base, cache_key(1, 2, 4));
        assert_eq!(base, cache_key(1, 2, 3));
    }

    #[test]
    fn get_into_matches_get_reuses_the_buffer_and_clears_on_miss() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        let payload: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        cache.insert(1, features(), payload).unwrap();
        cache.insert(2, features(), b"two".to_vec()).unwrap();

        // Pending entry: the same bytes as `get`.
        let expected = cache.get(1, features()).unwrap().unwrap();
        let mut out = Vec::new();
        cache.get_into(1, features(), &mut out).unwrap();
        assert_eq!(out, expected);

        cache.flush().unwrap();

        // Mapped entry: still the same bytes, into the same allocation.
        let expected = cache.get(1, features()).unwrap().unwrap();
        let capacity = out.capacity();
        let pointer = out.as_ptr();
        cache.get_into(1, features(), &mut out).unwrap();
        assert_eq!(out, expected);
        assert_eq!(out.capacity(), capacity, "a hit must reuse the buffer");
        assert_eq!(out.as_ptr(), pointer, "a hit must not reallocate the buffer");

        // A miss clears the buffer but keeps its allocation for the next hit.
        cache.get_into(99, features(), &mut out).unwrap();
        assert!(out.is_empty(), "a miss must clear the output");
        assert_eq!(out.capacity(), capacity, "a miss must not drop the buffer");
    }

    #[test]
    fn lookup_into_with_a_stamp_matches_get_with_stamp() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        let gfx = features();
        let stamp = compute_compiler_stamp(gfx);
        cache
            .insert_with_stamp(10, gfx, stamp, b"gfx".to_vec())
            .unwrap();
        cache.flush().unwrap();

        let mut out = Vec::new();
        assert!(cache.lookup_into(10, gfx, Some(stamp), &mut out).unwrap());
        assert_eq!(
            out,
            cache.get_with_stamp(10, gfx, stamp).unwrap().unwrap()
        );

        out.extend_from_slice(b"stale");
        assert!(!cache.lookup_into(10, gfx, Some(stamp ^ 1), &mut out).unwrap());
        assert!(out.is_empty());
        assert_eq!(cache.get_with_stamp(10, gfx, stamp ^ 1).unwrap(), None);
    }

    /// Writes a `.pak` image with `entries` describing the payload bytes at
    /// offset 0.
    fn write_raw_pak(path: &Path, payload: &[u8], entries: &[PakEntry]) {
        let toc = pak_format::serialize_toc(entries);
        let footer = pak_format::PakFooter::new(
            entries.len() as u32,
            payload.len() as u64,
            toc.len() as u64,
            0,
        );
        let mut bytes = payload.to_vec();
        bytes.extend_from_slice(&toc);
        bytes.extend_from_slice(&footer.to_bytes());
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn an_out_of_bounds_entry_is_a_forgotten_miss_not_an_error() {
        let dir = TempDir::new();
        let payload = b"inside";
        let entry = PakEntry {
            key: 7,
            compiler_stamp: compute_compiler_stamp(ShaderFeatures::empty()),
            data_offset: 4096, // past the end of this file
            compressed_size: payload.len() as u32,
            uncompressed_size: payload.len() as u32,
            compression: COMPRESSION_NONE,
            ..PakEntry::default()
        };
        write_raw_pak(&dir.pak(), payload, &[entry]);
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        assert_eq!(cache.get(7, ShaderFeatures::all()).unwrap(), None);
        assert_eq!(cache.stats().misses, 1);
        assert!(
            cache.entry_record(7).is_none(),
            "the corrupt entry is forgotten"
        );
        // The next lookup misses without reading the file again.
        assert_eq!(cache.get(7, ShaderFeatures::all()).unwrap(), None);
        assert_eq!(cache.stats().misses, 2);
        cache.shutdown().unwrap();
    }

    #[test]
    fn an_undecodable_lz4_entry_is_a_miss_not_an_error() {
        let dir = TempDir::new();
        // A size prefix of 8 followed by a truncated block: the header
        // parses, the block does not.
        let stored: Vec<u8> = [8u32.to_le_bytes().as_slice(), &[0xF0]].concat();
        let entry = PakEntry {
            key: 9,
            compiler_stamp: compute_compiler_stamp(ShaderFeatures::empty()),
            data_offset: 0,
            compressed_size: stored.len() as u32,
            uncompressed_size: 8,
            compression: COMPRESSION_LZ4,
            ..PakEntry::default()
        };
        write_raw_pak(&dir.pak(), &stored, &[entry]);
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        assert_eq!(cache.get(9, ShaderFeatures::all()).unwrap(), None);
        assert_eq!(cache.stats().misses, 1);
        assert!(cache.entry_record(9).is_none());
        cache.shutdown().unwrap();
    }

    #[test]
    fn an_lz4_size_prefix_that_lies_about_the_entry_is_a_miss() {
        let dir = TempDir::new();
        let payload = vec![0x42; 1024];
        // A valid block under a prefix larger than the payload: without the
        // check the buffer would be resized to the untrusted size and the
        // read would still succeed (the block writes fewer bytes).
        let mut stored = lz4_flex::compress_prepend_size(&payload);
        let lying = (payload.len() as u32 + 4096).to_le_bytes();
        stored[..4].copy_from_slice(&lying);
        let entry = PakEntry {
            key: 10,
            compiler_stamp: compute_compiler_stamp(ShaderFeatures::empty()),
            data_offset: 0,
            compressed_size: stored.len() as u32,
            uncompressed_size: payload.len() as u32,
            compression: COMPRESSION_LZ4,
            ..PakEntry::default()
        };
        write_raw_pak(&dir.pak(), &stored, &[entry]);
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        assert_eq!(cache.get(10, ShaderFeatures::all()).unwrap(), None);
        assert_eq!(cache.stats().misses, 1);
        assert!(cache.entry_record(10).is_none(), "the corrupt entry is forgotten");
        cache.shutdown().unwrap();
    }

    #[test]
    fn a_truncated_index_on_refresh_starts_empty() {
        let dir = TempDir::new();
        let cache = VfsShaderCache::open(dir.pak()).unwrap();
        // A footer claiming three entries over an index holding one:
        // `open_toc` reports TocTruncated.
        let toc = pak_format::serialize_toc(&[PakEntry {
            key: 1,
            ..PakEntry::default()
        }]);
        let footer = pak_format::PakFooter::new(3, 0, toc.len() as u64, 0);
        let mut bytes = toc;
        bytes.extend_from_slice(&footer.to_bytes());
        std::fs::write(dir.pak(), bytes).unwrap();
        cache.refresh().unwrap();
        assert_eq!(cache.stats().entries, 0);
        assert_eq!(cache.get(1, ShaderFeatures::all()).unwrap(), None);
        cache.shutdown().unwrap();
    }

    #[test]
    fn busy_lock_opens_read_only_verifies_crc32_and_refuses_writes() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let writer = VfsShaderCache::open(&pak).unwrap();
        assert!(writer.is_writable());
        assert_eq!(shader_cache_is_writable(&pak), Some(true));

        let compressible: Vec<u8> = b"float4 main() : SV_Target { return 1.0; }\n".repeat(40);
        let tiny = b"raw".to_vec();
        writer.insert(1, features(), compressible.clone()).unwrap();
        writer.insert(2, features(), tiny.clone()).unwrap();
        writer.flush().unwrap();

        // While `writer` still owns `<pak>.lock`, a second opener falls back to
        // lock-free read-only mode instead of failing or forcing loose files.
        let reader = VfsShaderCache::open(&pak).unwrap();
        assert!(!reader.is_writable());
        assert_eq!(shader_cache_is_writable(&pak), Some(false));
        assert_eq!(reader.get(1, ShaderFeatures::all()).unwrap(), Some(compressible.clone()));
        assert_eq!(reader.get(2, ShaderFeatures::all()).unwrap(), Some(tiny.clone()));
        let mut buf = Vec::new();
        reader.get_into(1, ShaderFeatures::all(), &mut buf).unwrap();
        assert_eq!(buf, compressible);
        assert!(reader.stats().crc32_checks >= 3);
        assert_eq!(reader.stats().crc32_failures, 0);

        // Writes and flush are rejected with Busy rather than mutating disk.
        assert!(matches!(
            reader.insert(3, features(), b"nope".to_vec()),
            Err(VfsError::Busy { .. })
        ));
        assert!(matches!(
            reader.try_insert(3, features(), b"nope".to_vec()),
            Err(VfsError::Busy { .. })
        ));
        assert!(matches!(reader.flush(), Err(VfsError::Busy { .. })));

        // A corrupt payload byte in the read-only store fails CRC32 and misses.
        let mut corrupt_dir = TempDir::new();
        let mut entry = PakEntry {
            key: 42,
            compiler_stamp: compute_compiler_stamp(features()),
            feature_mask: features().bits(),
            data_offset: 0,
            compressed_size: 4,
            uncompressed_size: 4,
            compression: COMPRESSION_NONE,
            ..PakEntry::default()
        };
        entry.set_crc32(pak_format::payload_crc32(b"good"));
        write_raw_pak(&corrupt_dir.pak(), b"evil", &[entry]);
        let ro_corrupt = VfsShaderCache::open_read_only(corrupt_dir.pak()).unwrap();
        assert_eq!(ro_corrupt.get(42, ShaderFeatures::all()).unwrap(), None);
        assert_eq!(ro_corrupt.stats().crc32_failures, 1);
        assert!(ro_corrupt.entry_record(42).is_none());
        let _ = &mut corrupt_dir;

        reader.shutdown().unwrap();
        writer.shutdown().unwrap();
    }

    #[test]
    fn transient_lock_contention_retries_and_opens_writable() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let first = VfsShaderCache::open(&pak).unwrap();
        first.insert(7, features(), b"warm".to_vec()).unwrap();
        first.flush().unwrap();

        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                first.shutdown().unwrap();
            });
            let second = VfsShaderCache::open(&pak).unwrap();
            assert!(
                second.is_writable(),
                "transient lock holder released within retry window"
            );
            assert_eq!(second.get(7, ShaderFeatures::all()).unwrap(), Some(b"warm".to_vec()));
            second.shutdown().unwrap();
        });
    }

    #[test]
    fn flush_shader_caches_persists_tail_batch_and_auto_vacuums() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let cache = VfsShaderCache::open(&pak).unwrap();

        // Fewer than BATCH_MAX_ENTRIES (32): stays in pending/writer buffer
        // until flushed explicitly via `flush_shader_caches()`.
        for i in 0..5u64 {
            cache
                .insert(100 + i, features(), vec![(i as u8) + 1; 128])
                .unwrap();
        }
        assert!(flush_shader_caches().unwrap() >= 1);

        let ro = VfsShaderCache::open_read_only(&pak).unwrap();
        for i in 0..5u64 {
            assert_eq!(
                ro.get(100 + i, ShaderFeatures::all()).unwrap(),
                Some(vec![(i as u8) + 1; 128])
            );
        }
        drop(ro);

        // Overwrite one key with incompressible data across several batches so
        // dead bytes exceed 25% of the file, then verify `flush_shader_caches`
        // compacts the file automatically.
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next_blob = |len: usize| -> Vec<u8> {
            let mut out = Vec::with_capacity(len);
            while out.len() < len {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                out.extend_from_slice(&seed.to_le_bytes());
            }
            out.truncate(len);
            out
        };
        let last_payload = next_blob(32 * 1024);
        for round in 0..40u64 {
            let payload = if round == 39 {
                last_payload.clone()
            } else {
                next_blob(32 * 1024)
            };
            cache.insert(999, features(), payload).unwrap();
        }
        // Let the background periodic batch write land before our durable flush.
        std::thread::sleep(Duration::from_millis(600));
        let size_before = std::fs::metadata(&pak).unwrap().len();
        flush_shader_caches().unwrap();
        let size_after = std::fs::metadata(&pak).unwrap().len();
        assert!(
            size_after < size_before,
            "auto-vacuum via flush_shader_caches should shrink dead bytes ({size_before} -> {size_after})"
        );
        assert_eq!(cache.get(999, ShaderFeatures::all()).unwrap(), Some(last_payload));
        cache.shutdown().unwrap();
    }

    #[test]
    fn auto_settle_bounds_pending_entries_during_bulk_writes() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let cache = VfsShaderCache::open(&pak).unwrap();

        let total = (SHADER_SETTLE_PENDING_THRESHOLD + 256) as u64;
        for i in 0..total {
            cache
                .insert(10_000 + i, features(), format!("shader-{i}").into_bytes())
                .unwrap();
            if i == SHADER_SETTLE_PENDING_THRESHOLD as u64 {
                // Give the background writer a moment to commit earlier batches
                // so subsequent inserts observe a higher flush counter.
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let stats = cache.stats();
        assert!(
            stats.pending < total as usize,
            "pending entries should settle as batches publish (pending={}, total={total})",
            stats.pending
        );
        cache.flush().unwrap();
        for i in [0, total / 2, total - 1] {
            assert_eq!(
                cache.get(10_000 + i, ShaderFeatures::all()).unwrap(),
                Some(format!("shader-{i}").into_bytes())
            );
        }
        cache.shutdown().unwrap();
    }

    #[test]
    fn vfs_store_byte_threshold_settles_large_driver_blobs_and_overwrites() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let store = VfsStore::open(&pak).unwrap();

        // Simulate 160 large Intel Arc `zebin` PSO blobs (256 KiB each = 40 MiB > 32 MiB threshold),
        // including overwrites on key 1, without ever calling `flush()` manually.
        let blob = vec![0x5Au8; 256 * 1024];
        store.insert(1, 2, [0, 0], vec![0x11; 1024]).unwrap();
        for i in 0..160u64 {
            let mut b = blob.clone();
            b[0..8].copy_from_slice(&i.to_le_bytes());
            store.insert(50_000 + i, 2, [0, 0], b).unwrap();
            if i == 128 {
                std::thread::sleep(Duration::from_millis(120));
            }
        }
        store.insert(1, 2, [0, 0], vec![0x22; 2048]).unwrap();
        let stats = store.stats();
        assert!(
            stats.pending < 161,
            "raw VfsStore should auto-settle large PSO blobs by byte threshold (pending={})",
            stats.pending
        );
        store.flush().unwrap();
        let entry1 = store.entry(1).expect("overwritten key 1 present");
        assert_eq!(store.read(1, &entry1).unwrap(), Some(vec![0x22; 2048]));
        store.shutdown().unwrap();
    }

    #[test]
    fn read_only_store_recovers_torn_tail_footer() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let cache = VfsShaderCache::open(&pak).unwrap();
        // Use large enough first-batch payloads so the old TOC/footer stays
        // below the 25% auto-vacuum threshold when the second batch flushes.
        let payload1: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(31) ^ (i >> 3)) as u8).collect();
        cache.insert(1, features(), payload1.clone()).unwrap();
        cache.flush().unwrap();
        cache.insert(2, features(), b"second-batch".to_vec()).unwrap();
        cache.flush().unwrap();
        cache.shutdown().unwrap();

        // Truncate inside the second footer so the read-only scanner must walk
        // backwards to the first intact footer.
        let len = std::fs::metadata(&pak).unwrap().len();
        let file = std::fs::OpenOptions::new().write(true).open(&pak).unwrap();
        file.set_len(len - (FOOTER_SIZE as u64 / 2)).unwrap();
        drop(file);

        let ro = VfsShaderCache::open_read_only(&pak).unwrap();
        assert_eq!(ro.get(1, ShaderFeatures::all()).unwrap(), Some(payload1));
        assert_eq!(ro.get(2, ShaderFeatures::all()).unwrap(), None);
    }

    #[test]
    fn a_reported_length_the_file_does_not_serve_is_not_mapped() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let cache = VfsShaderCache::open(&pak).unwrap();
        cache.insert(1, features(), b"payload".to_vec()).unwrap();
        cache.flush().unwrap();
        cache.shutdown().unwrap();

        let file = std::fs::File::open(&pak).unwrap();
        let len = file.metadata().unwrap().len();
        // The mount claims a length it does not serve (its stat changed under
        // a growing file): nothing is mapped, so nothing can fault.
        assert!(map_claimed(&file, len + (1 << 20)).unwrap().is_none());
        let map = map_claimed(&file, len).unwrap().expect("the served length maps");
        assert_eq!(map.len() as u64, len);
    }

    #[cfg(unix)]
    #[test]
    fn refresh_after_a_truncated_pak_keeps_running() {
        let dir = TempDir::new();
        let pak = dir.pak();
        let cache = VfsShaderCache::open(&pak).unwrap();
        cache.insert(7, features(), b"before".to_vec()).unwrap();
        cache.flush().unwrap();
        // Cut the footer and TOC away under the store's mapping, as an
        // external truncation would (the writer itself never truncates).
        // Windows refuses this while the section is mapped (os error 1224),
        // so the case only exists where a mapping can outlive a truncation.
        let len = std::fs::metadata(&pak).unwrap().len();
        let file = std::fs::OpenOptions::new().write(true).open(&pak).unwrap();
        file.set_len(len / 2).unwrap();
        drop(file);
        // Must not fault or panic: no intact footer, so the mapping is empty.
        cache.refresh().unwrap();
        cache.shutdown().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::{Cache, CacheKey};
    use crate::Converter;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Reverses its input, counting the runs; fails on an empty input.
    struct Reverse {
        id: &'static str,
        version: u32,
        runs: AtomicUsize,
    }

    impl Reverse {
        fn new(id: &'static str, version: u32) -> Self {
            Reverse {
                id,
                version,
                runs: AtomicUsize::new(0),
            }
        }

        fn runs(&self) -> usize {
            self.runs.load(Ordering::Relaxed)
        }
    }

    impl Converter for Reverse {
        fn id(&self) -> &'static str {
            self.id
        }

        fn version(&self) -> u32 {
            self.version
        }

        fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
            self.runs.fetch_add(1, Ordering::Relaxed);
            anyhow::ensure!(!input.is_empty(), "nothing to reverse");
            Ok(input.iter().rev().copied().collect())
        }
    }

    /// A fresh cache root outside the source tree, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("larp-cache-{name}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Every file below `dir`, relative to it.
    fn files(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(next) = pending.pop() {
            for entry in std::fs::read_dir(&next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.push(path.strip_prefix(dir).unwrap().to_path_buf());
                }
            }
        }
        found
    }

    #[test]
    fn the_key_depends_on_the_converter_its_version_and_the_input() {
        let key = CacheKey::new(&Reverse::new("a", 1), b"input");
        assert_eq!(key, CacheKey::for_version("a", 1, b"input"));
        assert_eq!(key.0, blake3::hash(b"a\0\x01\0\0\0input"));
        assert_eq!(key, CacheKey::new(&Reverse::new("a", 1), b"input"));
        assert_ne!(key, CacheKey::new(&Reverse::new("b", 1), b"input"));
        assert_ne!(key, CacheKey::new(&Reverse::new("a", 2), b"input"));
        assert_ne!(key, CacheKey::new(&Reverse::new("a", 1), b"inpu"));
        // The id ends where the input begins.
        assert_ne!(
            CacheKey::new(&Reverse::new("ab", 1), b""),
            CacheKey::new(&Reverse::new("a", 1), b"b")
        );
        assert_eq!(key.to_hex().len(), 64);
    }

    #[test]
    fn failed_rename_cleans_up_and_the_next_store_can_publish() {
        let scratch = Scratch::new("rename");
        let cache = Cache::open(&scratch.0).unwrap();
        let reverse = Reverse::new("reverse", 1);
        let key = CacheKey::new(&reverse, b"input");
        let path = cache.path_for(&key);
        std::fs::create_dir_all(&path).unwrap();
        assert!(cache.get_or_convert(&reverse, b"input").is_err());
        assert!(files(&scratch.0).is_empty());
        std::fs::remove_dir(&path).unwrap();
        cache.store(&key, b"tupni").unwrap();
        assert_eq!(cache.get_or_convert(&reverse, b"input").unwrap(), path);
        assert_eq!(reverse.runs(), 1);
        assert_eq!(std::fs::read(path).unwrap(), b"tupni");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_destination_only_counts_as_published_for_identical_bytes() {
        use std::os::windows::fs::OpenOptionsExt;

        let scratch = Scratch::new("locked");
        let cache = Cache::open(&scratch.0).unwrap();
        let key = CacheKey::for_version("reverse", 1, b"input");
        cache.store(&key, b"tupni").unwrap();
        let path = cache.path_for(&key);
        let _reader = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ without FILE_SHARE_DELETE
            .open(&path)
            .unwrap();
        cache.store(&key, b"tupni").unwrap();
        assert!(cache.store(&key, b"other").is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"tupni");
        assert_eq!(files(&scratch.0).len(), 1);
    }

    #[test]
    fn an_output_is_stored_under_its_key_and_converted_once() {
        let scratch = Scratch::new("once");
        let cache = Cache::open(&scratch.0).unwrap();
        let reverse = Reverse::new("reverse", 1);

        let path = cache.get_or_convert(&reverse, b"abc").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"cba");
        let hex = CacheKey::new(&reverse, b"abc").to_hex();
        assert_eq!(path, scratch.0.join(&hex[..2]).join(&hex[2..]));
        assert_eq!(path, cache.path_for(&CacheKey::new(&reverse, b"abc")));

        assert_eq!(cache.get_or_convert(&reverse, b"abc").unwrap(), path);
        assert_eq!(reverse.runs(), 1, "the second call is a hit");

        let other = cache.get_or_convert(&reverse, b"abd").unwrap();
        assert_ne!(other, path);
        assert_eq!(std::fs::read(&other).unwrap(), b"dba");
        // A new version converts again and leaves the old output alone.
        let newer = Reverse::new("reverse", 2);
        assert_ne!(cache.get_or_convert(&newer, b"abc").unwrap(), path);
        assert_eq!(newer.runs(), 1);
        assert_eq!(
            files(&scratch.0).len(),
            3,
            "outputs only, no temporary files"
        );
    }

    #[test]
    fn a_failed_conversion_stores_nothing_and_is_tried_again() {
        let scratch = Scratch::new("failed");
        let cache = Cache::open(&scratch.0).unwrap();
        let reverse = Reverse::new("reverse", 7);

        let error = cache.get_or_convert(&reverse, b"").unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "converter reverse v7: nothing to reverse"
        );
        assert!(cache.get_or_convert(&reverse, b"").is_err());
        assert_eq!(reverse.runs(), 2);
        assert_eq!(files(&scratch.0), Vec::<PathBuf>::new());
    }

    #[test]
    fn an_empty_output_is_a_hit_too() {
        struct Nothing(AtomicUsize);
        impl Converter for Nothing {
            fn id(&self) -> &'static str {
                "nothing"
            }
            fn version(&self) -> u32 {
                0
            }
            fn convert(&self, _: &[u8]) -> anyhow::Result<Vec<u8>> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(Vec::new())
            }
        }
        let scratch = Scratch::new("empty");
        let cache = Cache::open(&scratch.0).unwrap();
        let nothing = Nothing(AtomicUsize::new(0));
        let path = cache.get_or_convert(&nothing, b"x").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        assert_eq!(cache.get_or_convert(&nothing, b"x").unwrap(), path);
        assert_eq!(nothing.0.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn threads_converting_the_same_input_all_get_the_whole_output() {
        let scratch = Scratch::new("threads");
        let cache = Cache::open(&scratch.0).unwrap();
        let reverse = Reverse::new("reverse", 1);
        let input: Vec<_> = (0..=255u8).cycle().take(1 << 16).collect();
        let expected: Vec<_> = input.iter().rev().copied().collect();
        let start = std::sync::Barrier::new(8);

        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    let path = cache.get_or_convert(&reverse, &input).unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), expected);
                });
            }
        });
        assert_eq!(files(&scratch.0).len(), 1);
    }

    #[test]
    fn a_cache_inside_the_source_tree_is_refused_and_not_created() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("larp-cache-test-refused");
        assert!(Cache::open(&root).is_err());
        assert!(!root.exists());
    }
}
