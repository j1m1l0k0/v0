//! `larp`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

mod agility;
mod census;
mod copyback;
mod first_person_fov;
mod heap_events;
mod hooks;
mod inspect;
mod mips;
mod mods;
mod pieces;
mod rain;
mod run;
mod shader;
mod subrender;
mod translate;
mod weather;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

/// The process's allocator: mimalloc v3 (3.3.2), whose per-thread heaps
/// keep the translation workers and the recording threads from queueing on
/// the system heap's locks. Only Rust's global allocator goes through
/// mimalloc; the title's CRT `malloc`, `XMemVirtualAlloc`, D3D12 and the
/// driver keep the system's heaps and `VirtualAlloc`.
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static HEAP: larp_gpu::Counting<mimalloc::MiMalloc> = larp_gpu::Counting(mimalloc::MiMalloc);

/// mimalloc commit tuning, from DarlingLucia `03ad2d8` (on the MiniXS
/// v2.1 base): purge freed pages after 200 ms instead of v3's 1000 ms and
/// commit page memory on demand, part of the lower commit charge of
/// DarlingLucia's v2.1.1 low-spec preset. Enum ids of `mi_option_e` in the mimalloc v3 the
/// `mimalloc` 0.1.52 / `libmimalloc-sys` 0.1.49 crates build (their default;
/// no `v2` feature here), checked against `c_src/mimalloc/v3/include/mimalloc.h`:
/// `mi_option_purge_delay` = 15, `mi_option_page_commit_on_demand` = 40.
/// Recheck both when bumping `libmimalloc-sys` (v2 has no
/// `page_commit_on_demand`; its option list ends at 38).
#[cfg(windows)]
const MI_OPTION_PURGE_DELAY: i32 = 15;
#[cfg(windows)]
const MI_OPTION_PAGE_COMMIT_ON_DEMAND: i32 = 40;

#[cfg(windows)]
unsafe extern "C" {
    // Exported by the mimalloc library the `mimalloc` crate links (without
    // its `extended` feature the binding is not re-exported).
    fn mi_option_set_default(option: i32, value: std::ffi::c_long);
    fn mi_collect(force: bool);
}

/// Sets mimalloc's defaults (DarlingLucia / MiniXS tuning above). Defaults
/// only: a `MIMALLOC_PURGE_DELAY` / `MIMALLOC_PAGE_COMMIT_ON_DEMAND`
/// environment variable marks its option initialised and still wins.
#[cfg(windows)]
fn tune_allocator() {
    // SAFETY: writes mimalloc's option table for valid v3 option ids only.
    unsafe {
        mi_option_set_default(MI_OPTION_PURGE_DELAY, 200);
        mi_option_set_default(MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1);
    }
}

/// Minimum interval between forced process-wide mimalloc arena purges while
/// sustained at [`larp_gpu::ram_pressure::RamLevel::Critical`].
const FORCE_COLLECT_COOLDOWN_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectAction {
    None,
    Soft,
    Force,
}

fn decide_allocator_collect(
    previous: larp_gpu::ram_pressure::RamLevel,
    current: larp_gpu::ram_pressure::RamLevel,
    last_force_ms: u64,
    now_ms: u64,
) -> (CollectAction, u64) {
    use larp_gpu::ram_pressure::RamLevel;
    match current {
        RamLevel::Normal | RamLevel::Moderate => (CollectAction::None, last_force_ms),
        RamLevel::High => {
            if current > previous {
                (CollectAction::Soft, last_force_ms)
            } else {
                (CollectAction::None, last_force_ms)
            }
        }
        RamLevel::Critical => {
            if current > previous
                || last_force_ms == 0
                || now_ms.saturating_sub(last_force_ms) >= FORCE_COLLECT_COOLDOWN_MS
            {
                (CollectAction::Force, now_ms)
            } else {
                (CollectAction::None, last_force_ms)
            }
        }
    }
}

fn allocator_clock_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    // Offset by 1 so 0 strictly means "never forced".
    (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64).saturating_add(1)
}

pub(crate) fn collect_allocator(force: bool) {
    #[cfg(windows)]
    // SAFETY: `mi_collect` is thread-safe and exported by the linked mimalloc v3 global allocator.
    unsafe {
        mi_collect(force);
    }
    #[cfg(not(windows))]
    let _ = force;
}

