//! The decoded-result store: the bytes a BCPack request with a file source
//! decoded to, kept across runs so that the same request again is a read
//! of the store and a copy, with no inflate and no BCPack decode.
//!
//! An entry is keyed by what decides its bytes: the file as the title
//! opened it (its path, size and modification time), the source offset and
//! size, the size between the zlib and BCPack stages (with zlib), the
//! options' decoding bits and the destination size. A request from a
//! memory source is never served, and a decode that failed is never
//! stored.
//!
//! The entries live in one VODKAPAK file, `cache.pak`, in `dstorage` of the
//! cache, read and written through `larp_pipeline`'s VFS ([`VfsStore`]): the
//! writer compresses each entry with LZ4 (storing it as-is when that is not
//! smaller) and the table of contents keeps a CRC-32 of the uncompressed
//! payload, checked on every read. [`VfsStore`] keys entries by a `u64`, so
//! the 48-byte request key is folded to one for the table of contents; the
//! full key, the file path and the store's identity stay inside the payload
//! record, and a read checks all of them (and the record's own CRC-32s)
//! before serving it: two keys sharing a fold, or a record of another
//! decoder, are a miss, never wrong decoded bytes.
//!
//! The store's identity is the BLAKE3 of the store's format, the BCPack
//! decoder's source and tables, and its BC7 reading mode. A record of
//! another identity is not served.
//!
//! The loose files of the layout before the `.pak`, `data.bin` (records:
//! magic, path length, key, path, decoded bytes) and `index.bin` (one fixed
//! record per entry: key, data offset, path and decoded lengths, decoded
//! CRC-32, record CRC-32), both headed by the store's magic and identity,
//! stay readable: when their header identity is this build's they are
//! imported into the `.pak` at the first open, bounded through the VFS
//! writer, a record already held (or of the `.pak` identity) skipped and a
//! corrupt one counted and left. They are only read: never modified,
//! renamed or removed.
//!
//! Entries are written by one thread from a queue of at most 256 MiB of
//! decoded bytes; a result that does not fit is not stored (counted). The
//! store stops taking entries at `LARP_DSTORAGE_CACHE_GB` of file (256 by
//! default).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use larp_pipeline::VfsStore;
use larp_pipeline::pak_format::PakEntry;
use larp_pipeline::vfs_writer::VfsError;

#[cfg(test)]
use super::scratch::RETAIN_CAP;
use super::scratch::effective_retain_cap;
use super::{BCPACK, MEMORY_SOURCE, Request, ZLIB};

/// `LARP_DSTORAGE_CACHE_CHECK=1`, diagnostics builds: a hit is decoded
/// as well and the two compared.
pub(crate) fn check() -> bool {
    static CHECK: OnceLock<bool> = OnceLock::new();
    cfg!(feature = "diagnostics")
        && *CHECK
            .get_or_init(|| std::env::var_os("LARP_DSTORAGE_CACHE_CHECK").is_some_and(|v| v == "1"))
}

/// The identity header of the loose files.
const MAGIC: &[u8; 16] = b"larp dstorage\0\0\0";
/// What a key means in the identity: a change to it makes old entries stale.
const FORMAT: u32 = 1;
/// Magic and identity.
const HEADER: u64 = 48;
const KEY: usize = 48;
/// Key, data offset, path length, decoded length, decoded CRC, own CRC.
const INDEX_RECORD: usize = KEY + 8 + 4 + 4 + 4 + 4;
const RECORD_MAGIC: u32 = u32::from_le_bytes(*b"LDSR");
/// Magic, path length, key: the head of a loose data record.
const LEGACY_HEAD: usize = 4 + 4 + KEY;
/// The longest path a loose record may hold: a damaged length must not
/// allocate the file's whole size.
const MAX_PATH: usize = 64 << 10;

/// The owner `.pak` in the store's folder, beside the loose files.
const PAK: &str = "cache.pak";
/// The kind byte of the store's entries in the `.pak` (its own: not a shader
/// or a pipeline blob).
const KIND_DSTORAGE: u8 = 2;

/// A `.pak` record: magic, record format, path length, key, identity,
/// decoded CRC-32, path, decoded bytes, record CRC-32.
const PAK_RECORD_MAGIC: u32 = RECORD_MAGIC;
const PAK_RECORD_FORMAT: u32 = 2;
/// Magic, format, path length, key, identity, decoded CRC.
const PAK_HEAD: usize = 4 + 4 + 4 + KEY + 32 + 4;
/// The record CRC at the end.
const PAK_TAIL: usize = 4;
/// The metadata words an entry carries: the identity folded to a `u64`, and
/// the record format.
const META_FORMAT: u64 = PAK_RECORD_FORMAT as u64;

/// Decoded bytes waiting for the writer.
const QUEUE_BYTES: u64 = 256 << 20;
const DEFAULT_CAP_GB: u64 = 256;
/// Maximum entries and payload bytes coalesced into one queue batch.
const WRITE_BATCH_MAX: usize = 32;
const WRITE_BATCH_BYTES: usize = 16 << 20;
/// Bytes handed to the VFS writer between flushes: a flush publishes the
/// entries (dropping the writer's copies of queued payloads) so the import
/// and the writer stay bounded.
const FLUSH_BYTES: u64 = 64 << 20;
/// Loose index records read per chunk when loading `index.bin` (~64 KiB).
const INDEX_CHUNK_RECORDS: usize = (64 << 10) / INDEX_RECORD;

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

/// Once installed in STORE, the store is being read, serving, or failed
/// to open (nothing served or stored).
const LOADING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;

// Counts since the last report and the current end of the `.pak`.
static HITS: AtomicU64 = AtomicU64::new(0);
static HIT_BYTES: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static BAD: AtomicU64 = AtomicU64::new(0);
static MEMORY: AtomicU64 = AtomicU64::new(0);
static UNREADY: AtomicU64 = AtomicU64::new(0);
static UNKNOWN_FILE: AtomicU64 = AtomicU64::new(0);
static STORED: AtomicU64 = AtomicU64::new(0);
static STORED_BYTES: AtomicU64 = AtomicU64::new(0);
static DUPLICATES: AtomicU64 = AtomicU64::new(0);
static CHECKED: AtomicU64 = AtomicU64::new(0);
static DIFFERENT: AtomicU64 = AtomicU64::new(0);
static DATA_END: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

type IndexMap = HashMap<Key, Loc, BuildHasherDefault<KeyHasher>>;

struct Store {
    dir: PathBuf,
    cap: u64,
    /// This build's identity, fixed when the store is made.
    identity: [u8; 32],
    /// Its fold, the `.pak` metadata word.
    identity_fold: u64,
    state: AtomicU8,
    /// The `.pak`, once the loader has opened it.
    vfs: OnceLock<Arc<VfsStore>>,
    /// Keys handed to the writer in this run (queued or already on disk
    /// with this identity), so a stale record of another identity is
    /// replaced instead of mistaken for a duplicate.
    written: Mutex<HashSet<u64>>,
    #[cfg(test)]
    checksummed_bytes: AtomicU64,
    queue: Mutex<VecDeque<Entry>>,
    wake: Condvar,
    writing: AtomicBool,
    full: AtomicBool,
    pending: AtomicU64,
    dropped: AtomicU64,
    over_cap: AtomicU64,
}

impl Store {
    fn new(dir: &Path, cap: u64) -> Self {
        Self::with_identity(dir, cap, identity())
    }

    fn with_identity(dir: &Path, cap: u64, identity: [u8; 32]) -> Self {
        Self {
            dir: dir.to_path_buf(),
            cap,
            identity_fold: identity_fold(&identity),
            identity,
            state: AtomicU8::new(LOADING),
            vfs: OnceLock::new(),
            written: Mutex::new(HashSet::new()),
            #[cfg(test)]
            checksummed_bytes: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            writing: AtomicBool::new(true),
            full: AtomicBool::new(false),
            pending: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            over_cap: AtomicU64::new(0),
        }
    }

    fn vfs(&self) -> Option<&VfsStore> {
        self.vfs.get().map(Arc::as_ref)
    }

    /// Whether this run already holds `key` with the current identity.
    fn holds(&self, key: &Key) -> bool {
        self.vfs().is_some_and(|vfs| self.holds_in(vfs, key))
    }

