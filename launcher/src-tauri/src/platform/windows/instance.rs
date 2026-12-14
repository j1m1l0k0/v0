use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt, path::PathBuf};
use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

pub(crate) fn launcher_path(_: &tauri::AppHandle) -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

pub(crate) fn install_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0);
    options
}
