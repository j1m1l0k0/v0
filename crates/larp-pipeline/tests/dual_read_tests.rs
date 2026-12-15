//! Integration tests of the dual-read strategy the shader cache uses while
//! moving from the legacy directory cache to the `.pak` VFS: read the VFS
//! first, fall back to the legacy cache on a miss, and backfill the VFS with
//! whatever the legacy cache produced.
//!
//! Every test gets its own unique directory under the system temp directory,
//! removed when the test ends.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use larp_pipeline::pak_format::{PakEntry, entry_map, open_toc};
use larp_pipeline::{
    Cache, CacheKey, Converter, ShaderFeatures, VfsShaderCache, compute_compiler_stamp,
    compute_compiler_stamp_with_override, entry_is_valid_with_override,
};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

/// A unique directory under the system temp directory, removed on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let serial = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "vodka-dual-read-{tag}-{}-{serial}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create the temp dir");
        TempDir { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn pak(&self) -> PathBuf {
        self.path.join("shaders.pak")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The deterministic conversion the tests store: a tagged copy of the input.
fn translated(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + b"dual-read::".len());
    out.extend_from_slice(b"dual-read::");
    out.extend_from_slice(input);
    out
}

/// A converter that counts its calls, so a test can tell a real conversion
/// from a cache hit.
#[derive(Default)]
struct CountingConverter {
    calls: AtomicU64,
}

impl CountingConverter {
    fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}

impl Converter for CountingConverter {
    fn id(&self) -> &'static str {
        "test.dual_read"
    }

    fn version(&self) -> u32 {
        1
    }

    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(translated(input))
    }
}

/// The dual-read helper under test: the VFS `.pak` in front of the legacy
/// directory cache, both under one root.
struct DualCache {
    root: PathBuf,
    legacy: Cache,
    vfs: VfsShaderCache,
    converter: CountingConverter,
}

impl DualCache {
    fn open(root: &Path) -> Self {
        let legacy = Cache::open(root.join("legacy")).expect("open the legacy cache");
        let vfs = VfsShaderCache::open(root.join("shaders.pak")).expect("open the VFS cache");
        DualCache {
            root: root.to_path_buf(),
            legacy,
            vfs,
            converter: CountingConverter::default(),
        }
    }

    /// Production lookup: the caller does not know which modules a shader will
    /// use before translating it, so the VFS entry is validated against every
    /// feature this build supports. A miss is served by the legacy cache and
    /// backfilled into the VFS with the mask the caller passed.
    fn get(&self, key: u64, features: ShaderFeatures, input: &[u8]) -> Vec<u8> {
        if let Some(hit) = self.vfs.get(key, ShaderFeatures::all()).expect("VFS lookup") {
            return hit;
        }
        let path = self
            .legacy
            .get_or_convert(&self.converter, input)
            .expect("legacy conversion");
        let bytes = std::fs::read(&path).expect("read the legacy output");
        let stamp = compute_compiler_stamp(features);
        self.vfs
            .insert_with_stamp(key, features, stamp, bytes.clone())
            .expect("VFS backfill");
        bytes
    }

    fn legacy_root(&self) -> PathBuf {
        self.root.join("legacy")
    }

    fn legacy_path(&self, input: &[u8]) -> PathBuf {
        self.legacy
            .path_for(&CacheKey::new(&self.converter, input))
    }
}

/// The entries of the newest TOC in the `.pak` at `path`, by key.
fn stored_entries(path: &Path) -> HashMap<u64, PakEntry> {
    let data = std::fs::read(path).expect("read the pak");
    let (_, toc) = open_toc(&data).expect("open the pak TOC");
    entry_map(&toc)
}

