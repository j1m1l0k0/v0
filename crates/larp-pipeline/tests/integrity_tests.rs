//! Integration tests of `.pak` integrity: CRC32-protected entries, legacy
//! compatibility, corruption handling and compaction.
//!
//! Every test gets its own unique directory under the system temp directory,
//! removed when the test ends.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use larp_pipeline::pak_format::{
    self, COMPRESSION_LZ4, COMPRESSION_NONE, ENTRY_SIZE, Integrity, KIND_SHADER, PakEntry, PakFooter,
    open_toc, payload_crc32, serialize_toc,
};
use larp_pipeline::vfs_writer::{PakWrite, VfsWriter};
use larp_pipeline::{ShaderFeatures, VfsShaderCache, VfsStore, compute_compiler_stamp};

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
            "vodka-integrity-{tag}-{}-{serial}-{nanos}",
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

/// Deterministic noise (xorshift64): incompressible, stored uncompressed.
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

/// An entry describing `payload` at offset 0, without a CRC (the legacy
/// shape of a record).
fn raw_entry(key: u64, payload: &[u8]) -> PakEntry {
    PakEntry {
        key,
        // A stamp of the empty mask: valid for any supported feature set, so
        // the shader cache serves the entry and the read path is reached.
        compiler_stamp: compute_compiler_stamp(ShaderFeatures::empty()),
        data_offset: 0,
        compressed_size: payload.len() as u32,
        uncompressed_size: payload.len() as u32,
        compression: COMPRESSION_NONE,
        ..PakEntry::default()
    }
}

/// [`raw_entry`] with the CRC32 of its payload set.
fn protected_entry(key: u64, payload: &[u8]) -> PakEntry {
    let mut entry = raw_entry(key, payload);
    entry.set_crc32(payload_crc32(payload));
    entry
}

/// Writes a `.pak` image with `payload` at offset 0 and `entries` describing it.
fn write_raw_pak(path: &Path, payload: &[u8], entries: &[PakEntry]) {
    let toc = serialize_toc(entries);
    let footer = PakFooter::new(
        entries.len() as u32,
        payload.len() as u64,
        toc.len() as u64,
        0,
    );
    let mut bytes = payload.to_vec();
    bytes.extend_from_slice(&toc);
    bytes.extend_from_slice(&footer.to_bytes());
    std::fs::write(path, bytes).expect("write the raw pak");
}

/// The key the one-entry corruption paks use.
const KEY: u64 = 7;

/// Writes a one-entry pak whose record is correct, lets `patch` damage the
/// file (the payload area starts at 0, the TOC at `payload.len()`), and
/// checks the damaged entry is a miss, is counted, and is never served again.
///
/// `expected_crc_failures` distinguishes a checksum failure (1) from
/// structural corruption (0), which is rejected before the CRC is checked.
fn assert_damaged_entry_is_a_forgotten_miss(
    tag: &str,
    payload: &[u8],
    patch: impl FnOnce(&mut Vec<u8>, usize),
    expected_crc_failures: u64,
) {
    let dir = TempDir::new(tag);
    let path = dir.pak();
    write_raw_pak(&path, payload, &[protected_entry(KEY, payload)]);
    let mut bytes = std::fs::read(&path).expect("read the pak");
    let toc_offset = payload.len();
    patch(&mut bytes, toc_offset);
    std::fs::write(&path, bytes).expect("write the damaged pak");

    let cache = VfsShaderCache::open(&path).expect("open the shader cache");
    assert_eq!(
        cache.get(KEY, ShaderFeatures::all()).expect("a read never fails"),
        None,
        "a damaged entry is a miss"
    );
    let stats = cache.stats();
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.crc32_failures, expected_crc_failures);
    assert_eq!(stats.entries, 0, "the damaged entry is forgotten");

    // The second lookup cannot reach the file again: the record is gone.
    assert_eq!(cache.get(KEY, ShaderFeatures::all()).unwrap(), None);
    assert_eq!(cache.stats().misses, 2);
    assert_eq!(
        cache.stats().crc32_failures,
        expected_crc_failures,
        "a forgotten entry is not re-checked"
    );
    cache.shutdown().expect("shut the cache down");
}

