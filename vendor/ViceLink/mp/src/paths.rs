// SPDX-License-Identifier: GPL-3.0-or-later
//! Path resolution for `ViceLink.dll` and its `<dll dir>\ViceLink\` data folder, and moving an
//! install from before the rename (`GotTwoApplesMP.dll`, `GotTwoApplesMP\`) over.

use std::path::{Path, PathBuf};

use vicelink_game::rva::detect_larp_root;

/// Data folder next to the DLL.
pub const DATA_DIR_NAME: &str = "ViceLink";
/// Names before the Vice Link rename (0.6.0 and older).
pub const OLD_DATA_DIR_NAME: &str = "GotTwoApplesMP";
pub const OLD_DLL_NAME: &str = "GotTwoApplesMP.dll";

/// Copies settings from an old `GotTwoApplesMP\` folder into the new one (never over a file the
/// new folder already has; logs are left behind) and renames an old `GotTwoApplesMP.dll` beside
/// us to `.disabled` so the game stops loading it. Returns one log line per thing done.
pub fn migrate_old_install(paths: &MpPaths) -> Vec<String> {
    let mut done = Vec::new();
    let old_dir = paths.dll_dir.join(OLD_DATA_DIR_NAME);
    if let Ok(entries) = std::fs::read_dir(&old_dir) {
        for e in entries.flatten() {
            let from = e.path();
            let name = e.file_name();
            let is_log = from.extension().is_some_and(|x| x.eq_ignore_ascii_case("log"));
            let to = paths.data_dir.join(&name);
            if !from.is_file() || is_log || to.exists() {
                continue;
            }
            match std::fs::copy(&from, &to) {
                Ok(_) => done.push(format!("[migrate] copied {} from {}", name.to_string_lossy(), old_dir.display())),
                Err(err) => done.push(format!("[migrate] could not copy {}: {err}", from.display())),
            }
        }
    }
    let old_dll = paths.dll_dir.join(OLD_DLL_NAME);
    if old_dll.is_file() && old_dll != paths.dll_path {
        let to = paths.dll_dir.join(format!("{OLD_DLL_NAME}.disabled"));
        let _ = std::fs::remove_file(&to);
        // Windows allows renaming a DLL even while it is loaded.
        match std::fs::rename(&old_dll, &to) {
            Ok(()) => done.push(format!("[migrate] old {OLD_DLL_NAME} renamed to {} (the game won't load it again)", to.display())),
            Err(err) => done.push(format!("[migrate] could not rename the old {OLD_DLL_NAME}: {err}; delete it by hand")),
        }
    }
    done
}

/// Resolved filesystem layout for Vice Link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MpPaths {
    /// Full path to `ViceLink.dll`.
    pub dll_path: PathBuf,
    /// Directory containing `ViceLink.dll` (typically `<LarpRoot>\mods`).
    pub dll_dir: PathBuf,
    /// Data directory: `<dll dir>\ViceLink`.
    pub data_dir: PathBuf,
    /// Configuration file: `<data_dir>\mp.ini`.
    pub ini_path: PathBuf,
    /// Main log file: `<data_dir>\ViceLink.log`.
    pub log_path: PathBuf,
    /// Profiler log file: `<data_dir>\profile.log`.
    pub profile_path: PathBuf,
    /// Detected `<LarpRoot>` directory, if running inside a LarpCity layout.
    pub larp_root: Option<PathBuf>,
}

impl MpPaths {
    /// Builds all MP paths from the DLL's full path and automatic `<LarpRoot>` detection.
    pub fn from_dll_path(dll_path: PathBuf) -> Self {
        let dll_dir = dll_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let larp_root = detect_larp_root(Some(&dll_dir));
        Self::from_dll_path_with_larp_root(dll_path, larp_root)
    }

    /// Pure deterministic constructor with an explicit `larp_root` (ideal for unit tests).
    pub fn from_dll_path_with_larp_root(dll_path: PathBuf, larp_root: Option<PathBuf>) -> Self {
        let dll_dir = dll_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let data_dir = dll_dir.join(DATA_DIR_NAME);
        let ini_path = data_dir.join("mp.ini");
        let log_path = data_dir.join("ViceLink.log");
        let profile_path = data_dir.join("profile.log");
        Self {
            dll_path,
            dll_dir,
            data_dir,
            ini_path,
            log_path,
            profile_path,
            larp_root,
        }
    }

    /// Resolves paths from a Windows `HMODULE` using `GetModuleFileNameW`.
    ///
    /// If `hmodule` is `0`, resolves the module containing this function via
    /// `GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT)`.
    pub fn resolve_from_hmodule(hmodule: usize) -> Option<Self> {
        let dll_path = module_path_from_hmodule(hmodule)?;
        Some(Self::from_dll_path(dll_path))
    }

