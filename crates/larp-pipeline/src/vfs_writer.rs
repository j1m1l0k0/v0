//! Background writer of the shader cache `.pak`.
//!
//! One dedicated thread owns the file. Foreground threads hand it
//! [`PakWrite`] payloads through a bounded [`crossbeam_channel`] and get
//! [`WriterCommand::Flush`] acknowledgements when they need the bytes on
//! disk. The writer batches entries (32 entries or 500 ms, whichever comes
//! first), compresses them with LZ4, appends them over the previous TOC and
//! rewrites the TOC plus [`crate::pak_format::PakFooter`] after them.
//!
//! When dead space grows past a quarter of the file, the writer compacts the
//! `.pak` into a sibling temporary file, keeps only live payloads and
//! atomically renames it over the old file. The [`VfsWriter::generation`]
//! counter is bumped at that point so mapped readers know to reopen.
//!
//! One writer owns a `.pak` at a time: opening takes an exclusive OS lock on
//! `<pak>.lock`, so a second process (or handle) fails with
//! [`VfsError::Busy`] instead of interleaving appends. Readers do not take
//! the lock: they only map and validate the footer.
//!
//! The queue between the foreground and the writer is bounded twice: by the
//! [`COMMAND_CAPACITY`] commands of the channel and by [`MAX_QUEUED_BYTES`]
//! payload bytes, so a burst of large blobs cannot queue gigabytes.

use std::collections::{BTreeMap, BTreeSet};
use std::collections::btree_map::Entry;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use thiserror::Error;

use crate::pak_format::{
    COMPRESSION_LZ4, COMPRESSION_NONE, FOOTER_SIZE, PAK_MAGIC, PakEntry, PakError, PakFooter,
    align_up_64, parse_toc, payload_crc32, serialize_toc,
};

/// Commands the writer thread consumes.
#[derive(Debug)]
pub enum WriterCommand {
    /// Append one entry at the next batch flush.
    Write(PakWrite),
    /// Append one entry and mark the flag `true` once its batch footer is written on disk.
    #[doc(hidden)]
    WriteTracked(PakWrite, Arc<AtomicBool>),
    /// Flush the pending batch, then acknowledge.
    Flush(Sender<Result<(), VfsError>>),
    /// Flush, then compact the file, then acknowledge.
    Vacuum(Sender<Result<VacuumOutcome, VfsError>>),
    /// Flush, keep only these keys, compact the file, then acknowledge.
    Prune(BTreeSet<u64>, Sender<Result<VacuumOutcome, VfsError>>),
    /// Flush, close the file and end the thread.
    Shutdown(Sender<Result<(), VfsError>>),
}

/// One payload handed to the writer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PakWrite {
    /// Content key (the shader source hash).
    pub key: u64,
    /// Compiler stamp of the translation.
    pub compiler_stamp: u64,
    /// `ShaderFeatures` bits used by the translation, as `u64`.
    pub feature_mask: u64,
    /// `pak_format::KIND_SHADER` today.
    pub kind: u8,
    /// Uncompressed bytes to store.
    pub payload: Vec<u8>,
}

/// Result of an atomic compaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VacuumOutcome {
    /// Entries copied to the new file.
    pub entries_kept: u32,
    /// File size before compaction.
    pub bytes_before: u64,
    /// File size after compaction.
    pub bytes_after: u64,
    /// [`VfsWriter::generation`] after the rename.
    pub generation: u64,
}

/// Counters shared between the writer thread and its handle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriterStats {
    /// Entries accepted since the writer opened.
    pub entries: u64,
    /// Batches written to disk.
    pub flushes: u64,
    /// Compactions performed.
    pub vacuums: u64,
    /// Payload bytes written (compressed).
    pub bytes_written: u64,
    /// Dead bytes currently in the file.
    pub dead_bytes: u64,
}

/// Errors of the shader cache VFS.
#[derive(Debug, Error)]
pub enum VfsError {
    #[error(transparent)]
    Pak(#[from] PakError),
    #[error(transparent)]
    Policy(#[from] larp_core::PolicyError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("vfs writer is no longer running")]
    Stopped,
    #[error("vfs writer thread panicked")]
    WorkerPanicked,
    #[error("vfs writer rejected the command: {0}")]
    Command(String),
    #[error("another writer owns {path}")]
    Busy { path: PathBuf },
    #[error("corrupt shader cache entry {key:#018x}: {reason}")]
    CorruptEntry { key: u64, reason: String },
}

/// How long the writer waits before flushing a partial batch.
pub const BATCH_INTERVAL: Duration = Duration::from_millis(500);

/// How many entries the writer batches before flushing.
pub const BATCH_MAX_ENTRIES: usize = 32;

/// How much of the file may be dead before an automatic vacuum.
pub const VACUUM_DEAD_RATIO_DIVISOR: u64 = 4;

/// How many commands may queue between the foreground and the writer.
const COMMAND_CAPACITY: usize = 1024;

/// How many payload bytes may queue between the foreground and the writer.
///
/// The command channel alone bounds the queue by [`COMMAND_CAPACITY`]
/// commands; with multi-megabyte pipeline blobs that is still gigabytes of
/// resident memory, so the queued payload bytes are bounded too.
pub const MAX_QUEUED_BYTES: u64 = 256 * 1024 * 1024;

/// Why a reservation of the [`ByteBudget`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BudgetError {
    /// The budget is momentarily exhausted: wait for the writer to drain.
    Full,
    /// The writer is gone: waiting would never succeed.
    Closed,
}

/// State of a [`ByteBudget`], shared between the foreground handles and the
/// writer thread.
#[derive(Debug, Default)]
struct BudgetState {
    /// Bytes reserved by queued (or about to be queued) writes.
    used: u64,
    /// Set when the writer stopped: waiters give up instead of waiting for
    /// a drain that will never come.
    closed: bool,
}

/// Bounds the payload bytes queued between the foreground and the writer.
///
/// A write reserves its payload size before sending its command; the writer
/// releases it when it consumes the command. A reservation that could never
/// fit (a single payload larger than the whole budget) is admitted while
/// nothing else is queued: refusing it would block the writer forever on a
/// command it can never receive.
struct ByteBudget {
    state: Mutex<BudgetState>,
    condvar: Condvar,
    max: u64,
}

impl ByteBudget {
    fn new(max: u64) -> Self {
        ByteBudget {
            state: Mutex::new(BudgetState::default()),
            condvar: Condvar::new(),
            max,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether `bytes` fits now: empty always accepts one payload.
    fn fits(state: &BudgetState, max: u64, bytes: u64) -> bool {
        bytes == 0 || state.used == 0 || state.used.saturating_add(bytes) <= max
    }

    /// Blocks until `bytes` fit, then reserves them; `Err` once the budget
    /// is closed (the writer stopped).
    fn reserve(&self, bytes: u64) -> Result<(), BudgetError> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return Err(BudgetError::Closed);
            }
            if Self::fits(&state, self.max, bytes) {
                state.used += bytes;
                return Ok(());
            }
            state = self
                .condvar
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    /// Reserves `bytes` without waiting.
    fn try_reserve(&self, bytes: u64) -> Result<(), BudgetError> {
        let mut state = self.lock();
        if state.closed {
            return Err(BudgetError::Closed);
        }
        if !Self::fits(&state, self.max, bytes) {
            return Err(BudgetError::Full);
        }
        state.used += bytes;
        Ok(())
    }

    /// Releases a reservation: the command carrying those bytes was consumed
    /// (or failed to be sent).
    fn release(&self, bytes: u64) {
        let mut state = self.lock();
        state.used = state.used.saturating_sub(bytes);
        drop(state);
        self.condvar.notify_all();
    }

    /// Wakes every blocked write: the writer is gone, nothing will drain.
    fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        drop(state);
        self.condvar.notify_all();
    }
}

/// Handle to the writer thread.
///
/// The API the reader and the tests use:
///
/// ```text
/// VfsWriter::open(path: impl Into<PathBuf>) -> Result<VfsWriter, VfsError>
/// VfsWriter::write(&self, entry: PakWrite) -> Result<(), VfsError>
/// VfsWriter::flush(&self) -> Result<(), VfsError>
/// VfsWriter::vacuum(&self) -> Result<VacuumOutcome, VfsError>
/// VfsWriter::shutdown(self) -> Result<(), VfsError>
/// VfsWriter::generation(&self) -> u64
/// VfsWriter::stats(&self) -> WriterStats
/// VfsWriter::path(&self) -> &Path
/// ```
pub struct VfsWriter {
    /// The `.pak` this writer owns.
    pub(crate) path: PathBuf,
    /// Exclusive OS lock on `<pak>.lock`, held for the writer's lifetime.
    _lock: File,
    /// Commands to the writer thread.
    pub(crate) tx: Sender<WriterCommand>,
    /// Payload-byte budget of the queue, shared with the writer thread.
    budget: Arc<ByteBudget>,
    /// Bumped on every atomic vacuum, so mapped readers remap.
    pub(crate) generation: Arc<AtomicU64>,
    /// Bumped lock-free after every batch/durable footer write on disk.
    pub(crate) flushes: Arc<AtomicU64>,
    /// Counters shared with the writer thread.
    pub(crate) stats: Arc<Mutex<WriterStats>>,
    /// The writer thread, joined on shutdown.
    pub(crate) join: Option<std::thread::JoinHandle<()>>,
}

impl VfsWriter {
    /// Opens (or creates) the `.pak` at `path` and starts its writer thread.
    ///
    /// Takes the exclusive lock on `<pak>.lock` first: a second writer for
    /// the same file fails with [`VfsError::Busy`]. The path must be outside
    /// the larp source tree ([`larp_core::ensure_outside_repo`]), like every
    /// other place game-derived data is written.
    ///
    /// An existing file is scanned for the newest valid footer and its TOC is
    /// loaded, later entries for the same key replacing earlier ones.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, VfsError> {
        Self::open_with_budget(path, MAX_QUEUED_BYTES)
    }

