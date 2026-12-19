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

/// Serializes deployments: a launch, an update and the startup sync can all
/// ask for the same copies.
static DEPLOY: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The source of each runtime DLL: the first of `roots` that has it, so an
/// install folder that ships only some of them still completes from the
/// launcher's own folder.
fn source<'a>(roots: &[&'a Path], dll: &str) -> Option<&'a Path> {
    roots.iter().copied().find(|root| root.join(dll).is_file())
}

/// `roots` without the game folder itself: a copy from there is no update.
fn separated<'a>(roots: &[&'a Path], game_dir: &Path) -> Vec<&'a Path> {
    roots
        .iter()
        .copied()
        .filter(|root| !same_dir(root, game_dir))
        .collect()
}

/// The runtime DLLs to copy into `game_dir` with the first source that has
/// each: absent, linked or different from that source.
fn to_copy<'a>(roots: &[&'a Path], game_dir: &Path) -> Result<Vec<(&'static str, &'a Path)>> {
    let mut out = Vec::new();
    for dll in DLLS {
        let Some(source) = source(roots, dll) else {
            continue;
        };
        let dest = game_dir.join(dll);
        let from = source.join(dll);
        if !dest.is_file() || linked(&dest) {
            out.push((*dll, source));
        } else if fs::read(&dest).with_context(|| format!("Reading {}", dest.display()))?
            != fs::read(&from).with_context(|| format!("Reading {}", from.display()))?
        {
            out.push((*dll, source));
        }
    }
    Ok(out)
}

/// The runtime DLLs whose copy in `game_dir` is absent or differs from the
/// one in `roots`: what a launch of the title without JULIA-NG would load stale.
/// Empty when the title's folder is unset, absent or is the only source.
pub(crate) fn stale(roots: &[&Path], game_dir: &Path) -> Result<Vec<&'static str>> {
    if game_dir.as_os_str().is_empty() || !game_dir.is_dir() {
        return Ok(Vec::new());
    }
    let roots = separated(roots, game_dir);
    Ok(to_copy(&roots, game_dir)?
        .into_iter()
        .map(|(dll, _)| dll)
        .collect())
}