#[test]
fn a_corrupted_payload_byte_is_a_miss_and_the_entry_is_forgotten() {
    let payload = noise(1, 256);
    assert_damaged_entry_is_a_forgotten_miss(
        "crc-payload",
        &payload,
        |bytes, _toc| bytes[2] ^= 0xFF,
        1,
    );
}

#[test]
fn a_corrupted_checksum_field_is_a_miss_and_the_entry_is_forgotten() {
    let payload = noise(2, 256);
    assert_damaged_entry_is_a_forgotten_miss(
        "crc-field",
        &payload,
        |bytes, toc| {
            let crc = toc + std::mem::offset_of!(PakEntry, _pad);
            bytes[crc] ^= 0xFF;
        },
        1,
    );
}

#[test]
fn a_corrupted_integrity_flag_is_a_miss_and_the_entry_is_forgotten() {
    let payload = noise(12, 256);
    // Neither 0 (legacy) nor 1 (checked): the flag is damaged, not absent.
    assert_damaged_entry_is_a_forgotten_miss(
        "crc-flag",
        &payload,
        |bytes, toc| {
            let flag = toc + std::mem::offset_of!(PakEntry, _pad) + 4;
            bytes[flag] = 2;
        },
        1,
    );
}

#[test]
fn a_nonzero_reserved_integrity_byte_is_a_miss_and_the_entry_is_forgotten() {
    let payload = noise(13, 256);
    // A protected record (`_pad[4] == 1`) with its reserved byte damaged.
    assert_damaged_entry_is_a_forgotten_miss(
        "crc-reserved",
        &payload,
        |bytes, toc| {
            let reserved = toc + std::mem::offset_of!(PakEntry, _pad) + 5;
            bytes[reserved] = 1;
        },
        1,
    );
}

#[test]
fn a_truncated_payload_is_a_miss_and_the_entry_is_forgotten() {
    let payload = noise(3, 256);
    assert_damaged_entry_is_a_forgotten_miss(
        "crc-truncated",
        &payload,
        |bytes, toc| {
            // Claim a payload far past the end of the file.
            let at = toc + std::mem::offset_of!(PakEntry, compressed_size);
            let size = (payload.len() as u32 + 4096).to_le_bytes();
            bytes[at..at + 4].copy_from_slice(&size);
        },
        0,
    );
}

#[test]
fn an_out_of_bounds_offset_is_a_miss_and_the_entry_is_forgotten() {
    let payload = noise(4, 256);
    assert_damaged_entry_is_a_forgotten_miss(
        "crc-offset",
        &payload,
        |bytes, toc| {
            let at = toc + std::mem::offset_of!(PakEntry, data_offset);
            bytes[at..at + 8].copy_from_slice(&(1u64 << 40).to_le_bytes());
        },
        0,
    );
}

