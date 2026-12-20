use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::settings::{self, DEFAULT, SETTINGS};

pub const GAME_EXE: &str = "game_scarlett_master.exe";
pub const CORE_DLL: &str = "julia_core.dll";
pub const LEGACY_CORE_DLL: &str = "vodka_core.dll";

/// The offline shader compiler executable (`Kind::Shaders` only). Gameplay
/// never uses it: `game_scarlett_master.exe` runs natively through
/// `julia_core.dll` and the shim DLLs.
pub const RUNTIME_EXE: &str = "shader_compiler.exe";
pub const LEGACY_RUNTIME_EXE: &str = "vodka.exe";

/// Whether `dir` holds the DLL runtime (`julia_core.dll` or legacy `vodka_core.dll`).
pub fn has_core_dll(dir: &Path) -> bool {
    [CORE_DLL, LEGACY_CORE_DLL]
        .into_iter()
        .any(|dll| dir.join(dll).is_file())
}

/// Whether `name` is the runtime executable under either name. Windows
/// resolves file names case-insensitively, so this does too.
pub fn is_runtime_exe(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        [RUNTIME_EXE, LEGACY_RUNTIME_EXE]
            .iter()
            .any(|exe| name.eq_ignore_ascii_case(exe))
    })
}

/// The runtime executable in `dir`: the current name first, then the legacy
/// one. Upgrades therefore prefer `shader_compiler.exe` while an old install
/// that only has `vodka.exe` still resolves.
pub fn runtime_exe_in(dir: &Path) -> Option<PathBuf> {
    [RUNTIME_EXE, LEGACY_RUNTIME_EXE]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Whether `path` names the title executable.
pub fn is_title_exe(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(GAME_EXE))
}

fn launcher_dir() -> Option<PathBuf> {
    env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned))
}

/// The runtime executable that actually runs for `core`. A title selection
/// resolves to `shader_compiler.exe` (or the legacy `vodka.exe`) beside it,
/// then beside the running launcher. Any other selection is returned
/// unchanged, so the CLI and custom runner names keep working.
pub fn runtime_exe(core: &Path) -> Option<PathBuf> {
    runtime_exe_from(core, launcher_dir().as_deref())
}

pub(crate) fn runtime_exe_from(core: &Path, launcher_dir: Option<&Path>) -> Option<PathBuf> {
    if !is_title_exe(core) {
        return Some(core.to_owned());
    }
    runtime_exe_in(core.parent().unwrap_or(Path::new("")))
        .or_else(|| launcher_dir.and_then(runtime_exe_in))
}

/// [`runtime_exe`] verified as an absolute, existing `.exe` that is not the
/// launcher. Used only when `shader_compiler.exe` itself is required
/// (offline shader compilation).
pub fn checked_runtime_exe(core: &Path) -> Result<PathBuf> {
    checked_runtime_exe_from(core, launcher_dir().as_deref())
}

pub(crate) fn checked_runtime_exe_from(
    core: &Path,
    launcher_dir: Option<&Path>,
) -> Result<PathBuf> {
    let runtime = runtime_exe_from(core, launcher_dir).with_context(|| {
        format!(
            "{RUNTIME_EXE} was not found beside {GAME_EXE} or in the launcher folder. It is only needed for offline shader compilation."
        )
    })?;
    ensure!(
        absolute(&runtime)?.is_file()
            && runtime
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
        "Check the JULIA-NG core in Settings → Folders."
    );
    validate_runner_target(&runtime)?;
    Ok(runtime)
}

/// Resolves the JULIA-NG installation root (where runtime DLLs, `shader-replace`,
/// `D3D12`, optional upscaler runtimes, and `mods` live) without requiring
/// `shader_compiler.exe` when the DLL runtime (`julia_core.dll`) is present.
pub fn runtime_root(core: &Path) -> Result<PathBuf> {
    runtime_root_from(core, launcher_dir().as_deref())
}

pub(crate) fn runtime_root_from(core: &Path, launcher_dir: Option<&Path>) -> Result<PathBuf> {
    ensure!(
        absolute(core)?.is_file()
            && core
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
        "Check the JULIA-NG core in Settings → Folders."
    );
    validate_runner_target(core)?;
    let core_parent = core
        .parent()
        .context("The JULIA-NG runtime needs a parent directory")?;
    if !is_title_exe(core) {
        return Ok(core_parent.to_owned());
    }
    // When `core` is `game_scarlett_master.exe`, prefer the launcher folder if
    // it holds the runtime installation (DLLs or shader_compiler.exe), otherwise
    // the title's own folder when `julia_core.dll` (or `shader_compiler.exe`) is
    // beside the title. The folder chosen here also anchors `mods`,
    // `shader-replace` and the other install folders, so it stays the
    // installation folder whenever that has a runtime.
    if runtime_exe_in(core_parent).is_some() {
        return Ok(core_parent.to_owned());
    }
    if let Some(dir) = launcher_dir
        && (has_core_dll(dir) || runtime_exe_in(dir).is_some())
    {
        return Ok(dir.to_owned());
    }
    if has_core_dll(core_parent) {
        return Ok(core_parent.to_owned());
    }
    anyhow::bail!(
        "{CORE_DLL} was not found beside {GAME_EXE} or in the launcher folder. Extract the full julia-ng-win64.zip archive."
    )
}

