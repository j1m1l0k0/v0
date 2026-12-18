//! Native mods: every `.dll` and `.asi` in the `mods` folder beside
//! `shader_compiler.exe` (and in `LARP_MODS_DIR`, when set) is loaded before the title
//! starts. Ported from LarpCity's `apps/larp/src/mods.rs` (the `mods\`
//! loader; its MFG Unlocker, `winmm.dll` and host-name parts are not part of
//! this port). `LARP_NO_MODS=1` turns it off.
//!
//! `LARP_ULTRAWIDE=1` (the launcher's Ultrawide toggle) starts the built-in
//! VI-Ultrawide by outcome (github.com/outcome/VI-Ultrawide, crate
//! `larp-ultrawide`), its options in `ultrawide\uw-options.ini`. Choosing 3440x1440
//! or a 16:10 preset through `LARP_RESOLUTION` starts only the resolution,
//! aspect and UI patches at the requested size.
//!
//! The `.asi` files beside a plugin host ([`ASI_HOSTS`], ViceHook) are left
//! to that host, which loads them itself once it has loaded; if it fails to
//! load, they are loaded here as without it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Plugin hosts that load the `.asi` files beside them themselves.
const ASI_HOSTS: &[&str] = &["vicehook.dll"];

/// What happened to one mod file in [`load_folders`].
#[derive(Debug, PartialEq, Eq)]
enum ModEvent {
    /// Loaded.
    Loaded(PathBuf),
    /// `LoadLibraryW` failed with this Windows error.
    Failed(PathBuf, u32),
    /// An `.asi` beside a plugin host that loaded: the host loads it. Loaded
    /// here as well, it would run twice, or fail with error 126 when it sorts
    /// before the host DLL it imports.
    LeftToHost { asi: PathBuf, host: PathBuf },
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut std::ffi::c_void;
        fn GetLastError() -> u32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated UTF-16 path; the module stays loaded for the process.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        // SAFETY: plain query of this thread's last error.
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn load_library(_path: &Path) -> Result<(), u32> {
    Err(0)
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn file_stem(path: &Path) -> String {
    path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Loads the mods of `folders` (each one's `.dll` and `.asi` files, the
/// folders in search order) with `load`, by file name within a folder, a file
/// name already seen in an earlier folder skipped, and tells `event` what
/// happened to each. In a folder with a plugin host, the `.asi` files wait
/// for the host's result: left to the host once it has loaded, else loaded
/// after it, as without a host.
fn load_folders(folders: Vec<Vec<PathBuf>>, mut load: impl FnMut(&Path) -> Result<(), u32>, mut event: impl FnMut(ModEvent)) {
    let lower = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase());
    let mut seen: HashSet<String> = HashSet::new();
    let mut load_one = |path: PathBuf, event: &mut dyn FnMut(ModEvent)| -> bool {
        match load(&path) {
            Ok(()) => {
                event(ModEvent::Loaded(path));
                true
            }
            Err(code) => {
                event(ModEvent::Failed(path, code));
                false
            }
        }
    };
    for mut files in folders {
        files.sort();
        let host = files
            .iter()
            .find(|p| lower(p).is_some_and(|n| ASI_HOSTS.contains(&n.as_str()) && !seen.contains(&n)))
            .cloned();
        let mut waiting: Vec<PathBuf> = Vec::new();
        let mut host_loaded = false;
        for path in files {
            let Some(name) = lower(&path) else { continue };
            if !seen.insert(name) {
                continue;
            }
            if host.is_some() && has_ext(&path, "asi") {
                waiting.push(path);
            } else if host.as_ref() == Some(&path) {
                host_loaded = load_one(path, &mut event);
            } else {
                load_one(path, &mut event);
            }
        }
        for asi in waiting {
            match &host {
                Some(host) if host_loaded => event(ModEvent::LeftToHost { asi, host: host.clone() }),
                _ => {
                    load_one(asi, &mut event);
                }
            }
        }
    }
}

/// The folders mods are read from, in order: `LARP_MODS_DIR` when set, then
/// `mods` beside the executable.
fn mod_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("LARP_MODS_DIR").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("mods"))) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Pending resolution patches. The title can still report a listed size
/// when the mod renders to a different output and UI target.
#[derive(Clone, Copy)]
pub struct UltrawideTarget {
    pub output: (u32, u32),
    pub ui: (u32, u32),
    pub hosted: bool,
}

static ULTRAWIDE_TARGET: std::sync::OnceLock<UltrawideTarget> = std::sync::OnceLock::new();

pub fn ultrawide_target() -> Option<UltrawideTarget> {
    ULTRAWIDE_TARGET.get().copied()
}

/// Starts the built-in VI-Ultrawide ([`larp_ultrawide`]) when
/// `LARP_ULTRAWIDE=1`, its options in `ultrawide\uw-options.ini` beside the
/// executable; or, for a Resolution the title does not list
/// ([`unlisted_resolution`], 3440x1440 or 16:10), only its resolution, aspect and UI
/// patches at that size, whatever the toggle says: the ini is not used
/// then, and the back-buffer block, heaps and page pool stay this layer's
/// (`hooks` capacities and `backbuffer_budget`, sized from that output).
/// `game_dir` is the title's folder (its version check).
pub fn start_ultrawide(game_dir: Option<&Path>) {
    let toggled = std::env::var("LARP_ULTRAWIDE").is_ok_and(|v| v.trim() == "1");
    let custom = unlisted_resolution();
    if !toggled && custom.is_none() {
        return;
    }
    let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("ultrawide"))) else {
        return;
    };
    let started = larp_ultrawide::start_at(dir, game_dir.map(Path::to_path_buf), custom);
    if started.patching
        && let Some(output) = started.res
    {
        let _ = ULTRAWIDE_TARGET.set(UltrawideTarget {
            output,
            ui: started.ui.unwrap_or(output),
            hosted: started.hosted,
        });
        larp_hle::settings::any_size_patches(larp_ultrawide::settle);
    }
    let res = started.res.map_or("the title's own".to_string(), |(w, h)| format!("{w}x{h}"));
    tracing::info!(res = %res, patching = started.patching, toggled, hosted = started.hosted, "ultrawide on");
    match custom {
        Some(_) => eprintln!(
            "Resolution {res} requests the built-in VI-Ultrawide patches by outcome. This preset ignores uw-options.ini."
        ),
        None => eprintln!(
            "Ultrawide on (VI-Ultrawide by outcome): {res} resolution; options in {}.",
            started.ini.display()
        ),
    }
}

