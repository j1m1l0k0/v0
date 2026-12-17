//! Deterministic standalone configuration discovery (`vodka.ini`, `settings.ini`,
//! and `LARP_*` environment variables) without relying on the process CWD.
//!
//! Precedence (highest to lowest):
//! 1. Explicit `LARP_*` / `VODKA_*` process environment variables.
//! 2. `vodka.ini` discovered via `VODKA_INI` -> `<exe_dir>\vodka.ini` -> `<core_dll_dir>\vodka.ini`.
//! 3. Per-title `<data_dir>\<TitleId:08X>\settings.ini` (loaded by `larp_hle::settings::load`).
//! 4. Built-in portable or `%LOCALAPPDATA%\larp\{cache,data}` defaults.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use larp_hle::console::Console;

/// Parsed contents of `vodka.ini` anchored to the directory containing the file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VodkaIni {
    pub source_path: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub shader_replace_dir: Option<PathBuf>,
    pub mods_dir: Option<PathBuf>,
    pub log_file: Option<PathBuf>,
    pub console: Option<Console>,
    pub card_budget_mb: Option<u64>,
    pub stream_budget_mb: Option<u64>,
    pub title_args: Vec<String>,
    pub standalone_hooks: Option<bool>,
    /// Derived `LARP_*` key/value pairs to apply when the corresponding env var is unset.
    pub env_defaults: BTreeMap<String, String>,
}

/// Resolved module locations anchored via `GetModuleFileNameW` (never `current_dir`).
#[derive(Debug, Clone)]
pub struct ModulePaths {
    pub exe_path: PathBuf,
    pub exe_dir: PathBuf,
    pub core_dll_path: Option<PathBuf>,
    pub core_dir: PathBuf,
}

impl ModulePaths {
    #[cfg(windows)]
    pub fn discover(core_hmodule: usize) -> Option<Self> {
        let exe_path = module_file_path(0)?;
        let exe_dir = exe_path.parent()?.to_path_buf();
        let core_dll_path = (core_hmodule != 0).then(|| module_file_path(core_hmodule)).flatten();
        let core_dir = core_dll_path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&exe_dir)
            .to_path_buf();
        Some(Self {
            exe_path,
            exe_dir,
            core_dll_path,
            core_dir,
        })
    }
}

#[cfg(windows)]
pub(crate) fn module_file_path(hmodule: usize) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

    const MAX_LEN: usize = 32_768;
    let mut buf = vec![0u16; MAX_LEN];
    // SAFETY: `hmodule == 0` queries the main `.exe`; non-zero queries that loaded module.
    let len = unsafe { GetModuleFileNameW(hmodule as *mut _, buf.as_mut_ptr(), MAX_LEN as u32) }
        as usize;
    if len == 0 || len >= MAX_LEN {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// Locates `vodka.ini` deterministically without reading the current working directory.
pub fn find_vodka_ini(exe_dir: &Path, core_dir: &Path, explicit_env: Option<&Path>) -> Option<PathBuf> {
    if let Some(explicit) = explicit_env
        && explicit.is_file()
    {
        return Some(explicit.to_path_buf());
    }
    let beside_exe = exe_dir.join("vodka.ini");
    if beside_exe.is_file() {
        return Some(beside_exe);
    }
    if core_dir != exe_dir {
        let beside_core = core_dir.join("vodka.ini");
        if beside_core.is_file() {
            return Some(beside_core);
        }
    }
    None
}

/// Resolves `shader-replace` across `<exe_dir>` and `<core_dir>` hierarchies
/// when neither `LARP_SHADER_REPLACE` nor `vodka.ini` specified one.
pub fn discover_shader_replace_dir(exe_dir: &Path, core_dir: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(4);
    candidates.push(exe_dir.join("shader-replace"));
    if let Some(grand) = exe_dir.parent().and_then(Path::parent) {
        candidates.push(grand.join("shader-replace"));
    }
    if core_dir != exe_dir {
        candidates.push(core_dir.join("shader-replace"));
        if let Some(grand) = core_dir.parent().and_then(Path::parent) {
            candidates.push(grand.join("shader-replace"));
        }
    }
    candidates.into_iter().find(|p| p.is_dir())
}

/// The console model named by an ini or environment value.
fn console_value(value: &str) -> Option<Console> {
    match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "series_s" | "seriess" | "s" | "lockhart" => Some(Console::SeriesS),
        "series_x" | "seriesx" | "x" | "anaconda" => Some(Console::SeriesX),
        _ => None,
    }
}