    /// [`Self::holds`] against a `.pak` not yet installed in `self` (the
    /// import runs before the loader publishes it).
    fn holds_in(&self, vfs: &VfsStore, key: &Key) -> bool {
        let pak = pak_key(key);
        if self
            .written
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&pak)
        {
            return true;
        }
        vfs.entry(pak).is_some_and(|entry| {
            entry.feature_mask == self.identity_fold && entry.compiler_stamp == META_FORMAT
        })
    }

    /// Forgets a record this run found damaged: never another key's record.
    fn evict(&self, key: &Key) {
        let pak = pak_key(key);
        self.written
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pak);
        if let Some(vfs) = self.vfs() {
            vfs.forget(pak);
        }
    }

    fn payload_crc(&self, bytes: &[u8]) -> u32 {
        #[cfg(test)]
        self.checksummed_bytes
            .fetch_add(bytes.len() as u64, Relaxed);
        zlib_rs::crc32::crc32(0, bytes)
    }

    fn stop_writing(&self) {
        // Serialize closure with put's last admission check. Free potentially
        // large payloads only after releasing the queue lock.
        let discarded = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.writing.store(false, Release);
            std::mem::take(&mut *queue)
        };
        drop(discarded);
    }

    fn fail_startup(&self) {
        self.stop_writing();
        self.state.store(FAILED, Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Loc {
    offset: u64,
    path_len: u32,
    len: u32,
    crc: u32,
}

impl Loc {
    fn record_len(&self) -> u64 {
        (LEGACY_HEAD + self.path_len as usize + self.len as usize) as u64
    }
}

struct Entry {
    key: Key,
    path: Box<str>,
    bytes: Kept,
}

static STORE: OnceLock<Store> = OnceLock::new();

fn parse_cap_bytes(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_CAP_GB)
        .saturating_mul(1 << 30)
}

/// Keeps decoded results in `dir` (a folder of the cache) across runs. The
/// store is read on a thread of its own; until it is, nothing is served.
pub(crate) fn open(dir: PathBuf) {
    let cap = parse_cap_bytes(std::env::var("LARP_DSTORAGE_CACHE_GB").ok().as_deref());
    let store = Store::new(&dir, cap);
    if STORE.set(store).is_err() {
        return;
    }
    let Some(store) = STORE.get() else { return };
    let started = std::thread::Builder::new()
        .name("dstorage store".into())
        .spawn(move || match load(store) {
            Ok(vfs) => {
                let _ = store.vfs.set(Arc::clone(&vfs));
                store.state.store(READY, Release);
                write(store, vfs);
            }
            Err(error) => {
                store.fail_startup();
                tracing::warn!(dir = %store.dir.display(), %error, "dstorage store: cannot be opened; nothing is stored or served");
            }
        });
    if started.is_err() {
        store.fail_startup();
    }
}

/// The store's identity: its format and the decoder (its source and
/// tables), which fix an entry's bytes. A change to what a key means or
/// to the stages before the decoder (`super::unpacked_source`) raises
/// [`FORMAT`].
fn identity() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&FORMAT.to_le_bytes());
    for part in larp_formats::bcpack::IDENTITY {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    // the A/B switch changes what the decoder writes for BC7
    hash.update(&[u8::from(larp_formats::bcpack::old_bc7_reading())]);
    *hash.finalize().as_bytes()
}

fn identity_fold(identity: &[u8; 32]) -> u64 {
    let mut hasher = KeyHasher::default();
    hasher.write(identity);
    hasher.finish()
}

