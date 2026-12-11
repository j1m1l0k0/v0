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
//! `.pak` into `cache.pak.tmp`, keeps only live payloads and atomically
//! renames it over the old file. The [`VfsWriter::generation`] counter is
//! bumped at that point so mapped readers know to reopen.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::Sender;
use thiserror::Error;

use crate::pak_format::PakError;

/// Commands the writer thread consumes.
#[derive(Debug)]
pub enum WriterCommand {
    /// Append one entry at the next batch flush.
    Write(PakWrite),
    /// Flush the pending batch, then acknowledge.
    Flush(Sender<Result<(), VfsError>>),
    /// Flush, then compact the file, then acknowledge.
    Vacuum(Sender<Result<VacuumOutcome, VfsError>>),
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
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("vfs writer is no longer running")]
    Stopped,
    #[error("vfs writer thread panicked")]
    WorkerPanicked,
    #[error("vfs writer rejected the command: {0}")]
    Command(String),
    #[error("corrupt shader cache entry {key:#018x}: {reason}")]
    CorruptEntry { key: u64, reason: String },
}

/// How long the writer waits before flushing a partial batch.
pub const BATCH_INTERVAL: Duration = Duration::from_millis(500);

/// How many entries the writer batches before flushing.
pub const BATCH_MAX_ENTRIES: usize = 32;

/// How much of the file may be dead before an automatic vacuum.
pub const VACUUM_DEAD_RATIO_DIVISOR: u64 = 4;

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
    /// Commands to the writer thread.
    pub(crate) tx: Sender<WriterCommand>,
    /// Bumped on every atomic vacuum, so mapped readers remap.
    pub(crate) generation: Arc<AtomicU64>,
    /// Counters shared with the writer thread.
    pub(crate) stats: Arc<Mutex<WriterStats>>,
    /// The writer thread, joined on shutdown.
    pub(crate) join: Option<std::thread::JoinHandle<()>>,
}

impl VfsWriter {
    /// The `.pak` this writer owns.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Generation of the mapped file: changes after every vacuum.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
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
}
