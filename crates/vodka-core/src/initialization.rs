//! Thread-safe lazy runtime bootstrap (`OnceLock`) invoked on the first
//! `vodka_*` C-ABI call outside `DllMain` / the Windows Loader Lock.

use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;

use crate::configuration::{
    ModulePaths, VodkaIni, apply_runtime_env, apply_unset_env_defaults, find_vodka_ini,
    parse_vodka_ini,
};

static RUNTIME: OnceLock<()> = OnceLock::new();

thread_local! {
    static IN_BOOTSTRAP: Cell<bool> = const { Cell::new(false) };
}

/// Ensures `vodka_core.dll` has initialized its allocator, configuration,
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
            "vodka_core: illegal re-entrant vodka_* C-ABI call during runtime bootstrap"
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

        let explicit_ini = std::env::var_os("VODKA_INI").map(std::path::PathBuf::from);
        let mut ini = match find_vodka_ini(&paths.exe_dir, &paths.core_dir, explicit_ini.as_deref())
        {
            Some(ini_path) => match std::fs::read_to_string(&ini_path) {
                Ok(text) => {
                    let base = ini_path.parent().unwrap_or(&paths.exe_dir).to_path_buf();
                    parse_vodka_ini(&text, &base, Some(ini_path))
                }
                Err(_) => VodkaIni::default(),
            },
            None => VodkaIni::default(),
        };
        // Explicit LARP_* values win over vodka.ini, without touching it.
        apply_runtime_env(&mut ini);

        // SAFETY: runs once before logging or worker threads start.
        unsafe { apply_unset_env_defaults(&ini, &paths.exe_dir, &paths.core_dir) };

        larp_core::logging::init();
        if let Some(ref src) = ini.source_path {
            tracing::info!(path = %src.display(), "vodka_core: loaded vodka.ini");
        }

        // Materialize the HLE module registry once so `xmem::module()` wires
        // `larp_gpu::regions::MAPPED_PAGES` before any GPU allocation occurs.
        let _ = larp_hle::registry();

        // If the runtime CLI itself is the host process, it already drives
        // image loading and hook installation.
        if is_runtime_cli_exe(&paths.exe_path) {
            tracing::debug!(
                "vodka_core: hosted inside shader_compiler.exe, skipping standalone bootstrap"
            );
            return;
        }

        if ini.standalone_hooks == Some(false) {
            tracing::info!("vodka_core: standalone_hooks=false in vodka.ini; skipping title patches");
            return;
        }

        if let Err(error) = crate::standalone::bootstrap_if_title(&paths, &ini) {
            tracing::error!(%error, "vodka_core: standalone title bootstrap failed");
            larp_loader::log_crash(&format!(
                "vodka_core: standalone title bootstrap failed: {error:#}"
            ));
        }
    }

    #[cfg(not(windows))]
    {
        larp_core::logging::init();
        let _ = larp_hle::registry();
    }
}

/// True for the runtime CLI, which is `shader_compiler.exe`. The pre-rename
/// `vodka` name is still accepted so an installation that has not migrated
/// keeps working with this core.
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