pub const THEME_TOKENS: &[&str] = &[
    "bg",
    "bg-elevated",
    "surface",
    "surface-hover",
    "border",
    "border-strong",
    "fg",
    "fg-muted",
    "fg-subtle",
    "accent",
    "accent-fg",
    "ok",
    "warn",
    "danger",
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Paths {
    pub game_dir: PathBuf,
    pub larp_exe: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub bindings: PathBuf,
    pub shader_replace: PathBuf,
    /// Extra mods folder (`LARP_MODS_DIR`), searched before `mods` beside shader_compiler.exe.
    pub mods_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayStationInput {
    #[default]
    Auto,
    Native,
    Sdl,
}

// Read the old checkbox only when the new selection is absent. A serde
// alias would reject configs containing both keys as a duplicate field.
mod ds_input {
    use super::PlayStationInput;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PlayStationInput, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct SavedInput {
            ds_input: Option<PlayStationInput>,
            #[serde(default)]
            ds_prefer_native: bool,
        }
        let saved = SavedInput::deserialize(deserializer)?;
        Ok(saved.ds_input.unwrap_or(if saved.ds_prefer_native {
            PlayStationInput::Native
        } else {
            PlayStationInput::Auto
        }))
    }

    pub fn serialize<S: Serializer>(mode: &PlayStationInput, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map([("dsInput", mode)])
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LaunchOptions {
    pub console: String,
    pub resolution: String,
    pub skip_intro: bool,
    pub stream_budget: Option<u64>,
    pub card_budget: Option<u64>,
    pub kept_mips_mb: Option<u64>,
    pub ultimate_edition: bool,
    pub vice_city_pack: bool,
    pub dlss_preset: String,
    pub dlss_int8: String,
    pub rt: String,
    pub mip_bias: Option<f32>,
    /// Zero lets the runtime choose based on the available CPU threads.
    pub subrender_workers: u8,
    pub lazy_pipelines: bool,
    pub prepare_mode: String,
    pub perf_overlay: bool,
    pub hide_pipeline_banner: bool,
    pub auto_minimize: bool,
    pub game_language: String,
    pub ultrawide: bool,
    pub disable_native_mods: bool,
    pub allow_tearing: bool,
    pub vsync: bool,
    /// Move the upscaler render scale to keep the frame rate
    /// (`LARP_DYN_PERF=1`, [`crate::dynperf`] in the runtime).
    pub dynamic_scale: bool,
    pub async_compute: bool,
    /// Keep the shader cache in the VFS pack. Off writes the legacy entry files
    /// (`LARP_VFS=0`); the runtime's default is the pack.
    pub vfs_cache: bool,
    pub weather_fix: bool,
    /// Restore missing rainfall during free roam.
    pub rain_fix: bool,
    pub gpu_crash_diagnostics: bool,
    #[serde(flatten, with = "ds_input")]
    pub ds_input: PlayStationInput,
    pub ds_triggers: bool,
    pub ds_trigger_strength: String,
    pub ds_lightbar: String,
    pub ds_haptics: bool,
    pub dstorage_cache_gb: Option<u64>,
    pub use_mfg_unlocker: bool,
    pub mfg_unlocker: PathBuf,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            console: "series-s".into(),
            resolution: DEFAULT.into(),
            skip_intro: true,
            stream_budget: None,
            card_budget: None,
            kept_mips_mb: None,
            ultimate_edition: false,
            vice_city_pack: false,
            dlss_preset: DEFAULT.into(),
            dlss_int8: "off".into(),
            rt: "hardware".into(),
            mip_bias: None,
            subrender_workers: 0,
            lazy_pipelines: false,
            prepare_mode: "full".into(),
            perf_overlay: false,
            hide_pipeline_banner: false,
            auto_minimize: true,
            game_language: "auto".into(),
            ultrawide: false,
            disable_native_mods: false,
            allow_tearing: true,
            vsync: false,
            dynamic_scale: false,
            async_compute: true,
            vfs_cache: true,
            weather_fix: false,
            rain_fix: false,
            gpu_crash_diagnostics: false,
            ds_input: PlayStationInput::Auto,
            ds_triggers: true,
            ds_trigger_strength: "strong".into(),
            ds_lightbar: "dynamic".into(),
            ds_haptics: true,
            dstorage_cache_gb: None,
            use_mfg_unlocker: true,
            mfg_unlocker: PathBuf::new(),
        }
    }
}

impl LaunchOptions {
    /// Completely clears `MFG-Unlocker` state on hardware where the feature is
    /// forbidden (such as Intel GPUs, `0x8086`).
    pub fn disable_mfg_unlocker(&mut self) {
        self.use_mfg_unlocker = false;
        self.mfg_unlocker.clear();
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum XboxMode {
    #[default]
    Local,
    Microsoft,
}

impl XboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Microsoft => "microsoft",
        }
    }
}

