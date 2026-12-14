pub(crate) mod checks;
mod hardware;
pub(crate) fn save_candidates()->Vec<(std::path::PathBuf,String)>{vec![]}
use std::{path::Path,process::Command};
pub(crate) fn command(path:impl AsRef<std::ffi::OsStr>)->Command {Command::new(path)}
pub(crate) fn run_nvprofile_elevated(_: &Path,_:&Path)->bool {false}
pub(crate) fn ensure_nvprofile(_: &Path,_:&Path,_:&mut crate::process::Output) {}

pub(crate) fn initial(base:&std::path::Path)->crate::config::Config {
 let mut c=crate::config::Config::default();
 c.paths.data_dir=base.join("data");
 c.paths.cache_dir=base.join("cache");
 c
}
pub(crate) use hardware::detect;
pub(crate) fn system_language() -> Option<String> { None }
