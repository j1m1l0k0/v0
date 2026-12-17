//! Verifies a shader-cache `.pak` with the format's own reader.
//!
//! Run with:
//!
//! ```text
//! cargo run --release -p larp-pipeline --example pak_verify -- <path.pak>
//! ```
//!
//! The file is memory-mapped, not read whole: the footer and the table of
//! contents go through [`pak_format::open_toc`], then every entry is checked
//! against the file's bounds and alignment, decompressed the way
//! [`larp_pipeline::VfsStore`] reads it (LZ4 size prefix checked against the
//! record, CRC32 of the uncompressed payload compared when the record carries
//! one), and the whole file is summarized. The exit code is 1 when anything
//! is invalid.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use larp_pipeline::pak_format::{
    self, COMPRESSION_LZ4, COMPRESSION_NONE, DATA_ALIGN, ENTRY_SIZE, FOOTER_SIZE, Integrity,
    KIND_PIPELINE, KIND_SHADER, PakEntry,
};
use memmap2::Mmap;

const MIB: f64 = 1024.0 * 1024.0;
/// Problems printed one by one; the rest is only counted.
const PROBLEMS_SHOWN: usize = 20;

fn main() -> ExitCode {
    let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: pak_verify <path.pak>");
        return ExitCode::from(2);
    };
    match run(&path) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn run(path: &Path) -> Result<bool, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    // SAFETY: the mapping is read-only and the file is not written while it
    // is verified (the VFS lock is not taken: this is a read-only audit).
    let map = unsafe { Mmap::map(&file) }.map_err(|e| e.to_string())?;
    println!("{}", path.display());
    println!(
        "  file       {} B ({:.2} MiB)",
        map.len(),
        map.len() as f64 / MIB
    );
    let mut report = Report::default();
    report.verify(&map)?;
    Ok(report.problems_total == 0)
}

/// Counts and problems of one verification pass.
#[derive(Default)]
struct Report {
    entries: u64,
    shader_entries: u64,
    pipeline_entries: u64,
    other_kind: u64,
    lz4: u64,
    none: u64,
    other_compression: u64,
    checked: u64,
    legacy: u64,
    corrupt: u64,
    crc_verified: u64,
    crc_mismatches: u64,
    lz4_failures: u64,
    size_mismatches: u64,
    bad_bounds: u64,
    misaligned: u64,
    overlaps: u64,
    payload_bytes: u64,
    uncompressed_bytes: u64,
    problems_total: u64,
    problems: Vec<String>,
}

impl Report {
    fn verify(&mut self, map: &[u8]) -> Result<(), String> {
        let file_len = map.len() as u64;
        let (footer, entries) = pak_format::open_toc(map).map_err(|e| e.to_string())?;
        println!(
            "  footer     VODKAPAK v{}, {} entries, TOC at {} ({} B), dead {} B, checksum ok",
            footer.version,
            footer.entry_count,
            footer.index_offset,
            footer.index_size,
            footer.dead_bytes
        );
        let expected_index = u64::from(footer.entry_count) * ENTRY_SIZE as u64;
        if footer.index_size != expected_index {
            self.problem(format!(
                "footer index size {} disagrees with {} entries x {ENTRY_SIZE} B = {expected_index}",
                footer.index_size, footer.entry_count
            ));
        }
        let toc_end = footer.index_offset.saturating_add(footer.index_size);
        let footer_end = toc_end.saturating_add(FOOTER_SIZE as u64);
        if footer_end != file_len {
            // Not invalid: after a torn append the newest intact footer sits
            // before the end and the reader recovers it (`find_latest_footer`).
            println!(
                "  note       the footer does not end the file ({} trailing bytes)",
                file_len.saturating_sub(footer_end)
            );
        }

        let mut out = Vec::new();
        let mut ranges = Vec::with_capacity(entries.len());
        for entry in &entries {
            self.check_entry(map, &footer, entry, &mut out, &mut ranges);
        }
        self.check_overlaps(ranges);

        println!(
            "  entries    {} ({} shader, {} pipeline, {} other kind)",
            self.entries, self.shader_entries, self.pipeline_entries, self.other_kind
        );
        println!(
            "  payloads   {} LZ4, {} NONE{}",
            self.lz4,
            self.none,
            if self.other_compression > 0 {
                format!(", {} unknown compression", self.other_compression)
            } else {
                String::new()
            }
        );
        println!(
            "  bytes      {} stored ({:.2} MiB), {} declared uncompressed ({:.2} MiB)",
            self.payload_bytes,
            self.payload_bytes as f64 / MIB,
            self.uncompressed_bytes,
            self.uncompressed_bytes as f64 / MIB
        );
        println!(
            "  integrity  {} checked, {} legacy, {} corrupt; {} CRC32 verified, {} mismatched",
            self.checked, self.legacy, self.corrupt, self.crc_verified, self.crc_mismatches
        );
        println!(
            "  bounds     {} bad, {} misaligned, {} overlapping",
            self.bad_bounds, self.misaligned, self.overlaps
        );
        println!(
            "  decode     {} LZ4 failures, {} size mismatches",
            self.lz4_failures, self.size_mismatches
        );
        for problem in &self.problems {
            println!("  ! {problem}");
        }
        if self.problems_total > self.problems.len() as u64 {
            println!(
                "  ! ... and {} more",
                self.problems_total - self.problems.len() as u64
            );
        }
        if self.problems_total == 0 {
            println!("  result     VALID");
        } else {
            println!("  result     INVALID ({} problems)", self.problems_total);
        }
        Ok(())
    }