/// The local Xbox identity. Tokens are never stored here: the optional
/// Microsoft session lives in the Windows Credential Manager.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Xbox {
    pub mode: XboxMode,
    /// Empty selects the default profile ("Player").
    pub gamertag: String,
    /// Empty derives the XUID from the gamertag in the runtime.
    pub xuid: String,
    /// Empty derives it from the XUID (or the gamertag).
    pub profile_id: String,
    /// The user's own Microsoft OAuth application id. Never a secret.
    pub client_id: String,
}

impl Xbox {
    /// Trims the values the runtime also trims, without changing their meaning.
    pub fn normalized(mut self) -> Self {
        self.gamertag = self.gamertag.trim().to_owned();
        self.xuid = self.xuid.trim().to_owned();
        self.profile_id = self.profile_id.trim().to_owned();
        self.client_id = self.client_id.trim().to_owned();
        self
    }

    pub fn validate(&self) -> Result<()> {
        crate::xbox::effective_profile(self)?;
        let client_id = self.client_id.trim();
        ensure!(
            !client_id.chars().any(|c| c.is_control() || c.is_whitespace()),
            "The Microsoft client ID cannot contain spaces or control characters"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Theme {
    pub preset: String,
    pub colors: settings::Values,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            preset: "ember".into(),
            colors: Default::default(),
        }
    }
}

pub(crate) use crate::platform::system_language;
fn default_language() -> String {
    "auto".into()
}

pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "auto", "ar", "en", "zh-CN", "zh-TW", "es", "pt-BR", "fr", "de", "ru", "it", "pl", "tr", "ja", "ko",
];

pub const SUPPORTED_GAME_LANGUAGES: &[&str] = &[
    "auto", "en-US", "fr-FR", "de-DE", "it-IT", "es-ES", "es-MX", "pt-BR", "pt-PT", "ru-RU",
    "pl-PL", "ko-KR", "zh-CN", "zh-TW",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Config {
    #[cfg(target_os = "linux")]
    pub(crate) linux: crate::platform::Options,
    pub paths: Paths,
    pub launch: LaunchOptions,
    pub xbox: Xbox,
    pub theme: Theme,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(rename = "rememberWindowState")]
    pub remember_window_state: bool,
    /// The conservative hardware profile was applied once
    /// ([`crate::profile`]); it is never applied again over the player's own
    /// choices, even if the hardware changes.
    #[serde(rename = "autoProfile")]
    pub auto_profile: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            linux: Default::default(),
            paths: Paths::default(),
            launch: LaunchOptions::default(),
            xbox: Xbox::default(),
            theme: Theme::default(),
            language: default_language(),
            remember_window_state: true,
            auto_profile: false,
        }
    }
}

impl Config {
    pub fn initial(base: &Path) -> Self {
        crate::platform::initial(base)
    }