    /// [`Self::open`] with an explicit payload-byte budget of the queue.
    fn open_with_budget(
        path: impl Into<PathBuf>,
        max_queued_bytes: u64,
    ) -> Result<Self, VfsError> {
        let path = path.into();
        larp_core::ensure_outside_repo(&path)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let lock = open_lock(&path)?;
        // Temporary files of a writer that died mid-vacuum are ours to clean:
        // the lock proves no other writer is alive.
        remove_stale_temporaries(&path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&path)?;
        let file_len = file.metadata()?.len();
        let (toc, footer) = if file_len == 0 {
            (BTreeMap::new(), None)
        } else {
            read_index_from_file(&file, file_len)?
        };

        let generation = Arc::new(AtomicU64::new(0));
        let flushes = Arc::new(AtomicU64::new(0));
        let stats = Arc::new(Mutex::new(WriterStats {
            dead_bytes: footer.map_or(0, |footer| footer.dead_bytes),
            ..WriterStats::default()
        }));
        let (tx, rx) = crossbeam_channel::bounded(COMMAND_CAPACITY);
        let budget = Arc::new(ByteBudget::new(max_queued_bytes));
        let worker = Worker {
            path: path.clone(),
            file,
            file_len,
            toc,
            footer,
            pending: Vec::new(),
            generation: Arc::clone(&generation),
            flushes: Arc::clone(&flushes),
            stats: Arc::clone(&stats),
            budget: Arc::clone(&budget),
        };
        let join = std::thread::Builder::new()
            .name("vfs-writer".to_owned())
            .spawn(move || worker.run(rx))?;
        Ok(VfsWriter {
            path,
            _lock: lock,
            tx,
            budget,
            generation,
            flushes,
            stats,
            join: Some(join),
        })
    }

    /// The `.pak` this writer owns.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Generation of the mapped file: changes after every vacuum.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Lock-free count of completed batch/durable flushes on disk.
    pub(crate) fn flush_count(&self) -> u64 {
        self.flushes.load(Ordering::Acquire)
    }

