use anyhow::{Context, Result};
use std::{ffi::OsStr, path::PathBuf};

pub(crate) fn open(target: &OsStr) -> Result<()> {
    let explorer = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .context("The Windows folder could not be located")?
        .join("explorer.exe");
    super::command(explorer)
        .arg(target)
        .spawn()
        .context("Opening the target with Explorer")?;
    Ok(())
}