#[test]
fn first_run_misses_then_second_run_hits_the_vfs() {
    let dir = TempDir::new("first-run");
    let dual = DualCache::open(dir.path());
    let key = 0x1234;
    let input = b"a shader source";
    let features = ShaderFeatures::GFX10_BASE | ShaderFeatures::IR_OPT;

    let first = dual.get(key, features, input);
    assert_eq!(first, translated(input));
    assert_eq!(dual.converter.calls(), 1, "the first read converts once");
    dual.vfs.flush().expect("flush the backfill");
    assert_eq!(
        dual.vfs
            .get(key, ShaderFeatures::all())
            .expect("VFS lookup")
            .as_deref(),
        Some(&first[..]),
        "the backfilled entry is readable from the mapped pak"
    );

    let legacy_path = dual.legacy_path(input);
    let modified = std::fs::metadata(&legacy_path)
        .expect("the legacy output exists")
        .modified()
        .expect("legacy mtime");

    let second = dual.get(key, features, input);
    assert_eq!(second, first, "the second read returns the same bytes");
    assert_eq!(
        dual.converter.calls(),
        1,
        "the second read must not reconvert"
    );
    assert_eq!(
        std::fs::metadata(&legacy_path)
            .expect("the legacy output still exists")
            .modified()
            .expect("legacy mtime"),
        modified,
        "the second read must not rewrite the legacy entry"
    );
    let stats = dual.vfs.stats();
    assert_eq!((stats.hits, stats.misses), (2, 1));
}

#[test]
fn backfill_is_conservative_for_legacy_hits() {
    let dir = TempDir::new("conservative");
    let dual = DualCache::open(dir.path());
    let key = 0x2000;
    let input = b"legacy-only shader";

    // Only the legacy cache has this shader.
    dual.legacy
        .get_or_convert(&dual.converter, input)
        .expect("populate the legacy cache");
    assert_eq!(dual.converter.calls(), 1);

    // The first dual read misses the VFS, hits the legacy cache and backfills
    // the VFS conservatively: the caller knows nothing about the modules the
    // shader will use, so the entry claims all of them.
    assert_eq!(dual.get(key, ShaderFeatures::all(), input), translated(input));
    assert_eq!(
        dual.converter.calls(),
        1,
        "the legacy hit did not reconvert"
    );

    // A granular entry (what an instrumented translation stores) and a plain
    // one without BVH, for comparison.
    let granular = ShaderFeatures::GFX10_BASE | ShaderFeatures::BVH_RAYTRACING;
    let plain = ShaderFeatures::GFX10_BASE | ShaderFeatures::IR_OPT;
    let granular_key = key + 1;
    let plain_key = key + 2;
    dual.vfs
        .insert_with_stamp(
            granular_key,
            granular,
            compute_compiler_stamp(granular),
            b"granular".to_vec(),
        )
        .expect("store the granular entry");
    dual.vfs
        .insert_with_stamp(
            plain_key,
            plain,
            compute_compiler_stamp(plain),
            b"plain".to_vec(),
        )
        .expect("store the plain entry");
    dual.vfs.flush().expect("flush the entries");

    let entries = stored_entries(&dir.pak());
    let backfilled = entries[&key];
    assert_eq!(
        backfilled.feature_mask,
        ShaderFeatures::all().bits(),
        "a backfilled entry claims every module"
    );
    assert_eq!(
        backfilled.compiler_stamp,
        compute_compiler_stamp(ShaderFeatures::all())
    );
    assert!(entry_is_valid_with_override(
        &backfilled,
        ShaderFeatures::all(),
        None
    ));

    // QA simulates a module change without editing its version hash.
    let changed = 0x1234_5678_9ABC_DEF0;
    let ir_changed = Some((ShaderFeatures::IR_OPT, changed));
    let bvh_changed = Some((ShaderFeatures::BVH_RAYTRACING, changed));

    assert!(
        !entry_is_valid_with_override(&backfilled, ShaderFeatures::all(), ir_changed),
        "a conservative entry invalidates on any module change"
    );
    assert!(!entry_is_valid_with_override(
        &backfilled,
        ShaderFeatures::all(),
        bvh_changed
    ));
    assert_ne!(
        compute_compiler_stamp_with_override(ShaderFeatures::all(), ir_changed),
        backfilled.compiler_stamp,
        "the simulated change really moves the stamp"
    );

    let granular_entry = entries[&granular_key];
    assert_eq!(granular_entry.feature_mask, granular.bits());
    assert!(
        entry_is_valid_with_override(&granular_entry, ShaderFeatures::all(), ir_changed),
        "a BVH entry survives an unrelated module change"
    );
    assert!(
        !entry_is_valid_with_override(&granular_entry, ShaderFeatures::all(), bvh_changed),
        "a BVH entry invalidates when BVH changes"
    );

    let plain_entry = entries[&plain_key];
    assert!(
        entry_is_valid_with_override(&plain_entry, ShaderFeatures::all(), bvh_changed),
        "an entry without BVH survives a BVH change"
    );
    assert!(!entry_is_valid_with_override(
        &plain_entry,
        ShaderFeatures::all(),
        ir_changed
    ));
}