    /// A copy of the writer counters.
    pub fn stats(&self) -> WriterStats {
        match self.stats.lock() {
            Ok(stats) => *stats,
            // A poisoned counter says nothing about the written file: the
            // last consistent snapshot is still the best answer.
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Queues one payload; it reaches the disk at the next batch flush.
    ///
    /// Blocks while the command channel is full or the queued payload bytes
    /// exceed [`MAX_QUEUED_BYTES`] (the writer is the only consumer, so this
    /// is backpressure, not a deadlock); returns an error once the writer is
    /// gone, including when a shutdown wakes the wait.
    pub fn write(&self, entry: PakWrite) -> Result<(), VfsError> {
        self.write_cmd(entry, None)
    }

    pub(crate) fn write_tracked(
        &self,
        entry: PakWrite,
        published: Arc<AtomicBool>,
    ) -> Result<(), VfsError> {
        self.write_cmd(entry, Some(published))
    }

    fn write_cmd(
        &self,
        entry: PakWrite,
        published: Option<Arc<AtomicBool>>,
    ) -> Result<(), VfsError> {
        let bytes = entry.payload.len() as u64;
        match self.budget.reserve(bytes) {
            Ok(()) => {}
            // The writer stopped while this write was waiting: it was woken
            // by the shutdown, not drained.
            Err(BudgetError::Closed) => return Err(VfsError::Stopped),
            Err(BudgetError::Full) => unreachable!("reserve only returns once it fits"),
        }
        let cmd = match published {
            Some(flag) => WriterCommand::WriteTracked(entry, flag),
            None => WriterCommand::Write(entry),
        };
        if self.tx.send(cmd).is_err() {
            self.budget.release(bytes);
            return Err(self.worker_gone());
        }
        update_stats(&self.stats, |stats| stats.entries += 1);
        Ok(())
    }

    /// [`Self::write`] without waiting for room: the command is refused
    /// while the channel or the payload-byte budget is full, so a
    /// best-effort import can be dropped instead of stalling the caller.
    pub fn try_write(&self, entry: PakWrite) -> Result<(), VfsError> {
        self.try_write_cmd(entry, None)
    }

    pub(crate) fn try_write_tracked(
        &self,
        entry: PakWrite,
        published: Arc<AtomicBool>,
    ) -> Result<(), VfsError> {
        self.try_write_cmd(entry, Some(published))
    }

    fn try_write_cmd(
        &self,
        entry: PakWrite,
        published: Option<Arc<AtomicBool>>,
    ) -> Result<(), VfsError> {
        let bytes = entry.payload.len() as u64;
        match self.budget.try_reserve(bytes) {
            Ok(()) => {}
            Err(BudgetError::Full) => {
                return Err(VfsError::Command(
                    "the writer queue byte budget is full".to_owned(),
                ));
            }
            Err(BudgetError::Closed) => return Err(VfsError::Stopped),
        }
        let cmd = match published {
            Some(flag) => WriterCommand::WriteTracked(entry, flag),
            None => WriterCommand::Write(entry),
        };
        match self.tx.try_send(cmd) {
            Ok(()) => {
                update_stats(&self.stats, |stats| stats.entries += 1);
                Ok(())
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                self.budget.release(bytes);
                Err(VfsError::Command("the writer queue is full".to_owned()))
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                self.budget.release(bytes);
                Err(self.worker_gone())
            }
        }
    }

    /// Flushes every queued write and waits until it is on disk.
    pub fn flush(&self) -> Result<(), VfsError> {
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        self.tx
            .send(WriterCommand::Flush(ack_tx))
            .map_err(|_| self.worker_gone())?;
        ack_rx.recv().unwrap_or_else(|_| Err(self.worker_gone()))
    }

    /// Flushes, then atomically compacts the file and reports the result.
    pub fn vacuum(&self) -> Result<VacuumOutcome, VfsError> {
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        self.tx
            .send(WriterCommand::Vacuum(ack_tx))
            .map_err(|_| self.worker_gone())?;
        ack_rx.recv().unwrap_or_else(|_| Err(self.worker_gone()))
    }

    /// Flushes, keeps only `keep`'s entries, compacts and reports the result.
    pub fn prune(&self, keep: &BTreeSet<u64>) -> Result<VacuumOutcome, VfsError> {
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        self.tx
            .send(WriterCommand::Prune(keep.clone(), ack_tx))
            .map_err(|_| self.worker_gone())?;
        ack_rx.recv().unwrap_or_else(|_| Err(self.worker_gone()))
    }

    /// Flushes pending writes, stops the writer thread and joins it.
    pub fn shutdown(mut self) -> Result<(), VfsError> {
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        let result = if self.tx.send(WriterCommand::Shutdown(ack_tx)).is_ok() {
            ack_rx.recv().unwrap_or_else(|_| Err(self.worker_gone()))
        } else {
            Err(self.worker_gone())
        };
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            return Err(VfsError::WorkerPanicked);
        }
        result
    }

    /// Best guess of why the worker stopped answering.
    fn worker_gone(&self) -> VfsError {
        match &self.join {
            Some(join) if join.is_finished() => VfsError::WorkerPanicked,
            _ => VfsError::Stopped,
        }
    }
}

impl Drop for VfsWriter {
    fn drop(&mut self) {
        // Best effort: a worker that already died makes both calls fail
        // immediately, and a healthy one flushes the pending batch.
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        if self.tx.send(WriterCommand::Shutdown(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(30));
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// State owned by the writer thread: the file handle, the live index and the
/// batch accumulated since the last flush.
struct Worker {
    path: PathBuf,
    file: File,
    /// Current length of the file on disk.
    file_len: u64,
    /// Latest entry per key, in memory.
    toc: BTreeMap<u64, PakEntry>,
    /// Footer of the last committed TOC, if the file had one.
    footer: Option<PakFooter>,
    /// Writes received but not yet appended.
    pending: Vec<(PakWrite, Option<Arc<AtomicBool>>)>,
    generation: Arc<AtomicU64>,
    flushes: Arc<AtomicU64>,
    stats: Arc<Mutex<WriterStats>>,
    /// Payload-byte budget, released as commands are consumed.
    budget: Arc<ByteBudget>,
}

/// Closes the [`ByteBudget`] when dropped: at the end of [`Worker::run`], or
/// while it unwinds. A producer blocked in [`ByteBudget::reserve`] must never
/// wait for a drain that cannot come.
struct BudgetClose(Arc<ByteBudget>);

impl Drop for BudgetClose {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Worker {
    /// Consumes commands until a shutdown, a disconnect or a fatal error.
    fn run(mut self, rx: Receiver<WriterCommand>) {
        // Owned by this function, so it drops on every exit, a panic included.
        let _budget_close = BudgetClose(Arc::clone(&self.budget));
        loop {
            match rx.recv_timeout(BATCH_INTERVAL) {
                Ok(WriterCommand::Write(write)) => {
                    // The payload now belongs to this thread: the queued-byte
                    // budget is free for the next foreground write.
                    self.budget.release(write.payload.len() as u64);
                    self.pending.push((write, None));
                    if self.pending.len() >= BATCH_MAX_ENTRIES && self.flush_batch().is_err() {
                        // The file may be inconsistent: stop answering.
                        // Foreground callers observe the disconnect.
                        break;
                    }
                }
                Ok(WriterCommand::WriteTracked(write, published)) => {
                    self.budget.release(write.payload.len() as u64);
                    self.pending.push((write, Some(published)));
                    if self.pending.len() >= BATCH_MAX_ENTRIES && self.flush_batch().is_err() {
                        break;
                    }
                }
                Ok(WriterCommand::Flush(ack)) => {
                    let result = self.flush();
                    let failed = result.is_err();
                    let _ = ack.send(result);
                    if failed {
                        break;
                    }
                }
                Ok(WriterCommand::Vacuum(ack)) => {
                    // A durable flush would already auto-vacuum; the soft flush
                    // keeps the dead bytes for the explicit compaction below.
                    match self.flush_batch() {
                        Err(e) => {
                            let _ = ack.send(Err(e));
                            break;
                        }
                        Ok(()) => {
                            // A failed compaction leaves the old file
                            // consistent: report it but keep the writer alive.
                            let _ = ack.send(self.compact());
                        }
                    }
                }
                Ok(WriterCommand::Prune(keep, ack)) => {
                    // Writes queued before the prune are kept: they were asked
                    // for after the caller built its set.
                    let mut keep = keep;
                    keep.extend(self.pending.iter().map(|(write, _)| write.key));
                    match self.flush_batch() {
                        Err(e) => {
                            let _ = ack.send(Err(e));
                            break;
                        }
                        Ok(()) => {
                            self.toc.retain(|key, _| keep.contains(key));
                            let _ = ack.send(self.compact());
                        }
                    }
                }
                Ok(WriterCommand::Shutdown(ack)) => {
                    let result = self.flush();
                    let _ = ack.send(result);
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !self.pending.is_empty() && self.flush_batch().is_err() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    // Every foreground handle is gone: persist what we have.
                    let _ = self.flush();
                    break;
                }
            }
        }
        // `_budget_close` wakes any foreground write still waiting for queue
        // room: no drain will come after this thread. This is what makes
        // shutdown (and a worker error or panic) never deadlock a blocked
        // producer.
    }

    /// Appends the pending batch, a fresh TOC and footer, syncs, and vacuums
    /// when the file got too holey.
    ///
    /// `durable` marks a commit point (an explicit flush, vacuum, shutdown or
    /// disconnect): only then are the bytes fsynced and the automatic vacuum
    /// considered. The periodic batch flush skips both: the `.pak` is a cache,
    /// the previous footer stays intact (append-only), and a crash simply
    /// recovers it by the backwards scan. Paying an fsync and a full-file
    /// rewrite every 32 entries made the writer I/O bound.
    fn flush(&mut self) -> Result<(), VfsError> {
        self.flush_impl(true)
    }

    /// The periodic batch flush: no fsync, no automatic vacuum.
    fn flush_batch(&mut self) -> Result<(), VfsError> {
        self.flush_impl(false)
    }

    fn flush_impl(&mut self, durable: bool) -> Result<(), VfsError> {
        if self.pending.is_empty() {
            // Nothing to append, but a durable commit point is still the
            // moment to compact a file that earlier replacements made holey:
            // the exit flush often finds every write already batched out.
            if durable
                && let Some(footer) = self.footer
                && footer.vacuum_needed(self.file_len)
                && let Err(e) = self.compact()
            {
                tracing::warn!(error = %e, "shader cache: compaction failed, keeping the current file");
            }
            return Ok(());
        }
        let pending = std::mem::take(&mut self.pending);
        // Intra-batch dedup: a later write of a key supersedes an earlier one.
        // The superseded payloads are never appended, so they occupy no file
        // bytes and are not dead bytes either: the dead-byte count below only
        // measures what is actually on disk.
        let mut last: BTreeMap<u64, usize> = BTreeMap::new();
        for (i, (write, _)) in pending.iter().enumerate() {
            last.insert(write.key, i);
        }
        let mut offset = self.file_len;
        let mut written = 0u64;
        for (i, (write, _)) in pending.iter().enumerate() {
            if last.get(&write.key) != Some(&i) {
                continue;
            }
            // Payloads start at 64-byte aligned offsets, so a mapped reader
            // can hand them to the decompressor without copies.
            let aligned = align_up_64(offset);
            if aligned > offset {
                write_zeros(&mut self.file, offset, aligned - offset)?;
                offset = aligned;
            }
            let uncompressed_size = u32::try_from(write.payload.len())
                .map_err(|_| VfsError::Command("payload exceeds 4 GiB".to_owned()))?;
            // LZ4 only when it shrinks the payload: a small or already dense
            // entry is stored as-is and the TOC says so.
            let compressed = lz4_flex::compress_prepend_size(&write.payload);
            let (stored, compression): (&[u8], u8) = if compressed.len() < write.payload.len() {
                (&compressed, COMPRESSION_LZ4)
            } else {
                (&write.payload, COMPRESSION_NONE)
            };
            let stored_size = u32::try_from(stored.len())
                .map_err(|_| VfsError::Command("stored payload exceeds 4 GiB".to_owned()))?;
            write_at(&mut self.file, offset, stored)?;
            let mut entry = PakEntry {
                key: write.key,
                compiler_stamp: write.compiler_stamp,
                feature_mask: write.feature_mask,
                data_offset: offset,
                compressed_size: stored_size,
                uncompressed_size,
                compression,
                kind: write.kind,
                _pad: [0; 6],
            };
            // The CRC covers the uncompressed payload: the reader verifies it
            // after decompression, so it protects the stored bytes, the index
            // and the decompressor's output with one field.
            entry.set_crc32(payload_crc32(&write.payload));
            self.toc.insert(write.key, entry);
            offset += u64::from(stored_size);
            written += u64::from(stored_size);
        }

        // The previous TOC/footer stay untouched before the new payloads: a
        // crash here leaves them recoverable by the backwards footer scan.
        let index_offset = offset;
        let mut entries: Vec<PakEntry> = self.toc.values().copied().collect();
        entries.sort_unstable_by_key(|entry| entry.data_offset);
        let toc_bytes = serialize_toc(&entries);
        write_at(&mut self.file, index_offset, &toc_bytes)?;
        let footer_offset = index_offset
            .checked_add(toc_bytes.len() as u64)
            .ok_or_else(|| VfsError::Command("pak file exceeds u64 offsets".to_owned()))?;
        let live_bytes: u64 = entries
            .iter()
            .map(|entry| u64::from(entry.compressed_size))
            .sum();
        // Everything below the TOC that no live entry references is dead:
        // replaced payloads, alignment padding and old TOCs/footers.
        let dead_bytes = index_offset.saturating_sub(live_bytes);
        let entry_count = u32::try_from(entries.len())
            .map_err(|_| VfsError::Command("too many entries for one TOC".to_owned()))?;
        let footer = PakFooter::new(entry_count, index_offset, toc_bytes.len() as u64, dead_bytes);
        write_at(&mut self.file, footer_offset, &footer.to_bytes())?;
        if durable {
            self.file.sync_data()?;
        }

        self.file_len = footer_offset + FOOTER_SIZE as u64;
        self.footer = Some(footer);
        for (_, published) in &pending {
            if let Some(flag) = published {
                flag.store(true, Ordering::Release);
            }
        }
        self.flushes.fetch_add(1, Ordering::Release);
        update_stats(&self.stats, |stats| {
            stats.flushes += 1;
            stats.bytes_written += written;
            stats.dead_bytes = dead_bytes;
        });
        if durable && footer.vacuum_needed(self.file_len)
            && let Err(e) = self.compact()
        {
            // The old file is still consistent: a failed compaction (a
            // rename held by a scanner, a full disk) must not kill the
            // writer for the rest of the process.
            tracing::warn!(error = %e, "shader cache: compaction failed, keeping the current file");
        }
        Ok(())
    }

    /// Rewrites the file with only live payloads and renames it into place.
    fn compact(&mut self) -> Result<VacuumOutcome, VfsError> {
        let bytes_before = self.file_len;
        let toc = self.toc.clone();
        let tmp_path = tmp_path(&self.path);
        let (entries, footer, file_len) =
            match write_compacted(&tmp_path, &mut self.file, self.file_len, &toc) {
                Ok(compacted) => compacted,
                Err(err) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(err);
                }
            };
        if let Err(err) = replace_file(&tmp_path, &self.path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        let generation = self.generation.fetch_add(1, Ordering::Release) + 1;
        // The old handle still refers to the renamed-away file: reopen.
        self.file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        self.file_len = file_len;
        self.toc = entries.into_iter().map(|entry| (entry.key, entry)).collect();
        self.footer = Some(footer);
        update_stats(&self.stats, |stats| {
            stats.vacuums += 1;
            stats.dead_bytes = 0;
        });
        Ok(VacuumOutcome {
            entries_kept: footer.entry_count,
            bytes_before,
            bytes_after: file_len,
            generation,
        })
    }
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

/// Finds the newest valid footer in `file` without reading the entire `.pak`
/// into memory.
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
    // Torn-tail fallback: scan backwards in bounded 4 MiB windows with
    // `FOOTER_SIZE - 1` overlap so a footer straddling a boundary is found.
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

/// Reads the newest valid footer and its TOC out of `file` using positional
/// reads, without reading payload bytes into memory.
///
/// Returns an empty index when the file has no footer yet (fresh or fully
/// corrupt cache); later TOC records for a key replace earlier ones.
fn read_index_from_file(
    file: &File,
    file_len: u64,
) -> Result<(BTreeMap<u64, PakEntry>, Option<PakFooter>), PakError> {
    let Some(footer) = find_footer_in_file(file, file_len)? else {
        return Ok((BTreeMap::new(), None));
    };
    footer.validate()?;
    footer.validate_index(file_len)?;
    let index_size = usize::try_from(footer.index_size).map_err(|_| PakError::IndexOutOfBounds {
        offset: footer.index_offset,
        size: footer.index_size,
        file_len,
    })?;
    let mut toc_bytes = vec![0u8; index_size];
    if index_size > 0 {
        read_exact_at(file, &mut toc_bytes, footer.index_offset)?;
    }
    let entries = parse_toc(&toc_bytes, footer.entry_count)?;
    Ok((retain_valid_entries(entries, file_len), Some(footer)))
}

/// Reads the newest valid footer and its TOC out of `data`.
///
/// Returns an empty index when the file has no footer yet (fresh or fully
/// corrupt cache); later TOC records for a key replace earlier ones.
#[cfg(test)]
fn read_index(data: &[u8]) -> Result<(BTreeMap<u64, PakEntry>, Option<PakFooter>), PakError> {
    // A fresh (or fully corrupt) file has no footer: start with an empty index
    // and let the first flush append one.
    if crate::pak_format::find_latest_footer(data).is_none() {
        return Ok((BTreeMap::new(), None));
    }
    let (footer, entries) = crate::pak_format::open_toc(data)?;
    Ok((retain_valid_entries(entries, data.len() as u64), Some(footer)))
}

fn retain_valid_entries(entries: Vec<PakEntry>, file_len: u64) -> BTreeMap<u64, PakEntry> {
    let mut toc = BTreeMap::new();
    for entry in entries {
        insert_latest(&mut toc, entry);
    }
    // A record whose payload lies outside the file (a torn append, a
    // truncated copy) can never be served: drop it here, so a lookup does not
    // discover it one entry at a time and a later vacuum does not carry it.
    let before = toc.len();
    toc.retain(|_, entry| entry.validate_data(file_len).is_ok());
    if toc.len() != before {
        tracing::warn!(
            dropped = before - toc.len(),
            kept = toc.len(),
            file_len,
            "shader cache: entries whose payload is outside the .pak were dropped"
        );
    }
    toc
}

/// Keeps the entry with the highest `data_offset` for a key: the file is
/// append-only, so the newest copy is the one nearest the end.
fn insert_latest(toc: &mut BTreeMap<u64, PakEntry>, entry: PakEntry) {
    match toc.entry(entry.key) {
        Entry::Occupied(mut slot) => {
            if entry.data_offset >= slot.get().data_offset {
                slot.insert(entry);
            }
        }
        Entry::Vacant(slot) => {
            slot.insert(entry);
        }
    }
}

/// Writes a compacted copy of `src` (only `toc`'s live entries) to
/// `tmp_path`, with a zero dead-byte footer. Returns the new entries, footer
/// and file length.
///
/// The payloads are copied in bounded chunks: the file can be many
/// gigabytes, and reading it whole into memory is what this used to do
/// (9.1 GiB for one measured pipeline cache).
fn write_compacted(
    tmp_path: &Path,
    src: &mut File,
    src_len: u64,
    toc: &BTreeMap<u64, PakEntry>,
) -> Result<(Vec<PakEntry>, PakFooter, u64), VfsError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(tmp_path)?;
    let mut ordered: Vec<PakEntry> = toc.values().copied().collect();
    ordered.sort_unstable_by_key(|entry| entry.data_offset);
    let mut entries = Vec::with_capacity(ordered.len());
    let mut offset = 0u64;
    let mut chunk = vec![0u8; 1 << 20];
    for entry in ordered {
        let Some(range) = entry.data_range() else {
            return Err(VfsError::CorruptEntry {
                key: entry.key,
                reason: format!(
                    "payload offset {} + size {} overflows a u64",
                    entry.data_offset, entry.compressed_size
                ),
            });
        };
        let bad_range = || VfsError::CorruptEntry {
            key: entry.key,
            reason: format!("payload range {range:?} is outside the {src_len}-byte file"),
        };
        if range.end > src_len {
            return Err(bad_range());
        }
        let aligned = align_up_64(offset);
        if aligned > offset {
            write_zeros(&mut file, offset, aligned - offset)?;
        }
        src.seek(SeekFrom::Start(range.start))?;
        let payload_len = range.end - range.start;
        let mut at = aligned;
        let mut left = payload_len;
        while left > 0 {
            let want = left.min(chunk.len() as u64) as usize;
            src.read_exact(&mut chunk[..want])?;
            write_at(&mut file, at, &chunk[..want])?;
            at += want as u64;
            left -= want as u64;
        }
        entries.push(PakEntry {
            data_offset: aligned,
            ..entry
        });
        offset = aligned + payload_len;
    }
    let index_offset = offset;
    let toc_bytes = serialize_toc(&entries);
    write_at(&mut file, index_offset, &toc_bytes)?;
    let entry_count = u32::try_from(entries.len())
        .map_err(|_| VfsError::Command("too many entries for one TOC".to_owned()))?;
    let footer = PakFooter::new(entry_count, index_offset, toc_bytes.len() as u64, 0);
    let footer_offset = index_offset
        .checked_add(toc_bytes.len() as u64)
        .ok_or_else(|| VfsError::Command("pak file exceeds u64 offsets".to_owned()))?;
    write_at(&mut file, footer_offset, &footer.to_bytes())?;
    file.sync_all()?;
    let file_len = footer_offset + FOOTER_SIZE as u64;
    Ok((entries, footer, file_len))
}

/// Sibling temporary path used by the atomic compaction.
///
/// Carries the process id and a per-call counter like the other atomic
/// writers of the workspace: a leaked temporary of a crashed writer can never
/// be mistaken for (or truncated by) a live one.
fn tmp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}-{n}", std::process::id()));
    PathBuf::from(tmp)
}

/// Opens (creating) `<pak>.lock` and takes an exclusive OS lock on it.
///
/// On Windows the standard library opens files with full sharing, so a plain
/// `open` would let two writers interleave appends; this handle is opened
/// with no sharing at all, which makes the second opener fail with
/// [`VfsError::Busy`]. The lock is released when the returned handle (and
/// the [`VfsWriter`] holding it) closes.
fn open_lock(path: &Path) -> Result<File, VfsError> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let lock_path = PathBuf::from(lock_path);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        /// `FILE_SHARE_NONE`: no other handle may open the lock file.
        const FILE_SHARE_NONE: u32 = 0;
        options.share_mode(FILE_SHARE_NONE);
    }
    match options.open(&lock_path) {
        Ok(file) => Ok(file),
        Err(e) if is_lock_contention(&e) => Err(VfsError::Busy { path: lock_path }),
        Err(e) => Err(e.into()),
    }
}

/// Whether an open error means another handle holds the lock.
///
/// Windows reports a share-mode collision as `ERROR_SHARING_VIOLATION` (32),
/// which the standard library maps to `Other`, and as access denied (5),
/// which it maps to `PermissionDenied`; Unix locks report both as
/// `WouldBlock`.
fn is_lock_contention(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::WouldBlock
    ) || error.raw_os_error() == Some(32)
}