    /// Read saved settings without migrating anything. Updates use this while they
    /// own settings, and window restoration uses it before bootstrap takes the lock.
    pub fn read_saved(base: &Path) -> Result<Option<Self>> {
        let path = base.join("launcher-config.json");
        match fs::read(&path) {
            Ok(bytes) => {
                // serde_json rejects a UTF-8 byte order mark, which Windows editors add.
                let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
                serde_json::from_slice(json)
                    .map(Some)
                    .with_context(|| format!("Reading {}", path.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("Opening {}", path.display())),
        }
    }

    pub fn load(base: &Path) -> Result<Self> {
        match Self::read_saved(base)? {
            Some(mut config) => {
                #[cfg(target_os = "linux")]
                crate::platform::Environment::capture().populate(&mut config)?;
                let beside = env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(Path::to_owned));
                let mut dirty = crate::platform::migrate_core(&mut config.paths, beside.as_deref());
                let workers = config.launch.subrender_workers;
                if workers != 0 && !(5..=8).contains(&workers) {
                    config.launch.subrender_workers = workers.clamp(5, 8);
                    dirty = true;
                }
                if config.launch.rt != "hardware" {
                    config.launch.rt = "hardware".into();
                    dirty = true;
                }
                if !SUPPORTED_LANGUAGES.contains(&config.language.as_str()) {
                    config.language = default_language();
                    dirty = true;
                }
                if !SUPPORTED_GAME_LANGUAGES.contains(&config.launch.game_language.as_str()) {
                    config.launch.game_language = "auto".into();
                    dirty = true;
                }
                if dirty {
                    let _ = config.save(base);
                }
                Ok(config)
            }
            None => {
                crate::platform::ready(base)?;
                Ok(Self::initial(base))
            },
        }
    }

    pub fn save(&self, base: &Path) -> Result<()> {
        self.validate()?;
        #[cfg(target_os = "linux")]
        let saved = &crate::platform::for_storage(self);
        #[cfg(windows)]
        let saved = self;
        let mut bytes = serde_json::to_vec_pretty(saved)?;
        bytes.push(b'\n');
        settings::atomic_write(&base.join("launcher-config.json"), &bytes)
    }

    pub fn validate(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        self.linux.overrides()?;
        let options = &self.launch;
        ensure!(
            matches!(options.console.as_str(), "series-x" | "series-s"),
            "Choose a console"
        );
        ensure!(
            options.resolution == DEFAULT
                || SETTINGS.iter().any(|def| {
                    def.key == "resolution"
                        && def
                            .choices
                            .iter()
                            .any(|choice| choice.text == options.resolution)
                }),
            "Choose a supported resolution"
        );
        ensure!(
            matches!(
                options.dlss_preset.as_str(),
                "default" | "M" | "L" | "K" | "J" | "E" | "D" | "C" | "B" | "A"
            ),
            "Choose a supported DLSS preset"
        );
        ensure!(
            matches!(
                options.dlss_int8.as_str(),
                "off"
                    | "auto-precision"
                    | "auto-performance"
                    | "m-int8"
                    | "m-perf"
                    | "l-int8"
                    | "l-perf"
            ),
            "Choose a supported DLSS INT8 mode"
        );
        ensure!(
            matches!(options.rt.as_str(), "hardware" | "off"),
            "Choose a ray tracing mode"
        );
        ensure!(
            SUPPORTED_LANGUAGES.contains(&self.language.as_str()),
            "Choose a supported launcher language"
        );
        ensure!(
            SUPPORTED_GAME_LANGUAGES.contains(&options.game_language.as_str()),
            "Choose a supported game language"
        );
        ensure!(
            options.mip_bias.is_none_or(f32::is_finite),
            "Mip bias must be a finite number"
        );
        ensure!(
            matches!(options.prepare_mode.as_str(), "full" | "balanced" | "fast"),
            "Choose a supported shader preparation mode"
        );
        ensure!(
            matches!(options.subrender_workers, 0 | 5..=8),
            "Choose Auto to match your CPU or select 5 to 8 rendering threads."
        );
        for (label, value) in [
            ("Stream budget", options.stream_budget),
            ("Card budget", options.card_budget),
        ] {
            ensure!(
                value.is_none_or(|amount| (1..=(u64::MAX >> 20)).contains(&amount)),
                "{label} must be a positive number of MB"
            );
        }
        ensure!(
            options
                .dstorage_cache_gb
                .is_none_or(|amount| amount <= (u64::MAX >> 30)),
            "DirectStorage cache cap is too large"
        );
        ensure!(
            matches!(
                self.theme.preset.as_str(),
                "ember" | "obsidian" | "paper" | "zinc" | "chalk" | "underground"
            ),
            "Unknown theme"
        );
        self.xbox.validate()?;
        for (key, value) in &self.theme.colors {
            let digits = value.strip_prefix('#').unwrap_or("");
            ensure!(
                THEME_TOKENS.contains(&key.as_str())
                    && digits.len() == 6
                    && digits.bytes().all(|digit| digit.is_ascii_hexdigit()),
                "Invalid theme color {key}"
            );
        }
        Ok(())
    }
}

pub fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "Choose an absolute path");
    // Keep the user-facing Windows path syntax for arguments and environment variables.
    Ok(path.to_owned())
}

fn is_in_source_tree(path: &Path) -> bool {
    path.ancestors().any(|dir| dir.join(".larp-root").is_file())
}

