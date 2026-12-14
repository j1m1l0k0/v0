pub(crate) mod checks;
mod pagefile;
mod paths;
mod profile;
mod launch;
pub(crate) use launch::*;
pub(crate) use profile::*;
mod hardware;
pub(crate) use paths::*;
pub(crate) use hardware::detect;

use std::path::Path;
use crate::config::Config;
use anyhow::Result;
pub(crate) fn ready(_: &Path)->Result<()>{Ok(())}
pub(crate) fn accept(_: &Path,_:bool)->Result<Config>{anyhow::bail!("Linux settings import is unavailable")}
pub(crate) fn dry_check(_:Config)->Result<String>{anyhow::bail!("Linux setup is unavailable")}
pub(crate) fn install_compiler(_:bool)->Result<String>{anyhow::bail!("Linux compiler setup is unavailable")}
pub(crate) fn host_facts(_: &Path,_:&Config,facts:super::Capabilities)->super::Capabilities{facts}