/// Parses `vodka.ini` text, anchoring relative path values to `ini_dir` rather than CWD.
pub fn parse_vodka_ini(text: &str, ini_dir: &Path, source_path: Option<PathBuf>) -> VodkaIni {
    let mut out = VodkaIni {
        source_path,
        ..VodkaIni::default()
    };
    let mut section = String::new();

    for raw_line in text.lines() {
        let line = strip_inline_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = inner.trim().to_ascii_lowercase();
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = unquote(raw_val.trim());
        if key.is_empty() || val.is_empty() {
            continue;
        }

        if section == "env" || key.starts_with("LARP_") || key.starts_with("VODKA_") {
            out.env_defaults.insert(key.to_owned(), val.to_owned());
            continue;
        }

        let norm_key = key.to_ascii_lowercase();
        match (section.as_str(), norm_key.as_str()) {
            ("" | "paths", "cache_dir") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_CACHE_DIR".into(), p.to_string_lossy().into_owned());
                out.cache_dir = Some(p);
            }
            ("" | "paths", "data_dir") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_DATA_DIR".into(), p.to_string_lossy().into_owned());
                out.data_dir = Some(p);
            }
            ("" | "paths", "shader_replace_dir" | "shader_replace") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults.insert(
                    "LARP_SHADER_REPLACE".into(),
                    p.to_string_lossy().into_owned(),
                );
                out.shader_replace_dir = Some(p);
            }
            ("" | "paths", "mods_dir") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_MODS_DIR".into(), p.to_string_lossy().into_owned());
                out.mods_dir = Some(p);
            }
            ("" | "paths", "log_file") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_LOG_FILE".into(), p.to_string_lossy().into_owned());
                out.log_file = Some(p);
            }
            ("" | "paths", "sdl_path") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_SDL_PATH".into(), p.to_string_lossy().into_owned());
            }
            ("" | "paths", "dlss_path") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_DLSS_PATH".into(), p.to_string_lossy().into_owned());
            }
            ("" | "paths", "fsr_path") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_FSR_PATH".into(), p.to_string_lossy().into_owned());
            }
            ("" | "paths", "xess_path") => {
                let p = anchor_path(ini_dir, val);
                out.env_defaults
                    .insert("LARP_XESS_PATH".into(), p.to_string_lossy().into_owned());
            }
            ("" | "runtime", "console") => {
                if let Some(console) = console_value(val) {
                    out.console = Some(console);
                }
            }
            ("" | "runtime", "card_budget_mb" | "card_budget") => {
                if let Ok(mb) = val.parse::<u64>() {
                    out.card_budget_mb = Some(mb);
                }
            }
            ("" | "runtime", "stream_budget_mb" | "stream_budget") => {
                if let Ok(mb) = val.parse::<u64>() {
                    out.stream_budget_mb = Some(mb);
                }
            }
            ("" | "runtime", "log") => {
                out.env_defaults.insert("LARP_LOG".into(), val.to_owned());
            }
            ("" | "runtime", "ultrawide") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults
                        .insert("LARP_ULTRAWIDE".into(), if b { "1" } else { "0" }.into());
                }
            }
            ("" | "runtime", "no_mods") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults
                        .insert("LARP_NO_MODS".into(), if b { "1" } else { "0" }.into());
                }
            }
            ("" | "runtime", "prompts") => {
                out.env_defaults
                    .insert("LARP_PROMPTS".into(), val.to_owned());
            }
            ("" | "runtime", "controls") => {
                out.env_defaults
                    .insert("LARP_CONTROLS".into(), val.to_owned());
            }
            ("" | "runtime", "game_language" | "language") => {
                out.env_defaults
                    .insert("LARP_GAME_LANGUAGE".into(), val.to_owned());
            }
            ("" | "runtime", "parachute_guard") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults.insert(
                        "LARP_PARACHUTE_GUARD".into(),
                        if b { "1" } else { "0" }.into(),
                    );
                }
            }
            ("" | "runtime", "weather_fix") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults
                        .insert("LARP_WEATHER_FIX".into(), if b { "1" } else { "0" }.into());
                }
            }
            ("" | "runtime", "rain_fix") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults
                        .insert("LARP_RAIN_FIX".into(), if b { "1" } else { "0" }.into());
                }
            }
            ("" | "runtime", "vsync") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults
                        .insert("LARP_VSYNC".into(), if b { "1" } else { "0" }.into());
                }
            }
            ("" | "runtime", "perf_overlay") => {
                if let Some(b) = parse_bool(val) {
                    out.env_defaults
                        .insert("LARP_PERF_OVERLAY".into(), if b { "1" } else { "0" }.into());
                }
            }
            ("" | "runtime", "title_args") => {
                out.title_args = val.split_whitespace().map(str::to_owned).collect();
            }
            ("" | "runtime", "standalone_hooks") => {
                out.standalone_hooks = parse_bool(val);
            }
            _ => {}
        }
    }

    out
}

