//! Compile-time host boundary. Keep IPC and title policy in shared code.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;
#[cfg(target_os="linux")]
mod linux;
#[cfg(target_os="linux")]
pub(crate) use linux::*;
#[cfg(not(any(windows,target_os="linux")))]
compile_error!("The launcher supports Windows and Linux only.");
