//! Only explicit UI commands can change the fixed desktop entry. The shortcut
//! targets this launcher, so moving settings or changing them needs no rewrite.
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use tauri::{AppHandle, Manager, async_runtime};

use crate::{Launcher, Reply, begin_operation, quick_play::ARG, reply};

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
use windows as platform;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Created,
    Updated,
    Removed,
    Restored,
    Absent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Launcher,
    QuickPlay,
    Upgraded,
}

pub fn launcher_path(app: &AppHandle) -> std::io::Result<PathBuf> {
    // The executable inside an AppImage is mounted in a temporary location.
    #[cfg(target_os = "linux")]
    if let Some(file) = app.env().appimage {
        return Ok(PathBuf::from(file));
    }
    let _ = app;
    std::env::current_exe()
}

#[tauri::command]
pub async fn create_desktop_shortcut(app: AppHandle) -> Reply<Outcome> {
    change(app, false).await
}

#[tauri::command]
pub async fn remove_desktop_shortcut(app: AppHandle) -> Reply<Outcome> {
    change(app, true).await
}

async fn change(app: AppHandle, remove: bool) -> Reply<Outcome> {
    async_runtime::spawn_blocking(move || {
        let state = app.state::<Launcher>();
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        let desktop = reply(
            app.path()
                .desktop_dir()
                .context("Could not locate the desktop folder"),
        )?;
        let exe = reply(launcher_path(&app).context("Could not locate the launcher"))?;
        reply(edit(&desktop, &exe, remove))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn edit(desktop: &Path, exe: &Path, remove: bool) -> Result<Outcome> {
    ensure!(desktop.is_dir(), "The desktop folder does not exist.");
    ensure!(
        exe.is_absolute() && exe.is_file(),
        "Could not locate the launcher."
    );
    let path = desktop.join(platform::NAME);
    let existing = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("Checking the desktop shortcut"),
        Ok(meta) => {
            let entry = meta
                .is_file()
                .then(|| platform::inspect(&path, exe))
                .transpose()?
                .flatten();
            Some(
                entry
                    .context("A different file named VODKA is on the desktop. Rename it first.")?,
            )
        }
    };

    // NSIS installs a regular launcher link under this name. Removing quick
    // play should give that link back, without deleting the user's entry.
    let (entry, outcome) = match (remove, existing) {
        (true, None | Some(Entry::Launcher)) => return Ok(Outcome::Absent),
        (true, Some(Entry::QuickPlay)) => {
            fs::remove_file(&path).context("Removing the desktop shortcut")?;
            return Ok(Outcome::Removed);
        }
        (true, Some(Entry::Upgraded)) => (Entry::Launcher, Outcome::Restored),
        (false, None) => (Entry::QuickPlay, Outcome::Created),
        (false, Some(Entry::QuickPlay)) => (Entry::QuickPlay, Outcome::Updated),
        (false, Some(_)) => (Entry::Upgraded, Outcome::Updated),
    };
    let temp = tempfile::Builder::new()
        .suffix(platform::NAME)
        .tempfile_in(desktop)
        .context("Creating a temporary desktop shortcut")?
        .into_temp_path();
    platform::write(&temp, exe, entry).context("Writing the desktop shortcut")?;
    if existing.is_some() {
        temp.persist(&path)
    } else {
        temp.persist_noclobber(&path)
    }
    .context("Saving the desktop shortcut")?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let desktop = tempfile::tempdir().unwrap();
        let exe = desktop
            .path()
            .join("Portable VODKA 日本語")
            .join("vodka-launcher.exe");
        fs::create_dir(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"fixture").unwrap();
        (desktop, exe)
    }

    #[test]
    fn shortcut_round_trip_is_idempotent_and_scoped_to_this_installation() {
        let (desktop, exe) = fixture();
        let dir = desktop.path();
        let path = dir.join(platform::NAME);
        assert_eq!(edit(dir, &exe, false).unwrap(), Outcome::Created);
        assert!(platform::inspect(&path, &exe).unwrap() == Some(Entry::QuickPlay));
        assert_eq!(edit(dir, &exe, false).unwrap(), Outcome::Updated);
        let other = dir.join("other.exe");
        fs::write(&other, b"other").unwrap();
        assert!(edit(dir, &other, false).is_err());
        assert!(edit(dir, &other, true).is_err());
        assert_eq!(edit(dir, &exe, true).unwrap(), Outcome::Removed);
        assert!(!path.exists());
        assert_eq!(edit(dir, &exe, true).unwrap(), Outcome::Absent);
    }

    #[cfg(windows)]
    #[test]
    fn installed_launcher_link_is_restored_after_removing_quick_play() {
        let (desktop, exe) = fixture();
        let dir = desktop.path();
        let path = dir.join(platform::NAME);
        windows::write(&path, &exe, Entry::Launcher).unwrap();
        assert_eq!(edit(dir, &exe, true).unwrap(), Outcome::Absent);
        for _ in 0..2 {
            assert_eq!(edit(dir, &exe, false).unwrap(), Outcome::Updated);
            assert!(windows::inspect(&path, &exe).unwrap() == Some(Entry::Upgraded));
        }
        assert_eq!(edit(dir, &exe, true).unwrap(), Outcome::Restored);
        assert!(windows::inspect(&path, &exe).unwrap() == Some(Entry::Launcher));
    }

    #[test]
    fn refuses_unrelated_files_and_missing_desktops() {
        let (desktop, exe) = fixture();
        let dir = desktop.path();
        let path = dir.join(platform::NAME);
        fs::write(&path, b"personal").unwrap();
        for remove in [false, true] {
            assert!(edit(dir, &exe, remove).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"personal");
        }
        let missing = dir.join("missing");
        assert!(edit(&missing, &exe, false).is_err());
        assert!(!missing.exists());
    }
}