/// Overlays explicit runtime values on `ini`. The process environment wins
/// over `vodka.ini`, as the module precedence documents. An absent or
/// unparsable value leaves the ini's choice in place.
pub fn merge_runtime_overrides(
    ini: &mut VodkaIni,
    console: Option<&str>,
    card_budget_mb: Option<&str>,
    stream_budget_mb: Option<&str>,
) {
    if let Some(console) = console.and_then(console_value) {
        ini.console = Some(console);
    }
    if let Some(mb) = card_budget_mb.and_then(|value| value.trim().parse().ok()) {
        ini.card_budget_mb = Some(mb);
    }
    if let Some(mb) = stream_budget_mb.and_then(|value| value.trim().parse().ok()) {
        ini.stream_budget_mb = Some(mb);
    }
}

/// Applies [`merge_runtime_overrides`] from this process's `LARP_*` environment.
pub fn apply_runtime_env(ini: &mut VodkaIni) {
    let var = |key| std::env::var(key).ok();
    merge_runtime_overrides(
        ini,
        var("LARP_CONSOLE").as_deref(),
        var("LARP_CARD_BUDGET_MB").as_deref(),
        var("LARP_STREAM_BUDGET_MB").as_deref(),
    );
}

/// Applies `vodka.ini` derived environment defaults without overwriting any
/// existing process environment variables (`LARP_*` env vars always win).
///
/// # Safety
/// Must be called once during early single-threaded runtime bootstrap before
/// worker threads are spawned.
pub unsafe fn apply_unset_env_defaults(ini: &VodkaIni, exe_dir: &Path, core_dir: &Path) {
    for (key, value) in &ini.env_defaults {
        if std::env::var_os(key).is_none() {
            // SAFETY: called once during single-threaded lazy bootstrap prior to spawning workers.
            unsafe { std::env::set_var(key, value) };
        }
    }
    if std::env::var_os("LARP_SHADER_REPLACE").is_none()
        && let Some(dir) = discover_shader_replace_dir(exe_dir, core_dir)
    {
        // SAFETY: called once during single-threaded lazy bootstrap prior to spawning workers.
        unsafe { std::env::set_var("LARP_SHADER_REPLACE", dir) };
    }
}

/// Resolves cache and data directories anchored to `exe_dir`: the title's
/// own `cache` and `data` folders (made when missing, so writes stay level
/// with the game), otherwise `LARP_CACHE_DIR` / `LARP_DATA_DIR` /
/// `%LOCALAPPDATA%\larp\{cache,data}`.
pub fn resolve_core_dirs(exe_dir: &Path) -> anyhow::Result<larp_core::Config> {
    let cache_dir = anchored_dir(exe_dir, "cache", std::env::var_os("LARP_CACHE_DIR"), || {
        larp_core::Config::load().map(|config| config.cache_dir)
    })?;
    let data_dir = anchored_dir(exe_dir, "data", std::env::var_os("LARP_DATA_DIR"), || {
        larp_core::Config::load().map(|config| config.data_dir)
    })?;
    larp_core::ensure_outside_repo(&cache_dir)?;
    larp_core::ensure_outside_repo(&data_dir)?;
    Ok(larp_core::Config {
        game_dir: Some(exe_dir.to_path_buf()),
        cache_dir,
        data_dir,
    })
}

/// `<exe_dir>/<name>`, made if needed, unless the environment names one: the
/// title's own folder holds its data and cache. A read-only install keeps
/// the configured default instead.
fn anchored_dir(
    exe_dir: &Path,
    name: &str,
    from_env: Option<std::ffi::OsString>,
    fallback: impl FnOnce() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<PathBuf> {
    if let Some(value) = from_env {
        return Ok(PathBuf::from(value));
    }
    let dir = exe_dir.join(name);
    if std::fs::create_dir_all(&dir).is_ok() && larp_core::ensure_outside_repo(&dir).is_ok() {
        return Ok(dir);
    }
    fallback()
}

fn anchor_path(base_dir: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, b) in line.bytes().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' | b';' if !in_single && !in_double => {
                if idx == 0 || line.as_bytes()[idx - 1].is_ascii_whitespace() {
                    return &line[..idx];
                }
            }
            _ => {}
        }
    }
    line
}

fn unquote(val: &str) -> &str {
    if val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')))
    {
        &val[1..val.len() - 1]
    } else {
        val
    }
}

