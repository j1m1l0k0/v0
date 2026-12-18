//! Integration tests of the shader-cache VFS: the `.pak` layout, the
//! concurrent background writer, granular invalidation, crash tolerance and
//! vacuum compaction.
//!
//! Every test gets its own unique directory under `std::env::temp_dir()`,
//! removed when the test ends.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use larp_pipeline::pak_format::{
    COMPRESSION_LZ4, DATA_ALIGN, ENTRY_SIZE, FOOTER_SIZE, KIND_SHADER, PAK_MAGIC, PakEntry,
    align_up_64, entry_map, entry_payload, find_latest_footer, open_toc, parse_toc,
};
use larp_pipeline::vfs_writer::{PakWrite, VfsWriter};
use larp_pipeline::{ShaderFeatures, VfsShaderCache};
use memmap2::Mmap;

/// Base of the synthetic shader keys (distinct from real content hashes).
const KEY_BASE: u64 = 0x5A5A_0000_0000_0000;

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
            "julia-vfs-{tag}-{}-{serial}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create the temp dir");
        TempDir { path }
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

/// Maps `path` read-only.
///
/// Callers only map after `flush()`/`shutdown()`, and nothing writes the file
/// while the mapping is alive.
fn map_read(path: &Path) -> Mmap {
    let file = std::fs::File::open(path).expect("open the pak for reading");
    // SAFETY: the file is fully written (the writer was flushed or shut down)
    // before this mapping is made, and the test never mutates or truncates it
    // while the `Mmap` lives, so its bytes cannot change under the mapping.
    unsafe { Mmap::map(&file).expect("map the pak") }
}

/// Deterministic noise (xorshift64), incompressible enough to take real room
/// on disk.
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

/// A simulated translated shader: varied sizes, every fifth one highly
/// compressible.
fn shader(i: u64) -> Vec<u8> {
    let len = 64 + (i as usize * 37) % 4000;
    if i % 5 == 0 {
        let pattern: &[u8] = b"float4 main(float4 p : SV_Position) : SV_Target { return p * 0.5; }";
        let mut out = Vec::with_capacity(len + pattern.len());
        while out.len() < len {
            out.extend_from_slice(pattern);
        }
        out.truncate(len);
        out
    } else {
        noise(
            0x9E37_79B9_7F4A_7C15 ^ i.wrapping_mul(0x0100_0000_01B3),
            len,
        )
    }
}

/// Stores one shader through the writer, with the fields the VFS tests do not
/// care about fixed.
fn write_shader(writer: &VfsWriter, key: u64, payload: Vec<u8>) {
    writer
        .write(PakWrite {
            key,
            compiler_stamp: 1,
            feature_mask: 0,
            kind: KIND_SHADER,
            payload,
        })
        .expect("the writer accepts the entry");
}

/// Reads one mapped entry through the zero-copy reader and decompresses it.
fn read_entry(data: &[u8], entry: &PakEntry) -> Vec<u8> {
    let stored = entry_payload(data, entry).expect("payload inside the mapped file");
    assert_eq!(
        stored.len(),
        entry.compressed_size as usize,
        "entry {:#x}: stored size",
        entry.key
    );
    if entry.compression == COMPRESSION_LZ4 {
        let out = lz4_flex::decompress_size_prepended(stored).expect("valid lz4 frame");
        assert_eq!(
            out.len(),
            entry.uncompressed_size as usize,
            "entry {:#x}: decoded size",
            entry.key
        );
        out
    } else {
        assert_eq!(
            stored.len(),
            entry.uncompressed_size as usize,
            "entry {:#x}: raw size",
            entry.key
        );
        stored.to_vec()
    }
}

/// The last entry written for each key: the file is append-only, so the last
/// record of a key wins.
fn latest_by_key(entries: &[PakEntry]) -> HashMap<u64, PakEntry> {
    let mut map = HashMap::new();
    for entry in entries {
        map.insert(entry.key, *entry);
    }
    map
}

/// The TOC of the latest intact footer in `data`.
fn toc_of(data: &[u8]) -> Vec<PakEntry> {
    let (_, footer) = find_latest_footer(data).expect("a valid footer");
    parse_toc(&data[footer.index_offset as usize..], footer.entry_count).expect("a valid toc")
}

