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

/// The package identity the game's manifest declares: an Xbox title's
/// services (sign-in) refuse a process started without one.
#[derive(Debug, PartialEq, Eq)]
struct PackageIdentity {
    name: String,
    app_id: String,
}

impl PackageIdentity {
    /// Reads `<game_dir>\appxmanifest.xml`; `None` when the title has no
    /// manifest (then the plain direct start is all there is).
    fn of(game_dir: &Path) -> Option<Self> {
        let manifest = std::fs::read_to_string(game_dir.join("appxmanifest.xml")).ok()?;
        Some(Self {
            name: between(&manifest, "Identity Name=\"", "\"")?,
            app_id: between(&manifest, "<Application Id=\"", "\"")?,
        })
    }
}

/// The quoted value of `text` between `start` and the next `end`.
fn between(text: &str, start: &str, end: &str) -> Option<String> {
    let rest = text.split_once(start)?.1;
    Some(rest.split_once(end)?.0.to_owned())
}

/// Single-quoted PowerShell literal.
fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Starts the title through its registered package identity (mirroring
/// `Play-GTAVI-Xbox.ps1`) when registered on the PC, falling back to direct
/// title execution when `Add-AppxPackage` is unavailable (e.g. Windows
/// Developer Mode off), and propagates the game's exit code when accessible.
fn identity_script(
    title: &Path,
    game_dir: &Path,
    identity: &PackageIdentity,
    console: &str,
    skip_intro: bool,
) -> String {
    let exe = ps_quote(&title.display().to_string());
    let manifest = ps_quote(&game_dir.join("appxmanifest.xml").display().to_string());
    let name = ps_quote(&identity.name);
    let app = ps_quote(&identity.app_id);
    let console = ps_quote(if console.is_empty() { "series-s" } else { console });
    let invoke_args = if skip_intro { " -Args '-skipToIIS'" } else { "" };
    let direct_args = if skip_intro { " '-skipToIIS'" } else { "" };
    let process = ps_quote(
        title
            .file_stem()
            .map(|stem| stem.to_string_lossy())
            .unwrap_or_default()
            .as_ref(),
    );
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         $packageName = {name}\n\
         $appId = {app}\n\
         $exe = {exe}\n\
         $manifest = {manifest}\n\
         $env:LARP_CONSOLE = {console}\n\
         if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {{\n\
           Write-Error \"Executavel nao encontrado: $exe\"\n\
           exit 1\n\
         }}\n\
         $pkg = Get-AppxPackage -Name $packageName -ErrorAction SilentlyContinue | Select-Object -First 1\n\
         if (-not $pkg -and (Test-Path -LiteralPath $manifest -PathType Leaf)) {{\n\
           try {{ Add-AppxPackage -Register $manifest -ErrorAction Stop | Out-Null }} catch {{}}\n\
           $pkg = Get-AppxPackage -Name $packageName -ErrorAction SilentlyContinue | Select-Object -First 1\n\
         }}\n\
         if (-not $pkg) {{\n\
           Write-Output \"Pacote $packageName nao registrado; iniciando executavel diretamente.\"\n\
           & $exe{direct_args}\n\
           if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}\n\
           exit 0\n\
         }}\n\
         $before = @(Get-Process -Name {process} -ErrorAction SilentlyContinue | ForEach-Object {{ $_.Id }})\n\
         Invoke-CommandInDesktopPackage -PackageFamilyName $pkg.PackageFamilyName -AppId $appId -Command $exe{invoke_args}\n\
         Start-Sleep -Seconds 2\n\
         $game = @(Get-Process -Name {process} -ErrorAction SilentlyContinue | Where-Object {{ $before -notcontains $_.Id }})\n\
         if ($game.Count -eq 0) {{\n\
           $game = @(Get-Process -Name {process} -ErrorAction SilentlyContinue)\n\
         }}\n\
         if ($game.Count -eq 0) {{\n\
           Write-Error 'O jogo nao iniciou. Verifique se o Developer Mode e o pacote continuam ativos.'\n\
           exit 1\n\
         }}\n\
         $latest = $game | Select-Object -Last 1\n\
         $gamePid = $latest.Id\n\
         Write-Output \"GTA VI iniciado com identidade de pacote (PID $gamePid).\"\n\
         while (Get-Process -Id $gamePid -ErrorAction SilentlyContinue) {{\n\
           Start-Sleep -Seconds 1\n\
         }}\n\
         $exitCode = 0\n\
         try {{ if ($latest.HasExited) {{ $exitCode = [int]$latest.ExitCode }} }} catch {{}}\n\
         exit $exitCode\n"
    )
}

impl LaunchContext {
    pub(crate) fn new(_: &mut Config, _: Kind) -> Result<Self> {
        Ok(Self)
    }
    pub(crate) fn child(&self, c: &Config, root: &Path, kind: Kind, runtime: &Path) -> Command {
        // Play starts the title itself (runtime = julia_core.dll + shims);
        // `shader_compiler.exe` is only used for Kind::Shaders.
        let mut cmd = match kind {
            Kind::Play => {
                let title = c.paths.game_dir.join(GAME_EXE);
                match PackageIdentity::of(&c.paths.game_dir) {
                    Some(identity) => {
                        let mut cmd = command("powershell.exe");
                        cmd.args([
                            "-NoProfile",
                            "-ExecutionPolicy",
                            "Bypass",
                            "-WindowStyle",
                            "Hidden",
                            "-Command",
                        ])
                        .arg(identity_script(
                            &title,
                            &c.paths.game_dir,
                            &identity,
                            &c.launch.console,
                            c.launch.skip_intro,
                        ));
                        cmd
                    }
                    None => command(title),
                }
            }
            _ => command(runtime.to_owned()),
        };
        cmd.current_dir(match kind {
            Kind::Play => c.paths.game_dir.as_path(),
            _ => root,
        });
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

    #[test]
    fn play_goes_through_the_package_identity_when_the_manifest_is_there() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(
            game.join("appxmanifest.xml"),
            "<Package><Identity Name=\"RockstarGamesInc.28872443D20A7\" Publisher=\"CN=x\" \
             Version=\"1.0.2.1\" /><Applications><Application Id=\"GTAO\" \
             Executable=\"game_scarlett_master.exe\" /></Applications></Package>",
        )
        .unwrap();
        let c = config(&root, &game);
        let ctx = LaunchContext;
        let mut play = ctx.child(&c, &root, Kind::Play, &c.paths.larp_exe);
        ctx.play(&mut play, &c);
        assert_eq!(play.get_program(), "powershell.exe");
        let args: Vec<String> = play
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let script = args.join(" ");
        for expected in [
            "Invoke-CommandInDesktopPackage",
            "RockstarGamesInc.28872443D20A7",
            "'GTAO'",
            "GTA VI iniciado com identidade de pacote",
            "iniciando executavel diretamente",
            "-Args '-skipToIIS'",
            "& $exe '-skipToIIS'",
        ] {
            assert!(script.contains(expected), "{expected} missing from {script}");
        }
        assert_eq!(args.len(), 7, "powershell.exe args must stop at the -Command script");
        assert_eq!(
            PackageIdentity::of(&game),
            Some(PackageIdentity {
                name: "RockstarGamesInc.28872443D20A7".into(),
                app_id: "GTAO".into(),
            })
        );
    }
}
