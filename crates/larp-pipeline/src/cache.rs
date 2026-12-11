use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use dashmap::DashMap;
use larp_shader::{ShaderFeatures, compute_compiler_stamp};
use memmap2::Mmap;

use crate::Converter;
use crate::pak_format::{self, COMPRESSION_LZ4, COMPRESSION_NONE, KIND_SHADER, PakEntry};
use crate::vfs_writer::{PakWrite, VacuumOutcome, VfsError, VfsWriter, WriterStats};

/// Identifies one conversion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl CacheKey {
    pub fn new(converter: &dyn Converter, input: &[u8]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(converter.id().as_bytes());
        h.update(&[0]);
        h.update(&converter.version().to_le_bytes());
        h.update(input);
        CacheKey(h.finalize())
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
        let _zone = larp_tracy::zone!("cache: write");
        let dir = path.parent().expect("hashed path has a parent");
        std::fs::create_dir_all(dir)?;
        // Write-then-rename so readers never see partial output.
        let tmp = tempfile_in(dir);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let written = file.write_all(&output);
        drop(file);
        let published = written.and_then(|()| std::fs::rename(&tmp, &path));
        if published.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        published?;
        Ok(path)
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
}

/// One payload queued for the writer, readable before it reaches the file.
#[derive(Clone, Debug)]
struct PendingEntry {
    feature_mask: u64,
    compiler_stamp: u64,
    payload: Vec<u8>,
}

/// Thread-safe shader cache on top of the `.pak` virtual file system.
///
/// The table of contents is mapped with [`memmap2::Mmap`] (zero-copy entry
/// reads) and mirrored into a [`DashMap`] for concurrent lookups, while one
/// background [`VfsWriter`] thread appends translations and compacts the
/// file when dead space grows.
///
/// Lookups are keyed by the shader's content key and validated against the
/// [`ShaderFeatures`] the shader would use and the compiler stamp computed
/// from them: a change to one feature's module version only invalidates the
/// shaders whose feature mask contains that feature.
pub struct VfsShaderCache {
    path: PathBuf,
    writer: VfsWriter,
    /// The current mapping of the `.pak`, replaced after every vacuum.
    map: RwLock<Option<Mmap>>,
    /// Table of contents of the mapping, by key.
    entries: DashMap<u64, PakEntry>,
    /// Entries queued in the writer and not yet flushed.
    pending: DashMap<u64, PendingEntry>,
    /// Writer generation the mapping was made from.
    generation: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    inserts: AtomicU64,
}

impl VfsShaderCache {
    /// Opens (creating) the shader cache at `path` and maps what is there.
    pub fn open(path: impl Into<PathBuf>) -> std::result::Result<Self, VfsError> {
        let path = path.into();
        let writer = VfsWriter::open(&path)?;
        let generation = AtomicU64::new(writer.generation());
        let cache = VfsShaderCache {
            path,
            writer,
            map: RwLock::new(None),
            entries: DashMap::new(),
            pending: DashMap::new(),
            generation,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            inserts: AtomicU64::new(0),
        };
        cache.refresh()?;
        Ok(cache)
    }