/// Removes temporaries a dead writer left behind.
///
/// Runs only while holding the writer lock, so every `<pak>.tmp-*` found is
/// orphaned (its writer is gone) and safe to delete.
fn remove_stale_temporaries(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let Some(name) = path.file_name() else {
        return;
    };
    let prefix = format!("{}.tmp-", name.to_string_lossy());
    let Ok(dir) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in dir.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Renames `tmp` over `path`, retrying while a mapped reader or an
/// antivirus/indexer holds the destination.
///
/// Readers map the `.pak` read-only, and Rust opens files with delete sharing
/// on Windows, so the rename normally succeeds; the retry covers the short
/// windows where a scanner opened the file without sharing.
fn replace_file(tmp: &Path, path: &Path) -> std::io::Result<()> {
    const ATTEMPTS: u32 = 20;
    const BACKOFF: Duration = Duration::from_millis(25);
    /// `ERROR_SHARING_VIOLATION`, which the standard library reports as
    /// `Other` rather than `PermissionDenied`.
    const SHARING_VIOLATION: i32 = 32;
    let mut attempt = 0;
    loop {
        match std::fs::rename(tmp, path) {
            Ok(()) => return Ok(()),
            Err(e)
                if (e.kind() == std::io::ErrorKind::PermissionDenied
                    || e.raw_os_error() == Some(SHARING_VIOLATION))
                    && attempt < ATTEMPTS =>
            {
                attempt += 1;
                std::thread::sleep(BACKOFF);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Seeks to `offset` and writes `bytes`.
fn write_at(file: &mut File, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)
}

/// Writes `len` zero bytes at `offset` (alignment padding).
fn write_zeros(file: &mut File, offset: u64, len: u64) -> std::io::Result<()> {
    if len == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::Start(offset))?;
    const ZEROS: [u8; 64] = [0; 64];
    let mut remaining = len;
    while remaining > 0 {
        let chunk = remaining.min(ZEROS.len() as u64) as usize;
        file.write_all(&ZEROS[..chunk])?;
        remaining -= chunk as u64;
    }
    Ok(())
}

/// Applies `update` to the shared counters, ignoring mutex poisoning.
fn update_stats(stats: &Mutex<WriterStats>, update: impl FnOnce(&mut WriterStats)) {
    match stats.lock() {
        Ok(mut stats) => update(&mut stats),
        Err(poisoned) => update(&mut poisoned.into_inner()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pak_format::{Integrity, KIND_SHADER, entry_map, entry_payload, open_toc};

    fn temp_pak(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("julia-vfs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("cache.pak")
    }

    #[cfg(windows)]
    #[test]
    fn replacing_retries_a_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = temp_pak("replace-sharing");
        let tmp = path.with_extension("tmp");
        std::fs::write(&path, b"old").unwrap();
        std::fs::write(&tmp, b"new").unwrap();
        // No sharing: the rename fails with ERROR_SHARING_VIOLATION until the
        // handle closes, which the retry must wait out.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                drop(held);
            });
            replace_file(&tmp, &path).unwrap();
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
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

    fn write_entry(writer: &VfsWriter, key: u64, payload: &[u8]) {
        writer
            .write(PakWrite {
                key,
                compiler_stamp: 1,
                feature_mask: 0,
                kind: KIND_SHADER,
                payload: payload.to_vec(),
            })
            .unwrap();
    }

    #[test]
    fn an_entry_past_the_end_is_dropped_when_the_index_is_read() {
        // A TOC record whose payload lies outside the file (a torn append or a
        // truncated copy) is never served: the index keeps only what the file
        // can hold.
        let payload = b"good payload";
        let entry = |key: u64, offset: u64, size: u32| PakEntry {
            key,
            compiler_stamp: 1,
            data_offset: offset,
            compressed_size: size,
            uncompressed_size: size,
            ..Default::default()
        };
        let toc = serialize_toc(&[
            entry(1, 0, payload.len() as u32),
            entry(2, 4096, 32), // past the end of this file
        ]);
        let footer = PakFooter::new(2, payload.len() as u64, toc.len() as u64, 0);
        let mut bytes = payload.to_vec();
        bytes.extend_from_slice(&toc);
        bytes.extend_from_slice(&footer.to_bytes());
        let (toc, footer) = read_index(&bytes).unwrap();
        assert!(footer.is_some());
        assert!(toc.contains_key(&1), "the entry inside the file stays");
        assert!(!toc.contains_key(&2), "the entry outside it is dropped");

        let path = temp_pak("out-of-bounds-file");
        std::fs::write(&path, &bytes).unwrap();
        let file = File::open(&path).unwrap();
        let (file_toc, file_footer) = read_index_from_file(&file, bytes.len() as u64).unwrap();
        assert_eq!(file_footer, footer);
        assert_eq!(file_toc, toc);
    }

    #[test]
    fn positional_index_recovers_a_footer_straddling_a_4_mib_window_boundary() {
        const WINDOW: usize = 4 * 1024 * 1024;
        let path = temp_pak("boundary-recovery");
        let payload = b"recovered payload";
        let first = PakEntry {
            key: 11,
            compiler_stamp: 1,
            data_offset: 0,
            compressed_size: 4,
            uncompressed_size: 4,
            ..Default::default()
        };
        let second = PakEntry {
            key: 11,
            compiler_stamp: 2,
            data_offset: 64,
            compressed_size: payload.len() as u32,
            uncompressed_size: payload.len() as u32,
            ..Default::default()
        };
        let toc = serialize_toc(&[first, second]);
        // Place the 48-byte footer so it straddles the 4 MiB backwards-scan
        // window boundary (`file_len - WINDOW`) by 17 bytes.
        let index_offset = 128u64;
        let footer = PakFooter::new(2, index_offset, toc.len() as u64, 0);
        let footer_offset = index_offset as usize + toc.len();
        let file_len = footer_offset + 17 + WINDOW;
        let mut bytes = vec![0u8; file_len];
        bytes[..4].copy_from_slice(b"old!");
        bytes[64..64 + payload.len()].copy_from_slice(payload);
        bytes[index_offset as usize..footer_offset].copy_from_slice(&toc);
        bytes[footer_offset..footer_offset + FOOTER_SIZE].copy_from_slice(&footer.to_bytes());
        // Corrupt trailing bytes to simulate a multi-megabyte torn append.
        bytes[file_len - 16..].copy_from_slice(b"torn-append-tail");
        std::fs::write(&path, &bytes).unwrap();

        let file = File::open(&path).unwrap();
        let (from_file, file_footer) = read_index_from_file(&file, file_len as u64).unwrap();
        let (from_slice, slice_footer) = read_index(&bytes).unwrap();
        assert_eq!(file_footer, Some(footer));
        assert_eq!(file_footer, slice_footer);
        assert_eq!(from_file, from_slice);
        assert_eq!(from_file[&11].compiler_stamp, 2, "latest data_offset wins");
    }

    #[test]
    fn flush_and_vacuum_round_trip() {
        let path = temp_pak("round-trip");
        let writer = VfsWriter::open(&path).unwrap();
        write_entry(&writer, 1, b"first payload");
        write_entry(&writer, 2, b"second payload");
        writer.flush().unwrap();
        assert!(path.exists());

        let before = writer.generation();
        let outcome = writer.vacuum().unwrap();
        assert_eq!(outcome.entries_kept, 2);
        assert_eq!(outcome.bytes_after, std::fs::metadata(&path).unwrap().len());
        assert!(outcome.generation > before);
        assert_eq!(writer.generation(), outcome.generation);
        assert_eq!(writer.stats().dead_bytes, 0);

        // Replacing a key leaves the old payload dead and the new one wins.
        write_entry(&writer, 1, b"first payload v2");
        writer.flush().unwrap();
        writer.shutdown().unwrap();

        let data = std::fs::read(&path).unwrap();
        let (footer, entries) = open_toc(&data).unwrap();
        assert_eq!(footer.entry_count, 2);
        let entry = entry_map(&entries)[&1];
        let stored = entry_payload(&data, &entry).unwrap();
        let plain = match entry.compression {
            COMPRESSION_LZ4 => lz4_flex::decompress_size_prepended(stored).unwrap(),
            COMPRESSION_NONE => stored.to_vec(),
            other => panic!("unexpected compression {other}"),
        };
        assert_eq!(plain, b"first payload v2");
        assert_eq!(
            entry.integrity(),
            Integrity::Checked(payload_crc32(b"first payload v2"))
        );
    }

    /// A payload for the byte-budget tests.
    fn budget_write(key: u64, len: usize) -> PakWrite {
        PakWrite {
            key,
            compiler_stamp: 1,
            feature_mask: 0,
            kind: KIND_SHADER,
            payload: vec![0x5A; len],
        }
    }

    #[test]
    fn try_write_is_refused_when_the_byte_budget_is_exhausted() {
        let path = temp_pak("budget-try");
        let writer = VfsWriter::open_with_budget(&path, 1024).unwrap();
        // Hold the whole budget, as a queued command would.
        writer.budget.try_reserve(1024).unwrap();
        match writer.try_write(budget_write(1, 16)) {
            Err(VfsError::Command(_)) => {}
            other => panic!("expected Command, got {other:?}"),
        }
        writer.budget.release(1024);
        writer.try_write(budget_write(1, 16)).unwrap();
        writer.shutdown().unwrap();
    }

    #[test]
    fn write_blocks_on_the_byte_budget_until_it_is_released() {
        let path = temp_pak("budget-block");
        let writer = VfsWriter::open_with_budget(&path, 1024).unwrap();
        writer.budget.try_reserve(1024).unwrap();
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let result = writer.write(budget_write(1, 128));
                done_tx.send(result.is_ok()).unwrap();
            });
            assert!(
                matches!(
                    done_rx.recv_timeout(Duration::from_millis(100)),
                    Err(RecvTimeoutError::Timeout)
                ),
                "the write must wait while the budget is held"
            );
            writer.budget.release(1024);
            assert!(
                done_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                "the write resumes once the budget is released"
            );
        });
        writer.shutdown().unwrap();
    }

    #[test]
    fn a_closed_budget_wakes_a_blocked_write() {
        // The shutdown path: the worker closes the budget when it exits, so a
        // write waiting for room fails instead of waiting forever.
        let budget = ByteBudget::new(64);
        budget.try_reserve(64).unwrap();
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                done_tx.send(budget.reserve(64)).unwrap();
            });
            assert!(matches!(
                done_rx.recv_timeout(Duration::from_millis(100)),
                Err(RecvTimeoutError::Timeout)
            ));
            budget.close();
            assert_eq!(
                done_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Err(BudgetError::Closed),
                "a closed budget reports the writer is gone"
            );
        });
    }

    #[test]
    fn the_budget_close_guard_wakes_a_blocked_reservation() {
        // What an unwind of `Worker::run` does: the guard is dropped, and a
        // producer blocked on the budget wakes instead of waiting forever.
        let budget = Arc::new(ByteBudget::new(64));
        budget.try_reserve(64).unwrap();
        let guard = BudgetClose(Arc::clone(&budget));
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                done_tx.send(budget.reserve(64)).unwrap();
            });
            assert!(matches!(
                done_rx.recv_timeout(Duration::from_millis(100)),
                Err(RecvTimeoutError::Timeout)
            ));
            drop(guard);
            assert_eq!(
                done_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Err(BudgetError::Closed),
                "the dropped guard closes the budget"
            );
        });
    }

    #[test]
    fn write_returns_stopped_when_the_budget_closes_under_it() {
        let path = temp_pak("budget-stopped");
        let writer = VfsWriter::open_with_budget(&path, 1024).unwrap();
        writer.budget.try_reserve(1024).unwrap();
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                done_tx.send(writer.write(budget_write(1, 128))).unwrap();
            });
            assert!(matches!(
                done_rx.recv_timeout(Duration::from_millis(100)),
                Err(RecvTimeoutError::Timeout)
            ));
            // The worker is gone (closed), not merely slow: waiting for a
            // drain would never succeed.
            writer.budget.close();
            match done_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Err(VfsError::Stopped) => {}
                other => panic!("expected Stopped, got {other:?}"),
            }
        });
        writer.shutdown().unwrap();
    }

    #[test]
    fn shutdown_closes_the_budget() {
        let path = temp_pak("budget-close");
        let writer = VfsWriter::open_with_budget(&path, 1024).unwrap();
        let budget = Arc::clone(&writer.budget);
        writer.shutdown().unwrap();
        assert!(
            budget.state.lock().unwrap().closed,
            "shutdown must wake writers blocked on the budget"
        );
    }

    #[test]
    fn writes_beyond_the_byte_budget_are_backpressured_not_rejected() {
        let path = temp_pak("budget-drain");
        let writer = VfsWriter::open_with_budget(&path, 8 * 1024).unwrap();
        // Sixteen times the budget in total: the blocking path must drain the
        // queue repeatedly instead of ever refusing a write.
        for key in 0..128 {
            write_entry(&writer, key, &noise(key, 1024));
        }
        writer.flush().unwrap();
        writer.shutdown().unwrap();
        let data = std::fs::read(&path).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        assert_eq!(entries.len(), 128);
    }

    #[test]
    fn one_payload_larger_than_the_budget_is_admitted_when_the_queue_is_empty() {
        let path = temp_pak("budget-oversize");
        let writer = VfsWriter::open_with_budget(&path, 1024).unwrap();
        // Bigger than the whole budget: refusing it would leave the writer
        // waiting on a command it can never receive.
        write_entry(&writer, 1, &noise(21, 8 * 1024));
        writer.flush().unwrap();
        writer.shutdown().unwrap();
        let data = std::fs::read(&path).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn a_full_command_channel_releases_the_try_write_reservation() {
        // A writer whose worker never consumes: the channel holds one command,
        // so the next `try_write` is refused for room, not for bytes, and the
        // reservation it took first must be given back.
        let path = temp_pak("try-full");
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.send(WriterCommand::Write(budget_write(99, 1))).unwrap();
        let budget = Arc::new(ByteBudget::new(1024));
        let writer = VfsWriter {
            path: path.clone(),
            _lock: std::fs::File::create(&path).unwrap(),
            tx,
            budget: Arc::clone(&budget),
            generation: Arc::new(AtomicU64::new(0)),
            flushes: Arc::new(AtomicU64::new(0)),
            stats: Arc::new(Mutex::new(WriterStats::default())),
            join: None,
        };
        match writer.try_write(budget_write(1, 16)) {
            Err(VfsError::Command(message)) => {
                assert!(message.contains("queue is full"), "{message}")
            }
            other => panic!("expected a full queue, got {other:?}"),
        }
        assert_eq!(budget.lock().used, 0, "the refused write released its bytes");
        // Dropping the receiver first lets the writer's Drop shutdown fail
        // immediately instead of blocking on the still-full channel.
        drop(rx);
        drop(writer);
    }

    #[test]
    fn incompressible_payloads_are_stored_uncompressed() {
        let path = temp_pak("compression");
        let writer = VfsWriter::open(&path).unwrap();
        let compressible = vec![0x5A; 4096];
        let incompressible = noise(7, 1024);
        write_entry(&writer, 1, &compressible);
        write_entry(&writer, 2, &incompressible);
        writer.flush().unwrap();
        writer.shutdown().unwrap();

        let data = std::fs::read(&path).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        let map = entry_map(&entries);
        let lz4 = map[&1];
        assert_eq!(lz4.compression, COMPRESSION_LZ4);
        assert!(lz4.compressed_size < lz4.uncompressed_size);
        assert_eq!(
            lz4_flex::decompress_size_prepended(entry_payload(&data, &lz4).unwrap()).unwrap(),
            compressible
        );
        let raw = map[&2];
        assert_eq!(raw.compression, COMPRESSION_NONE);
        assert_eq!(raw.compressed_size, raw.uncompressed_size);
        assert_eq!(raw.uncompressed_size as usize, incompressible.len());
        assert_eq!(entry_payload(&data, &raw).unwrap(), &incompressible[..]);
    }

    #[test]
    fn a_key_written_twice_in_one_batch_keeps_the_last_payload() {
        let path = temp_pak("dedup");
        let writer = VfsWriter::open(&path).unwrap();
        // An unrelated large entry, so the deduplicated key is surrounded by
        // real on-disk bytes rather than being the whole file.
        write_entry(&writer, 1, &noise(1, 256 * 1024));
        let first = noise(2, 800);
        let second = b"the last write wins".to_vec();
        write_entry(&writer, 2, &first);
        write_entry(&writer, 2, &second);
        writer.flush().unwrap();

        // The earlier payload of key 2 was never appended: it takes no room
        // on disk, so it is not dead bytes (counting it delayed the vacuum
        // for bytes that never existed).
        assert_eq!(writer.stats().dead_bytes, 0);

        let data = std::fs::read(&path).unwrap();
        let (footer, entries) = open_toc(&data).unwrap();
        assert_eq!(footer.dead_bytes, writer.stats().dead_bytes);
        let map = entry_map(&entries);
        assert_eq!(map.len(), 2, "one record per key");
        assert_eq!(entry_payload(&data, &map[&2]).unwrap(), &second[..]);
        writer.shutdown().unwrap();
    }

    #[test]
    fn a_durable_flush_with_nothing_pending_still_vacuums() {
        let path = temp_pak("late-vacuum");
        // A file left by earlier replacements: one live entry, a kilobyte of
        // dead space, and a footer that says so - but nothing pending to
        // write. The exit flush is the last chance to compact it.
        let payload = b"live payload";
        let entry = PakEntry {
            key: 1,
            compiler_stamp: 1,
            data_offset: 0,
            compressed_size: payload.len() as u32,
            uncompressed_size: payload.len() as u32,
            ..Default::default()
        };
        let toc = serialize_toc(&[entry]);
        let dead = 1024u64;
        let index_offset = payload.len() as u64 + dead;
        let footer = PakFooter::new(1, index_offset, toc.len() as u64, dead);
        let mut bytes = payload.to_vec();
        bytes.resize(payload.len() + dead as usize, 0);
        bytes.extend_from_slice(&toc);
        bytes.extend_from_slice(&footer.to_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let writer = VfsWriter::open(&path).unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.stats().vacuums, 1, "the durable flush must compact the dead space");
        assert!(std::fs::metadata(&path).unwrap().len() < bytes.len() as u64);
        writer.shutdown().unwrap();
    }

    #[test]
    fn prune_keeps_only_the_given_keys() {
        let path = temp_pak("prune");
        let writer = VfsWriter::open(&path).unwrap();
        for key in 1..=4 {
            write_entry(&writer, key, &[key as u8; 4096]);
        }
        writer.flush().unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        let keep: BTreeSet<u64> = [1, 3].into_iter().collect();
        let outcome = writer.prune(&keep).unwrap();
        assert_eq!(outcome.entries_kept, 2);
        assert!(outcome.bytes_after < before);
        writer.shutdown().unwrap();

        let data = std::fs::read(&path).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        let mut keys: Vec<u64> = entries.iter().map(|entry| entry.key).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec![1, 3]);
    }

    #[test]
    fn drop_flushes_pending_writes() {
        let path = temp_pak("drop");
        {
            let writer = VfsWriter::open(&path).unwrap();
            write_entry(&writer, 7, b"kept by drop");
        }
        let data = std::fs::read(&path).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, 7);
    }

    #[test]
    fn reopens_an_existing_pak() {
        let path = temp_pak("reopen");
        {
            let writer = VfsWriter::open(&path).unwrap();
            write_entry(&writer, 1, b"one");
            writer.flush().unwrap();
            writer.shutdown().unwrap();
        }
        let writer = VfsWriter::open(&path).unwrap();
        write_entry(&writer, 2, b"two");
        writer.flush().unwrap();
        writer.shutdown().unwrap();
        let data = std::fs::read(&path).unwrap();
        let (_, entries) = open_toc(&data).unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn one_writer_per_pak() {
        let path = temp_pak("busy");
        let writer = VfsWriter::open(&path).unwrap();
        // The lock is exclusive: a second writer must not interleave appends.
        match VfsWriter::open(&path) {
            Err(VfsError::Busy { .. }) => {}
            Err(other) => panic!("expected Busy, got {other}"),
            Ok(second) => {
                second.shutdown().unwrap();
                panic!("a second writer opened the same pak");
            }
        }
        drop(writer);
        // Dropping the first writer releases the lock.
        VfsWriter::open(&path).unwrap().shutdown().unwrap();
    }

    #[test]
    fn stale_temporaries_are_cleaned_on_open() {
        let path = temp_pak("stale");
        let stale = tmp_path(&path);
        std::fs::write(&stale, b"left by a dead writer").unwrap();
        let writer = VfsWriter::open(&path).unwrap();
        assert!(!stale.exists());
        writer.shutdown().unwrap();
    }

    #[test]
    fn refuses_a_path_inside_the_repository() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("cache.pak");
        match VfsWriter::open(&inside) {
            Err(VfsError::Policy(_)) => {}
            Err(other) => panic!("expected Policy, got {other}"),
            Ok(writer) => {
                writer.shutdown().unwrap();
                panic!("the writer accepted a path inside the repository");
            }
        }
    }
}
