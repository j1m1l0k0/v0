use rustix::io::{FdFlags, fcntl_setfd};
use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::process::CommandExt,
    process::{Child, Command},
};

pub(super) fn configure(_: &mut OpenOptions) {}

pub(super) fn busy(_: &io::Error) -> bool {
    false
}

pub(super) fn spawn(mut command: Command, files: &[File]) -> io::Result<Child> {
    // flock belongs to an open file description shared across fork. Clear
    // CLOEXEC only in this child so parallel commands cannot inherit leases.
    let copies = files
        .iter()
        .map(File::try_clone)
        .collect::<io::Result<Vec<_>>>()?;
    // SAFETY: between fork and exec we only iterate owned descriptors and
    // call async-signal-safe fcntl. No allocation, logging or locks.
    unsafe {
        command.pre_exec(move || {
            for file in &copies {
                fcntl_setfd(file, FdFlags::empty())?;
            }
            Ok(())
        });
    }
    command.spawn()
}
