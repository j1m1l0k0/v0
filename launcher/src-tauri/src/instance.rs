//! The plugin forwards through a Windows message or Linux D-Bus. A file lock
//! also enforces ownership when the session bus is absent. No settings migrate
//! until both the owner and the forwarding endpoint are established.
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail, ensure};
use tauri::{AppHandle, Manager, async_runtime};

use crate::{process, quick_play, settings};

const RESTART: &str = "--after-update=";
const RESERVED: &str = "VODKA is restarting after an update. Try again in a moment.";
const TIMEOUT: Duration = Duration::from_secs(30);

struct Owner {
    _lock: File,
    dir: PathBuf,
}

fn lock_file(path: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?)
}

fn wait_for(lock: &File) -> Result<()> {
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if start.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::WouldBlock) => {
                bail!("VODKA did not finish starting or restarting. Try again.")
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn reservation(dir: &Path) -> Result<Option<String>> {
    let path = dir.join("restart");
    match fs::metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        // Older rollback targets do not know about reservations. Also recover
        // automatically if a replacement crashes before entering setup.
        Ok(meta) if meta.modified()?.elapsed().unwrap_or_default() < TIMEOUT => {
            Ok(Some(fs::read_to_string(path)?))
        }
        Ok(_) => Ok(None),
    }
}

fn register(
    dir: &Path,
    restart: Option<&str>,
    plugin: impl FnOnce() -> Result<()>,
) -> Result<Owner> {
    fs::create_dir_all(dir)?;
    // Serialize registration, including simultaneous first launches. The
    // updater uses the same gate to publish its reservation before spawn.
    if restart.is_none() && reservation(dir)?.is_some() {
        bail!(RESERVED);
    }
    let gate = lock_file(&dir.join("registration.lock"))?;
    wait_for(&gate)?;
    let pending = reservation(dir)?;
    ensure!(pending.as_deref() == restart, "{RESERVED}");
    let lock = lock_file(&dir.join("owner.lock"))?;
    let owner = if restart.is_some() {
        // The old process still owns the plugin until Tauri's exit cleanup.
        // Registering before that would forward the restart back to itself.
        wait_for(&lock)?;
        true
    } else {
        match lock.try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    };
    // A secondary exits inside the plugin after forwarding. If transport is
    // unavailable it can return instead, but may never become a second owner.
    plugin()?;
    ensure!(
        owner,
        "VODKA is already running. Open its existing window to continue."
    );
    if pending.is_some() {
        fs::remove_file(dir.join("restart"))?;
    }
    Ok(Owner {
        _lock: lock,
        dir: dir.to_owned(),
    })
}

pub fn enter(app: &AppHandle) -> Result<()> {
    // One per-user owner even if two portable launchers point at the same
    // data. Only coordination files live here, never portable settings.
    let dir = app.path().app_local_data_dir()?.join("instance");
    let arg = std::env::args_os().nth(1);
    let restart = arg
        .as_deref()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(RESTART));
    let owner = register(&dir, restart, || {
        app.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let app = app.clone();
            let play = args.get(1).is_some_and(|a| a == quick_play::ARG);
            // Return promptly from WM_COPYDATA, even when a webview is needed.
            async_runtime::spawn_blocking(move || quick_play::forward(&app, play));
        }))?;
        Ok(())
    })?;
    app.manage(owner);
    Ok(())
}

fn reserve(dir: &Path, spawn: impl FnOnce(&str) -> Result<()>) -> Result<()> {
    let gate = lock_file(&dir.join("registration.lock"))?;
    wait_for(&gate)?;
    let ticket = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos()
    );
    let path = dir.join("restart");
    settings::atomic_write(&path, ticket.as_bytes())?;
    if let Err(error) = spawn(&ticket) {
        fs::remove_file(path).context("Releasing the failed launcher restart")?;
        return Err(error);
    }
    Ok(())
}

pub fn restart(app: &AppHandle, exe: &Path) -> Result<()> {
    reserve(&app.state::<Owner>().dir, |ticket| {
        process::command(exe)
            .arg(format!("{RESTART}{ticket}"))
            .spawn()
            .with_context(|| format!("Relaunching {}", exe.display()))?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn simultaneous_invocations_elect_one_owner_even_without_a_bus() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = Arc::new(Barrier::new(6));
        let owners = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..6)
                .map(|_| {
                    let barrier = barrier.clone();
                    let path = dir.path();
                    scope.spawn(move || {
                        barrier.wait();
                        register(path, None, || Ok(()))
                    })
                })
                .collect();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().unwrap().ok())
                .collect::<Vec<_>>()
        });
        assert_eq!(owners.len(), 1);
        drop(owners);
        assert!(register(dir.path(), None, || Ok(())).is_ok());
    }

    #[test]
    fn separate_processes_cannot_claim_the_running_owner() {
        // Exercise actual OS process locks without a webview, D-Bus or the
        // live launcher. The no-op plugin simulates failed IPC delivery.
        const CHILD_DIR: &str = "VODKA_TEST_INSTANCE_DIRECTORY";
        if let Some(path) = std::env::var_os(CHILD_DIR) {
            let mut forwarded = false;
            let result = register(Path::new(&path), None, || {
                forwarded = true;
                Ok(())
            });
            assert!(forwarded && result.is_err());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _owner = register(dir.path(), None, || Ok(())).unwrap();
        let mut workers: Vec<_> = (0..3)
            .map(|_| {
                process::command(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "instance::tests::separate_processes_cannot_claim_the_running_owner",
                    ])
                    .env(CHILD_DIR, dir.path())
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for worker in &mut workers {
            assert!(worker.wait().unwrap().success());
        }
    }

    #[test]
    fn restart_has_priority_across_the_exit_gap_and_failed_spawn_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let old = register(path, None, || Ok(())).unwrap();
        assert!(reserve(path, |_| bail!("spawn failed")).is_err());
        assert_eq!(reservation(path).unwrap(), None);
        let mut ticket = String::new();
        reserve(path, |value| {
            ticket = value.to_owned();
            Ok(())
        })
        .unwrap();
        assert!(register(path, None, || panic!("forwarded during restart")).is_err());
        drop(old);
        assert!(register(path, None, || panic!("stole restart")).is_err());
        assert!(register(path, Some("wrong"), || panic!("wrong ticket")).is_err());
        let _new = register(path, Some(&ticket), || Ok(())).unwrap();
        assert_eq!(reservation(path).unwrap(), None);
        let mut forwarded = false;
        assert!(
            register(path, None, || {
                forwarded = true;
                Ok(())
            })
            .is_err()
        );
        assert!(forwarded);
    }
}