/// The 48-byte request key folded to the `.pak`'s `u64` map key.
fn pak_key(key: &Key) -> u64 {
    let mut hasher = KeyHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

/// The identity header of the loose files.
fn header(identity: &[u8; 32]) -> [u8; HEADER as usize] {
    let mut header = [0u8; HEADER as usize];
    header[..MAGIC.len()].copy_from_slice(MAGIC);
    header[MAGIC.len()..].copy_from_slice(identity);
    header
}

fn file_len(vfs: &VfsStore) -> u64 {
    std::fs::metadata(vfs.path())
        .map(|meta| meta.len())
        .unwrap_or(0)
}

pub(super) fn read_all_at(
    file: &std::fs::File,
    mut out: &mut [u8],
    mut at: u64,
) -> std::io::Result<()> {
    while !out.is_empty() {
        match file.seek_read(out, at)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                out = &mut out[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

/// Opens the owner `.pak` and imports the loose files of the earlier layout.
fn load(store: &Store) -> Result<Arc<VfsStore>, Box<dyn std::error::Error + Send + Sync>> {
    let vfs = Arc::new(VfsStore::open(store.dir.join(PAK))?);
    let imported = import_legacy(&vfs, store)?;
    if imported.imported > 0 {
        vfs.flush()?;
    }
    let end = file_len(&vfs);
    DATA_END.store(end, Relaxed);
    tracing::info!(
        dir = %store.dir.display(),
        entries = vfs.stats().entries,
        mb = end >> 20,
        cap_gb = store.cap >> 30,
        imported = imported.imported,
        already = imported.present,
        bad_records = imported.corrupt,
        oversized = imported.oversized,
        failed = imported.failed,
        "dstorage store: read"
    );
    Ok(vfs)
}

/// What an import of the loose files found.
#[derive(Default)]
struct Imported {
    /// Put in the `.pak` now.
    imported: u64,
    /// Already held with this identity.
    present: u64,
    /// Damaged: a bad index record or a data record that does not match it.
    corrupt: u64,
    /// Too large to bound in memory (or past the store's cap).
    oversized: u64,
    /// Not read, or the writer would not take them.
    failed: u64,
}

/// Imports the loose `data.bin`/`index.bin` records into `vfs`.
///
/// Nothing is imported unless both files carry this build's header identity.
/// The index is read in bounded chunks and each record's data is validated
/// (magic, lengths, key, decoded CRC) before it is handed to the writer;
/// damaged records are counted and skipped. A key the `.pak` already holds
/// with this identity is not written again. Writes go through
/// [`VfsStore::insert`], so the writer's byte budget bounds what is queued,
/// and periodic flushes bound the writer's unpublished copies. The loose
/// files are only read: never rewritten, renamed or removed.
fn import_legacy(vfs: &VfsStore, store: &Store) -> std::io::Result<Imported> {
    let mut found = Imported::default();
    let open = |name: &str| {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(store.dir.join(name))
    };
    let (data, index) = match (open("data.bin"), open("index.bin")) {
        (Ok(data), Ok(index)) => (data, index),
        // No loose store (or only half of one): nothing to import.
        _ => return Ok(found),
    };
    let expected = header(&store.identity);
    let mut data_header = [0u8; HEADER as usize];
    let mut index_header = [0u8; HEADER as usize];
    if read_all_at(&data, &mut data_header, 0).is_err()
        || read_all_at(&index, &mut index_header, 0).is_err()
    {
        found.corrupt += 1;
        return Ok(found);
    }
    if data_header != expected || index_header != expected {
        tracing::info!(
            dir = %store.dir.display(),
            "dstorage store: data.bin/index.bin are of another decoder; not imported (left untouched)"
        );
        return Ok(found);
    }
    let data_len = data.metadata()?.len();
    let index_len = index.metadata()?.len();
    if index_len < HEADER {
        found.corrupt += 1;
        return Ok(found);
    }

    // The index, as the loose reader always took it: the latest record of a
    // key wins; one whose own CRC fails or that points past the data is bad.
    let whole = (index_len - HEADER) as usize / INDEX_RECORD;
    let mut map: IndexMap = HashMap::with_capacity_and_hasher(whole, Default::default());
    let mut chunk = vec![0u8; INDEX_CHUNK_RECORDS.min(whole.max(1)) * INDEX_RECORD];
    let mut remaining = whole;
    let mut at = HEADER;
    while remaining > 0 {
        let take = remaining.min(INDEX_CHUNK_RECORDS);
        let bytes = take * INDEX_RECORD;
        read_all_at(&index, &mut chunk[..bytes], at)?;
        for record in chunk[..bytes].chunks_exact(INDEX_RECORD) {
            let word = |off: usize| {
                u32::from_le_bytes(record[off..off + 4].try_into().unwrap_or_default())
            };
            let own = word(INDEX_RECORD - 4);
            let loc = Loc {
                offset: u64::from_le_bytes(record[KEY..KEY + 8].try_into().unwrap_or_default()),
                path_len: word(KEY + 8),
                len: word(KEY + 12),
                crc: word(KEY + 16),
            };
            if zlib_rs::crc32::crc32(0, &record[..INDEX_RECORD - 4]) != own
                || loc.offset < HEADER
                || loc.offset.saturating_add(loc.record_len()) > data_len
                || loc.path_len as usize > MAX_PATH
            {
                found.corrupt += 1;
                continue;
            }
            let key = Key(record[..KEY].try_into().unwrap_or([0; KEY]));
            map.insert(key, loc);
        }
        remaining -= take;
        at += bytes as u64;
    }

    // Oldest data record first, so the `.pak` order follows the loose one.
    let mut records: Vec<(Key, Loc)> = map.into_iter().collect();
    records.sort_unstable_by_key(|(_, loc)| loc.offset);
    let mut unflushed = 0u64;
    let mut end = file_len(vfs);
    for (key, loc) in records {
        if store.holds_in(vfs, &key) {
            found.present += 1;
            continue;
        }
        // One record must fit the queue's bound: a huge one would not have
        // been stored by the old writer either.
        let record_len =
            PAK_HEAD as u64 + loc.path_len as u64 + u64::from(loc.len) + PAK_TAIL as u64;
        if record_len > QUEUE_BYTES || end.saturating_add(record_len) > store.cap {
            found.oversized += 1;
            continue;
        }
        let Some((path, decoded)) = read_legacy_record(&data, &loc, &key) else {
            found.corrupt += 1;
            continue;
        };
        let Some(payload) = encode_record(&key, &path, &decoded, &store.identity) else {
            found.oversized += 1;
            continue;
        };
        let pak = pak_key(&key);
        match vfs.insert(
            pak,
            KIND_DSTORAGE,
            [store.identity_fold, META_FORMAT],
            payload,
        ) {
            Ok(()) => {
                store
                    .written
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pak);
                found.imported += 1;
                end += record_len;
                unflushed += record_len;
            }
            Err(error) => {
                tracing::warn!(%error, "dstorage store: the import stopped (the writer is gone)");
                found.failed += 1;
                break;
            }
        }
        if unflushed >= FLUSH_BYTES {
            match vfs.flush() {
                Ok(()) => unflushed = 0,
                Err(error) => {
                    tracing::warn!(%error, "dstorage store: the import stopped (a flush failed)");
                    found.failed += 1;
                    break;
                }
            }
        }
    }
    Ok(found)
}

/// One loose data record, checked against its index record: its path and
/// decoded bytes, or `None` when the record is damaged.
fn read_legacy_record(data: &std::fs::File, loc: &Loc, key: &Key) -> Option<(Box<str>, Vec<u8>)> {
    let mut head = [0u8; LEGACY_HEAD];
    read_all_at(data, &mut head, loc.offset).ok()?;
    if head[..4] != RECORD_MAGIC.to_le_bytes()
        || u32::from_le_bytes(head[4..8].try_into().ok()?) != loc.path_len
        || head[8..] != key.0
    {
        return None;
    }
    let mut path = vec![0u8; loc.path_len as usize];
    read_all_at(data, &mut path, loc.offset + LEGACY_HEAD as u64).ok()?;
    let path: Box<str> = std::str::from_utf8(&path).ok()?.into();
    let mut decoded = Vec::new();
    decoded.try_reserve_exact(loc.len as usize).ok()?;
    decoded.resize(loc.len as usize, 0);
    read_all_at(
        data,
        &mut decoded,
        loc.offset + LEGACY_HEAD as u64 + u64::from(loc.path_len),
    )
    .ok()?;
    (zlib_rs::crc32::crc32(0, &decoded) == loc.crc).then_some((path, decoded))
}

/// A `.pak` payload record of `key`'s decoded bytes, or `None` when it does
/// not fit a `Vec`.
fn encode_record(key: &Key, path: &str, decoded: &[u8], identity: &[u8; 32]) -> Option<Vec<u8>> {
    let path_len = u32::try_from(path.len()).ok()?;
    let total = PAK_HEAD
        .checked_add(path.len())?
        .checked_add(decoded.len())?
        .checked_add(PAK_TAIL)?;
    let mut record = Vec::new();
    record.try_reserve_exact(total).ok()?;
    record.extend_from_slice(&PAK_RECORD_MAGIC.to_le_bytes());
    record.extend_from_slice(&PAK_RECORD_FORMAT.to_le_bytes());
    record.extend_from_slice(&path_len.to_le_bytes());
    record.extend_from_slice(&key.0);
    record.extend_from_slice(identity);
    record.extend_from_slice(&zlib_rs::crc32::crc32(0, decoded).to_le_bytes());
    record.extend_from_slice(path.as_bytes());
    record.extend_from_slice(decoded);
    let crc = zlib_rs::crc32::crc32(0, &record);
    record.extend_from_slice(&crc.to_le_bytes());
    Some(record)
}

/// What a payload record's own fields say.
enum Record {
    /// Checked: the decoded bytes span this range.
    Hit(usize, usize),
    /// Not this request's record (another key's fold, another identity or
    /// record format): a miss, but not a damaged record.
    Miss,
    /// The record is damaged: magic, path or a CRC does not hold.
    Bad,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteOutcome {
    Stored,
    Duplicate,
}

/// Use the production writer for single-record round-trip fixtures too.
#[cfg(test)]
fn append_entry(store: &Store, vfs: &VfsStore, entry: &Entry) -> WriteOutcome {
    let before = vfs.stats().entries;
    append_batch(store, vfs, std::slice::from_ref(entry)).expect("append entry");
    vfs.flush().expect("flush entry");
    if vfs.stats().entries == before {
        WriteOutcome::Duplicate
    } else {
        WriteOutcome::Stored
    }
}

/// Appends a batch of entries to the `.pak`, skipping what this run already
/// holds and what the cap or the queue's bounds refuse. Returns the payload
/// bytes handed to the writer.
fn append_batch(store: &Store, vfs: &VfsStore, batch: &[Entry]) -> Result<u64, VfsError> {
    let mut duplicates = 0u64;
    let mut over_cap = 0u64;
    let mut oversized = 0u64;
    let mut pending: Vec<&Entry> = Vec::with_capacity(batch.len());
    for entry in batch {
        if store.holds(&entry.key) || pending.iter().any(|earlier| earlier.key == entry.key) {
            duplicates += 1;
        } else {
            pending.push(entry);
        }
    }
    if duplicates > 0 {
        DUPLICATES.fetch_add(duplicates, Relaxed);
    }
    if pending.is_empty() {
        return Ok(0);
    }

    let mut end = file_len(vfs);
    let mut stored_bytes = 0u64;
    let mut written = 0u64;
    let mut stored_count = 0u64;
    for entry in pending {
        let bytes = &entry.bytes.data;
        let Ok(len) = u32::try_from(bytes.len()) else {
            oversized += 1;
            continue;
        };
        let record_len = (PAK_HEAD + entry.path.len() + bytes.len() + PAK_TAIL) as u64;
        // Reject before scanning the payload, but keep trying smaller
        // records in this batch.
        if end.saturating_add(record_len) > store.cap {
            over_cap += 1;
            continue;
        }
        let Some(record) = encode_record(&entry.key, &entry.path, bytes, &store.identity) else {
            oversized += 1;
            continue;
        };
        let pak = pak_key(&entry.key);
        match vfs.insert(
            pak,
            KIND_DSTORAGE,
            [store.identity_fold, META_FORMAT],
            record,
        ) {
            Ok(()) => {}
            Err(error) => return Err(error),
        }
        store
            .written
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pak);
        end += record_len;
        stored_bytes += u64::from(len);
        written += record_len;
        stored_count += 1;
    }

    if over_cap > 0 {
        if !store.full.swap(true, Relaxed) {
            tracing::debug!(
                cap_gb = store.cap >> 30,
                "dstorage store: full (LARP_DSTORAGE_CACHE_GB); nothing more is stored"
            );
        }
        store.over_cap.fetch_add(over_cap, Relaxed);
    }
    if oversized > 0 {
        store.dropped.fetch_add(oversized, Relaxed);
    }
    if written > 0 {
        STORED.fetch_add(stored_count, Relaxed);
        STORED_BYTES.fetch_add(stored_bytes, Relaxed);
        DATA_END.store(end, Relaxed);
    }
    Ok(written)
}

/// Drain a FIFO prefix. A single large decode must still make progress, but
/// never take the following entry if it would put the batch over budget.
fn take_batch(queue: &mut VecDeque<Entry>, batch: &mut Vec<Entry>) {
    let mut bytes = 0;
    let mut count = 0;
    for entry in queue.iter().take(WRITE_BATCH_MAX) {
        let next = bytes + entry.bytes.data.len();
        if count != 0 && next > WRITE_BATCH_BYTES {
            break;
        }
        bytes = next;
        count += 1;
    }
    batch.extend(queue.drain(..count));
}

/// The writer: drains queued entries in batches, hands them to the VFS
/// writer, and flushes periodically so its unpublished copies and this
/// store stay bounded. Stops cleanly after any write error so late-enqueued
/// entries do not overwrite or spam logs.
fn write(store: &Store, vfs: Arc<VfsStore>) {
    let mut batch = Vec::with_capacity(WRITE_BATCH_MAX);
    let mut unflushed = 0u64;
    loop {
        batch.clear();
        {
            let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if !store.writing.load(Acquire) {
                    return;
                }
                if !queue.is_empty() {
                    take_batch(&mut queue, &mut batch);
                    break;
                }
                queue = store.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        }
        match append_batch(store, &vfs, &batch) {
            Ok(written) => unflushed += written,
            Err(error) => {
                tracing::warn!(%error, "dstorage store: a write failed; nothing more is stored in this run");
                store.stop_writing();
                return;
            }
        }
        if unflushed >= FLUSH_BYTES {
            if let Err(error) = vfs.flush() {
                tracing::warn!(%error, "dstorage store: a flush failed; nothing more is stored in this run");
                store.stop_writing();
                return;
            }
            unflushed = 0;
            DATA_END.store(file_len(&vfs), Relaxed);
        }
    }
}

/// A file the title opened, as the store tells it apart: its path as the
/// title gave it (lower case), its size and its modification time.
pub(crate) struct FileId {
    path: Box<str>,
    path_hash: u64,
    size: u64,
    time: u64,
}

impl FileId {
    pub(super) fn basename(&self) -> Option<&str> {
        self.path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn of(path: &str, file: &std::fs::File) -> Option<FileId> {
        let meta = file.metadata().ok()?;
        let path: Box<str> = path.to_lowercase().into();
        Some(FileId {
            path_hash: fnv(path.as_bytes()),
            path,
            size: meta.file_size(),
            time: meta.last_write_time(),
        })
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// What decides a request's decoded bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key([u8; KEY]);

impl Hash for Key {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        for chunk in self.0.chunks_exact(8) {
            state.write_u64(u64::from_le_bytes(chunk.try_into().unwrap_or_default()));
        }
    }
}

impl Key {
    fn of(file: &FileId, request: &Request) -> Key {
        let mut key = [0u8; KEY];
        let decoding = request.options & (ZLIB | BCPACK);
        let intermediate = if decoding & ZLIB != 0 {
            request.intermediate_size
        } else {
            0
        };
        let words = [file.path_hash, file.size, file.time, request.offset];
        for (i, w) in words.iter().enumerate() {
            key[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        let small = [
            request.source_size,
            intermediate,
            request.destination_size,
            decoding as u32,
        ];
        for (i, w) in small.iter().enumerate() {
            key[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        Key(key)
    }
}

/// A request the store could serve or keep.
pub(crate) struct Wanted<'a> {
    key: Key,
    file: &'a FileId,
}

/// The store's interest in a request: a BCPack request (with or without
/// zlib) from a file the store can tell apart, while the store is open.
/// zlib alone is not stored: its inflate is a small part of the requests'
/// time, and a hit would read more bytes than the source it saves.
pub(crate) fn wanted<'a>(request: &Request, file: Option<&'a FileId>) -> Option<Wanted<'a>> {
    if request.options & BCPACK == 0 {
        return None;
    }
    match STORE.get()?.state.load(Acquire) {
        LOADING | READY => {}
        _ => return None,
    }
    if request.options & MEMORY_SOURCE != 0 {
        MEMORY.fetch_add(1, Relaxed);
        return None;
    }
    let Some(file) = file else {
        UNKNOWN_FILE.fetch_add(1, Relaxed);
        return None;
    };
    Some(Wanted {
        key: Key::of(file, request),
        file,
    })
}

/// Per-thread buffer for cache hits, kept for the next one.
struct Reader {
    buffer: Vec<u8>,
}

impl Reader {
    const fn new() -> Self {
        Self { buffer: Vec::new() }
    }
}

thread_local! {
    static READER: RefCell<Reader> = const { RefCell::new(Reader::new()) };
}

/// Returns a hit's buffer to this thread's slot when it is worth keeping:
/// bounded like the scratch slots, so one huge record cannot pin its memory.
fn recycle(record: Vec<u8>) {
    let cap = effective_retain_cap(larp_gpu::ram_pressure::level());
    if record.capacity() == 0 || record.capacity() > cap {
        return;
    }
    let _ = READER.try_with(|cell| {
        let Ok(mut reader) = cell.try_borrow_mut() else {
            return;
        };
        if reader.buffer.is_empty() {
            reader.buffer = record;
        }
    });
}

/// A stored result read back: the buffer returned on drop, and where the
/// decoded bytes span it.
pub(crate) struct Stored {
    record: Vec<u8>,
    start: usize,
    end: usize,
}

impl Stored {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.record[self.start..self.end]
    }
}

impl Drop for Stored {
    fn drop(&mut self) {
        recycle(std::mem::take(&mut self.record));
    }
}

/// Why a stored result was not served: the record did not check (dropped
/// from the index) or it is another request's record.
enum Unread {
    Bad,
    Miss,
}

/// Decoded bytes held for the writer; their room in its queue is given
/// back when they are dropped.
pub(crate) struct Kept {
    data: Vec<u8>,
    store: &'static Store,
}

impl Drop for Kept {
    fn drop(&mut self) {
        let n = self.data.len() as u64;
        // Return the reservation only after freeing the payload. Another
        // producer may claim the entire allowance immediately.
        drop(std::mem::take(&mut self.data));
        self.store.pending.fetch_sub(n, Relaxed);
    }
}

#[inline]
const fn queue_budget(level: larp_gpu::ram_pressure::RamLevel) -> u64 {
    level.scale_usize(QUEUE_BYTES as usize) as u64
}

impl Store {
    fn keep(&'static self, bytes: &[u8]) -> Option<Kept> {
        self.keep_for_level(bytes, larp_gpu::ram_pressure::level())
    }

    fn keep_for_level(
        &'static self,
        bytes: &[u8],
        level: larp_gpu::ram_pressure::RamLevel,
    ) -> Option<Kept> {
        if !self.writing.load(Acquire) {
            return None;
        }
        if self.full.load(Relaxed) {
            self.over_cap.fetch_add(1, Relaxed);
            return None;
        }
        let budget = queue_budget(level);
        if budget == 0 {
            self.dropped.fetch_add(1, Relaxed);
            return None;
        }
        // A rejected reservation must never consume another producer's room.
        let n = bytes.len() as u64;
        let reserved = self.pending.fetch_update(Relaxed, Relaxed, |used| {
            used.checked_add(n).filter(|&total| total <= budget)
        });
        if reserved.is_err() {
            self.dropped.fetch_add(1, Relaxed);
            return None;
        }
        // A disk cache is optional. A failed copy allocation must leave
        // the decoded destination and all future reservations usable.
        let mut data = Vec::new();
        if data.try_reserve_exact(bytes.len()).is_err() {
            self.pending.fetch_sub(n, Relaxed);
            self.dropped.fetch_add(1, Relaxed);
            return None;
        }
        data.extend_from_slice(bytes);
        Some(Kept { data, store: self })
    }

    fn trim_queue_to(&self, target_bytes: usize, shrink: bool) -> usize {
        let mut drained = Vec::new();
        {
            let Ok(mut queue) = self.queue.try_lock() else {
                return 0;
            };
            if target_bytes == 0 {
                drained.extend(queue.drain(..));
            } else {
                let mut queued: usize = queue.iter().map(|e| e.bytes.data.len()).sum();
                while queued > target_bytes {
                    let Some(entry) = queue.pop_back() else {
                        break;
                    };
                    queued = queued.saturating_sub(entry.bytes.data.len());
                    drained.push(entry);
                }
            }
            if shrink {
                queue.shrink_to_fit();
            }
        }
        let freed: usize = drained.iter().map(|e| e.bytes.data.len()).sum();
        if !drained.is_empty() {
            self.dropped.fetch_add(drained.len() as u64, Relaxed);
        }
        drop(drained);
        freed
    }
}

pub(super) fn trim(level: larp_gpu::ram_pressure::RamLevel) {
    if !level.is_low() {
        return;
    }
    let Some(store) = STORE.get() else {
        return;
    };
    let target = level.scale_usize(QUEUE_BYTES as usize);
    store.trim_queue_to(target, level.is_critical());
}

impl Wanted<'_> {
    /// The stored result, checked, if there is one.
    pub(crate) fn get(&self) -> Option<Stored> {
        let store = STORE.get()?;
        if store.state.load(Acquire) != READY {
            UNREADY.fetch_add(1, Relaxed);
            return None;
        }
        self.get_from(store)
    }

    fn get_from(&self, store: &Store) -> Option<Stored> {
        let Some(vfs) = store.vfs() else {
            MISSES.fetch_add(1, Relaxed);
            return None;
        };
        // A vacuum renames a fresh file over the mapped one: remap first.
        let _ = vfs.prepare();
        let pak = pak_key(&self.key);
        let Some(entry) = vfs.entry(pak) else {
            MISSES.fetch_add(1, Relaxed);
            return None;
        };
        // A cheap gate before reading the payload; the record itself holds
        // the full identity.
        if entry.feature_mask != store.identity_fold || entry.compiler_stamp != META_FORMAT {
            MISSES.fetch_add(1, Relaxed);
            return None;
        }
        match self.read(store, vfs, pak, &entry) {
            Ok(stored) => {
                HITS.fetch_add(1, Relaxed);
                HIT_BYTES.fetch_add(stored.bytes().len() as u64, Relaxed);
                Some(stored)
            }
            Err(Unread::Miss) => {
                MISSES.fetch_add(1, Relaxed);
                None
            }
            Err(Unread::Bad) => {
                BAD.fetch_add(1, Relaxed);
                store.evict(&self.key);
                None
            }
        }
    }

    /// Reads and checks the record at `pak`, through this thread's own
    /// reusable buffer.
    fn read(
        &self,
        store: &Store,
        vfs: &VfsStore,
        pak: u64,
        entry: &PakEntry,
    ) -> Result<Stored, Unread> {
        // A record larger than the retained allowance gets a buffer of its
        // own: it must not displace the warm one of ordinary hits.
        let retain = effective_retain_cap(larp_gpu::ram_pressure::level());
        let mut record = READER.with(|cell| {
            let mut reader = cell.borrow_mut();
            if entry.uncompressed_size as usize <= retain {
                std::mem::take(&mut reader.buffer)
            } else {
                Vec::new()
            }
        });
        match vfs.read_into(pak, entry, &mut record) {
            Ok(true) => match self.check(&record, store) {
                Record::Hit(start, end) => Ok(Stored { record, start, end }),
                Record::Miss => {
                    recycle(record);
                    Err(Unread::Miss)
                }
                Record::Bad => {
                    recycle(record);
                    Err(Unread::Bad)
                }
            },
            // The VFS found the entry corrupt (bad bounds, LZ4, CRC) and
            // forgot it: a miss.
            Ok(false) => {
                recycle(record);
                Err(Unread::Bad)
            }
            Err(error) => {
                tracing::warn!(%error, "dstorage store: an entry of the .pak is not read");
                recycle(record);
                Err(Unread::Miss)
            }
        }
    }

    /// Checks a payload record against this request: magic, format, the full
    /// key, the identity, the path, and both CRC-32s.
    fn check(&self, record: &[u8], store: &Store) -> Record {
        if record.len() < PAK_HEAD + PAK_TAIL {
            return Record::Bad;
        }
        let word =
            |at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap_or_default());
        if word(0) != PAK_RECORD_MAGIC {
            return Record::Bad;
        }
        let key_at = 12;
        if record[key_at..key_at + KEY] != self.key.0 {
            // Another request's record under the same folded key.
            return Record::Miss;
        }
        let identity_at = key_at + KEY;
        if word(4) != PAK_RECORD_FORMAT
            || record[identity_at..identity_at + 32] != store.identity[..]
        {
            return Record::Miss;
        }
        let decoded_crc_at = identity_at + 32;
        let path_at = decoded_crc_at + 4;
        let Some(end) = record.len().checked_sub(PAK_TAIL) else {
            return Record::Bad;
        };
        if path_at > end {
            return Record::Bad;
        }
        let path_len = word(8) as usize;
        if path_len > end - path_at {
            return Record::Bad;
        }
        let path_end = path_at + path_len;
        if std::str::from_utf8(&record[path_at..path_end]).ok() != Some(&*self.file.path) {
            return Record::Bad;
        }
        let decoded = &record[path_end..end];
        if store.payload_crc(decoded) != word(decoded_crc_at)
            || store.payload_crc(&record[..end]) != word(end)
        {
            return Record::Bad;
        }
        Record::Hit(path_end, end)
    }

    /// A copy of `bytes` for the writer, if its queue has room for them.
    pub(crate) fn keep(&self, bytes: &[u8]) -> Option<Kept> {
        STORE.get()?.keep(bytes)
    }

    /// Hands a request's decoded bytes (its decode and destination done) to
    /// the writer.
    pub(crate) fn put(self, bytes: Kept) {
        let store = bytes.store;
        let entry = Entry {
            key: self.key,
            path: self.file.path.clone(),
            bytes,
        };
        let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
        if !store.writing.load(Acquire) {
            return;
        }
        let was_empty = queue.is_empty();
        queue.push_back(entry);
        drop(queue);
        if was_empty {
            store.wake.notify_one();
        }
    }

    /// The check's result: the stored bytes against a decode of the same
    /// request (`None`: the decode failed). The first mismatches are said.
    pub(crate) fn checked(&self, request: &Request, stored: &[u8], decoded: Option<&[u8]>) {
        CHECKED.fetch_add(1, Relaxed);
        if decoded == Some(stored) {
            return;
        }
        let n = DIFFERENT.fetch_add(1, Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            let first = decoded.map(|d| d.iter().zip(stored).position(|(a, b)| a != b));
            tracing::warn!(
                mismatches = n,
                path = &*self.file.path,
                offset = request.offset,
                source_size = request.source_size,
                destination_size = request.destination_size,
                options = format_args!("{:#x}", request.options),
                stored = stored.len(),
                decoded = ?decoded.map(<[u8]>::len),
                first_difference = ?first,
                "dstorage store: a stored result differs from its decode"
            );
        }
    }
}

/// The store's line of the diagnostics report.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let store = STORE.get();
    let state = store.map_or("off", |s| match s.state.load(Acquire) {
        LOADING => "being read",
        READY if s.full.load(Relaxed) => "full",
        READY if !s.writing.load(Acquire) => "on, not writing",
        READY => "on",
        _ => "failed",
    });
    let mb = |b: u64| b as f64 / 1e6;
    tracing::debug!(
        "dstorage store ({state}): BCPack requests served {} ({:.1} MB), not found {}, bad entries {}, \
         not looked up: memory source {}, store not read yet {}, file not known {}; stored {} ({:.1} MB), \
         already stored {}, not stored: writer's queue full {}, over the cap {}; in the store {} entries, \
         {:.2} GB; checked {}, different {}",
        take(&HITS),
        mb(take(&HIT_BYTES)),
        take(&MISSES),
        take(&BAD),
        take(&MEMORY),
        take(&UNREADY),
        take(&UNKNOWN_FILE),
        take(&STORED),
        mb(take(&STORED_BYTES)),
        take(&DUPLICATES),
        store.map_or(0, |s| take(&s.dropped)),
        store.map_or(0, |s| take(&s.over_cap)),
        store.map_or(0, |s| s.vfs().map_or(0, |vfs| vfs.stats().entries as u64)),
        DATA_END.load(Relaxed) as f64 / 1e9,
        take(&CHECKED),
        take(&DIFFERENT),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_pipeline::pak_format::{COMPRESSION_LZ4, COMPRESSION_NONE, Integrity};
    use std::sync::LazyLock;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "larp-dstorage-store-{label}-{}-{stamp}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = READER.try_with(|cell| {
                if let Ok(mut reader) = cell.try_borrow_mut() {
                    reader.buffer = Vec::new();
                }
            });
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fake_file(path: &str) -> FileId {
        let lower: Box<str> = path.to_lowercase().into();
        FileId {
            path_hash: fnv(lower.as_bytes()),
            path: lower,
            size: 123_456,
            time: 789_012,
        }
    }

    fn fake_key(file: &FileId, offset: u64, len: u32) -> Key {
        let req = Request {
            options: BCPACK,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: len,
            source: std::ptr::null(),
            offset,
            source_size: len / 2,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        Key::of(file, &req)
    }

    fn make_entry(file: &FileId, offset: u64, payload: &[u8]) -> Entry {
        static FIXTURE: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
        let key = fake_key(file, offset, payload.len() as u32);
        Entry {
            key,
            path: file.path.clone(),
            bytes: FIXTURE.keep(payload).expect("reserve fixture payload"),
        }
    }

    /// Opens `dir` with `identity`: the store and its `.pak`.
    fn open_with(dir: &Path, cap: u64, identity: [u8; 32]) -> (Store, Arc<VfsStore>) {
        let store = Store::with_identity(dir, cap, identity);
        let vfs = load(&store).expect("load store");
        let _ = store.vfs.set(Arc::clone(&vfs));
        store.state.store(READY, Release);
        (store, vfs)
    }

    fn open(dir: &Path, cap: u64) -> (Store, Arc<VfsStore>) {
        open_with(dir, cap, identity())
    }

    /// Drops the store and the `.pak` (releasing the writer lock) before the
    /// folder is removed.
    fn close(store: Store, vfs: Arc<VfsStore>) {
        drop(vfs);
        drop(store);
    }

    /// The loose store's files for `records`, as the old writer made them.
    fn legacy_files(identity: &[u8; 32], records: &[(Key, &str, &[u8])]) -> (Vec<u8>, Vec<u8>) {
        let mut data = header(identity).to_vec();
        let mut index = header(identity).to_vec();
        for (key, path, payload) in records {
            let offset = data.len() as u64;
            data.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
            data.extend_from_slice(&(path.len() as u32).to_le_bytes());
            data.extend_from_slice(&key.0);
            data.extend_from_slice(path.as_bytes());
            data.extend_from_slice(payload);
            let mut record = key.0.to_vec();
            record.extend_from_slice(&offset.to_le_bytes());
            record.extend_from_slice(&(path.len() as u32).to_le_bytes());
            record.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            record.extend_from_slice(&zlib_rs::crc32::crc32(0, payload).to_le_bytes());
            record.extend_from_slice(&zlib_rs::crc32::crc32(0, &record).to_le_bytes());
            index.extend_from_slice(&record);
        }
        (data, index)
    }

    fn write_legacy(dir: &Path, data: &[u8], index: &[u8]) {
        std::fs::write(dir.join("data.bin"), data).unwrap();
        std::fs::write(dir.join("index.bin"), index).unwrap();
    }

    fn read_legacy(dir: &Path) -> (Vec<u8>, Vec<u8>) {
        (
            std::fs::read(dir.join("data.bin")).unwrap(),
            std::fs::read(dir.join("index.bin")).unwrap(),
        )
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

    #[test]
    fn startup_failure_drains_queue_and_rejects_delayed_put() {
        static LOCAL: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
        let store = &*LOCAL;
        let file = fake_file("textures.rpf");
        let wanted = |offset| Wanted {
            key: fake_key(&file, offset, 4),
            file: &file,
        };
        assert_eq!(store.state.load(Acquire), LOADING);

        // Two decodes finish during load. Only one reaches put before startup fails.
        wanted(0).put(store.keep(&[1; 4]).expect("queued"));
        let delayed = store.keep(&[2; 4]).expect("still writing destination");
        assert_eq!(store.queue.lock().unwrap().len(), 1);
        assert_eq!(store.pending.load(Relaxed), 8);

        store.fail_startup();
        assert_eq!(store.state.load(Acquire), FAILED);
        assert!(!store.writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());
        assert_eq!(store.pending.load(Relaxed), 4);
        assert!(store.keep(&[3; 4]).is_none());

        wanted(4).put(delayed);
        assert!(store.queue.lock().unwrap().is_empty());
        assert_eq!(store.pending.load(Relaxed), 0);
    }

    #[test]
    fn writer_refuses_full_queue_and_full_store_without_charging_bytes() {
        static LOCAL: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
        let store = &*LOCAL;
        // Simulate an almost-full queue without allocating 256 MiB.
        store.pending.store(QUEUE_BYTES - 1, Relaxed);
        assert!(store.keep(&[0; 2]).is_none());
        assert_eq!(store.dropped.load(Relaxed), 1);
        assert_eq!(store.pending.load(Relaxed), QUEUE_BYTES - 1);
        let last = store.keep(&[0]).expect("exact fit");
        assert_eq!(store.pending.load(Relaxed), QUEUE_BYTES);
        drop(last);
        assert_eq!(
            store.pending.fetch_sub(QUEUE_BYTES - 1, Relaxed),
            QUEUE_BYTES - 1
        );

        store.full.store(true, Relaxed);
        assert!(store.keep(&[0]).is_none());
        assert_eq!(store.over_cap.load(Relaxed), 1);
        assert_eq!(store.pending.load(Relaxed), 0);
    }

    #[test]
    fn cap_parsing_saturates_without_overflow() {
        assert_eq!(parse_cap_bytes(None), DEFAULT_CAP_GB << 30);
        assert_eq!(parse_cap_bytes(Some("0")), 0);
        assert_eq!(parse_cap_bytes(Some(" 64 ")), 64 << 30);
        assert_eq!(parse_cap_bytes(Some("not-a-number")), DEFAULT_CAP_GB << 30);
        assert_eq!(parse_cap_bytes(Some("18446744073709551615")), u64::MAX);
    }

    #[test]
    fn pak_round_trip_compresses_per_entry_and_reloads() {
        let dir = TempDir::new("roundtrip");
        let file = fake_file("G:\\data\\textures.rpf");
        let small: Vec<u8> = (0..4096u32)
            .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
            .collect();
        let large: Vec<u8> = (0..(128 << 10))
            .map(|i| ((i * 17 + 3) & 0xff) as u8)
            .collect();
        let dense = noise(7, 8192);
        let e_small = make_entry(&file, 0x1000, &small);
        let e_large = make_entry(&file, 0x2000, &large);
        let e_dense = make_entry(&file, 0x3000, &dense);
        {
            let (store, vfs) = open(&dir.0, 64 << 20);
            assert_eq!(vfs.path(), dir.0.join("cache.pak"));
            assert!(matches!(
                append_entry(&store, &vfs, &e_small),
                WriteOutcome::Stored
            ));
            assert!(matches!(
                append_entry(&store, &vfs, &e_small),
                WriteOutcome::Duplicate
            ));
            assert!(matches!(
                append_entry(&store, &vfs, &e_large),
                WriteOutcome::Stored
            ));
            assert!(matches!(
                append_entry(&store, &vfs, &e_dense),
                WriteOutcome::Stored
            ));

            // LZ4 when it shrinks, the writer's stored fallback when not.
            assert_eq!(
                vfs.entry(pak_key(&e_small.key)).unwrap().compression,
                COMPRESSION_LZ4
            );
            assert_eq!(
                vfs.entry(pak_key(&e_large.key)).unwrap().compression,
                COMPRESSION_LZ4
            );
            assert_eq!(
                vfs.entry(pak_key(&e_dense.key)).unwrap().compression,
                COMPRESSION_NONE
            );
            for entry in [&e_small, &e_large, &e_dense] {
                assert!(matches!(
                    vfs.entry(pak_key(&entry.key)).unwrap().integrity(),
                    Integrity::Checked(_)
                ));
            }
            let w_small = Wanted {
                key: e_small.key,
                file: &file,
            };
            let w_large = Wanted {
                key: e_large.key,
                file: &file,
            };
            let w_dense = Wanted {
                key: e_dense.key,
                file: &file,
            };
            assert_eq!(
                w_small.get_from(&store).expect("hit small").bytes(),
                small.as_slice()
            );
            assert_eq!(
                w_large.get_from(&store).expect("hit large").bytes(),
                large.as_slice()
            );
            assert_eq!(
                w_dense.get_from(&store).expect("hit dense").bytes(),
                dense.as_slice()
            );
            close(store, vfs);
        }
        // Reopened from the `.pak` alone.
        let (store, vfs) = open(&dir.0, 64 << 20);
        assert_eq!(vfs.stats().entries, 3);
        let w_small = Wanted {
            key: e_small.key,
            file: &file,
        };
        let w_large = Wanted {
            key: e_large.key,
            file: &file,
        };
        let w_dense = Wanted {
            key: e_dense.key,
            file: &file,
        };
        assert_eq!(
            w_small.get_from(&store).expect("reloaded small").bytes(),
            small.as_slice()
        );
        assert_eq!(
            w_large.get_from(&store).expect("reloaded large").bytes(),
            large.as_slice()
        );
        assert_eq!(
            w_dense.get_from(&store).expect("reloaded dense").bytes(),
            dense.as_slice()
        );
        close(store, vfs);
    }

    #[test]
    fn legacy_store_is_imported_and_stays_readable() {
        let dir = TempDir::new("import");
        let file = fake_file("G:\\data\\legacy.rpf");
        let payload = b"legacy decoded bytes";
        let key = fake_key(&file, 0x1000, payload.len() as u32);
        let (data, index) = legacy_files(&identity(), &[(key, &file.path, payload)]);
        write_legacy(&dir.0, &data, &index);
        {
            let (store, vfs) = open(&dir.0, 16 << 20);
            assert_eq!(vfs.stats().entries, 1);
            let wanted = Wanted { key, file: &file };
            assert_eq!(
                wanted.get_from(&store).expect("imported hit").bytes(),
                payload
            );
            // The loose files are read, never touched.
            assert_eq!(read_legacy(&dir.0), (data.clone(), index.clone()));
            close(store, vfs);
        }
        // Still readable after the import, by the old layout's reader.
        let header = header(&identity());
        assert_eq!(&data[..HEADER as usize], &header[..]);
        assert_eq!(&index[..HEADER as usize], &header[..]);
    }

    #[test]
    fn second_open_does_not_import_or_duplicate_again() {
        let dir = TempDir::new("import-once");
        let file = fake_file("G:\\data\\once.rpf");
        let a = b"first legacy record";
        let b = b"second legacy record";
        let key_a = fake_key(&file, 0x100, a.len() as u32);
        let key_b = fake_key(&file, 0x200, b.len() as u32);
        let (data, index) = legacy_files(
            &identity(),
            &[(key_a, &file.path, a), (key_b, &file.path, b)],
        );
        write_legacy(&dir.0, &data, &index);
        {
            let (store, vfs) = open(&dir.0, 16 << 20);
            assert_eq!(vfs.stats().entries, 2);
            close(store, vfs);
        }
        let pak = std::fs::read(dir.0.join("cache.pak")).unwrap();
        {
            let (store, vfs) = open(&dir.0, 16 << 20);
            // Neither re-imported (no new payload) nor duplicated.
            assert_eq!(vfs.stats().entries, 2);
            let wanted = Wanted {
                key: key_a,
                file: &file,
            };
            assert_eq!(wanted.get_from(&store).expect("still a hit").bytes(), a);
            close(store, vfs);
        }
        assert_eq!(
            std::fs::read(dir.0.join("cache.pak")).unwrap(),
            pak,
            "a second open writes nothing"
        );
        assert_eq!(read_legacy(&dir.0), (data, index));
    }

    #[test]
    fn identity_mismatch_does_not_import_and_leaves_the_loose_files() {
        let dir = TempDir::new("import-identity");
        let file = fake_file("G:\\data\\other.rpf");
        let payload = b"another decoder's bytes";
        let key = fake_key(&file, 0x10, payload.len() as u32);
        let mut other = identity();
        other[0] ^= 1;
        let (data, index) = legacy_files(&other, &[(key, &file.path, payload)]);
        write_legacy(&dir.0, &data, &index);
        let (store, vfs) = open(&dir.0, 16 << 20);
        assert_eq!(vfs.stats().entries, 0);
        let wanted = Wanted { key, file: &file };
        assert!(wanted.get_from(&store).is_none());
        // Not emptied, not renamed, not removed.
        assert_eq!(read_legacy(&dir.0), (data, index));
        close(store, vfs);
    }

    #[test]
    fn corrupt_legacy_record_is_counted_and_skipped() {
        let dir = TempDir::new("import-corrupt");
        let file = fake_file("G:\\data\\corrupt.rpf");
        let good = b"good bytes";
        let bad = b"bad bytes!";
        let key_good = fake_key(&file, 0x100, good.len() as u32);
        let key_bad = fake_key(&file, 0x200, bad.len() as u32);
        let (mut data, index) = legacy_files(
            &identity(),
            &[(key_good, &file.path, good), (key_bad, &file.path, bad)],
        );
        // Damage the second data record's payload: its index record still holds.
        let at = data.len() - 1;
        data[at] ^= 0xff;
        write_legacy(&dir.0, &data, &index);
        let (store, vfs) = open(&dir.0, 16 << 20);
        assert_eq!(vfs.stats().entries, 1, "only the intact record is imported");
        let w_good = Wanted {
            key: key_good,
            file: &file,
        };
        let w_bad = Wanted {
            key: key_bad,
            file: &file,
        };
        assert_eq!(w_good.get_from(&store).expect("good hit").bytes(), good);
        assert!(w_bad.get_from(&store).is_none());
        assert_eq!(read_legacy(&dir.0), (data, index));
        close(store, vfs);
    }

    #[test]
    fn version_one_loose_files_import_with_unchanged_decoder_identity() {
        assert_eq!(FORMAT, 1);
        let mut hash = blake3::Hasher::new();
        hash.update(&1u32.to_le_bytes());
        for part in larp_formats::bcpack::IDENTITY {
            hash.update(&(part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        hash.update(&[larp_formats::bcpack::old_bc7_reading() as u8]);
        let decoder = hash.finalize();
        assert_eq!(identity(), *decoder.as_bytes());

        // A v1 pair built independently of the current writer.
        let dir = TempDir::new("legacy-v1");
        let file = fake_file("v1.rpf");
        let key = fake_key(&file, 0x1000, 4);
        let mut header = b"larp dstorage\0\0\0".to_vec();
        header.extend_from_slice(decoder.as_bytes());
        let mut data = header.clone();
        data.extend_from_slice(b"LDSR");
        data.extend_from_slice(&6u32.to_le_bytes());
        data.extend_from_slice(&key.0);
        data.extend_from_slice(b"v1.rpfabcd");
        let mut record = key.0.to_vec();
        record.extend_from_slice(&48u64.to_le_bytes());
        record.extend_from_slice(&6u32.to_le_bytes());
        record.extend_from_slice(&4u32.to_le_bytes());
        record.extend_from_slice(&zlib_rs::crc32::crc32(0, b"abcd").to_le_bytes());
        record.extend_from_slice(&zlib_rs::crc32::crc32(0, &record).to_le_bytes());
        header.extend_from_slice(&record);
        write_legacy(&dir.0, &data, &header);
        let (store, vfs) = open(&dir.0, 1 << 20);
        let wanted = Wanted { key, file: &file };
        assert_eq!(
            wanted.get_from(&store).expect("v1 imported").bytes(),
            b"abcd"
        );
        close(store, vfs);
    }

    #[test]
    fn corrupt_pak_payload_is_a_miss_never_wrong_bytes() {
        let dir = TempDir::new("pak-corrupt");
        let file = fake_file("G:\\data\\crc.rpf");
        let a = vec![0x11u8; 1024];
        let b = vec![0x22u8; 1024];
        let e_a = make_entry(&file, 0x10, &a);
        let e_b = make_entry(&file, 0x20, &b);
        let (store, vfs) = open(&dir.0, 16 << 20);
        append_entry(&store, &vfs, &e_a);
        append_entry(&store, &vfs, &e_b);

        // Flip one byte inside `a`'s stored payload. The mapped `.pak` cannot
        // be truncated, so write in place.
        let entry = vfs.entry(pak_key(&e_a.key)).unwrap();
        let handle = OpenOptions::new().write(true).open(vfs.path()).unwrap();
        let at = entry.data_offset;
        let byte = std::fs::read(vfs.path()).unwrap()[at as usize] ^ 0xff;
        handle.seek_write(&[byte], at).unwrap();
        drop(handle);

        let w_a = Wanted {
            key: e_a.key,
            file: &file,
        };
        let w_b = Wanted {
            key: e_b.key,
            file: &file,
        };
        assert!(w_a.get_from(&store).is_none());
        assert!(
            vfs.entry(pak_key(&e_a.key)).is_none(),
            "the corrupt entry is forgotten"
        );
        assert_eq!(
            w_b.get_from(&store).expect("b intact").bytes(),
            b.as_slice()
        );
        close(store, vfs);
    }

    #[test]
    fn malformed_or_foreign_records_are_misses() {
        let dir = TempDir::new("pak-checks");
        let file = fake_file("G:\\data\\checks.rpf");
        let payload = vec![0x5a; 256];
        let entry = make_entry(&file, 0x40, &payload);
        let (store, vfs) = open(&dir.0, 16 << 20);
        let pak = pak_key(&entry.key);
        let meta = [store.identity_fold, META_FORMAT];

        // A valid VFS record whose own record CRC is wrong: our check is the
        // one that catches it, and the entry is dropped.
        let mut bad = encode_record(&entry.key, &file.path, &payload, &store.identity).unwrap();
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        vfs.insert(pak, KIND_DSTORAGE, meta, bad).unwrap();
        vfs.flush().unwrap();
        let wanted = Wanted {
            key: entry.key,
            file: &file,
        };
        assert!(wanted.get_from(&store).is_none());
        assert!(vfs.entry(pak).is_none());

        // A record of another identity: a miss, not a hit.
        let mut other = identity();
        other[3] ^= 0x80;
        let foreign = encode_record(&entry.key, &file.path, &payload, &other).unwrap();
        vfs.insert(pak, KIND_DSTORAGE, meta, foreign).unwrap();
        vfs.flush().unwrap();
        assert!(wanted.get_from(&store).is_none());

        // A record of another full key under the same fold: a miss that must
        // not evict the entry (it is that other request's).
        let other_file = fake_file("G:\\data\\elsewhere.rpf");
        let other_entry = make_entry(&other_file, 0x40, &payload);
        let foreign = encode_record(
            &other_entry.key,
            &other_file.path,
            &payload,
            &store.identity,
        )
        .unwrap();
        vfs.insert(pak, KIND_DSTORAGE, meta, foreign).unwrap();
        vfs.flush().unwrap();
        assert!(wanted.get_from(&store).is_none());
        assert!(
            vfs.entry(pak).is_some(),
            "a key collision never evicts another key's record"
        );

        // The right record is served again.
        let good = encode_record(&entry.key, &file.path, &payload, &store.identity).unwrap();
        vfs.insert(pak, KIND_DSTORAGE, meta, good).unwrap();
        vfs.flush().unwrap();
        assert_eq!(
            wanted.get_from(&store).expect("hit").bytes(),
            payload.as_slice()
        );
        close(store, vfs);
    }

    #[test]
    fn damaged_entry_is_replaced_and_another_identity_is_a_miss() {
        let dir = TempDir::new("warm-recovery");
        let file = fake_file("G:\\data\\warm.rpf");
        let entry = make_entry(&file, 0x100, &[0x42; 64]);
        let wanted = Wanted {
            key: entry.key,
            file: &file,
        };
        {
            let (store, vfs) = open(&dir.0, 16 << 20);
            append_entry(&store, &vfs, &entry);
            // Damage the payload on disk, then read it: a miss and a drop.
            let stored = vfs.entry(pak_key(&entry.key)).unwrap();
            let handle = OpenOptions::new().write(true).open(vfs.path()).unwrap();
            let at = stored.data_offset;
            let byte = std::fs::read(vfs.path()).unwrap()[at as usize] ^ 0xff;
            handle.seek_write(&[byte], at).unwrap();
            drop(handle);
            assert!(wanted.get_from(&store).is_none());
            assert!(vfs.entry(pak_key(&entry.key)).is_none());
            append_entry(&store, &vfs, &entry);
            close(store, vfs);
        }
        {
            let (store, vfs) = open(&dir.0, 16 << 20);
            assert_eq!(
                wanted.get_from(&store).expect("replacement wins").bytes(),
                &[0x42; 64]
            );

            // Replace the record with one of another identity: never served,
            // and the `.pak` is not emptied by it.
            let pak = pak_key(&entry.key);
            let mut other = identity();
            other[0] ^= 1;
            let foreign = encode_record(&entry.key, &file.path, &[0x42; 64], &other).unwrap();
            vfs.insert(
                pak,
                KIND_DSTORAGE,
                [store.identity_fold, META_FORMAT],
                foreign,
            )
            .unwrap();
            vfs.flush().unwrap();
            assert!(wanted.get_from(&store).is_none());
            assert!(vfs.stats().entries > 0);
            close(store, vfs);
        }
    }

    #[test]
    fn reader_buffer_reused_and_outlier_not_retained() {
        let dir = TempDir::new("scratch");
        let file = fake_file("G:\\data\\mips.rpf");
        let (store, vfs) = open(&dir.0, 64 << 20);

        let normal = vec![0x5Au8; 256 << 10];
        let outlier = vec![0xA5u8; RETAIN_CAP + 4096];
        let e_normal = make_entry(&file, 0x100, &normal);
        let e_outlier = make_entry(&file, 0x200, &outlier);
        append_entry(&store, &vfs, &e_normal);
        append_entry(&store, &vfs, &e_outlier);

        let w_normal = Wanted {
            key: e_normal.key,
            file: &file,
        };
        let first_ptr = {
            let s = w_normal.get_from(&store).expect("first read");
            assert_eq!(s.bytes(), normal.as_slice());
            s.record.as_ptr() as usize
        };
        let second_ptr = {
            let s = w_normal.get_from(&store).expect("second read");
            assert_eq!(s.bytes(), normal.as_slice());
            s.record.as_ptr() as usize
        };
        assert_eq!(
            first_ptr, second_ptr,
            "steady-state cache hits must reuse the buffer"
        );

        let w_outlier = Wanted {
            key: e_outlier.key,
            file: &file,
        };
        {
            let s = w_outlier.get_from(&store).expect("outlier read");
            assert_eq!(s.bytes(), outlier.as_slice());
            assert!(s.record.capacity() > RETAIN_CAP);
        }
        // An oversized record must not displace the normal buffer.
        let next = w_normal.get_from(&store).expect("normal read again");
        assert_eq!(next.record.as_ptr() as usize, first_ptr);
        close(store, vfs);
    }

    #[test]
    fn over_cap_skips_a_record_and_keeps_a_later_exact_fit() {
        let dir = TempDir::new("batch-cap");
        let file = fake_file("batch.rpf");
        let (first, vfs) = open(&dir.0, 64 << 20);
        let batch = [
            make_entry(&file, 0x100, &[1; 4096]),
            make_entry(&file, 0x200, &[7; 64]),
        ];
        let start = file_len(&vfs);
        // The cap is on the file: make room for only the second record.
        let second = PAK_HEAD + file.path.len() + 64 + PAK_TAIL;
        let store = Store::with_identity(&dir.0, start + second as u64, first.identity);
        let _ = store.vfs.set(Arc::clone(&vfs));
        drop(first);
        append_batch(&store, &vfs, &batch).unwrap();
        vfs.flush().unwrap();
        assert_eq!(store.over_cap.load(Relaxed), 1);
        assert_eq!(vfs.stats().entries, 1);
        assert!(vfs.entry(pak_key(&batch[0].key)).is_none());
        let hit = Wanted {
            key: batch[1].key,
            file: &file,
        };
        assert_eq!(hit.get_from(&store).unwrap().bytes(), &[7; 64]);
        close(store, vfs);
    }

    #[test]
    fn batches_stop_before_crossing_16_mib_and_drain_an_oversized_entry_alone() {
        let file = fake_file("batch.rpf");
        let mib = 1 << 20;
        let payload = vec![0; 16 * mib + 1];
        let mut queue: VecDeque<_> = [15 * mib, mib + 1, 15 * mib - 1, 16 * mib + 1, 1]
            .into_iter()
            .enumerate()
            .map(|(i, len)| make_entry(&file, i as u64, &payload[..len]))
            .collect();
        let mut batch = Vec::new();
        for expected in [
            &[15 * mib][..],
            &[mib + 1, 15 * mib - 1],
            &[16 * mib + 1],
            &[1],
        ] {
            batch.clear();
            take_batch(&mut queue, &mut batch);
            assert_eq!(
                batch
                    .iter()
                    .map(|entry| entry.bytes.data.len())
                    .collect::<Vec<_>>(),
                expected
            );
        }
        assert!(queue.is_empty());
    }

    #[test]
    fn pressure_scales_queue_admission_and_draining_keeps_pending_consistent() {
        use larp_gpu::ram_pressure::RamLevel;

        static LOCAL: LazyLock<Store> = LazyLock::new(|| Store::new(Path::new(""), u64::MAX));
        let store = &*LOCAL;
        let file = fake_file("G:\\data\\pressure.rpf");
        let wanted = |offset, len| Wanted {
            key: fake_key(&file, offset, len),
            file: &file,
        };

        assert_eq!(queue_budget(RamLevel::Normal), 256 << 20);
        assert_eq!(queue_budget(RamLevel::Moderate), 128 << 20);
        assert_eq!(queue_budget(RamLevel::High), 64 << 20);
        assert_eq!(queue_budget(RamLevel::Critical), 0);

        // Critical skips optional disk-cache queueing completely without charging bytes.
        assert!(
            store
                .keep_for_level(&[0xAB; 16], RamLevel::Critical)
                .is_none()
        );
        assert!(store.keep_for_level(&[], RamLevel::Critical).is_none());
        assert_eq!(store.pending.load(Relaxed), 0);
        assert_eq!(store.dropped.load(Relaxed), 2);

        // Moderate (128 MiB) and High (64 MiB) enforce scaled admission ceilings.
        let moderate_cap = queue_budget(RamLevel::Moderate);
        store.pending.store(moderate_cap - 4, Relaxed);
        assert!(store.keep_for_level(&[1; 8], RamLevel::Moderate).is_none());
        assert!(store.keep_for_level(&[1; 4], RamLevel::High).is_none());
        let exact_mod = store
            .keep_for_level(&[1; 4], RamLevel::Moderate)
            .expect("fits Moderate cap");
        assert_eq!(store.pending.load(Relaxed), moderate_cap);
        let normal_room = store
            .keep_for_level(&[2; 8], RamLevel::Normal)
            .expect("Normal still has headroom above Moderate");
        assert_eq!(store.pending.load(Relaxed), moderate_cap + 8);
        drop((exact_mod, normal_room));
        assert_eq!(
            store.pending.fetch_sub(moderate_cap - 4, Relaxed),
            moderate_cap - 4
        );
        assert_eq!(store.pending.load(Relaxed), 0);

        // Queue 4 entries (4096 B) plus 1 unqueued in-flight Kept (512 B) and verify
        // partial and critical draining preserve exact store.pending accounting.
        for i in 0..4u64 {
            let kept = store
                .keep_for_level(&[i as u8; 1024], RamLevel::Normal)
                .expect("admitted");
            wanted(i * 1024, 1024).put(kept);
        }
        let in_flight = store
            .keep_for_level(&[9; 512], RamLevel::Normal)
            .expect("in-flight kept");
        assert_eq!(store.queue.lock().unwrap().len(), 4);
        assert_eq!(store.pending.load(Relaxed), 4096 + 512);

        let freed_partial = store.trim_queue_to(2048, false);
        assert_eq!(freed_partial, 2048);
        {
            let q = store.queue.lock().unwrap();
            assert_eq!(q.len(), 2);
            assert_eq!(q[0].bytes.data[0], 0);
            assert_eq!(q[1].bytes.data[0], 1);
        }
        assert_eq!(store.pending.load(Relaxed), 2048 + 512);

        let freed_critical =
            store.trim_queue_to(RamLevel::Critical.scale_usize(QUEUE_BYTES as usize), true);
        assert_eq!(freed_critical, 2048);
        {
            let q = store.queue.lock().unwrap();
            assert!(q.is_empty());
            assert_eq!(q.capacity(), 0);
        }
        assert_eq!(store.pending.load(Relaxed), 512);
        drop(in_flight);
        assert_eq!(store.pending.load(Relaxed), 0);
    }
}
