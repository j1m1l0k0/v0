use super::ARG;
use anyhow::{Context, Result, ensure};
use std::path::Path;

#[cfg(target_os = "linux")]
use {
    super::Entry,
    std::{fs, os::unix::fs::PermissionsExt},
};

#[cfg(target_os = "linux")]
pub(super) const NAME: &str = "VODKA.desktop";
#[cfg(target_os = "linux")]
pub(super) const ALTERNATE: Option<&str> = None;

fn desktop_entry(exe: &Path) -> Result<String> {
    let target = exe.to_str().context("The launcher path must be UTF-8.")?;
    // GLib probes the executable before expanding even an escaped %% field.
    ensure!(
        !target.contains('%'),
        "Desktop shortcuts cannot use a launcher path containing %. Move the launcher to a folder without %."
    );
    ensure!(
        !target.contains(['=', '\n', '\r', '\t']),
        "The launcher path contains characters unsupported by desktop shortcuts."
    );
    let dir = exe
        .parent()
        .and_then(Path::to_str)
        .context("Could not locate the launcher folder.")?;
    // Exec has two escape layers (desktop string, then argument quoting).
    // The desktop never needs a shell.
    let mut quoted = String::new();
    for ch in target.chars() {
        match ch {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                quoted.push_str(r"\\");
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    let dir = dir.replace('\\', r"\\").replace(' ', r"\s");
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=VODKA\nExec=\"{quoted}\" {ARG}\nPath={dir}\nTerminal=false\nX-VODKA-QuickPlay=true\n"
    ))
}

#[cfg(target_os = "linux")]
pub(super) fn inspect(path: &Path, exe: &Path) -> Result<Option<Entry>> {
    let expected = desktop_entry(exe)?;
    Ok((fs::metadata(path)?.len() == expected.len() as u64
        && fs::read(path)? == expected.as_bytes())
    .then_some(Entry::QuickPlay))
}

#[cfg(target_os = "linux")]
pub(super) fn write(path: &Path, exe: &Path, _: Entry) -> Result<()> {
    fs::write(path, desktop_entry(exe)?)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_desktop_fields_without_a_shell() {
        let entry = desktop_entry(Path::new("/Games 100/$HOME/\"VODKA\"")).unwrap();
        assert!(entry.contains("Exec=\"/Games 100/\\\\$HOME/\\\\\"VODKA\\\\\"\" --play\n"));
        assert!(entry.contains("Path=/Games\\s100/$HOME\n"));
        assert!(
            desktop_entry(Path::new("/Games 100%/launcher"))
                .unwrap_err()
                .to_string()
                .contains('%')
        );
        assert!(desktop_entry(Path::new("/games/a\nExec=other")).is_err());
        assert!(desktop_entry(Path::new("/games/a=b")).is_err());
    }
}