/// Copies each runtime DLL from the first of `roots` that has it into
/// `game_dir` where the copy there is missing or differs, each through a
/// temporary file renamed into place. Returns the names copied. A link in
/// the way is refused, never replaced.
pub(crate) fn deploy(roots: &[&Path], game_dir: &Path) -> Result<Vec<&'static str>> {
    ensure!(
        !game_dir.as_os_str().is_empty(),
        "Choose the game folder in Settings -> Folders first."
    );
    ensure!(
        game_dir.is_dir(),
        "The game folder does not exist: {}",
        game_dir.display()
    );
    let _serialized = DEPLOY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let roots = separated(roots, game_dir);
    let mut copied = Vec::new();
    for (dll, source) in to_copy(&roots, game_dir)? {
        let source = source.join(dll);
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
        let mut from = fs::File::open(&source)
            .with_context(|| format!("Reading {}", source.display()))?;
        io::copy(&mut from, &mut temp)
            .with_context(|| format!("Writing next to {}", dest.display()))?;
        temp.flush()
            .with_context(|| format!("Writing next to {}", dest.display()))?;
        // Windows cannot rename over an existing file; the new bytes are
        // already complete in the temporary file.
        if dest.exists() {
            fs::remove_file(&dest)
                .with_context(|| format!("Replacing {}", dest.display()))?;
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
    if let Some(root) = source(&roots, "SDL3.dll") {
        let sdl_dst = game_dir.join("SDL3.dll");
        if !sdl_dst.exists() && !linked(&sdl_dst) {
            let _ = fs::copy(root.join("SDL3.dll"), &sdl_dst);
        }
    }
    if let Some(root) = roots
        .iter()
        .copied()
        .find(|root| root.join("D3D12").join("D3D12Core.dll").is_file())
    {
        let agility_dir = game_dir.join("D3D12");
        let agility_dst = agility_dir.join("D3D12Core.dll");
        if !agility_dst.exists() && !linked(&agility_dir) {
            if fs::create_dir_all(&agility_dir).is_ok() {
                let _ = fs::copy(root.join("D3D12").join("D3D12Core.dll"), &agility_dst);
            }
        }
    }
    Ok(copied)
}

/// Copies the runtime DLLs into `game_dir` from the first of `roots` that has
/// each, so an update reaches the title's folder too. Returns the line for the
/// log, or `None` when there is nothing to say. Never fails a launch: the
/// launcher runs the game through JULIA-NG even without the copies.
pub(crate) fn update_from(roots: &[&Path], game_dir: &Path) -> Option<String> {
    if game_dir.as_os_str().is_empty() {
        return None;
    }
    // One folder can be both the install root and the launcher's folder.
    let mut unique: Vec<&Path> = Vec::new();
    for root in roots {
        if !unique.iter().any(|seen| same_dir(seen, root)) {
            unique.push(root);
        }
    }
    let roots = unique.as_slice();
    if !roots
        .iter()
        .any(|root| DLLS.iter().any(|dll| root.join(dll).is_file()))
    {
        // The release may have been installed into the game folder itself,
        // leaving the launcher's folder without a runtime: the title already
        // has every DLL, so there is nothing to copy and nothing to warn about.
        if game_dir.is_dir() && missing(game_dir).is_empty() {
            return None;
        }
        let roots: Vec<String> = roots.iter().map(|root| root.display().to_string()).collect();
        return Some(format!(
            "Could not update the runtime DLLs next to the game: no runtime DLLs were found in {}; extract the full julia-ng-win64 archive beside the launcher.",
            roots.join(" or ")
        ));
    }
    match deploy(roots, game_dir) {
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

/// A manual check from the launcher: copies what is missing or stale and
/// always describes the outcome. Unlike [`update_from`], nothing to do is a
/// result the player sees ("already in place").
pub(crate) fn verify_from(roots: &[&Path], game_dir: &Path) -> Result<String> {
    ensure!(
        !game_dir.as_os_str().is_empty(),
        "Choose the game folder in Settings -> Folders first."
    );
    ensure!(
        game_dir.is_dir(),
        "The game folder does not exist: {}",
        game_dir.display()
    );
    // One folder can be both the install root and the launcher's folder.
    let mut unique: Vec<&Path> = Vec::new();
    for root in roots {
        if !unique.iter().any(|seen| same_dir(seen, root)) {
            unique.push(root);
        }
    }
    let roots = unique.as_slice();
    ensure!(
        roots
            .iter()
            .any(|root| DLLS.iter().any(|dll| root.join(dll).is_file())),
        "No runtime DLLs were found in {}; extract the full julia-ng-win64 archive beside the launcher.",
        roots.iter().map(|root| root.display().to_string()).collect::<Vec<_>>().join(" or ")
    );
    let copied = deploy(roots, game_dir)?;
    Ok(if copied.is_empty() {
        format!(
            "All {} runtime DLLs are already in place next to the game.",
            DLLS.len()
        )
    } else {
        format!("Copied next to the game: {}.", copied.join(", "))
    })
}

/// [`update_from`] with the launcher's own folder as a second source.
pub(crate) fn update_for_launch(root: &Path, game_dir: &Path) -> Option<String> {
    let launcher = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    let mut roots = vec![root];
    if let Some(launcher) = launcher.as_deref() {
        roots.push(launcher);
    }
    update_from(&roots, game_dir)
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
        let copied = deploy(&[root.path()], game.path()).unwrap();
        assert_eq!(copied.len(), DLLS.len());
        assert!(stale(&[root.path()], game.path()).unwrap().is_empty());
        assert!(deploy(&[root.path()], game.path()).unwrap().is_empty());

        fs::write(root.path().join("chad.dll"), b"newer").unwrap();
        fs::write(game.path().join("xapu.dll"), b"user copy").unwrap();
        let mut copied = deploy(&[root.path()], game.path()).unwrap();
        copied.sort();
        assert_eq!(copied, ["chad.dll", "xapu.dll"]);
        assert_eq!(fs::read(game.path().join("chad.dll")).unwrap(), b"newer");
        assert_eq!(
            fs::read(game.path().join("xapu.dll")).unwrap(),
            fs::read(root.path().join("xapu.dll")).unwrap()
        );
    }

    #[test]
    fn a_missing_dll_comes_from_the_next_root() {
        let install = tempfile::tempdir().unwrap();
        let launcher = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        runtime(launcher.path());
        fs::write(install.path().join("julia_core.dll"), b"core from the install folder").unwrap();
        let copied = deploy(&[install.path(), launcher.path()], game.path()).unwrap();
        assert_eq!(copied.len(), DLLS.len());
        assert_eq!(
            fs::read(game.path().join("julia_core.dll")).unwrap(),
            b"core from the install folder"
        );
        assert_eq!(fs::read(game.path().join("xmem.dll")).unwrap(), b"runtime xmem.dll");
    }

    #[test]
    fn nothing_to_do_without_a_separate_game_folder() {
        let root = tempfile::tempdir().unwrap();
        runtime(root.path());
        assert!(stale(&[root.path()], Path::new("")).unwrap().is_empty());
        assert!(stale(&[root.path()], root.path()).unwrap().is_empty());
        assert!(deploy(&[root.path()], root.path()).unwrap().is_empty());
        assert!(deploy(&[root.path()], Path::new("")).is_err());
        assert!(deploy(&[root.path()], &root.path().join("missing")).is_err());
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

    #[test]
    fn an_update_without_runtime_sources_says_so() {
        let empty = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        let note = update_from(&[empty.path()], game.path()).unwrap();
        assert!(
            note.starts_with("Could not update the runtime DLLs next to the game"),
            "{note}"
        );
        assert!(note.contains("no runtime DLLs were found"), "{note}");
        // The same folder as install root and launcher folder is named once.
        let note = update_from(&[empty.path(), empty.path()], game.path()).unwrap();
        assert_eq!(note.matches(&empty.path().display().to_string()).count(), 1, "{note}");
    }

    #[test]
    fn no_source_but_the_game_already_has_the_runtime_is_silent() {
        let empty = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        runtime(game.path());
        assert_eq!(update_from(&[empty.path()], game.path()), None);
    }

    #[test]
    fn a_manual_check_reports_every_outcome() {
        let root = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        runtime(root.path());
        let note = verify_from(&[root.path()], game.path()).unwrap();
        assert!(note.starts_with("Copied next to the game:"), "{note}");
        assert_eq!(
            verify_from(&[root.path()], game.path()).unwrap(),
            format!(
                "All {} runtime DLLs are already in place next to the game.",
                DLLS.len()
            )
        );
        // An unset or absent game folder is an error the UI can show.
        assert!(verify_from(&[root.path()], Path::new("")).is_err());
        assert!(verify_from(&[root.path()], &root.path().join("missing")).is_err());
        // No sources: the archive must be extracted fully.
        let empty = tempfile::tempdir().unwrap();
        let error = verify_from(&[empty.path()], game.path()).unwrap_err();
        assert!(error.to_string().contains("No runtime DLLs were found"), "{error}");
    }
}