pub fn writable_dir(path: &Path) -> Result<PathBuf> {
    let path = absolute(path)?;
    let parent = path
        .ancestors()
        .find(|dir| dir.exists())
        .context("This drive does not exist")?;
    let resolved = parent.canonicalize()?;
    ensure!(resolved.is_dir(), "{} is a file", parent.display());
    ensure!(
        !is_in_source_tree(&resolved),
        "Choose a folder outside the LARP source tree"
    );
    Ok(path)
}

pub fn data_dir(path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.as_os_str().is_empty(),
        "Choose the data directory in Settings → Folders first."
    );
    let dir = writable_dir(path)?;
    writable_dir(&dir.join("7952987A"))?;
    Ok(dir)
}

/// A custom runner may have any name, including in the title directory.
/// Check both the saved name and the file it points at before launching (#1456).
/// The title executable is a valid core selection; only the launcher itself is
/// rejected.
pub fn validate_runner_target(path: &Path) -> Result<()> {
    let resolved = path.canonicalize().ok();
    check_runner_names(path, resolved.as_deref())
}

fn check_runner_names(path: &Path, resolved: Option<&Path>) -> Result<()> {
    const LAUNCHER: &str =
        "That is the launcher itself. Check the JULIA-NG core in Settings → Folders.";
    for candidate in std::iter::once(path).chain(resolved) {
        if let Some(name) = candidate.file_name() {
            ensure!(
                !name.eq_ignore_ascii_case("julia-launcher.exe")
                    && !name.eq_ignore_ascii_case("JULIA-NG-Launcher.exe")
                    && !name.eq_ignore_ascii_case("vodka-launcher.exe")
                    && !name.eq_ignore_ascii_case("VODKA-Launcher.exe")
                    && !name.eq_ignore_ascii_case("larp-launcher.exe"),
                LAUNCHER
            );
        }
    }
    if let Some(given) = resolved
        && let Ok(current) = env::current_exe().and_then(|p| p.canonicalize())
    {
        ensure!(given != current, LAUNCHER);
    }
    Ok(())
}

pub fn validate_path(key: &str, path: &Path) -> Result<()> {
    match key {
        "gameDir" => {
            ensure!(
                absolute(path)?.join(GAME_EXE).is_file(),
                "Select the folder containing {GAME_EXE}"
            );
        }
        "larpExe" => {
            // The title runs natively via `julia_core.dll` (and its shims);
            // `shader_compiler.exe` is never required to validate or start gameplay.
            runtime_root(path)?;
        }
        "dataDir" => {
            data_dir(path)?;
        }
        "cacheDir" => {
            writable_dir(path)?;
        }
        "modsDir" => {
            ensure!(
                path.as_os_str().is_empty() || absolute(path)?.is_dir(),
                "Select a mods folder"
            );
        }
        "shaderReplace" => {
            ensure!(
                path.as_os_str().is_empty() || absolute(path)?.is_dir(),
                "Select a shader replacement folder"
            );
        }
        "bindings" | "mfgUnlocker" => {
            let ext = if key == "bindings" { "ini" } else { "dll" };
            ensure!(
                path.as_os_str().is_empty()
                    || (absolute(path)?.is_file()
                        && path
                            .extension()
                            .is_some_and(|given| given.eq_ignore_ascii_case(ext))),
                "Select an existing .{ext} file"
            );
        }
        _ => anyhow::bail!("Unknown path field"),
    }
    Ok(())
}

