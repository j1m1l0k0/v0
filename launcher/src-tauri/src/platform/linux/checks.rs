use crate::{config::Config,pcsetup::{Check,check_game_files,check_shader_replace,shaders}};
use std::path::Path;
use anyhow::{Result,ensure};

pub(crate) fn run_checks(config:&Config,root:&Path,_console:&str,_texture:&str)->Vec<Check>{
 vec![check_game_files(&config.paths.game_dir),check_shader_replace(config,root)]
}

pub(crate) fn apply(id:&str,config:&Config,root:&Path)->Result<String>{
 ensure!(id=="shaders","Unsupported system fix: {id}");
 shaders::clean_shaders(config,root)
}