/// The Resolution option's size (`LARP_RESOLUTION`) when the title's own
/// mode list lacks it (3440x1440 or a 16:10 preset). These sizes need
/// [`larp_ultrawide`]'s any-resolution patches, which this then starts
/// with that size whatever the Ultrawide toggle says.
fn unlisted_resolution() -> Option<(u32, u32)> {
    let text = std::env::var("LARP_RESOLUTION").ok()?;
    let (w, h) = larp_game::settings::output_choice(&text)?;
    (!larp_game::settings::title_lists(w, h)).then_some((w, h))
}

fn is_blocked_mfg_unlocker_mod(path: &Path, intel_gpu: bool) -> bool {
    intel_gpu
        && path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| {
                stem.eq_ignore_ascii_case("mfgunlocker")
                    || stem.eq_ignore_ascii_case("mfg-unlocker")
                    || stem.eq_ignore_ascii_case("mfg_unlocker")
            })
}

fn is_embedded_duplicate_mod(path: &Path, menyoo_embedded: bool, vicelink_embedded: bool) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    (menyoo_embedded
        && (stem.eq_ignore_ascii_case("menyoodx12")
            || stem.eq_ignore_ascii_case("menyoo")
            || stem.eq_ignore_ascii_case("menyoo-dx12")))
        || (vicelink_embedded
            && (stem.eq_ignore_ascii_case("vicelink")
                || stem.eq_ignore_ascii_case("gottwoapplesmp")))
}