pub(crate) fn on_ram_pressure_trim(level: larp_gpu::ram_pressure::RamLevel) {
    use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
    static LAST_FORCE_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_LEVEL: AtomicU8 =
        AtomicU8::new(larp_gpu::ram_pressure::RamLevel::Normal.as_u8());

    let previous = larp_gpu::ram_pressure::RamLevel::from_u8(
        LAST_LEVEL.swap(level.as_u8(), Relaxed),
    );
    let now_ms = allocator_clock_ms();
    let last_force_ms = LAST_FORCE_MS.load(Relaxed);
    let (action, next_force_ms) =
        decide_allocator_collect(previous, level, last_force_ms, now_ms);
    if next_force_ms != last_force_ms {
        LAST_FORCE_MS.store(next_force_ms, Relaxed);
    }
    match action {
        CollectAction::None => {}
        CollectAction::Soft => collect_allocator(false),
        CollectAction::Force => collect_allocator(true),
    }
}

/// The build's identity (`build.rs` `build_id`), kept in the executable as
/// `VODKA-BUILD-ID:<id>;` for the release script to check and logged at start.
#[used]
static BUILD_ID: &str = concat!("VODKA-BUILD-ID:", env!("VODKA_BUILD_ID"), ";");

#[derive(Parser)]
#[command(
    name = "vodka",
    version,
    about = "VODKA — Run an Xbox Series title natively on Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Replay a private descriptor table trace on the CPU with the title closed.
    #[cfg(feature = "replay")]
    ReplayTables {
        /// Complete .vkt captured with LARP_TABLE_REPLAY_CAPTURE.
        capture: PathBuf,
        /// New directory for the verification report and timing samples.
        #[arg(long)]
        out: PathBuf,
        /// Even number of four-slot control blocks, from 2 through 64.
        #[arg(long, default_value_t = 12)]
        iterations: u32,
        /// Number of worker threads across independent recorded lanes.
        #[arg(long, default_value_t = 1)]
        workers: usize,
    },
    /// Replay one private HDR sharpening capture without starting the title.
    #[cfg(feature = "replay")]
    Replay {
        /// A complete .vkr captured with LARP_REPLAY_CAPTURE.
        capture: PathBuf,
        /// New directory for raw samples, metadata and HLSL.
        #[arg(long)]
        out: PathBuf,
        /// Trusted local compute DXIL. Defaults to the tiled version of the same shader.
        #[arg(long)]
        candidate: Option<PathBuf>,
        /// Even number of ABBA/BAAB blocks in each of A/A and A/B.
        #[arg(long, default_value_t = 24)]
        blocks: u32,
    },
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the game directory
    /// (`LARP_GAME_DIR`).
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found.
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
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
    /// using the exact same host device limits and cache key as `larp run`.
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
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory).
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        /// Target in MB for lowering texture and geometry category budgets,
        /// relative to the console's streaming pool. The native total pool
        /// stays available for required loads. The title drops levels to fit
        /// the category targets.
        #[arg(long, value_name = "MB")]
        stream_budget: Option<u64>,
        /// The budget of the card's memory the layer goes by, in MB, in
        /// place of the system's where it is lower: for a card other
        /// programs share, or to run as a smaller card.
        #[arg(long, value_name = "MB")]
        card_budget: Option<u64>,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Show the paths the environment gives (`LARP_GAME_DIR`,
    /// `LARP_CACHE_DIR`, `LARP_DATA_DIR`) and check them.
    Config,
    /// Put NVIDIA's shader heap setting into this program's driver profile
    /// (`larp-gpu` `nvprofile.rs`). Exit code 0 set, 1 failed, 2 needs
    /// administrator rights, 3 nothing to do here.
    // VILauncher reports the hyphenated spelling (#668).
    #[command(visible_alias = "nv-profile")]
    Nvprofile,
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

fn main() -> Result<()> {
    #[cfg(windows)]
    tune_allocator();
    larp_core::logging::init();
    // The baseline launcher inspects this marker before starting a v3 binary
    // on older CPUs. Leave custom builds targeting a lower baseline alone.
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
    std::hint::black_box("VODKA-CPU:x86-64-v3;");
    // Logs the whole marker so link-time optimisation cannot drop its text.
    tracing::info!(build = std::hint::black_box(BUILD_ID), "vodka build");
    larp_tracy::thread_name("larp-main");
    larp_tracy::wait_for_profiler();
    let cli = Cli::parse();
    match cli.command {
        #[cfg(feature = "replay")]
        Command::ReplayTables { capture, out, iterations, workers } => {
            larp_gpu::tablefill::replay::run(&capture, &out, iterations, workers)
                .map_err(anyhow::Error::msg)
        }
        #[cfg(feature = "replay")]
        Command::Replay { capture, out, candidate, blocks } => {
            larp_gpu::sharpen::replay::run(&capture, &out, candidate.as_deref(), blocks)
                .map_err(anyhow::Error::msg)
        }
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
        } => {
            // `LARP_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            // there, with the end of the title's slots that follows from it.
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
            // Include the faulting module in the launcher's current-run diagnostics.
            larp_loader::report_unhandled_crashes();
            let mode = prepare_mode.unwrap_or(if pipelines { PrepareMode::Full } else { PrepareMode::Fast });
            translate::prepare_shaders(paths, mode, jobs)
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            stream_budget,
            card_budget,
            title_args,
        } => {
            // Mods load before the title is mapped and started, as LarpCity's do.
            if execute {
                mods::start_ultrawide(exe.parent());
                mods::load_mods();
            }
            run::run(&exe, unimplemented, strict, execute, console, stream_budget, card_budget, &title_args)
        }
        Command::Config => show_config(),
        Command::Nvprofile => std::process::exit(larp_hle::nvprofile::command()),
    }
}

