//! `shader_compiler`: offline shader compiler for JULIA-NG.
//!
//! Translates and pre-warms title shaders into the VFS shader cache
//! (`LARP_CACHE_DIR/shaders/shaders.pak`). It has no title execution or
//! unrelated runtime commands; gameplay runs natively inside the title via
//! `julia_core.dll` and its shim DLLs.

mod agility;
mod translate;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use larp::tune_allocator;

/// The process's allocator: mimalloc v3 (3.3.2), whose per-thread heaps
/// keep the translation workers from queueing on the system heap's locks.
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static HEAP: larp_gpu::Counting<mimalloc::MiMalloc> = larp_gpu::Counting(mimalloc::MiMalloc);

/// The build's identity (`build.rs` `build_id`), kept in the executable as
/// `JULIA-NG-BUILD-ID:<id>;` for the release script to check and logged at start.
#[used]
static BUILD_ID: &str = concat!("JULIA-NG-BUILD-ID:", env!("JULIA_BUILD_ID"), ";");

#[derive(Parser)]
#[command(
    name = "shader_compiler",
    version,
    about = "JULIA-NG — Offline shader compiler"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`LARP_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core; with --pipelines
        /// 3/4 of them, 2 to 24, fewer on low commit headroom).
        #[arg(long)]
        jobs: Option<usize>,
    },
    /// Pre-warm the gameplay disk shader cache (`LARP_CACHE_DIR/shaders`)
    /// using the exact same host device limits and cache key as `julia_core.dll`.
    PrepareShaders {
        paths: Vec<PathBuf>,
        /// Also warm host D3D12 pipelines for each translated shader (alias for full).
        #[arg(long, conflicts_with = "prepare_mode")]
        pipelines: bool,
        /// Choose offline preparation. Without either flag, only translate shaders.
        #[arg(long, value_enum)]
        prepare_mode: Option<translate::PrepareMode>,
        /// Worker threads. Pipeline checks default to 3/4 of logical CPUs,
        /// capped at 24 (8 on AMD). Low memory can reduce concurrency.
        #[arg(long)]
        jobs: Option<usize>,
    },
}

fn main() -> Result<()> {
    #[cfg(windows)]
    tune_allocator();
    larp_core::logging::init();
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx2",
        target_feature = "bmi1",
        target_feature = "bmi2",
        target_feature = "f16c",
        target_feature = "fma",
        target_feature = "lzcnt",
        target_feature = "movbe",
        target_feature = "popcnt",
        target_feature = "sse4.2",
        target_feature = "cmpxchg16b",
    ))]
    std::hint::black_box("JULIA-NG-CPU:x86-64-v3;");
    tracing::info!(build = std::hint::black_box(BUILD_ID), "shader_compiler build");
    larp_tracy::thread_name("larp-main");
    larp_tracy::wait_for_profiler();
    let cli = Cli::parse();
    match cli.command {
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
        } => {
            if let Some(n) = std::env::var("LARP_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                larp_hle::translate_as_host(n);
            }
            if pipelines {
                larp_loader::report_unhandled_crashes();
            }
            translate::run(paths, validate, pipelines, list, jobs)
        }
        Command::PrepareShaders {
            paths,
            pipelines,
            prepare_mode,
            jobs,
        } => {
            use translate::PrepareMode;
            larp_loader::report_unhandled_crashes();
            let mode = prepare_mode.unwrap_or(if pipelines {
                PrepareMode::Full
            } else {
                PrepareMode::Fast
            });
            translate::prepare_shaders(paths, mode, jobs)
        }
    }
}

/// Paths given on the command line, or the game directory (`LARP_GAME_DIR`).
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let game = larp_core::Config::load()?.game_dir;
    anyhow::ensure!(game.is_some(), "no paths given and LARP_GAME_DIR is not set");
    Ok(game.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_compiler_only_exposes_shader_commands() {
        assert!(Cli::try_parse_from(["shader_compiler", "prepare-shaders", "C:\\game"]).is_ok());
        assert!(Cli::try_parse_from(["shader_compiler", "translate", "C:\\game"]).is_ok());
        for forbidden in ["run", "inspect", "census", "lib-exports", "shader-info", "config", "nvprofile", "nv-profile"] {
            assert!(
                Cli::try_parse_from(["shader_compiler", forbidden]).is_err(),
                "{forbidden} must not exist on shader_compiler"
            );
        }
    }

    #[test]
    fn allocator_collect_triggers_on_upward_pressure_and_critical_cooldown() {
        use larp::{CollectAction, decide_allocator_collect};
        use larp_gpu::ram_pressure::RamLevel;

        assert_eq!(
            decide_allocator_collect(RamLevel::Normal, RamLevel::Moderate, 0, 10_000),
            (CollectAction::None, 0)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Moderate, RamLevel::High, 0, 10_000),
            (CollectAction::Soft, 0)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::High, RamLevel::Critical, 0, 10_000),
            (CollectAction::Force, 10_000)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Critical, RamLevel::Critical, 10_000, 13_000),
            (CollectAction::None, 10_000)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Critical, RamLevel::Critical, 10_000, 15_000),
            (CollectAction::Force, 15_000)
        );
    }
}
