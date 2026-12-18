//! The split runtime's DLLs (`docs/hack_dlls.md`): the core and the console
//! shims a release ships beside `shader_compiler.exe`, and the copies the title loads
//! from its own folder when it starts without JULIA-NG.
//!
//! The names are the crates' library outputs, so they are the `[lib]` names
//! in each `Cargo.toml`. The Windows loader resolves imports
//! case-insensitively, hence [`is_runtime_dll`].

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};

/// The runtime DLLs: the core runtime and the console shims.
pub(crate) const DLLS: &[&str] = &[
    "julia_core.dll",
    "d3d12_xs.dll",
    "xg_xs.dll",
    "xapu.dll",
    "AcpHal.dll",
    "chad.dll",
    "xmem.dll",
    "GameInput.dll",
    "XCRDAPI.dll",
    "xgameruntime.dll",
];

/// Whether `name` is one of the runtime DLLs, as Windows would resolve it.
pub(crate) fn is_runtime_dll(name: &str) -> bool {
    DLLS.iter().any(|dll| name.eq_ignore_ascii_case(dll))
}

/// The runtime DLLs missing from `dir`.
pub(crate) fn missing(dir: &Path) -> Vec<&'static str> {
    DLLS.iter()
        .copied()
        .filter(|dll| !dir.join(dll).is_file())
        .collect()
}

/// Whether `path` is a link or junction: never written through.
fn linked(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The runtime DLLs whose copy in `game_dir` is absent or differs from the
/// one in `root`: what a launch of the title without JULIA-NG would load stale.
/// Empty when the title's folder is unset, absent or is `root` itself.
pub(crate) fn stale(root: &Path, game_dir: &Path) -> Result<Vec<&'static str>> {
    if game_dir.as_os_str().is_empty() || !game_dir.is_dir() || same_dir(root, game_dir) {
        return Ok(Vec::new());
    }
    let mut stale = Vec::new();
    for dll in DLLS {
        let source = root.join(dll);
        if !source.is_file() {
            continue;
        }
        let dest = game_dir.join(dll);
        if !dest.is_file() || linked(&dest) || fs::read(&dest)? != fs::read(&source)? {
            stale.push(*dll);
        }
    }
    Ok(stale)
}

/// Copies each runtime DLL from `root` into `game_dir` where the copy there
/// is missing or differs, each through a temporary file renamed into place.
/// Returns the names copied. A link in the way is refused, never replaced.
pub(crate) fn deploy(root: &Path, game_dir: &Path) -> Result<Vec<&'static str>> {
    ensure!(
        !game_dir.as_os_str().is_empty(),
        "Choose the game folder in Settings -> Folders first."
    );
    ensure!(
        game_dir.is_dir(),
        "The game folder does not exist: {}",
        game_dir.display()
    );
    if same_dir(root, game_dir) {
        return Ok(Vec::new());
    }
    let mut copied = Vec::new();
    for dll in stale(root, game_dir)? {
        let source = root.join(dll);
        let dest = game_dir.join(dll);
        ensure!(
            !linked(&dest),
            "Refusing to replace a linked file: {}",
            dest.display()
        );
        let mut temp = tempfile::Builder::new()
            .prefix(".julia-runtime-")
            .tempfile_in(game_dir)
            .with_context(|| format!("Writing next to {}", dest.display()))?;
        io::copy(&mut fs::File::open(&source)?, &mut temp)?;
        temp.flush()?;
        // Windows cannot rename over an existing file; the new bytes are
        // already complete in the temporary file.
        if dest.exists() {
            fs::remove_file(&dest)?;
        }
        temp.persist(&dest)
            .map_err(|error| error.error)
            .with_context(|| format!("Installing {}", dest.display()))?;
        copied.push(dll);
    }
    // Remove a stale pre-rename `vodka_core.dll` beside a newly deployed `julia_core.dll`.
    let legacy_core = game_dir.join(crate::config::LEGACY_CORE_DLL);
    if game_dir.join(crate::config::CORE_DLL).is_file()
        && legacy_core.is_file()
        && !linked(&legacy_core)
    {
        let _ = fs::remove_file(&legacy_core);
    }
    // Ensure standalone dependencies (`SDL3.dll` and `D3D12\D3D12Core.dll`) are
    // also present next to `game_scarlett_master.exe` so it loads independently.
    let sdl_src = root.join("SDL3.dll");
    let sdl_dst = game_dir.join("SDL3.dll");
    if sdl_src.is_file() && !sdl_dst.exists() && !linked(&sdl_dst) {
        let _ = fs::copy(&sdl_src, &sdl_dst);
    }
    let agility_src = root.join("D3D12").join("D3D12Core.dll");
    let agility_dir = game_dir.join("D3D12");
    let agility_dst = agility_dir.join("D3D12Core.dll");
    if agility_src.is_file() && !agility_dst.exists() && !linked(&agility_dir) {
        if fs::create_dir_all(&agility_dir).is_ok() {
            let _ = fs::copy(&agility_src, &agility_dst);
        }
    }
    Ok(copied)
}