    /// Ensures `<dll dir>\ViceLink\` exists on disk.
    pub fn ensure_data_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)
    }

    /// Human-readable DLL load path string for the About page and logs.
    pub fn display_load_path(&self) -> String {
        self.dll_path.to_string_lossy().into_owned()
    }
}

/// Queries the full UTF-16 module path via `GetModuleFileNameW`.
#[cfg(windows)]
pub fn module_path_from_hmodule(hmodule: usize) -> Option<PathBuf> {
    use core::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };

    let mut module = hmodule as *mut c_void;
    if module.is_null() {
        let here = module_path_from_hmodule as fn(usize) -> Option<PathBuf> as *const u16;
        // SAFETY: `FROM_ADDRESS` resolves the module containing this function;
        // `UNCHANGED_REFCOUNT` does not bump the DLL refcount.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                here,
                &mut module,
            )
        };
        if ok == 0 || module.is_null() {
            return None;
        }
    }

    let mut cap = 512usize;
    loop {
        let mut buf = vec![0u16; cap];
        // SAFETY: `buf` is writable for `buf.len()` UTF-16 code units.
        let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 {
            return None;
        }
        if len < buf.len() {
            return Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
        }
        if cap >= 32_768 {
            return None;
        }
        cap *= 2;
    }
}

#[cfg(not(windows))]
pub fn module_path_from_hmodule(_hmodule: usize) -> Option<PathBuf> {
    std::env::current_exe().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_data_dir_and_files_beside_dll() {
        let dll = PathBuf::from(r"G:\GTA 6 Xbox\LarpCity\mods\ViceLink.dll");
        let root = PathBuf::from(r"G:\GTA 6 Xbox\LarpCity");
        let p = MpPaths::from_dll_path_with_larp_root(dll.clone(), Some(root.clone()));

        assert_eq!(p.dll_path, dll);
        assert_eq!(p.dll_dir, PathBuf::from(r"G:\GTA 6 Xbox\LarpCity\mods"));
        assert_eq!(
            p.data_dir,
            PathBuf::from(r"G:\GTA 6 Xbox\LarpCity\mods\ViceLink")
        );
        assert_eq!(
            p.ini_path,
            PathBuf::from(r"G:\GTA 6 Xbox\LarpCity\mods\ViceLink\mp.ini")
        );
        assert_eq!(
            p.log_path,
            PathBuf::from(r"G:\GTA 6 Xbox\LarpCity\mods\ViceLink\ViceLink.log")
        );
        assert_eq!(
            p.profile_path,
            PathBuf::from(r"G:\GTA 6 Xbox\LarpCity\mods\ViceLink\profile.log")
        );
        assert_eq!(p.larp_root, Some(root));
    }

    #[test]
    fn hmodule_resolution_returns_current_test_binary_path() {
        let resolved = MpPaths::resolve_from_hmodule(0).expect("resolve current module");
        assert!(resolved.dll_path.is_file());
        assert_eq!(resolved.data_dir, resolved.dll_dir.join("ViceLink"));
        assert_eq!(resolved.ini_path, resolved.data_dir.join("mp.ini"));
    }

    #[test]
    fn old_install_moves_over_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let mods = dir.path().join("mods");
        let old = mods.join(OLD_DATA_DIR_NAME);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("mp.ini"), "old ini").unwrap();
        std::fs::write(old.join("player_profile.ini"), "me").unwrap();
        std::fs::write(old.join("GotTwoApplesMP.log"), "log").unwrap();
        std::fs::write(mods.join(OLD_DLL_NAME), "dll").unwrap();
        let paths = MpPaths::from_dll_path_with_larp_root(mods.join("ViceLink.dll"), None);
        paths.ensure_data_dir().unwrap();
        std::fs::write(paths.data_dir.join("mp.ini"), "new ini").unwrap();
        let lines = migrate_old_install(&paths);
        assert_eq!(std::fs::read_to_string(paths.data_dir.join("mp.ini")).unwrap(), "new ini");
        assert_eq!(std::fs::read_to_string(paths.data_dir.join("player_profile.ini")).unwrap(), "me");
        assert!(!paths.data_dir.join("GotTwoApplesMP.log").exists());
        assert!(!mods.join(OLD_DLL_NAME).exists() && mods.join("GotTwoApplesMP.dll.disabled").exists());
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(migrate_old_install(&paths).is_empty(), "second run does nothing");
    }
}
