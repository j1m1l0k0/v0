//! Compacts shader-cache `.pak` files in place, keeping only live entries.
//!
//! Run with:
//!
//! ```text
//! cargo run --release -p larp-pipeline --example vfs_vacuum -- <path.pak> [more.pak ...]
//! ```
//!
//! Each path is opened with [`VfsStore`] and vacuumed. The outcome is printed
//! per file; a failure on one file is reported and does not stop the remaining
//! ones, and the exit code is 1 if any file failed.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use larp_pipeline::VfsStore;
use larp_pipeline::vfs_writer::VacuumOutcome;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

fn main() -> ExitCode {
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.is_empty() {
        eprintln!("usage: vfs_vacuum <path.pak> [more.pak ...]");
        return ExitCode::from(2);
    }

    let mut failed = false;
    for path in paths {
        match VfsStore::open(&path).and_then(|store| store.vacuum()) {
            Ok(outcome) => report(&path, outcome),
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn report(path: &Path, outcome: VacuumOutcome) {
    let reclaimed = outcome.bytes_before.saturating_sub(outcome.bytes_after);
    println!(
        "{}: kept {} entries, {} -> {}, reclaimed {}, generation {}",
        path.display(),
        outcome.entries_kept,
        size(outcome.bytes_before),
        size(outcome.bytes_after),
        size(reclaimed),
        outcome.generation,
    );
}

fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes / GIB)
    } else {
        format!("{:.2} MiB", bytes / MIB)
    }
}
