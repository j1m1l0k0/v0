//! Micro-benchmarks of the shader-cache VFS.
//!
//! Run with:
//!
//! ```text
//! cargo run --release -p larp-pipeline --example vfs_bench
//! ```
//!
//! It measures the pieces that actually cost time in a shader cache: the
//! batched append (with the writer's own counters, so TOC rewrites and
//! automatic vacuums are visible), the raw mapped lookup, the real
//! [`VfsShaderCache`] lookup with and without a reusable output buffer, LZ4
//! compression, XXH3 keying, CRC32 checksumming, an explicit compaction, and
//! the legacy directory cache for comparison. It is one deterministic run per
//! case, enough to decide where an optimization would pay off.

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use larp_pipeline::pak_format::{self, KIND_SHADER};
use larp_pipeline::vfs_writer::{PakWrite, VfsWriter, VacuumOutcome, WriterStats};
use larp_pipeline::{
    Cache, Converter, ShaderFeatures, VfsShaderCache, compute_compiler_stamp,
};
use memmap2::Mmap;

/// Entries in the main `.pak` cases (a realistic shader-cache generation).
const ENTRIES: usize = 10_000;
/// Bytes per simulated shader payload.
const PAYLOAD: usize = 4 * 1024;
/// Lookups per lookup case.
const LOOKUPS: usize = 200_000;
/// Entries in the legacy directory cache case (one file each).
const LEGACY_ENTRIES: usize = 1_000;
/// Features of a typical graphics translation.
const MASK: ShaderFeatures = ShaderFeatures::GFX10_BASE
    .union(ShaderFeatures::IR_OPT)
    .union(ShaderFeatures::DXIL_EMIT);

fn main() {
    let root = std::env::temp_dir().join(format!("julia-vfs-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    println!(
        "vfs bench: {ENTRIES} entries x {PAYLOAD} B, {LOOKUPS} lookups, root {}",
        root.display()
    );

    let path = root.join("insert.pak");
    let start = Instant::now();
    let (file_len, stats) = bench_insert(&path);
    let insert = start.elapsed();
    report("insert + flush", insert, ENTRIES);
    println!(
        "  file {:>7.2} MiB, flushes {}, auto-vacuums {}, written {:>7.2} MiB, dead {:>6.2} MiB",
        file_len as f64 / MIB,
        stats.flushes,
        stats.vacuums,
        stats.bytes_written as f64 / MIB,
        stats.dead_bytes as f64 / MIB,
    );

    match bench_raw_lookup(&path) {
        Ok((vec_time, reuse_time)) => {
            report("raw lookup -> Vec", vec_time, LOOKUPS);
            report("raw lookup -> buf", reuse_time, LOOKUPS);
        }
        Err(e) => println!("raw lookup skipped: {e}"),
    }

    match bench_cache_lookup(&path) {
        Ok((get, get_into)) => {
            report("cache get", get, LOOKUPS);
            report("cache get_into", get_into, LOOKUPS);
            let gain = (1.0 - get_into.as_secs_f64() / get.as_secs_f64()) * 100.0;
            println!("  get_into saves {gain:.1}%");
        }
        Err(e) => println!("cache lookup skipped: {e}"),
    }

    report("lz4 compress", bench_compress(), ENTRIES);

    let (hash, key) = bench_hash();
    report("xxh3 4 KiB", hash, ENTRIES);
    report("cache_key", key, ENTRIES);

    let vacuum_path = root.join("vacuum.pak");
    match bench_vacuum(&vacuum_path) {
        Ok((outcome, elapsed, stats)) => {
            println!(
                "vacuum: {:.2} ms, {} entries kept, {:.2} -> {:.2} MiB, dead before {:.2} MiB, auto-vacuums {}",
                ms(elapsed),
                outcome.entries_kept,
                outcome.bytes_before as f64 / MIB,
                outcome.bytes_after as f64 / MIB,
                stats.dead_bytes as f64 / MIB,
                stats.vacuums,
            );
        }
        Err(e) => println!("vacuum bench skipped: {e}"),
    }

    match bench_legacy(&root.join("legacy")) {
        Ok((miss, hit)) => {
            report("legacy miss + write", miss, LEGACY_ENTRIES);
            report("legacy hit + read", hit, LOOKUPS);
        }
        Err(e) => println!("legacy bench skipped: {e}"),
    }

    // The integrity check every read of a version-2 entry pays.
    report("crc32 4 KiB", bench_crc32(), ENTRIES);

    let _ = std::fs::remove_dir_all(&root);
}

const MIB: f64 = 1024.0 * 1024.0;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn report(label: &str, elapsed: Duration, ops: usize) {
    let per_op = elapsed.as_nanos() as f64 / ops as f64;
    println!("{label:<22} {elapsed:>10.2?}  {per_op:>9.0} ns/op");
}

/// Shader-like payload: an opcode/token stream with per-seed variation, so
/// it compresses roughly like DXIL instead of being pure noise.
fn payload(seed: usize, len: usize) -> Vec<u8> {
    const TOKENS: [[u8; 8]; 8] = [
        *b"ld_outpt",
        *b"st_outpt",
        *b"sample_f",
        *b"sqrt_rsq",
        *b"fma_ff32",
        *b"mov_u32_",
        *b"branch_c",
        *b"loop_end",
    ];
    let mut x = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&TOKENS[(x as usize) & 7]);
        if x & 0x100 != 0 {
            out.extend_from_slice(&(x as u32).to_le_bytes());
        }
    }
    out.truncate(len);
    out
}