    /// The `.pak` this cache reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Generation of the mapped file: changes after every vacuum.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// A snapshot of the cache counters.
    pub fn stats(&self) -> VfsCacheStats {
        VfsCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            inserts: self.inserts.load(Ordering::Relaxed),
            entries: self.entries.len(),
            pending: self.pending.len(),
            writer: self.writer.stats(),
        }
    }

    /// Looks `key` up for a shader whose translation uses `features` (the
    /// compiler stamp is computed from the same mask).
    pub fn get(
        &self,
        key: u64,
        features: ShaderFeatures,
    ) -> std::result::Result<Option<Vec<u8>>, VfsError> {
        self.get_with_stamp(key, features, compute_compiler_stamp(features))
    }

    /// [`Self::get`] with the stamp `larp_shader::translate_instrumented`
    /// returned beside the feature mask: granular invalidation without
    /// recomputing anything.
    pub fn get_with_stamp(
        &self,
        key: u64,
        features: ShaderFeatures,
        compiler_stamp: u64,
    ) -> std::result::Result<Option<Vec<u8>>, VfsError> {
        self.refresh_if_vacuumed()?;
        let mask = features.bits();
        if let Some(pending) = self.pending.get(&key)
            && pending.feature_mask == mask
            && pending.compiler_stamp == compiler_stamp
        {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(pending.payload.clone()));
        }
        let entry = match self.entries.get(&key) {
            Some(entry) => *entry,
            None => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return Ok(None);
            }
        };
        if entry.feature_mask != mask || entry.compiler_stamp != compiler_stamp {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        let guard = self.map.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(map) = guard.as_ref() else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        };
        let stored = pak_format::entry_payload(map, &entry)?;
        let payload = match entry.compression {
            COMPRESSION_NONE => stored.to_vec(),
            COMPRESSION_LZ4 => lz4_flex::decompress_size_prepended(stored).map_err(|e| {
                VfsError::CorruptEntry {
                    key,
                    reason: e.to_string(),
                }
            })?,
            other => {
                return Err(VfsError::CorruptEntry {
                    key,
                    reason: format!("unknown compression {other}"),
                });
            }
        };
        self.hits.fetch_add(1, Ordering::Relaxed);
        Ok(Some(payload))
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

    /// [`Self::insert`] with the stamp and mask `larp_shader` instrumented,
    /// stored as they are so the lookup can compare them exactly.
    pub fn insert_with_stamp(
        &self,
        key: u64,
        features: ShaderFeatures,
        compiler_stamp: u64,
        payload: Vec<u8>,
    ) -> std::result::Result<(), VfsError> {
        let feature_mask = features.bits();
        self.pending.insert(
            key,
            PendingEntry {
                feature_mask,
                compiler_stamp,
                payload: payload.clone(),
            },
        );
        let command = PakWrite {
            key,
            compiler_stamp,
            feature_mask,
            kind: KIND_SHADER,
            payload,
        };
        if let Err(e) = self.writer.write(command) {
            self.pending.remove(&key);
            return Err(e);
        }
        self.inserts.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Waits for the writer to put every queued entry on disk, then remaps.
    pub fn flush(&self) -> std::result::Result<(), VfsError> {
        self.writer.flush()?;
        self.refresh()?;
        self.settle_pending();
        Ok(())
    }

    /// Compacts the `.pak` now and remaps it.
    pub fn vacuum(&self) -> std::result::Result<VacuumOutcome, VfsError> {
        let outcome = self.writer.vacuum()?;
        self.refresh()?;
        self.settle_pending();
        Ok(outcome)
    }

    /// Stops the writer thread (flushing what is queued).
    pub fn shutdown(self) -> std::result::Result<(), VfsError> {
        self.writer.shutdown()
    }

    /// Remaps the `.pak` and reloads its table of contents.
    pub fn refresh(&self) -> std::result::Result<(), VfsError> {
        let mapped = self.map_file()?;
        let toc = match &mapped {
            Some(map) => Some(pak_format::open_toc(map)?),
            None => None,
        };
        {
            let mut guard = self.map.write().unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = mapped;
        }
        self.entries.clear();
        if let Some((_footer, entries)) = toc {
            for (key, entry) in pak_format::entry_map(&entries) {
                self.entries.insert(key, entry);
            }
        }
        self.generation.store(self.writer.generation(), Ordering::Release);
        Ok(())
    }

    /// Drops pending entries the writer has published.
    fn settle_pending(&self) {
        let published: Vec<u64> = self
            .pending
            .iter()
            .filter(|pending| {
                self.entries.get(pending.key()).is_some_and(|entry| {
                    entry.feature_mask == pending.feature_mask
                        && entry.compiler_stamp == pending.compiler_stamp
                })
            })
            .map(|pending| *pending.key())
            .collect();
        for key in published {
            self.pending.remove(&key);
        }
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
        if file.metadata()?.len() < pak_format::FOOTER_SIZE as u64 {
            return Ok(None);
        }
        // SAFETY: the mapping is read-only. The writer is the only mutator of
        // this file: it only appends past the bytes already published or
        // renames a freshly compacted file over the path, so bytes inside the
        // mapped range never change. A rename leaves this mapping valid on the
        // old file object (Rust opens files with delete sharing on Windows and
        // a rename keeps the inode on Unix); `refresh` drops it once the
        // writer's generation changes. No other process writes the cache.
        let map = unsafe { Mmap::map(&file)? };
        Ok(Some(map))
    }
}

#[cfg(test)]
mod vfs_cache_tests {
    use super::*;
    use larp_shader::compute_compiler_stamp_with_override;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "vodka-vfs-cache-{}-{}",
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
}