    fn check_entry(
        &mut self,
        map: &[u8],
        footer: &pak_format::PakFooter,
        entry: &PakEntry,
        out: &mut Vec<u8>,
        ranges: &mut Vec<(u64, u64, u64)>,
    ) {
        self.entries += 1;
        self.payload_bytes += u64::from(entry.compressed_size);
        self.uncompressed_bytes += u64::from(entry.uncompressed_size);
        match entry.kind {
            KIND_SHADER => self.shader_entries += 1,
            KIND_PIPELINE => self.pipeline_entries += 1,
            _ => self.other_kind += 1,
        }
        match entry.compression {
            COMPRESSION_LZ4 => self.lz4 += 1,
            COMPRESSION_NONE => self.none += 1,
            other => {
                self.other_compression += 1;
                self.problem(format!(
                    "entry {:#018x}: unknown compression {other}",
                    entry.key
                ));
            }
        }
        match entry.integrity() {
            Integrity::Checked(_) => self.checked += 1,
            Integrity::Legacy => self.legacy += 1,
            Integrity::Corrupt => {
                self.corrupt += 1;
                self.problem(format!(
                    "entry {:#018x}: corrupt integrity slot {:02x?}",
                    entry.key, entry._pad
                ));
            }
        }
        if entry.data_offset % DATA_ALIGN != 0 {
            self.misaligned += 1;
            self.problem(format!(
                "entry {:#018x}: offset {} is not {DATA_ALIGN}-byte aligned",
                entry.key, entry.data_offset
            ));
        }
        let file_len = map.len() as u64;
        if let Err(e) = entry.validate_data(file_len) {
            self.bad_bounds += 1;
            self.problem(format!("entry {:#018x}: {e}", entry.key));
            return;
        }
        let range = entry.data_range().expect("validate_data accepted it");
        if range.end > footer.index_offset {
            self.bad_bounds += 1;
            self.problem(format!(
                "entry {:#018x}: payload {}..{} extends into the TOC at {}",
                entry.key, range.start, range.end, footer.index_offset
            ));
            return;
        }
        if !range.is_empty() {
            ranges.push((range.start, range.end, entry.key));
        }
        let stored = match pak_format::entry_payload(map, entry) {
            Ok(stored) => stored,
            Err(e) => {
                self.bad_bounds += 1;
                self.problem(format!("entry {:#018x}: {e}", entry.key));
                return;
            }
        };
        if let Err(e) = self.decode(entry, stored, out) {
            self.problem(format!("entry {:#018x}: {e}", entry.key));
            return;
        }
        if let Integrity::Checked(expected) = entry.integrity() {
            let actual = pak_format::payload_crc32(out);
            self.crc_verified += 1;
            if actual != expected {
                self.crc_mismatches += 1;
                self.problem(format!(
                    "entry {:#018x}: crc32 mismatch: stored {expected:#010x}, computed {actual:#010x}",
                    entry.key
                ));
            }
        }
    }

    /// Decompresses one payload the way `VfsStore::read_into` does.
    fn decode(&mut self, entry: &PakEntry, stored: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
        out.clear();
        match entry.compression {
            COMPRESSION_NONE => {
                out.extend_from_slice(stored);
                if out.len() != entry.uncompressed_size as usize {
                    self.size_mismatches += 1;
                    return Err(format!(
                        "stored size {} disagrees with the entry's {}",
                        out.len(),
                        entry.uncompressed_size
                    ));
                }
            }
            COMPRESSION_LZ4 => {
                let (size, compressed) = match lz4_flex::block::uncompressed_size(stored) {
                    Ok(parsed) => parsed,
                    Err(e) => {
                        self.lz4_failures += 1;
                        return Err(e.to_string());
                    }
                };
                // The size prefix is unverified stored bytes: it may not
                // drive the allocation beyond what the TOC declares.
                if size as u64 != u64::from(entry.uncompressed_size) {
                    self.size_mismatches += 1;
                    return Err(format!(
                        "lz4 size prefix {size} disagrees with the entry's {}",
                        entry.uncompressed_size
                    ));
                }
                out.resize(size, 0);
                match lz4_flex::decompress_into(compressed, out) {
                    Ok(written) => out.truncate(written),
                    Err(e) => {
                        self.lz4_failures += 1;
                        return Err(e.to_string());
                    }
                }
                if out.len() != size {
                    self.size_mismatches += 1;
                    return Err(format!(
                        "lz4 block wrote {} bytes, its prefix declares {size}",
                        out.len()
                    ));
                }
            }
            other => return Err(format!("unknown compression {other}")),
        }
        Ok(())
    }

    fn check_overlaps(&mut self, mut ranges: Vec<(u64, u64, u64)>) {
        ranges.sort_unstable();
        let mut reach: Option<(u64, u64)> = None;
        for (start, end, key) in ranges {
            if let Some((reach_end, reach_key)) = reach
                && start < reach_end
            {
                self.overlaps += 1;
                self.problem(format!(
                    "entry {key:#018x} at {start}..{end} overlaps entry {reach_key:#018x} (ends {reach_end})"
                ));
            }
            if reach.is_none_or(|(reach_end, _)| end > reach_end) {
                reach = Some((end, key));
            }
        }
    }

    fn problem(&mut self, message: String) {
        self.problems_total += 1;
        if self.problems.len() < PROBLEMS_SHOWN {
            self.problems.push(message);
        }
    }
}
