//! Thread-safe lazy runtime bootstrap (`OnceLock`) invoked on the first
//! `julia_*` C-ABI call outside `DllMain` / the Windows Loader Lock.

use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;

use crate::configuration::{
    ModulePaths, JuliaIni, apply_runtime_env, apply_unset_env_defaults, find_julia_ini,
    parse_julia_ini,
};

static RUNTIME: OnceLock<()> = OnceLock::new();

thread_local! {
    static IN_BOOTSTRAP: Cell<bool> = const { Cell::new(false) };
}

/// Ensures `julia_core.dll` has initialized its allocator, configuration,
/// logging, `larp-hle` registry wiring, and (when running inside an Xbox
/// Scarlett title executable without `shader_compiler.exe`) the full standalone runtime.
#[inline]
pub fn ensure_initialized() {
    if RUNTIME.get().is_some() {
        return;
    }
    init_slow();
}

#[cold]
fn init_slow() {
    IN_BOOTSTRAP.with(|active| {
        assert!(
            !active.get(),
            "julia_core: illegal re-entrant julia_* C-ABI call during runtime bootstrap"
        );
    });
    RUNTIME.get_or_init(|| {
        IN_BOOTSTRAP.with(|active| active.set(true));
        let result = std::panic::catch_unwind(bootstrap_once);
        IN_BOOTSTRAP.with(|active| active.set(false));
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    });
}

fn bootstrap_once() {
    larp::tune_allocator();

    #[cfg(windows)]
    {
        let Some(paths) = ModulePaths::discover(crate::core_hmodule()) else {
            larp_core::logging::init();
            let _ = larp_hle::registry();
            return;
        };

        let explicit_ini = std::env::var_os("JULIA_INI")
            .or_else(|| std::env::var_os("VODKA_INI"))
            .map(std::path::PathBuf::from);
        let mut ini = match find_julia_ini(&paths.exe_dir, &paths.core_dir, explicit_ini.as_deref())
        {
            Some(ini_path) => match std::fs::read_to_string(&ini_path) {
                Ok(text) => {
                    let base = ini_path.parent().unwrap_or(&paths.exe_dir).to_path_buf();
                    parse_julia_ini(&text, &base, Some(ini_path))
                }
                Err(_) => JuliaIni::default(),
            },
            None => JuliaIni::default(),
        };
        // Explicit LARP_* values win over julia.ini, without touching it.
        apply_runtime_env(&mut ini);

        // SAFETY: runs once before logging or worker threads start.
        unsafe { apply_unset_env_defaults(&ini, &paths.exe_dir, &paths.core_dir) };

        larp_core::logging::init();
        if let Some(ref src) = ini.source_path {
            tracing::info!(path = %src.display(), "julia_core: loaded julia.ini");
        }

        // Materialize the HLE module registry once so `xmem::module()` wires
        // `larp_gpu::regions::MAPPED_PAGES` before any GPU allocation occurs.
        let _ = larp_hle::registry();

        // If the runtime CLI itself is the host process, it already drives
        // image loading and hook installation.
        if is_runtime_cli_exe(&paths.exe_path) {
            tracing::debug!(
                "julia_core: hosted inside shader_compiler.exe, skipping standalone bootstrap"
            );
            return;
        }

        if ini.standalone_hooks == Some(false) {
            tracing::info!("julia_core: standalone_hooks=false in julia.ini; skipping title patches");
            return;
        }

        if let Err(error) = crate::standalone::bootstrap_if_title(&paths, &ini) {
            tracing::error!(%error, "julia_core: standalone title bootstrap failed");
            larp_loader::log_crash(&format!(
                "julia_core: standalone title bootstrap failed: {error:#}"
            ));
        }
    }

    #[cfg(not(windows))]
    {
        larp_core::logging::init();
        let _ = larp_hle::registry();
    }
}

/// True for the offline shader compiler CLI (`shader_compiler.exe`), or the
/// pre-rename `vodka.exe`, so loading `julia_core.dll` inside it skips the
/// standalone title bootstrap.
fn is_runtime_cli_exe(exe_path: &Path) -> bool {
    exe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| {
            stem.eq_ignore_ascii_case("shader_compiler") || stem.eq_ignore_ascii_case("vodka")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_ensure_initialized_runs_once_without_deadlock() {
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    ensure_initialized();
                    assert!(RUNTIME.get().is_some());
                });
            }
        });
    }
}