fn parse_bool(val: &str) -> Option<bool> {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vodka_ini_and_anchors_relative_paths_to_ini_dir_not_cwd() {
        let ini_dir = Path::new(r"E:\jogos\gta6");
        let sample = r#"
            # Standalone configuration
            [paths]
            cache_dir = "vodka_cache"
            data_dir = E:\vodka_data
            shader_replace = .\shader-replace
            log_file = logs\vodka.log ; inline comment

            [runtime]
            console = series_x
            card_budget_mb = 14336
            stream_budget_mb = 4096
            ultrawide = true
            prompts = playstation
            game_language = pt-BR
            title_args = "-skipToIIS -nomusic"

            [env]
            LARP_UPSCALER = xess
            LARP_PERF_OVERLAY = 1
        "#;

        let parsed = parse_vodka_ini(sample, ini_dir, Some(ini_dir.join("vodka.ini")));
        assert_eq!(parsed.cache_dir.as_deref(), Some(Path::new(r"E:\jogos\gta6\vodka_cache")));
        assert_eq!(parsed.data_dir.as_deref(), Some(Path::new(r"E:\vodka_data")));
        assert_eq!(
            parsed.shader_replace_dir.as_deref(),
            Some(Path::new(r"E:\jogos\gta6\.\shader-replace"))
        );
        assert_eq!(
            parsed.log_file.as_deref(),
            Some(Path::new(r"E:\jogos\gta6\logs\vodka.log"))
        );
        assert_eq!(parsed.console, Some(Console::SeriesX));
        assert_eq!(parsed.card_budget_mb, Some(14_336));
        assert_eq!(parsed.stream_budget_mb, Some(4_096));
        assert_eq!(parsed.title_args, vec!["-skipToIIS", "-nomusic"]);
        assert_eq!(
            parsed.env_defaults.get("LARP_ULTRAWIDE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            parsed.env_defaults.get("LARP_PROMPTS").map(String::as_str),
            Some("playstation")
        );
        assert_eq!(
            parsed.env_defaults.get("LARP_GAME_LANGUAGE").map(String::as_str),
            Some("pt-BR")
        );
        assert_eq!(
            parsed.env_defaults.get("LARP_UPSCALER").map(String::as_str),
            Some("xess")
        );
        assert_eq!(
            parsed.env_defaults.get("LARP_PERF_OVERLAY").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn runtime_environment_overrides_the_console_and_budgets() {
        let sample =
            "[runtime]\nconsole = series_x\ncard_budget_mb = 1024\nstream_budget_mb = 2048\n";
        let mut parsed = parse_vodka_ini(sample, Path::new("."), None);
        merge_runtime_overrides(&mut parsed, Some("series-s"), Some("14336"), Some("4096"));
        assert_eq!(parsed.console, Some(Console::SeriesS));
        assert_eq!(parsed.card_budget_mb, Some(14_336));
        assert_eq!(parsed.stream_budget_mb, Some(4_096));

        // An unknown console or unparsable size never discards the ini's value.
        merge_runtime_overrides(&mut parsed, Some("not a console"), Some("lots"), Some("-1"));
        assert_eq!(parsed.console, Some(Console::SeriesS));
        assert_eq!(parsed.card_budget_mb, Some(14_336));
        assert_eq!(parsed.stream_budget_mb, Some(4_096));

        // An absent environment value also leaves it alone.
        merge_runtime_overrides(&mut parsed, None, None, None);
        assert_eq!(parsed.console, Some(Console::SeriesS));
        assert_eq!(parsed.card_budget_mb, Some(14_336));
        assert_eq!(parsed.stream_budget_mb, Some(4_096));
    }

    #[test]
    fn inline_hash_inside_quoted_path_is_preserved() {
        let ini_dir = Path::new(r"D:\Games#1\GTA6");
        let sample = r#"
            [paths]
            cache_dir = "D:\Games#1\GTA6\cache"
        "#;
        let parsed = parse_vodka_ini(sample, ini_dir, None);
        assert_eq!(
            parsed.cache_dir.as_deref(),
            Some(Path::new(r"D:\Games#1\GTA6\cache"))
        );
    }

    #[test]
    fn dirs_are_anchored_to_the_game_folder_before_the_defaults() {
        let exe = std::env::temp_dir().join(format!("vodka-core-dirs-{}", std::process::id()));
        std::fs::create_dir_all(&exe).unwrap();
        let cache = anchored_dir(&exe, "cache", None, || Ok(PathBuf::from("default"))).unwrap();
        assert_eq!(cache, exe.join("cache"));
        assert!(cache.is_dir());
        let data = anchored_dir(&exe, "data", None, || Ok(PathBuf::from("default"))).unwrap();
        assert_eq!(data, exe.join("data"));
        assert!(data.is_dir());
        // The environment still wins over the game folder.
        let chosen = anchored_dir(&exe, "data", Some("chosen".into()), || panic!("the environment wins"))
            .unwrap();
        assert_eq!(chosen, PathBuf::from("chosen"));
        std::fs::remove_dir_all(&exe).unwrap();
    }
}