const KEY_BASE: u64 = 0x5A5A_0000_0000_0000;
const CONCURRENT_KEYS: u64 = 200;
const CONCURRENT_THREADS: u64 = 8;

fn input_for(i: u64) -> Vec<u8> {
    format!("shader-source-{i}").into_bytes()
}

#[test]
fn concurrent_dual_reads() {
    let dir = TempDir::new("concurrent");
    let dual = Arc::new(DualCache::open(dir.path()));

    // Phase 1: every thread owns a disjoint slice of the keys and populates
    // both caches through the shared helper.
    let mut threads = Vec::new();
    for t in 0..CONCURRENT_THREADS {
        let dual = Arc::clone(&dual);
        threads.push(std::thread::spawn(move || {
            for i in (t..CONCURRENT_KEYS).step_by(CONCURRENT_THREADS as usize) {
                let input = input_for(i);
                let got = dual.get(KEY_BASE + i, ShaderFeatures::all(), &input);
                assert_eq!(got, translated(&input), "key {i}: first read");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("no thread panics");
    }
    assert_eq!(
        dual.converter.calls(),
        CONCURRENT_KEYS,
        "one conversion per key"
    );

    // Phase 2: every thread re-reads every key; all must be VFS hits.
    let mut threads = Vec::new();
    for _ in 0..CONCURRENT_THREADS {
        let dual = Arc::clone(&dual);
        threads.push(std::thread::spawn(move || {
            for i in 0..CONCURRENT_KEYS {
                let input = input_for(i);
                let got = dual.get(KEY_BASE + i, ShaderFeatures::all(), &input);
                assert_eq!(got, translated(&input), "key {i}: concurrent re-read");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("no thread panics");
    }
    assert_eq!(
        dual.converter.calls(),
        CONCURRENT_KEYS,
        "re-reads never convert"
    );
    assert_eq!(
        dual.vfs.stats().hits,
        CONCURRENT_THREADS * CONCURRENT_KEYS,
        "every re-read hit the VFS"
    );

    // After a flush every payload is readable from the mapped `.pak`.
    dual.vfs.flush().expect("flush the batch");
    assert_eq!(dual.vfs.stats().entries, CONCURRENT_KEYS as usize);
    for i in 0..CONCURRENT_KEYS {
        let input = input_for(i);
        assert_eq!(
            dual.vfs
                .get(KEY_BASE + i, ShaderFeatures::all())
                .expect("VFS lookup"),
            Some(translated(&input)),
            "key {i}: stored payload"
        );
    }
}

#[test]
fn vfs_survives_legacy_eviction() {
    let dir = TempDir::new("eviction");
    let dual = DualCache::open(dir.path());
    let key = 0x7777;
    let input = b"survives the legacy cache";

    let expected = dual.get(key, ShaderFeatures::all(), input);
    dual.vfs.flush().expect("flush the backfill");
    assert_eq!(dual.converter.calls(), 1);

    // The user clears the legacy cache (or a migration deletes it).
    std::fs::remove_dir_all(dual.legacy_root()).expect("remove the legacy tree");
    assert!(!dual.legacy_root().exists());

    let after = dual.get(key, ShaderFeatures::all(), input);
    assert_eq!(after, expected, "the VFS still serves the payload");
    assert_eq!(
        dual.converter.calls(),
        1,
        "served from the VFS, never reconverted"
    );
    assert!(
        !dual.legacy_root().exists(),
        "a VFS hit must not touch the legacy tree"
    );
    assert_eq!(dual.vfs.stats().hits, 1);
}