#[test]
fn legacy_entries_stay_readable_when_the_writer_appends_crc_entries() {
    let dir = TempDir::new("mixed");
    let path = dir.pak();

    // A pak as version 1 wrote it: an entry without a CRC and a version-1
    // footer.
    let legacy_payload = noise(10, 300);
    let legacy = raw_entry(1, &legacy_payload);
    assert_eq!(legacy.integrity(), Integrity::Legacy);
    let toc = serialize_toc(&[legacy]);
    let mut footer = PakFooter::new(1, legacy_payload.len() as u64, toc.len() as u64, 0);
    footer.version = pak_format::PAK_VERSION_LEGACY;
    footer.footer_checksum = footer.computed_checksum();
    let mut bytes = legacy_payload.clone();
    bytes.extend_from_slice(&toc);
    bytes.extend_from_slice(&footer.to_bytes());
    std::fs::write(&path, bytes).expect("write the legacy pak");

    // The version-2 writer appends a protected entry next to it.
    let new_payload = noise(11, 400);
    let writer = VfsWriter::open(&path).expect("open a writer over a version-1 pak");
    writer
        .write(PakWrite {
            key: 2,
            compiler_stamp: compute_compiler_stamp(ShaderFeatures::empty()),
            feature_mask: 0,
            kind: KIND_SHADER,
            payload: new_payload.clone(),
        })
        .expect("append a version-2 entry");
    writer.flush().expect("flush the append");
    writer.shutdown().expect("shut the writer down");

    // The TOC now mixes a legacy record and a protected one, under a
    // version-2 footer.
    let data = std::fs::read(&path).expect("read the mixed pak");
    let (footer, entries) = open_toc(&data).expect("the mixed pak opens");
    assert_eq!(footer.version, pak_format::PAK_VERSION);
    let by_key: std::collections::HashMap<u64, PakEntry> =
        entries.iter().map(|entry| (entry.key, *entry)).collect();
    assert_eq!(
        by_key[&1].integrity(),
        Integrity::Legacy,
        "the old record stays legacy"
    );
    assert_eq!(
        by_key[&2].integrity(),
        Integrity::Checked(payload_crc32(&new_payload)),
        "the new record carries its CRC"
    );

    // Both are served: the legacy entry unchecked, the new one verified.
    let cache = VfsShaderCache::open(&path).expect("open the shader cache");
    assert_eq!(
        cache.get(1, ShaderFeatures::all()).expect("legacy read"),
        Some(legacy_payload)
    );
    assert_eq!(
        cache.get(2, ShaderFeatures::all()).expect("protected read"),
        Some(new_payload)
    );
    let stats = cache.stats();
    assert_eq!(stats.crc32_checks, 1, "only the protected entry is checked");
    assert_eq!(stats.crc32_failures, 0);
    cache.shutdown().expect("shut the cache down");
}

#[test]
fn vacuum_preserves_the_crc_of_live_entries() {
    let dir = TempDir::new("vacuum-crc");
    let path = dir.pak();
    let payloads: Vec<(u64, Vec<u8>)> =
        (0..4u64).map(|i| (i, noise(i, 512 + i as usize))).collect();
    let writer = VfsWriter::open(&path).expect("open the writer");
    for (key, payload) in &payloads {
        writer
            .write(PakWrite {
                key: *key,
                compiler_stamp: 1,
                feature_mask: 0,
                kind: KIND_SHADER,
                payload: payload.clone(),
            })
            .expect("store the entry");
    }
    writer.flush().expect("flush the first generation");
    // Rewrite one key so the file has dead space worth compacting.
    writer
        .write(PakWrite {
            key: 0,
            compiler_stamp: 1,
            feature_mask: 0,
            kind: KIND_SHADER,
            payload: payloads[0].1.clone(),
        })
        .expect("rewrite one entry");
    let outcome = writer.vacuum().expect("vacuum");
    assert_eq!(outcome.entries_kept, payloads.len() as u32);
    writer.shutdown().expect("shut the writer down");

    let store = VfsStore::open(&path).expect("open the store");
    for (key, payload) in &payloads {
        let entry = store.entry(*key).expect("live entry after the vacuum");
        assert_eq!(
            entry.integrity(),
            Integrity::Checked(payload_crc32(payload)),
            "key {key}: the CRC survives the rewrite"
        );
        assert_eq!(
            store.read(*key, &entry).expect("a read never fails"),
            Some(payload.clone()),
            "key {key}: the payload reads back and verifies"
        );
    }
    let stats = store.stats();
    assert_eq!(stats.crc32_checks, payloads.len() as u64);
    assert_eq!(stats.crc32_failures, 0);
    store.shutdown().expect("shut the store down");
}

#[test]
fn a_pak_without_a_footer_is_still_opened_and_written() {
    // A fresh file of zeros: the writer starts an empty index instead of
    // failing, and the first append produces a version-2 pak.
    let dir = TempDir::new("fresh-garbage");
    let path = dir.pak();
    std::fs::write(&path, [0u8; 128]).expect("write a footerless pak");
    let writer = VfsWriter::open(&path).expect("open over garbage");
    writer
        .write(PakWrite {
            key: 1,
            compiler_stamp: 1,
            feature_mask: 0,
            kind: KIND_SHADER,
            payload: b"fresh".to_vec(),
        })
        .expect("append");
    writer.flush().expect("flush");
    writer.shutdown().expect("shut down");
    let data = std::fs::read(&path).expect("read the pak");
    let (footer, entries) = open_toc(&data).expect("the appended pak opens");
    assert_eq!(footer.version, pak_format::PAK_VERSION);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].integrity(),
        Integrity::Checked(payload_crc32(b"fresh"))
    );
}