fn write_entry(writer: &VfsWriter, key: u64, mask: ShaderFeatures, payload: Vec<u8>) {
    writer
        .write(PakWrite {
            key,
            compiler_stamp: compute_compiler_stamp(mask),
            feature_mask: mask.bits(),
            kind: KIND_SHADER,
            payload,
        })
        .unwrap();
}

fn bench_insert(path: &Path) -> (u64, WriterStats) {
    // Payload generation is not part of the append cost.
    let payloads: Vec<Vec<u8>> = (0..ENTRIES).map(|i| payload(i, PAYLOAD)).collect();
    let writer = VfsWriter::open(path).unwrap();
    for (i, bytes) in payloads.into_iter().enumerate() {
        write_entry(&writer, i as u64, MASK, bytes);
    }
    writer.flush().unwrap();
    let file_len = std::fs::metadata(path).unwrap().len();
    let stats = writer.stats();
    writer.shutdown().unwrap();
    (file_len, stats)
}

fn map(path: &Path) -> Result<Mmap, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    // SAFETY: the file is opened read-only and no writer is alive while this
    // benchmark maps it (the VfsWriter was shut down first); the mapping is
    // only ever read.
    unsafe { Mmap::map(&file) }.map_err(|e| e.to_string())
}

fn lookup_keys() -> Vec<u64> {
    let mut x = 0x2545_F491_4F6C_DD1D_u64;
    (0..LOOKUPS)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x as usize % ENTRIES) as u64
        })
        .collect()
}

fn bench_raw_lookup(path: &Path) -> Result<(Duration, Duration), String> {
    let map = map(path)?;
    let (_footer, entries) = pak_format::open_toc(&map).map_err(|e| e.to_string())?;
    let index = pak_format::entry_map(&entries);
    let keys = lookup_keys();

    // Warmup: fault the mapped pages and the index in.
    for &key in keys.iter().take(ENTRIES) {
        let entry = index[&key];
        let stored = pak_format::entry_payload(&map, &entry).map_err(|e| e.to_string())?;
        black_box(lz4_flex::decompress_size_prepended(stored).map_err(|e| e.to_string())?);
    }

    let start = Instant::now();
    let mut total = 0usize;
    for &key in &keys {
        let entry = index[&key];
        let stored = pak_format::entry_payload(&map, &entry).map_err(|e| e.to_string())?;
        let out = lz4_flex::decompress_size_prepended(stored).map_err(|e| e.to_string())?;
        total += out.len();
        black_box(out);
    }
    black_box(total);
    let vec_time = start.elapsed();

    let mut buffer = Vec::new();
    let start = Instant::now();
    let mut total = 0usize;
    for &key in &keys {
        let entry = index[&key];
        let stored = pak_format::entry_payload(&map, &entry).map_err(|e| e.to_string())?;
        let size = u32::from_le_bytes(stored[..4].try_into().expect("size prefix")) as usize;
        buffer.resize(size, 0);
        let written =
            lz4_flex::decompress_into(&stored[4..], &mut buffer).map_err(|e| e.to_string())?;
        buffer.truncate(written);
        total += buffer.len();
        black_box(&buffer);
    }
    black_box(total);
    Ok((vec_time, start.elapsed()))
}

