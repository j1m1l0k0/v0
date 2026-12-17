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

use crate::{
    config::{Config, GAME_EXE},
    process::Kind,
};
use anyhow::Result;
use std::{ffi::OsStr, path::Path};
pub(crate) struct LaunchContext;
impl LaunchContext {
    pub(crate) fn new(_: &mut Config, _: Kind) -> Result<Self> {
        Ok(Self)
    }
    pub(crate) fn child(&self, c: &Config, root: &Path, kind: Kind, runtime: &Path) -> Command {
        // Play starts the title itself; the runtime DLLs it loads are synced
        // into the title's folder before the launch. Everything else keeps
        // using the resolved runtime executable as the runner.
        let (program, working_dir) = match kind {
            Kind::Play => (c.paths.game_dir.join(GAME_EXE), c.paths.game_dir.as_path()),
            _ => (runtime.to_owned(), root),
        };
        let mut cmd = command(program);
        cmd.current_dir(working_dir);
        for (key, _) in std::env::vars_os() {
            if crate::process::is_managed_larp_env(&key.to_string_lossy().to_ascii_uppercase()) {
                cmd.env_remove(key);
            }
        }
        cmd
    }
    pub(crate) fn inherited(&self, _: &str) -> Option<&OsStr> {
        None
    }
    pub(crate) fn play(&self, _: &mut Command, _: &Config) {
        // No `run <title> --execute`: Kind::Play already targets the title.
    }
    pub(crate) fn preflight(&self, _: &Command, _: bool) -> Result<String> {
        Ok(String::new())
    }
}
pub(crate) fn prepare(cmd: &mut Command, c: &Config, translate: bool) {
    cmd.arg(if translate {
        "translate"
    } else {
        "prepare-shaders"
    })
    .arg(&c.paths.game_dir);
}
pub(crate) fn validate_runtime(_: &Path) -> Result<()> {
    Ok(())
}

pub(crate) struct RunningChild {
    pub(crate) child: std::process::Child,
}
impl RunningChild {
    pub(crate) fn spawn(
        cmd: Command,
        installation: &mut crate::instance::Installation,
    ) -> Result<Self> {
        use anyhow::Context;
        let program = cmd.get_program().to_string_lossy().into_owned();
        Ok(Self {
            child: installation
                .spawn(cmd)
                .with_context(|| format!("Starting {program}"))?,
        })
    }
    pub(crate) fn poll(&mut self, cancel: bool) -> Result<Option<std::process::ExitStatus>> {
        if cancel && self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        Ok(self.child.try_wait()?)
    }
}

impl LaunchContext {
    pub(crate) fn settings_changes(
        &self,
        _: &Config,
        changes: crate::settings::Values,
    ) -> crate::settings::Values {
        changes
    }
    pub(crate) fn warp(&self) -> Option<std::ffi::OsString> {
        std::env::var_os("LARP_WARP")
    }
    pub(crate) fn mouse_override(&self) -> Option<std::ffi::OsString> {
        std::env::var_os("LARP_MOUSE_RAW_THREAD")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Paths;

    fn config(root: &Path, game: &Path) -> Config {
        Config {
            paths: Paths {
                game_dir: game.to_owned(),
                larp_exe: root.join("shader_compiler.exe"),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn play_targets_the_title_and_other_actions_target_the_runner() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        std::fs::create_dir_all(&game).unwrap();
        let c = config(&root, &game);
        let ctx = LaunchContext;

        let mut play = ctx.child(&c, &root, Kind::Play, &c.paths.larp_exe);
        ctx.play(&mut play, &c);
        assert_eq!(play.get_program(), game.join(GAME_EXE).as_os_str());
        assert_eq!(play.get_current_dir(), Some(game.as_path()));
        assert_eq!(play.get_args().count(), 0);

        for kind in [Kind::Shaders, Kind::Profile] {
            let cmd = ctx.child(&c, &root, kind, &c.paths.larp_exe);
            assert_eq!(cmd.get_program(), root.join("shader_compiler.exe").as_os_str());
            assert_eq!(cmd.get_current_dir(), Some(root.as_path()));
        }
    }
}