#[test]
fn concurrent_writes_500_shaders_read_zero_copy() {
    const SHADERS: u64 = 500;
    const THREADS: u64 = 8;

    let dir = TempDir::new("concurrent");
    let path = dir.pak();
    let writer = Arc::new(VfsWriter::open(&path).expect("open the writer"));

    let mut threads = Vec::new();
    for t in 0..THREADS {
        let writer = Arc::clone(&writer);
        threads.push(std::thread::spawn(move || {
            for i in (t..SHADERS).step_by(THREADS as usize) {
                write_shader(&writer, KEY_BASE + i, shader(i));
            }
        }));
    }
    for thread in threads {
        thread.join().expect("no writer thread panics");
    }
    writer.flush().expect("flush the whole batch");

    let mmap = map_read(&path);
    let (_, toc) = open_toc(&mmap).expect("open the toc");
    assert_eq!(toc.len() as u64, SHADERS, "one entry per shader");
    let map = entry_map(&toc);
    assert_eq!(map.len() as u64, SHADERS, "one map slot per shader");

    let base = mmap.as_ptr() as usize;
    let end = base + mmap.len();
    for i in 0..SHADERS {
        let key = KEY_BASE + i;
        let entry = map.get(&key).unwrap_or_else(|| panic!("missing key {key:#x}"));
        assert_eq!(
            entry.data_offset % DATA_ALIGN,
            0,
            "key {key:#x}: 64-byte aligned payload"
        );
        assert_eq!(
            entry.data_offset,
            align_up_64(entry.data_offset),
            "key {key:#x}: align_up_64 agrees"
        );
        let stored = entry_payload(&mmap[..], entry).expect("payload in bounds");
        // The zero-copy read path: the payload is a window of the mapped file,
        // not a copy of it.
        let start = stored.as_ptr() as usize;
        assert!(
            start >= base && start + stored.len() <= end,
            "key {key:#x}: payload points into the mapping"
        );
        let bytes = if entry.compression == COMPRESSION_LZ4 {
            lz4_flex::decompress_size_prepended(stored).expect("valid lz4 frame")
        } else {
            stored.to_vec()
        };
        assert_eq!(bytes, shader(i), "key {key:#x}: round-trips exactly");
    }

    drop(mmap);
    let writer = Arc::try_unwrap(writer)
        .map_err(|_| ())
        .expect("all writer threads joined");
    writer.shutdown().expect("shut the writer down");
}

// Feature bits of the shader compiler, mirrored here because the real ones
// live in `larp_shader`.
const GFX10_BASE: u64 = 1 << 0;
const IR_OPT: u64 = 1 << 1;
const SPILL_MEM: u64 = 1 << 2;
const BVH_RAYTRACING: u64 = 1 << 3;
const DXIL_EMIT: u64 = 1 << 4;
const DXBC_EMIT: u64 = 1 << 5;
const RESOURCE_BIND: u64 = 1 << 6;

/// The documented feature rule: an entry's compiler stamp is XXH3 over the
/// per-feature version hashes of the features in its mask, so bumping one
/// feature's version only invalidates the entries that use it.
///
/// Phase 2 wires the real `larp_shader` stamp (and its feature bits) in place
/// of these local constants.
fn feature_version_hash(bit: u64, version: u32) -> u64 {
    let mut buf = [0u8; 12];
    buf[..8].copy_from_slice(&bit.to_le_bytes());
    buf[8..].copy_from_slice(&version.to_le_bytes());
    xxhash_rust::xxh3::xxh3_64(&buf)
}

/// The current version of every feature: `(bit, name, version)`.
fn feature_versions() -> Vec<(u64, &'static str, u32)> {
    vec![
        (GFX10_BASE, "GFX10_BASE", 1),
        (IR_OPT, "IR_OPT", 3),
        (SPILL_MEM, "SPILL_MEM", 2),
        (BVH_RAYTRACING, "BVH_RAYTRACING", 1),
        (DXIL_EMIT, "DXIL_EMIT", 1),
        (DXBC_EMIT, "DXBC_EMIT", 1),
        (RESOURCE_BIND, "RESOURCE_BIND", 2),
    ]
}

