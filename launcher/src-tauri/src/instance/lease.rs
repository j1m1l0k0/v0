//! A runtime operation and its child share the same kernel objects. No PID
//! registration window, heartbeat or stale record to clean up after a crash.
use anyhow::{Context, Result, bail};
use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::Path,
    process::{Child, Command},
};

#[cfg(test)]
mod tests;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

const BUSY: &str = "This VODKA installation is already in use. Close the other game or wait for the update to finish.";
pub(super) const LOCK: &str = ".vodka-install.lock";

// NFS emulates exclusive flock with a write lock. Even existing files must
// first be opened read-write. Local filesystems may allow read-only locks.
fn open_with(mut open: impl FnMut(bool) -> io::Result<File>) -> io::Result<File> {
    match open(true) {
        Ok(file) => Ok(file),
        Err(error) if platform::busy(&error) => Err(error),
        Err(_) => open(false),
    }
}

fn acquire(path: &Path) -> Result<File> {
    let file = open_with(|write| {
        let mut options = OpenOptions::new();
        platform::configure(&mut options);
        options
            .read(true)
            .write(write)
            .create(write)
            .truncate(false)
            .open(path)
    });
    let file = match file {
        Err(error) if platform::busy(&error) => bail!(BUSY),
        other => other.with_context(|| format!(
            "Cannot open the installation lock at {}. Use a writable folder or have its owner create a readable lock file.", path.display()
        ))?,
    };
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!(BUSY),
        Err(TryLockError::Error(error)) => Err(error).context("Cannot lock the VODKA installation. Network shares may require write access to the lock file."),
    }
}

// Never unlink a lock file. Another process may already have it open.
pub fn lock_install(root: &Path) -> Result<File> {
    acquire(&root.join(LOCK))
}

pub(super) fn user_session(dir: &Path) -> Result<File> {
    acquire(&dir.join("running.lock"))
}

#[derive(Debug)]
pub struct Installation(Vec<File>);

pub fn lock_install_pair(root: &Path, launcher: &Path) -> Result<Installation> {
    let folder = launcher.parent().context("Missing launcher folder")?;
    lock_roots(root, folder)
}

pub(super) fn lock_roots(root: &Path, folder: &Path) -> Result<Installation> {
    let mut files = vec![lock_install(root)?];
    if !same_file::is_same_file(root, folder)? {
        files.push(lock_install(folder)?);
    }
    Ok(Installation(files))
}

impl Installation {
    pub(super) fn for_runner(mut self, dir: &Path) -> Result<Self> {
        self.0.push(user_session(dir)?);
        Ok(self)
    }

    pub fn spawn(&self, command: Command) -> io::Result<Child> {
        platform::spawn(command, &self.0)
    }
}