#[cfg(any(windows,test))]
pub fn migrate_core_exe(paths: &mut Paths, beside: Option<&Path>) -> bool {
    // An update installs shader_compiler.exe beside a saved legacy vodka.exe.
    // Follow the current name so the launcher runs the new runtime.
    if paths
        .larp_exe
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(LEGACY_RUNTIME_EXE))
        && let Some(parent) = paths.larp_exe.parent()
        && parent.join(RUNTIME_EXE).is_file()
    {
        paths.larp_exe = parent.join(RUNTIME_EXE);
        return true;
    }
    let is_legacy_name = paths
        .larp_exe
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("larp.exe"));
    if is_legacy_name
        && let Some(parent) = paths.larp_exe.parent()
        && let Some(sibling) = runtime_exe_in(parent)
    {
        paths.larp_exe = sibling;
        return true;
    }
    if (paths.larp_exe.as_os_str().is_empty() || !paths.larp_exe.is_file())
        && let Some(dir) = beside
        && let Some(beside_runtime) = runtime_exe_in(dir)
    {
        paths.larp_exe = beside_runtime;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_check_uses_both_selected_and_resolved_names() {
        let alias = Path::new("custom-runner.exe");
        let game = Path::new(GAME_EXE);
        let launcher = Path::new("JULIA-NG-Launcher.exe");
        // The title is a valid core selection; the launcher never is.
        assert!(check_runner_names(alias, Some(game)).is_ok());
        assert!(check_runner_names(game, Some(alias)).is_ok());
        assert!(check_runner_names(alias, Some(launcher)).is_err());
        assert!(check_runner_names(launcher, None).is_err());
        for runtime in ["shader_compiler.exe", "vodka.exe"] {
            assert!(check_runner_names(alias, Some(Path::new(runtime))).is_ok());
        }
    }

    #[test]
    fn title_selection_resolves_to_the_runtime_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let title = dir.path().join(GAME_EXE);
        fs::write(&title, b"title").unwrap();
        for runtime in ["shader_compiler.exe", "vodka.exe"] {
            let exe = dir.path().join(runtime);
            fs::write(&exe, b"runner").unwrap();
            assert_eq!(runtime_exe_from(&title, None), Some(exe.clone()));
            validate_path("larpExe", &title).unwrap();
            fs::remove_file(&exe).unwrap();
        }
    }

    #[test]
    fn the_current_runtime_name_wins_over_the_legacy_one() {
        let dir = tempfile::tempdir().unwrap();
        let title = dir.path().join(GAME_EXE);
        fs::write(&title, b"title").unwrap();
        fs::write(dir.path().join("vodka.exe"), b"legacy").unwrap();
        let current = dir.path().join("shader_compiler.exe");
        fs::write(&current, b"current").unwrap();
        assert_eq!(runtime_exe_from(&title, None), Some(current));
    }

    #[test]
    fn title_selection_falls_back_to_the_launchers_runtime() {
        let title_dir = tempfile::tempdir().unwrap();
        let launcher_dir = tempfile::tempdir().unwrap();
        let title = title_dir.path().join(GAME_EXE);
        let launcher_julia = launcher_dir.path().join("vodka.exe");
        fs::write(&title, b"title").unwrap();
        fs::write(&launcher_julia, b"runner").unwrap();
        assert_eq!(
            runtime_exe_from(&title, Some(launcher_dir.path())),
            Some(launcher_julia)
        );
        // The current name wins over the legacy one in the launcher folder.
        let launcher_current = launcher_dir.path().join("shader_compiler.exe");
        fs::write(&launcher_current, b"runner").unwrap();
        assert_eq!(
            runtime_exe_from(&title, Some(launcher_dir.path())),
            Some(launcher_current)
        );
        // A runtime beside the title still wins over the launcher's copy.
        let sibling = title_dir.path().join("vodka.exe");
        fs::write(&sibling, b"sibling").unwrap();
        assert_eq!(
            runtime_exe_from(&title, Some(launcher_dir.path())),
            Some(sibling)
        );
    }

    #[test]
    fn title_without_any_runtime_points_at_both_locations() {
        let title_dir = tempfile::tempdir().unwrap();
        let launcher_dir = tempfile::tempdir().unwrap();
        let title = title_dir.path().join(GAME_EXE);
        fs::write(&title, b"title").unwrap();
        let error = checked_runtime_exe_from(&title, Some(launcher_dir.path()))
            .unwrap_err()
            .to_string();
        assert!(error.contains(GAME_EXE), "{error}");
        assert!(error.contains("launcher folder"), "{error}");
        assert!(error.contains("shader_compiler.exe"), "{error}");
    }

    #[test]
    fn title_without_runtime_reports_the_missing_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let title = dir.path().join(GAME_EXE);
        fs::write(&title, b"title").unwrap();
        let error = checked_runtime_exe_from(&title, Some(dir.path()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("shader_compiler.exe"), "{error}");
        assert!(error.contains("launcher folder"), "{error}");
    }

    #[test]
    fn launcher_executables_are_still_rejected_as_the_core() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["julia-launcher.exe", "larp-launcher.exe"] {
            let launcher = dir.path().join(name);
            fs::write(&launcher, b"launcher").unwrap();
            assert_eq!(runtime_exe_from(&launcher, None), Some(launcher.clone()));
            let error = validate_path("larpExe", &launcher).unwrap_err().to_string();
            assert!(error.contains("launcher itself"), "{name}: {error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn saved_and_loaded_configs_keep_the_title_selection() {
        let dir = tempfile::tempdir().unwrap();
        let title = dir.path().join(GAME_EXE);
        let runtime = dir.path().join("shader_compiler.exe");
        fs::write(&title, b"title").unwrap();
        fs::write(&runtime, b"runner").unwrap();
        let mut config = Config::default();
        config.paths.larp_exe = title.clone();
        config.save(dir.path()).unwrap();
        let loaded = Config::load(dir.path()).unwrap();
        assert_eq!(loaded.paths.larp_exe, title);
        assert_eq!(runtime_exe(&loaded.paths.larp_exe), Some(runtime));
    }

    #[test]
    fn playstation_input_migrates_the_checkbox_and_round_trips_one_choice() {
        use PlayStationInput::{Auto, Native, Sdl};
        for (json, expected) in [
            (r#"{}"#, Auto),
            (r#"{"launch":{}}"#, Auto),
            (r#"{"launch":{"dsPreferNative":false}}"#, Auto),
            (r#"{"launch":{"dsPreferNative":true}}"#, Native),
            (r#"{"launch":{"dsPreferNative":true,"dsInput":"sdl"}}"#, Sdl),
            (r#"{"launch":{"dsInput":"auto","dsPreferNative":true}}"#, Auto),
        ] {
            let config: Config = serde_json::from_str(json).unwrap();
            assert_eq!(config.launch.ds_input, expected);
        }
        let mut config = Config::default();
        config.launch.ds_triggers = false;
        config.launch.ds_haptics = false;
        config.launch.ds_trigger_strength = "weak".into();
        config.launch.ds_lightbar = "amber".into();
        for (mode, value) in [(Native, "native"), (Sdl, "sdl"), (Auto, "auto")] {
            config.launch.ds_input = mode;
            config.validate().unwrap();
            let saved = serde_json::to_value(&config).unwrap();
            assert_eq!(saved["launch"]["dsInput"], value);
            assert!(saved["launch"].get("dsPreferNative").is_none());
            assert_eq!(serde_json::from_value::<Config>(saved).unwrap(), config);
        }
    }

    #[test]
    fn xbox_settings_default_for_old_configs_and_round_trip() {
        let config: Config = serde_json::from_str(r#"{"launch": {"console": "series-x"}}"#).unwrap();
        assert_eq!(config.xbox, Xbox::default());
        assert_eq!(config.xbox.mode, XboxMode::Local);

        let mut config = Config::default();
        config.xbox = Xbox {
            mode: XboxMode::Microsoft,
            gamertag: "SaveTester".into(),
            xuid: "0x1234".into(),
            profile_id: "local-a".into(),
            client_id: "00000000-0000-0000-0000-000000000000".into(),
        };
        config.validate().unwrap();
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["xbox"]["mode"], "microsoft");
        assert_eq!(saved["xbox"]["gamertag"], "SaveTester");
        assert_eq!(saved["xbox"]["xuid"], "0x1234");
        assert_eq!(saved["xbox"]["profileId"], "local-a");
        assert_eq!(
            saved["xbox"]["clientId"],
            "00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(serde_json::from_value::<Config>(saved).unwrap(), config);
    }

    #[test]
    fn xbox_profiles_are_validated_like_the_runtime() {
        let mut config = Config::default();
        let longest = "A".repeat(15);
        for (gamertag, xuid) in [
            ("", ""),
            ("Player", ""),
            ("Player", "0x0009000000000001"),
            ("Save Tester", "4660"),
            (longest.as_str(), ""),
        ] {
            config.xbox.gamertag = gamertag.into();
            config.xbox.xuid = xuid.into();
            config.validate().unwrap();
        }
        let too_long = "A".repeat(16);
        for (gamertag, xuid) in [
            (too_long.as_str(), ""),
            ("1Player", ""),
            ("Play_er", ""),
            ("Two  Spaces", ""),
            ("Player", "0"),
            ("Player", "0x0"),
            ("Player", "nope"),
        ] {
            config.xbox.gamertag = gamertag.into();
            config.xbox.xuid = xuid.into();
            assert!(config.validate().is_err(), "{gamertag:?} {xuid:?}");
        }
        config.xbox.gamertag = "Player".into();
        config.xbox.xuid.clear();
        config.xbox.client_id = "has space".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn old_configs_keep_full_preparation_and_modes_round_trip() {
        let mut config: Config = serde_json::from_str(r#"{"launch": {"lazyPipelines": true}}"#).unwrap();
        assert_eq!(config.launch.prepare_mode, "full");
        for mode in ["fast", "balanced", "full"] {
            config.launch.prepare_mode = mode.into();
            config.validate().unwrap();
            let saved = serde_json::to_value(&config).unwrap();
            assert_eq!(saved["launch"]["prepareMode"], mode);
            let restored = serde_json::from_value::<Config>(saved).unwrap();
            assert_eq!(restored.launch.prepare_mode, mode);
            assert!(restored.launch.lazy_pipelines);
        }
        config.launch.prepare_mode = "unsupported".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn dlss_int8_defaults_to_off_and_validates_modes() {
        let mut config: Config =
            serde_json::from_str(r#"{"launch": {"dlssPreset": "K"}}"#).unwrap();
        assert_eq!(config.launch.dlss_int8, "off");
        for mode in [
            "off",
            "auto-precision",
            "auto-performance",
            "m-int8",
            "m-perf",
            "l-int8",
            "l-perf",
        ] {
            config.launch.dlss_int8 = mode.into();
            config.validate().unwrap();
        }
        config.launch.dlss_int8 = "unsupported".into();
        assert_eq!(
            config.validate().unwrap_err().to_string(),
            "Choose a supported DLSS INT8 mode"
        );
    }

    #[test]
    fn launcher_language_follows_windows_unless_explicitly_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-config.json");
        for (json, expected) in [
            ("{}", "auto"),
            (r#"{"language":"en"}"#, "en"),
            (r#"{"language":"ar"}"#, "ar"),
            (r#"{"language":"ja"}"#, "ja"),
            (r#"{"language":"unknown"}"#, "auto"),
        ] {
            fs::write(&path, json).unwrap();
            let config = Config::load(dir.path()).unwrap();
            assert_eq!(config.language, expected);
            assert_eq!(config.launch.game_language, "auto");
            config.validate().unwrap();
        }
    }

    #[test]
    fn loads_a_config_saved_with_a_utf8_bom() {
        // Windows PowerShell and older Notepad write UTF-8 with a byte order mark.
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("launcher-config.json"),
            "\u{feff}{\"language\":\"de\",\"launch\":{\"console\":\"series-x\"}}",
        )
        .unwrap();
        let loaded = Config::load(dir.path()).unwrap();
        assert_eq!(loaded.language, "de");
        assert_eq!(loaded.launch.console, "series-x");
    }

    #[test]
    fn migrates_legacy_rt_off_to_hardware() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("launcher-config.json"),
            r#"{"launch": {"rt": "off"}}"#,
        )
        .unwrap();
        let loaded = Config::load(dir.path()).unwrap();
        assert_eq!(loaded.launch.rt, "hardware");
    }

    #[test]
    fn migrates_legacy_larp_exe_to_the_runtime_preferring_the_current_name() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("larp.exe");
        let julia = dir.path().join("vodka.exe");
        fs::write(&legacy, b"old").unwrap();
        fs::write(&julia, b"legacy").unwrap();
        let mut paths = Paths {
            larp_exe: legacy.clone(),
            ..Paths::default()
        };
        assert!(migrate_core_exe(&mut paths, None));
        assert_eq!(paths.larp_exe, julia);

        let current = dir.path().join("shader_compiler.exe");
        fs::write(&current, b"current").unwrap();
        paths.larp_exe = legacy;
        assert!(migrate_core_exe(&mut paths, None));
        assert_eq!(paths.larp_exe, current);
    }

    #[test]
    fn migrates_a_saved_legacy_runtime_to_the_current_name_when_both_exist() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("vodka.exe");
        let current = dir.path().join("shader_compiler.exe");
        fs::write(&legacy, b"legacy").unwrap();
        let mut paths = Paths {
            larp_exe: legacy,
            ..Paths::default()
        };
        assert!(!migrate_core_exe(&mut paths, None));
        fs::write(&current, b"current").unwrap();
        assert!(migrate_core_exe(&mut paths, None));
        assert_eq!(paths.larp_exe, current);
        assert!(!migrate_core_exe(&mut paths, None));
    }

    #[test]
    fn config_round_trips_paths_launch_and_palette() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::initial(dir.path());
        config.launch.resolution = "2560x1440".into();
        config.launch.card_budget = Some(6144);
        config.theme.preset = "paper".into();
        config
            .theme
            .colors
            .insert("accent".into(), "#333333".into());
        config.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), config);
        config
            .theme
            .colors
            .insert("accent".into(), "#xyzxyz".into());
        assert!(config.save(dir.path()).is_err());
        assert_eq!(
            Config::load(dir.path()).unwrap().theme.colors["accent"],
            "#333333"
        );
    }

    #[cfg(windows)]
    #[test]
    fn existing_subdir_finds_portable_folders_only_when_present() {
        let install = tempfile::tempdir().unwrap();
        fs::create_dir(install.path().join("cache")).unwrap();
        fs::write(install.path().join("data"), b"").unwrap();

        assert_eq!(
            crate::platform::existing_subdir(install.path(), "cache"),
            Some(install.path().join("cache"))
        );
        assert_eq!(
            crate::platform::existing_subdir(install.path(), "data"),
            None,
            "a file is not a folder"
        );
        assert_eq!(crate::platform::existing_subdir(install.path(), "missing"), None);
        assert_eq!(
            crate::platform::existing_subdir(Path::new(""), "src"),
            None,
            "an unset directory never resolves against the working directory"
        );
    }
}