/// Loads the `.dll` and `.asi` mods ([`mod_dirs`], [`load_folders`]), unless
/// `LARP_NO_MODS=1`.
pub fn load_mods() {
    if std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1") {
        tracing::info!("mods: off (LARP_NO_MODS=1)");
        return;
    }
    let intel_gpu = larp_gpu::host_is_intel();
    let menyoo_embedded = larp_mods::menyoo_wanted();
    let vicelink_embedded = larp_mods::vicelink_wanted();
    let folders: Vec<Vec<PathBuf>> = mod_dirs()
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    if !p.is_file() || !(has_ext(p, "dll") || has_ext(p, "asi")) {
                        return false;
                    }
                    if is_blocked_mfg_unlocker_mod(p, intel_gpu) {
                        tracing::info!(
                            path = %p.display(),
                            "mods: skipping MFG-Unlocker on Intel GPU (0x8086)"
                        );
                        return false;
                    }
                    if is_embedded_duplicate_mod(p, menyoo_embedded, vicelink_embedded) {
                        tracing::info!(
                            path = %p.display(),
                            "mods: skipping external DLL already hosted natively in julia_core"
                        );
                        return false;
                    }
                    true
                })
                .collect()
        })
        .collect();
    load_folders(folders, load_library, |event| match event {
        ModEvent::Loaded(dll) => {
            let name = file_stem(&dll);
            tracing::info!(mod_name = %name, path = %dll.display(), "mod loaded");
            eprintln!("Mod {name} loaded ({}).", dll.display());
        }
        ModEvent::Failed(dll, code) => {
            let name = file_stem(&dll);
            tracing::warn!(mod_name = %name, path = %dll.display(), error = code, "mod failed to load");
            eprintln!("Mod {name} did not load (Windows error {code}): running without it.");
        }
        ModEvent::LeftToHost { asi, host } => {
            let name = file_stem(&asi);
            let host_file = host.file_name().unwrap_or_default().to_string_lossy();
            tracing::info!(mod_name = %name, path = %asi.display(), host = %host.display(), "mod left to its plugin host");
            eprintln!("Mod {name}: left to {host_file}, which loads the .asi files beside it.");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{ModEvent, load_folders};
    use std::path::PathBuf;

    fn run(folders: Vec<Vec<&str>>, fail: &[&str]) -> Vec<ModEvent> {
        let folders = folders.into_iter().map(|f| f.into_iter().map(PathBuf::from).collect()).collect();
        let mut events = Vec::new();
        load_folders(
            folders,
            |p| if fail.iter().any(|f| p.ends_with(f)) { Err(126) } else { Ok(()) },
            |e| events.push(e),
        );
        events
    }

    #[test]
    fn loads_dlls_and_asis_and_skips_duplicate_names() {
        let events = run(vec![vec!["a/menu.dll", "a/trainer.asi"], vec!["b/MENU.dll", "b/other.dll"]], &[]);
        assert_eq!(
            events,
            vec![
                ModEvent::Loaded("a/menu.dll".into()),
                ModEvent::Loaded("a/trainer.asi".into()),
                ModEvent::Loaded("b/other.dll".into()),
            ]
        );
    }

    #[test]
    fn asis_beside_vicehook_are_left_to_it_unless_it_fails() {
        let events = run(vec![vec!["m/x.asi", "m/ViceHook.dll"]], &[]);
        assert_eq!(
            events,
            vec![
                ModEvent::Loaded("m/ViceHook.dll".into()),
                ModEvent::LeftToHost { asi: "m/x.asi".into(), host: "m/ViceHook.dll".into() },
            ]
        );
        let events = run(vec![vec!["m/x.asi", "m/ViceHook.dll"]], &["ViceHook.dll"]);
        assert_eq!(
            events,
            vec![ModEvent::Failed("m/ViceHook.dll".into(), 126), ModEvent::Loaded("m/x.asi".into())]
        );
    }

    #[test]
    fn intel_gpu_blocks_mfg_unlocker_from_mods_folder() {
        use super::is_blocked_mfg_unlocker_mod;
        use std::path::Path;

        for blocked in [
            "mods/MFGUnlocker.dll",
            "mods/mfgunlocker.asi",
            "mods/MFG-Unlocker.dll",
            "mods/mfg_unlocker.dll",
        ] {
            assert!(is_blocked_mfg_unlocker_mod(Path::new(blocked), true), "{blocked}");
            assert!(!is_blocked_mfg_unlocker_mod(Path::new(blocked), false), "{blocked}");
        }
        assert!(!is_blocked_mfg_unlocker_mod(Path::new("mods/ViceHook.dll"), true));
        assert!(!is_blocked_mfg_unlocker_mod(Path::new("mods/trainer.asi"), true));
    }

    #[test]
    fn embedded_mods_skip_external_duplicates_only_when_active() {
        use super::is_embedded_duplicate_mod;
        use std::path::Path;

        for menyoo in ["mods/MenyooDX12.dll", "mods/menyoo.dll", "mods/menyoo-dx12.asi"] {
            assert!(is_embedded_duplicate_mod(Path::new(menyoo), true, false), "{menyoo}");
            assert!(!is_embedded_duplicate_mod(Path::new(menyoo), false, true), "{menyoo}");
        }
        for vicelink in ["mods/ViceLink.dll", "mods/GotTwoApplesMP.dll"] {
            assert!(is_embedded_duplicate_mod(Path::new(vicelink), false, true), "{vicelink}");
            assert!(!is_embedded_duplicate_mod(Path::new(vicelink), true, false), "{vicelink}");
        }
        assert!(!is_embedded_duplicate_mod(Path::new("mods/ViceHook.dll"), true, true));
        assert!(!is_embedded_duplicate_mod(Path::new("mods/custom_plugin.asi"), true, true));
    }
}