fn show_config() -> Result<()> {
    let cfg = larp_core::Config::load()?;
    let game = match &cfg.game_dir {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!("game_dir    : {game}");
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    for p in cfg.game_dir.iter().chain([&cfg.cache_dir, &cfg.data_dir]) {
        if let Err(e) = larp_core::ensure_outside_repo(p) {
            println!("POLICY VIOLATION: {e}");
        }
    }
    Ok(())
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
    use clap::error::ErrorKind;

    #[test]
    fn nvprofile_answers_to_nv_profile_too() {
        for name in ["nvprofile", "nv-profile"] {
            let cli = Cli::try_parse_from(["vodka", name]).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(matches!(cli.command, Command::Nvprofile), "{name}");
            let help = Cli::try_parse_from(["vodka", name, "--help"]).err().expect("subcommand help");
            assert_eq!(help.kind(), ErrorKind::DisplayHelp, "{name}");
        }
        assert!(Cli::try_parse_from(["vodka", "nv_profile"]).is_err());
    }

    #[test]
    fn nvprofile_alias_is_visible_in_help() {
        let help = Cli::try_parse_from(["vodka", "--help"]).err().expect("top-level help");
        assert_eq!(help.kind(), ErrorKind::DisplayHelp);
        let text = help.to_string();
        assert!(text.split_whitespace().any(|word| word == "nvprofile"), "{text}");
        assert!(text.contains("nv-profile"), "{text}");
    }

    #[test]
    fn allocator_collect_triggers_on_upward_pressure_and_critical_cooldown() {
        use larp_gpu::ram_pressure::RamLevel;

        // Normal and Moderate never collect.
        assert_eq!(
            decide_allocator_collect(RamLevel::Normal, RamLevel::Normal, 0, 1_000),
            (CollectAction::None, 0)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Normal, RamLevel::Moderate, 0, 1_000),
            (CollectAction::None, 0)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Moderate, RamLevel::Moderate, 0, 2_000),
            (CollectAction::None, 0)
        );

        // Transitioning upward into High does a soft purge once; sustained High does nothing.
        assert_eq!(
            decide_allocator_collect(RamLevel::Moderate, RamLevel::High, 0, 3_000),
            (CollectAction::Soft, 0)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::High, RamLevel::High, 0, 4_000),
            (CollectAction::None, 0)
        );

        // Transitioning upward into Critical forces collection and records timestamp.
        let (act, last) = decide_allocator_collect(RamLevel::High, RamLevel::Critical, 0, 4_500);
        assert_eq!((act, last), (CollectAction::Force, 4_500));

        // Sustained Critical respects the 5_000 ms cooldown.
        assert_eq!(
            decide_allocator_collect(RamLevel::Critical, RamLevel::Critical, last, 5_500),
            (CollectAction::None, 4_500)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Critical, RamLevel::Critical, last, 9_499),
            (CollectAction::None, 4_500)
        );
        let (act, last) =
            decide_allocator_collect(RamLevel::Critical, RamLevel::Critical, last, 9_500);
        assert_eq!((act, last), (CollectAction::Force, 9_500));

        // Stepping down from Critical -> High -> Moderate -> Normal does not re-collect,
        // while a fresh upward transition into Critical forces again immediately.
        assert_eq!(
            decide_allocator_collect(RamLevel::Critical, RamLevel::High, last, 10_500),
            (CollectAction::None, 9_500)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::High, RamLevel::Moderate, last, 11_500),
            (CollectAction::None, 9_500)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::Moderate, RamLevel::Normal, last, 12_500),
            (CollectAction::None, 9_500)
        );
        assert_eq!(
            decide_allocator_collect(RamLevel::High, RamLevel::Critical, last, 11_000),
            (CollectAction::Force, 11_000)
        );
    }
}