/// Copies the runtime DLLs into `game_dir` before a launch when their copies
/// there are missing or from an older runtime, so an update reaches the
/// title's folder too. Returns the line for the launch log, or `None` when
/// there is nothing to say. Never fails a launch: the launcher runs the game
/// through JULIA-NG even without the copies.
pub(crate) fn update_for_launch(root: &Path, game_dir: &Path) -> Option<String> {
    if game_dir.as_os_str().is_empty() {
        return None;
    }
    match deploy(root, game_dir) {
        Ok(copied) if copied.is_empty() => None,
        Ok(copied) => Some(format!(
            "Updated the runtime DLLs next to the game: {}.",
            copied.join(", ")
        )),
        Err(error) => Some(format!(
            "Could not update the runtime DLLs next to the game: {error:#}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        for dll in DLLS {
            fs::write(dir.join(dll), format!("runtime {dll}")).unwrap();
        }
    }

    #[test]
    fn missing_lists_absent_dlls() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(missing(dir.path()).len(), DLLS.len());
        runtime(dir.path());
        assert!(missing(dir.path()).is_empty());
        fs::remove_file(dir.path().join("xmem.dll")).unwrap();
        assert_eq!(missing(dir.path()), ["xmem.dll"]);
    }

    #[test]
    fn is_runtime_dll_matches_case_insensitively_only_exact_names() {
        assert!(is_runtime_dll("julia_core.dll"));
        assert!(is_runtime_dll("JULIA_CORE.DLL"));
        assert!(is_runtime_dll("AcpHal.dll"));
        assert!(!is_runtime_dll("d3d12.dll"));
        assert!(!is_runtime_dll("julia_core.dll."));
        assert!(!is_runtime_dll("julia_core"));
    }

    #[test]
    fn deploy_copies_only_what_is_stale() {
        let root = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        runtime(root.path());
        let copied = deploy(root.path(), game.path()).unwrap();
        assert_eq!(copied.len(), DLLS.len());
        assert!(stale(root.path(), game.path()).unwrap().is_empty());
        assert!(deploy(root.path(), game.path()).unwrap().is_empty());

        fs::write(root.path().join("chad.dll"), b"newer").unwrap();
        fs::write(game.path().join("xapu.dll"), b"user copy").unwrap();
        let mut copied = deploy(root.path(), game.path()).unwrap();
        copied.sort();
        assert_eq!(copied, ["chad.dll", "xapu.dll"]);
        assert_eq!(fs::read(game.path().join("chad.dll")).unwrap(), b"newer");
        assert_eq!(
            fs::read(game.path().join("xapu.dll")).unwrap(),
            fs::read(root.path().join("xapu.dll")).unwrap()
        );
    }

    #[test]
    fn nothing_to_do_without_a_separate_game_folder() {
        let root = tempfile::tempdir().unwrap();
        runtime(root.path());
        assert!(stale(root.path(), Path::new("")).unwrap().is_empty());
        assert!(stale(root.path(), root.path()).unwrap().is_empty());
        assert!(deploy(root.path(), root.path()).unwrap().is_empty());
        assert!(deploy(root.path(), Path::new("")).is_err());
        assert!(deploy(root.path(), &root.path().join("missing")).is_err());
    }

    #[test]
    fn a_launch_updates_stale_copies_and_says_so() {
        let root = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        runtime(root.path());
        let note = update_for_launch(root.path(), game.path()).unwrap();
        assert!(note.starts_with("Updated the runtime DLLs next to the game:"), "{note}");
        assert!(note.contains("julia_core.dll"), "{note}");
        // In sync now: nothing to say.
        assert_eq!(update_for_launch(root.path(), game.path()), None);
        // A bad game folder is reported, never a panic.
        let note = update_for_launch(root.path(), &root.path().join("missing")).unwrap();
        assert!(note.starts_with("Could not update"), "{note}");
        // No game folder chosen: nothing to say.
        assert_eq!(update_for_launch(root.path(), Path::new("")), None);
    }
}