#[test]
fn a_crc_mismatch_on_an_lz4_entry_is_a_miss_and_the_entry_is_forgotten() {
    let dir = TempDir::new("crc-lz4");
    let path = dir.pak();
    let payload = vec![0x42; 4096];
    let stored = lz4_flex::compress_prepend_size(&payload);
    let mut entry = PakEntry {
        key: KEY,
        compiler_stamp: compute_compiler_stamp(ShaderFeatures::empty()),
        data_offset: 0,
        compressed_size: stored.len() as u32,
        uncompressed_size: payload.len() as u32,
        compression: COMPRESSION_LZ4,
        ..PakEntry::default()
    };
    entry.set_crc32(payload_crc32(&payload) ^ 1);
    write_raw_pak(&path, &stored, &[entry]);

    let cache = VfsShaderCache::open(&path).expect("open the shader cache");
    assert_eq!(
        cache.get(KEY, ShaderFeatures::all()).expect("a read never fails"),
        None,
        "the decompressed bytes do not match the stored checksum"
    );
    let stats = cache.stats();
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.crc32_checks, 1, "an LZ4 entry is checked too");
    assert_eq!(stats.crc32_failures, 1);
    assert_eq!(stats.entries, 0, "the damaged entry is forgotten");
    cache.shutdown().expect("shut the cache down");
}

#[test]
fn an_empty_payload_with_a_crc_round_trips_as_a_hit() {
    let dir = TempDir::new("empty-crc");
    let path = dir.pak();
    let features = ShaderFeatures::all();
    let cache = VfsShaderCache::open(&path).expect("open the shader cache");
    cache
        .insert(KEY, features, Vec::new())
        .expect("store an empty payload");
    // Pending first, then from the mapping.
    assert_eq!(cache.get(KEY, features).unwrap(), Some(Vec::new()));
    cache.flush().expect("flush");
    assert_eq!(cache.get(KEY, features).unwrap(), Some(Vec::new()));
    let stats = cache.stats();
    assert_eq!(stats.hits, 2);
    assert_eq!(stats.misses, 0);
    assert_eq!(stats.crc32_checks, 1);
    assert_eq!(stats.crc32_failures, 0);
    cache.shutdown().expect("shut the cache down");

    // The empty payload carries an explicit CRC of 0, not a legacy pad.
    let data = std::fs::read(&path).expect("read the pak");
    let (_, entries) = open_toc(&data).expect("the pak opens");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].integrity(), Integrity::Checked(0));
}

#[test]
fn the_entry_crc_covers_the_uncompressed_payload() {
    // A compressible payload is stored LZ4-compressed; the CRC is over the
    // bytes after decompression, not over the stored block.
    let dir = TempDir::new("crc-scope");
    let path = dir.pak();
    let payload = vec![0x42; 4096];
    let writer = VfsWriter::open(&path).expect("open the writer");
    writer
        .write(PakWrite {
            key: 1,
            compiler_stamp: 1,
            feature_mask: 0,
            kind: KIND_SHADER,
            payload: payload.clone(),
        })
        .expect("store");
    writer.flush().expect("flush");
    writer.shutdown().expect("shut down");

    let data = std::fs::read(&path).expect("read the pak");
    let (_, entries) = open_toc(&data).expect("open the toc");
    let entry = entries[0];
    assert_eq!(
        entry.compression,
        pak_format::COMPRESSION_LZ4,
        "the payload is compressed on disk"
    );
    assert_eq!(
        entry.integrity(),
        Integrity::Checked(payload_crc32(&payload))
    );
    assert_ne!(
        entry.integrity(),
        Integrity::Checked(payload_crc32(
            &data[entry.data_offset as usize..][..entry.compressed_size as usize]
        )),
        "the CRC is not over the stored bytes"
    );
    assert_eq!(entry.uncompressed_size as usize, payload.len());
    assert_eq!(ENTRY_SIZE, 48, "the record layout the tests patch");
}
