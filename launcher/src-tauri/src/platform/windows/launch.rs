use std::process::Command;
pub fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

use crate::{config::{Config,GAME_EXE},process::Kind};
use std::{ffi::OsStr,path::Path};
use anyhow::Result;
pub(crate) struct LaunchContext;
impl LaunchContext{
 pub(crate) fn new(_:&mut Config,_:Kind)->Result<Self>{Ok(Self)}
 pub(crate) fn child(&self,c:&Config,root:&Path,_:Kind)->Command{
  let mut cmd=command(&c.paths.larp_exe);
  cmd.current_dir(root);
  for (key,_) in std::env::vars_os(){
   if crate::process::is_managed_larp_env(&key.to_string_lossy().to_ascii_uppercase()){cmd.env_remove(key);}
  }
  cmd
 }
 pub(crate) fn inherited(&self,_:&str)->Option<&OsStr>{None}
 pub(crate) fn play(&self,cmd:&mut Command,c:&Config){cmd.arg("run").arg(c.paths.game_dir.join(GAME_EXE)).arg("--execute");}
 pub(crate) fn preflight(&self,_:&Command,_:bool)->Result<String>{Ok(String::new())}
}
pub(crate) fn prepare(cmd:&mut Command,c:&Config,translate:bool){
 cmd.arg(if translate{"translate"}else{"prepare-shaders"}).arg(&c.paths.game_dir);
}
pub(crate) fn validate_runtime(_: &Path)->Result<()>{Ok(())}