fn bench_cache_lookup(path: &Path) -> Result<(Duration, Duration), String> {
    let cache = VfsShaderCache::open(path).map_err(|e| e.to_string())?;
    let keys = lookup_keys();
    let supported = ShaderFeatures::all();

    for &key in keys.iter().take(ENTRIES) {
        black_box(cache.get(key, supported).map_err(|e| e.to_string())?);
    }

    let start = Instant::now();
    let mut total = 0usize;
    for &key in &keys {
        let out = cache.get(key, supported).map_err(|e| e.to_string())?;
        total += out.as_ref().map_or(0, |bytes| bytes.len());
        black_box(out);
    }
    black_box(total);
    let get = start.elapsed();

    let mut buffer = Vec::new();
    let start = Instant::now();
    let mut total = 0usize;
    for &key in &keys {
        cache
            .get_into(key, supported, &mut buffer)
            .map_err(|e| e.to_string())?;
        total += buffer.len();
        black_box(&buffer);
    }
    black_box(total);
    let get_into = start.elapsed();
    cache.shutdown().map_err(|e| e.to_string())?;
    Ok((get, get_into))
}

fn bench_compress() -> Duration {
    let inputs: Vec<_> = (0..ENTRIES).map(|i| payload(i, PAYLOAD)).collect();
    let start = Instant::now();
    let mut total = 0usize;
    for input in &inputs {
        let out = lz4_flex::compress_prepend_size(input);
        total += out.len();
        black_box(out);
    }
    black_box(total);
    start.elapsed()
}

fn bench_hash() -> (Duration, Duration) {
    let inputs: Vec<_> = (0..ENTRIES).map(|i| payload(i, PAYLOAD)).collect();
    let start = Instant::now();
    let hashes: Vec<u64> = inputs
        .iter()
        .map(|input| xxhash_rust::xxh3::xxh3_64(input))
        .collect();
    let hash = start.elapsed();
    black_box(&hashes);
    let start = Instant::now();
    for (i, &h) in hashes.iter().enumerate() {
        black_box(larp_pipeline::cache_key(h, i as u64, 0x5678));
    }
    (hash, start.elapsed())
}

/// CRC32 of the uncompressed payload, the check a version-2 read verifies.
fn bench_crc32() -> Duration {
    let inputs: Vec<_> = (0..ENTRIES).map(|i| payload(i, PAYLOAD)).collect();
    let start = Instant::now();
    let mut total = 0u32;
    for input in &inputs {
        total = total.wrapping_add(pak_format::payload_crc32(input));
        black_box(&total);
    }
    black_box(total);
    start.elapsed()
}

fn bench_vacuum(path: &Path) -> Result<(VacuumOutcome, Duration, WriterStats), String> {
    let payloads: Vec<Vec<u8>> = (0..ENTRIES).map(|i| payload(i, PAYLOAD)).collect();
    let writer = VfsWriter::open(path).map_err(|e| e.to_string())?;
    for (i, bytes) in payloads.iter().cloned().enumerate() {
        write_entry(&writer, i as u64, MASK, bytes);
    }
    writer.flush().map_err(|e| e.to_string())?;
    // Rewrite a slice of the keys: enough dead bytes to make compaction
    // meaningful, below the quarter that triggers the automatic one. No
    // durable flush here: `vacuum()` soft-flushes and then compacts, so the
    // measurement is a real compaction instead of a no-op on a clean file.
    for i in 0..(ENTRIES / 8) {
        write_entry(&writer, i as u64, MASK, payloads[i].clone());
    }
    let stats = writer.stats();
    let start = Instant::now();
    let outcome = writer.vacuum().map_err(|e| e.to_string())?;
    let elapsed = start.elapsed();
    writer.shutdown().map_err(|e| e.to_string())?;
    Ok((outcome, elapsed, stats))
}

/// A converter that stores its input unchanged: the legacy cache is measured
/// on its hashing, path lookup and file I/O, not on conversion work.
struct BenchConverter;

impl Converter for BenchConverter {
    fn id(&self) -> &'static str {
        "bench.identity"
    }

    fn version(&self) -> u32 {
        1
    }

    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(input.to_vec())
    }
}

fn bench_legacy(root: &Path) -> Result<(Duration, Duration), String> {
    let cache = Cache::open(root).map_err(|e| e.to_string())?;
    let inputs: Vec<_> = (0..LEGACY_ENTRIES).map(|i| payload(i, PAYLOAD)).collect();
    let start = Instant::now();
    for input in &inputs {
        cache
            .get_or_convert(&BenchConverter, input)
            .map_err(|e| e.to_string())?;
    }
    let miss = start.elapsed();
    let start = Instant::now();
    for i in 0..LOOKUPS {
        let input = &inputs[i % LEGACY_ENTRIES];
        let path = cache
            .get_or_convert(&BenchConverter, input)
            .map_err(|e| e.to_string())?;
        // Both caches deliver bytes; the legacy one returns a path.
        black_box(std::fs::read(path).map_err(|e| e.to_string())?);
    }
    Ok((miss, start.elapsed()))
}