/// The stamp an entry with `mask` gets under `versions`.
fn compiler_stamp(mask: u64, versions: &[(u64, &'static str, u32)]) -> u64 {
    let mut feed = Vec::new();
    for (bit, _name, version) in versions {
        if mask & bit != 0 {
            feed.extend_from_slice(&feature_version_hash(*bit, *version).to_le_bytes());
        }
    }
    xxhash_rust::xxh3::xxh3_64(&feed)
}

/// Cache lookup: a hit only when the stored stamp still matches the versions
/// of exactly the features the entry used.
fn lookup<'a>(
    map: &'a HashMap<u64, PakEntry>,
    key: u64,
    versions: &[(u64, &'static str, u32)],
) -> Option<&'a PakEntry> {
    let entry = map.get(&key)?;
    (entry.compiler_stamp == compiler_stamp(entry.feature_mask, versions)).then_some(entry)
}

#[test]
fn granular_invalidation_only_bvh_shaders_miss() {
    let dir = TempDir::new("granular");
    let path = dir.pak();
    let writer = VfsWriter::open(&path).expect("open the writer");
    let key_of = |slot: u64| KEY_BASE + 0x100 + slot;

    let versions = feature_versions();
    let entries: Vec<(u64, u64)> = vec![
        (1, GFX10_BASE),
        (2, GFX10_BASE | IR_OPT),
        (3, GFX10_BASE | SPILL_MEM),
        (4, GFX10_BASE | BVH_RAYTRACING),
        (5, GFX10_BASE | BVH_RAYTRACING | RESOURCE_BIND),
        (6, GFX10_BASE | DXIL_EMIT),
        (7, GFX10_BASE | DXBC_EMIT),
        (8, GFX10_BASE | IR_OPT | DXIL_EMIT | RESOURCE_BIND),
    ];
    for (slot, mask) in &entries {
        writer
            .write(PakWrite {
                key: key_of(*slot),
                compiler_stamp: compiler_stamp(*mask, &versions),
                feature_mask: *mask,
                kind: KIND_SHADER,
                payload: shader(*slot),
            })
            .expect("store the entry");
    }
    writer.flush().expect("flush the first generation");

    let initial_map = {
        let data = std::fs::read(&path).expect("read the pak");
        latest_by_key(&toc_of(&data))
    };
    let old_stamps: HashMap<u64, u64> = entries
        .iter()
        .map(|(slot, _)| (key_of(*slot), initial_map[&key_of(*slot)].compiler_stamp))
        .collect();

    // Only BVH_RAYTRACING gets a new version.
    let mut bumped = feature_versions();
    for (bit, _name, version) in &mut bumped {
        if *bit == BVH_RAYTRACING {
            *version += 1;
        }
    }

    let mut rewritten = 0;
    for (slot, mask) in &entries {
        let key = key_of(*slot);
        if mask & BVH_RAYTRACING == 0 {
            assert!(
                lookup(&initial_map, key, &bumped).is_some(),
                "key {key:#x} without BVH still hits"
            );
        } else {
            assert!(
                lookup(&initial_map, key, &bumped).is_none(),
                "key {key:#x} with BVH misses"
            );
            writer
                .write(PakWrite {
                    key,
                    compiler_stamp: compiler_stamp(*mask, &bumped),
                    feature_mask: *mask,
                    kind: KIND_SHADER,
                    payload: shader(*slot),
                })
                .expect("rewrite the invalidated entry");
            rewritten += 1;
        }
    }
    assert_eq!(rewritten, 2, "two entries use BVH");
    writer.flush().expect("flush the rewrites");
    writer.shutdown().expect("shut the writer down");

    let mmap = map_read(&path);
    let (_, toc) = open_toc(&mmap).expect("open the toc");
    let map = latest_by_key(&toc);
    for (slot, mask) in &entries {
        let key = key_of(*slot);
        let entry = map
            .get(&key)
            .unwrap_or_else(|| panic!("key {key:#x} vanished"));
        if mask & BVH_RAYTRACING == 0 {
            assert_eq!(
                entry.compiler_stamp, old_stamps[&key],
                "key {key:#x}: non-BVH entry kept its old stamp"
            );
        } else {
            assert_eq!(
                entry.compiler_stamp,
                compiler_stamp(*mask, &bumped),
                "key {key:#x}: BVH entry got the new stamp"
            );
            assert_ne!(
                entry.compiler_stamp, old_stamps[&key],
                "key {key:#x}: BVH stamp actually changed"
            );
        }
    }
}

#[test]
fn crash_tolerance_recovers_previous_footer() {
    let dir = TempDir::new("crash");
    let path = dir.pak();
    let writer = VfsWriter::open(&path).expect("open the writer");

    let first: Vec<(u64, Vec<u8>)> = (0..4u64).map(|i| (KEY_BASE + i, shader(i))).collect();
    for (key, payload) in &first {
        write_shader(&writer, *key, payload.clone());
    }
    writer.flush().expect("flush the first batch");

    let after_first = std::fs::read(&path).expect("read after the first flush");
    let (first_index, first_footer) = find_latest_footer(&after_first).expect("first footer");
    assert_eq!(first_footer.magic, PAK_MAGIC);
    assert_eq!(
        first_footer.index_size,
        first_footer.entry_count as u64 * ENTRY_SIZE as u64
    );
    let first_toc = parse_toc(
        &after_first[first_footer.index_offset as usize..],
        first_footer.entry_count,
    )
    .expect("first toc");
    assert_eq!(first_toc.len(), first.len());

    let second: Vec<(u64, Vec<u8>)> = (10..14u64).map(|i| (KEY_BASE + i, shader(i))).collect();
    for (key, payload) in &second {
        write_shader(&writer, *key, payload.clone());
    }
    writer.flush().expect("flush the second batch");
    writer.shutdown().expect("shut the writer down");

    // Tear the newest footer: keep the second TOC but only half of its footer.
    let full = std::fs::read(&path).expect("read the whole pak");
    let (last_index, last_footer) = find_latest_footer(&full).expect("latest footer");
    assert!(
        last_footer.index_offset > first_footer.index_offset,
        "the second batch moved the toc"
    );
    let torn = (last_index + FOOTER_SIZE / 2) as u64;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open for truncation");
    file.set_len(torn).expect("truncate inside the last footer");
    drop(file);

    let mmap = map_read(&path);
    let (recovered_index, recovered) =
        find_latest_footer(&mmap).expect("the previous footer is still found");
    assert_eq!(recovered_index, first_index, "the previous footer, not a later one");
    assert_eq!(recovered.index_offset, first_footer.index_offset);
    assert_eq!(recovered.entry_count, first_footer.entry_count);
    let (_, toc) = open_toc(&mmap).expect("the previous toc opens");
    let map = latest_by_key(&toc);
    assert_eq!(map.len(), first.len());
    for (key, payload) in &first {
        let entry = map
            .get(key)
            .unwrap_or_else(|| panic!("lost first-batch key {key:#x}"));
        assert_eq!(read_entry(&mmap, entry), *payload, "key {key:#x} reads back");
    }
    for (key, _) in &second {
        assert!(!map.contains_key(key), "torn batch key {key:#x} is not visible");
    }
    drop(mmap);

    // Anything shorter than a footer is simply "no pak", never a panic.
    let garbage = b"VODK".to_vec(); // shorter than FOOTER_SIZE, starts like the magic
    assert!(garbage.len() < FOOTER_SIZE);
    assert!(find_latest_footer(&garbage).is_none());
    assert!(open_toc(&garbage).is_err());
}

#[test]
fn auto_vacuum_shrinks_file_and_keeps_all_shaders() {
    let dir = TempDir::new("vacuum");
    let path = dir.pak();
    let writer = VfsWriter::open(&path).expect("open the writer");

    // Eight keys, so replacing one of them leaves about an eighth of the file
    // dead: well under the quarter that triggers the automatic vacuum.
    let keys: [u64; 8] = std::array::from_fn(|i| KEY_BASE + 0x200 + i as u64);
    let mut latest: HashMap<u64, Vec<u8>> = HashMap::new();
    // First generation: large incompressible payloads, so the dead bytes of
    // the rewrites are real on-disk bytes.
    for key in keys {
        let payload = noise(key, 256 * 1024);
        latest.insert(key, payload.clone());
        write_shader(&writer, key, payload);
    }
    writer.flush().expect("flush the first generation");
    let gen0 = writer.generation();

    // Rewrite one key over and over: dead bytes pile up, but stay well under
    // the quarter-of-the-file automatic threshold, so `vacuum()` below has
    // real work to do.
    for round in 0..6usize {
        let key = keys[0];
        let payload = noise(key ^ (round as u64 + 1), 128 + round);
        latest.insert(key, payload.clone());
        write_shader(&writer, key, payload);
        writer.flush().expect("flush a rewrite");
    }

    let dead = writer.stats().dead_bytes;
    let before_vacuum = std::fs::metadata(&path).expect("pak metadata").len();
    assert!(dead > 0, "the rewrites leave dead bytes");
    assert!(
        dead * 4 < before_vacuum,
        "the automatic threshold is not crossed yet ({dead} dead of {before_vacuum})"
    );
    assert_eq!(
        writer.stats().vacuums, 0,
        "the writer has not compacted on its own yet"
    );

    let outcome = writer.vacuum().expect("vacuum");
    assert_eq!(
        outcome.entries_kept as usize,
        keys.len(),
        "every live key is kept"
    );
    assert_eq!(outcome.bytes_before, before_vacuum);
    assert!(
        outcome.bytes_after < outcome.bytes_before,
        "the vacuum shrinks the file: {} -> {}",
        outcome.bytes_before,
        outcome.bytes_after
    );
    assert_eq!(
        outcome.bytes_after,
        std::fs::metadata(&path).expect("pak metadata").len(),
        "the outcome reports the file on disk"
    );
    assert!(
        writer.generation() > gen0,
        "the vacuum bumps the generation"
    );
    assert_eq!(outcome.generation, writer.generation());
    assert!(writer.stats().vacuums >= 1);

    // Let the automatic vacuum run too: replacing every live payload by a tiny
    // one pushes the dead ratio far past a quarter, and the next flush
    // compacts on its own.
    let gen_after_explicit = writer.generation();
    let len_before_auto = std::fs::metadata(&path).expect("pak metadata").len();
    for key in keys {
        let payload = noise(key ^ 0xFFFF, 64);
        latest.insert(key, payload.clone());
        write_shader(&writer, key, payload);
    }
    writer.flush().expect("flush into the automatic vacuum");
    assert!(
        writer.stats().vacuums >= 2,
        "the automatic vacuum compacts past the quarter threshold"
    );
    assert!(writer.generation() > gen_after_explicit);
    assert_eq!(writer.stats().dead_bytes, 0);
    assert!(
        std::fs::metadata(&path).expect("pak metadata").len() < len_before_auto,
        "the automatic vacuum shrinks the file"
    );
    writer.shutdown().expect("shut the writer down");

    let mmap = map_read(&path);
    let (_, toc) = open_toc(&mmap).expect("open the vacuumed toc");
    let map = latest_by_key(&toc);
    assert_eq!(map.len(), keys.len());
    for key in keys {
        let entry = map
            .get(&key)
            .unwrap_or_else(|| panic!("lost key {key:#x} after the vacuum"));
        assert_eq!(
            read_entry(&mmap, entry),
            latest[&key],
            "key {key:#x}: latest payload after the vacuum"
        );
    }
}

#[test]
fn readers_keep_reading_across_a_vacuum() {
    const KEYS: u64 = 8;
    const READERS: usize = 4;
    const VACUUMS: u64 = 8;

    let dir = TempDir::new("read-vacuum");
    let path = dir.pak();
    let cache = Arc::new(VfsShaderCache::open(&path).expect("open the shader cache"));
    // The keys the readers use are never replaced, so every payload they see
    // must be exactly this one, whatever the mapping.
    for key in 0..KEYS {
        cache
            .insert(KEY_BASE + 0x300 + key, ShaderFeatures::all(), shader(key))
            .expect("store the first generation");
    }
    cache.flush().expect("flush the first generation");
    let first_generation = cache.generation();

    let done = Arc::new(AtomicBool::new(false));
    let start = Arc::new(Barrier::new(READERS + 1));
    let mut readers = Vec::new();
    for _ in 0..READERS {
        let cache = Arc::clone(&cache);
        let done = Arc::clone(&done);
        let start = Arc::clone(&start);
        readers.push(std::thread::spawn(move || {
            start.wait();
            let mut rounds = 0u64;
            while !done.load(Ordering::Acquire) {
                for key in 0..KEYS {
                    match cache.get(KEY_BASE + 0x300 + key, ShaderFeatures::all()) {
                        Ok(Some(bytes)) => assert_eq!(bytes, shader(key), "key {key}: payload"),
                        // A vacuum may swap the mapping between the TOC
                        // lookup and the read: that is a miss, not an error.
                        Ok(None) => {}
                        Err(e) => panic!("key {key}: read failed: {e}"),
                    }
                }
                rounds += 1;
                assert!(rounds < 1_000_000, "the writer thread never finished");
            }
            // Once the writer is done, one last pass must see the vacuumed
            // file: every read hits and the mapping was refreshed.
            for key in 0..KEYS {
                assert_eq!(
                    cache
                        .get(KEY_BASE + 0x300 + key, ShaderFeatures::all())
                        .unwrap(),
                    Some(shader(key)),
                    "key {key}: final read"
                );
            }
            assert!(
                cache.generation() > first_generation,
                "the reader did not remap across the vacuum"
            );
        }));
    }
    start.wait();
    for round in 0..VACUUMS {
        cache
            .insert(
                KEY_BASE + 0x400 + round,
                ShaderFeatures::all(),
                shader(1000 + round),
            )
            .expect("store during the reads");
        cache.flush().expect("flush during the reads");
        let outcome = cache.vacuum().expect("vacuum during the reads");
        assert!(outcome.generation > first_generation);
    }
    done.store(true, Ordering::Release);
    for reader in readers {
        reader.join().expect("no reader panics");
    }
    assert!(
        cache.generation() > first_generation,
        "the vacuums bumped the generation"
    );
    let cache = Arc::try_unwrap(cache)
        .map_err(|_| ())
        .expect("all readers joined");
    cache.shutdown().expect("shut the cache down");
}
