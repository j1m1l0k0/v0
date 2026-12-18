//! Pure `server.toml` generation, direct-connect parsing, safe Online-Only DLL staging,
//! `menyooStuff/auto_join.json` serialization, and universal DirectX 12 runner launching.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Standard Windows PE Optional Header `Subsystem` value (`IMAGE_SUBSYSTEM_XBOX = 14`) used to
/// detect console executables that cannot be launched directly as native Windows processes.
const PE_SUBSYSTEM_CONSOLE_XBOX: u16 = 14;

/// Inspects a PE file's header (first 4 KiB only) and returns `true` when it targets the console
/// subsystem (`IMAGE_SUBSYSTEM_XBOX == 14`) rather than native Windows Desktop (`GUI`/`CUI`).
pub fn is_console_pe_binary(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 4096];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    if n < 0x40 || &buf[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([buf[0x3C], buf[0x3D], buf[0x3E], buf[0x3F]]) as usize;
    let opt_off = pe_off.saturating_add(24);
    let subsys_off = opt_off.saturating_add(68);
    if subsys_off + 2 > n || &buf[pe_off..pe_off + 4] != b"PE\0\0" {
        return false;
    }
    let magic = u16::from_le_bytes([buf[opt_off], buf[opt_off + 1]]);
    if magic != 0x010B && magic != 0x020B {
        return false;
    }
    let subsystem = u16::from_le_bytes([buf[subsys_off], buf[subsys_off + 1]]);
    subsystem == PE_SUBSYSTEM_CONSOLE_XBOX
}

use anyhow::{Context, bail};
use menyoo_mp_proto::RoomCode;

use crate::model::{
    AutoJoinPayload, DllInstallMode, HostServerConfig, LauncherProfile, ServerEntry,
};

/// Result of parsing the `Direct Connect` input box (`IP:Port` or 6-char room code).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectConnectTarget {
    RoomCode { code: String, password: String },
    IpPort { address: String, password: String },
}

/// Parses a user's direct-connect string (`"1.2.3.4:27025"`, `"ABC-7K9"`, `"ABC-7K9:secret"`,
/// `"myhost:27025"`, or `"[2001:db8::1]:27025"`).
pub fn parse_direct_connect(raw: &str, fallback_password: &str) -> Result<DirectConnectTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an IP:Port or 6-character room code.".to_owned());
    }
    // `v4.2.9` (`P2-3`): Check IPv6 brackets/multi-colon, dotted hostnames/IPv4s, and `host:port`
    // BEFORE Crockford room-code parsing so 6-char hostnames (e.g. `srv123:27025` or `ab.cd`)
    // are never misparsed as room codes!
    let looks_like_ip_or_domain =
        trimmed.contains('.') || trimmed.starts_with('[') || trimmed.matches(':').count() > 1;
    if !looks_like_ip_or_domain {
        if let Some((left, right)) = trimmed.split_once(':') {
            let left_t = left.trim();
            let right_t = right.trim();
            let is_numeric_host_port =
                !left_t.contains('-') && right_t.parse::<u16>().is_ok_and(|p| p > 0);
            if !is_numeric_host_port
                && let Some(rc) = RoomCode::parse(left_t)
            {
                let pw = if !right_t.is_empty() {
                    right_t.to_owned()
                } else {
                    fallback_password.trim().to_owned()
                };
                return Ok(DirectConnectTarget::RoomCode {
                    code: rc.format_string(),
                    password: pw,
                });
            }
        } else if let Some(rc) = RoomCode::parse(trimmed) {
            return Ok(DirectConnectTarget::RoomCode {
                code: rc.format_string(),
                password: fallback_password.trim().to_owned(),
            });
        }
    }
    // Otherwise treat as `host:port` (or bare host/IP defaulting to `:27025`).
    let has_port = if trimmed.starts_with('[') {
        trimmed.contains("]:")
    } else {
        trimmed.rfind(':').is_some_and(|idx| {
            trimmed[idx + 1..]
                .parse::<u16>()
                .is_ok_and(|p| p > 0)
        })
    };
    let address = if has_port {
        trimmed.to_owned()
    } else if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:27025")
    } else {
        format!("{trimmed}:27025")
    };
    Ok(DirectConnectTarget::IpPort {
        address,
        password: fallback_password.trim().to_owned(),
    })
}

/// Escapes a string safely as a TOML basic string literal (`"..."`).
pub fn toml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Resolves the target `server.toml` path relative to `server_exe_path`'s parent directory
/// (matching `HostProcessManager::start`) unless `server_toml_path` is already absolute.
pub fn resolve_server_toml_path(cfg: &HostServerConfig) -> PathBuf {
    let exe = crate::host_proc::HostProcessManager::resolve_server_exe(&cfg.server_exe_path);
    let work_dir = exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let raw_toml = cfg.server_toml_path.trim();
    let p = PathBuf::from(if raw_toml.is_empty() {
        "server.toml"
    } else {
        raw_toml
    });
    if p.is_absolute() {
        p
    } else {
        work_dir.join(p)
    }
}

/// Generates a clean, valid `server.toml` compatible with `crates/menyoo-server`.
pub fn generate_server_toml(cfg: &HostServerConfig) -> String {
    let tags: String = cfg
        .tags
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    let relays: Vec<String> = if cfg.register_master_list {
        cfg.master_relays
            .iter()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .map(toml_escape)
            .collect()
    } else {
        Vec::new()
    };
    let admins: Vec<String> = cfg
        .admins
        .split([',', ';', '\n', '\r'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(toml_escape)
        .collect();
    let max_players = cfg.max_players.clamp(2, 64);
    let autosave = cfg.autosave_secs.max(10);
    let mut out = String::with_capacity(640);
    out.push_str("# Generated by Menyoo Online Launcher\n");
    out.push_str(&format!("name = {}\n", toml_escape(cfg.name.trim())));
    out.push_str(&format!(
        "description = {}\n",
        toml_escape(cfg.description.trim())
    ));
    out.push_str(&format!("tags = {}\n", toml_escape(&tags)));
    out.push_str(&format!(
        "bind_addr = {}\n",
        toml_escape(cfg.bind_addr.trim())
    ));
    if !cfg.public_addr.trim().is_empty() {
        out.push_str(&format!(
            "public_addr = {}\n",
            toml_escape(cfg.public_addr.trim())
        ));
    }
    out.push_str(&format!("max_players = {max_players}\n"));
    if !cfg.password.trim().is_empty() {
        out.push_str(&format!("password = {}\n", toml_escape(cfg.password.trim())));
    }
    out.push_str(&format!("public = {}\n", cfg.register_master_list));
    out.push_str(&format!("friendly_fire = {}\n", cfg.friendly_fire));
    out.push_str(&format!(
        "fair_play_no_godmode = {}\n",
        cfg.fair_play_no_godmode
    ));
    out.push_str(&format!("admins = [{}]\n", admins.join(", ")));
    out.push_str(&format!("master_relays = [{}]\n", relays.join(", ")));
    out.push_str(&format!("db_path = {}\n", toml_escape(cfg.db_path.trim())));
    out.push_str(&format!(
        "resources_dir = {}\n",
        toml_escape(cfg.resources_dir.trim())
    ));
    out.push_str(&format!("autosave_secs = {autosave}\n"));
    out
}

/// Checks whether an existing DLL on disk is a Menyoo proxy DLL (ASCII or UTF-16LE marker) so
/// staging NEVER overwrites an unrelated third-party graphics/system DLL.
pub fn is_menyoo_proxy_dll(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    const ASCII_MARKERS: &[&[u8]] = &[
        b"MenyooDX12ProxyMarker",
        b"Menyoo DX12",
        b"Menyoo Online",
        b"menyoo_dx12_proxy",
        b"menyoo_proxy.log",
        b"menyoo_proxy_entry",
        b"menyooStuff",
    ];
    if ASCII_MARKERS
        .iter()
        .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle))
    {
        return true;
    }
    // Check UTF-16LE `VS_VERSION_INFO` strings embedded in v4.1.5+ Menyoo DLLs.
    for marker in ["Menyoo DX12", "menyoo_dx12_proxy"] {
        let utf16_marker: Vec<u8> = marker
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        if bytes
            .windows(utf16_marker.len())
            .any(|w| w == utf16_marker.as_slice())
        {
            return true;
        }
    }
    false
}

/// Searches standard locations next to `launcher_dir` for the bundled Online-Only `dxgi.dll`.
pub fn find_bundled_online_dll(launcher_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        launcher_dir.join("bins").join("online").join("dxgi.dll"),
        launcher_dir.join("online").join("dxgi.dll"),
        launcher_dir.join("dxgi.dll"),
        launcher_dir
            .join("target")
            .join("release")
            .join("variants")
            .join("online")
            .join("dxgi.dll"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Splits a simple command-line arguments string into tokens, respecting `"..."` quotes.
pub fn split_launch_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

/// `v4.2.9` (`P1-14`): Atomically writes `contents` to `target` via sibling `.tmp` + rename so
/// the running game's 1 Hz `poll_live_auto_join_file()` NEVER observes a partially written file!
pub fn write_file_atomic(target: &Path, contents: &str) -> anyhow::Result<()> {
    let tmp_name = format!(
        ".{}.{}.tmp",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("auto_join.json"),
        std::process::id()
    );
    let tmp_path = target
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        f.write_all(contents.as_bytes())
            .with_context(|| format!("Failed to write temp file {}", tmp_path.display()))?;
        let _ = f.sync_all();
    }
    if let Err(first_err) = std::fs::rename(&tmp_path, target) {
        std::thread::sleep(std::time::Duration::from_millis(15));
        if let Err(_second_err) = std::fs::rename(&tmp_path, target) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(first_err)
                .with_context(|| format!("Failed to atomically rename into {}", target.display()));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct StagedJoinSummary {
    pub auto_join_path: PathBuf,
    pub staged_dll_path: Option<PathBuf>,
    pub dll_note: String,
}

/// Returns `true` when `dir` / `exe_path` looks like a desktop game launcher front-end root
/// (PyInstaller `_internal\`, WebView2 `WebView2Loader.dll`, Electron `resources\app.asar`,
/// or a launcher `.exe` alongside an `engines\` subfolder — with NO direct `D3D12Core.dll`
/// engine runtime in `dir`). Placing `dxgi.dll` next to such a launcher breaks its own UI.
pub fn is_desktop_launcher_root(dir: &Path, exe_path: &Path) -> bool {
    let exe_low = exe_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let exe_is_launcher = exe_low.contains("launcher")
        || exe_low.contains("updater")
        || exe_low.contains("installer");
    let has_direct_agility = !exe_is_launcher
        && (dir.join("D3D12Core.dll").is_file()
            || dir.join("D3D12").join("D3D12Core.dll").is_file());
    if has_direct_agility {
        return false;
    }
    let has_engines = dir.join("engines").is_dir();
    let has_internal = dir.join("_internal").is_dir();
    let has_webview2 = dir.join("WebView2Loader.dll").is_file()
        || dir.join("_internal").join("WebView2Loader.dll").is_file();
    let has_electron = dir.join("resources").join("app.asar").is_file()
        || dir.join("chrome_100_percent.pak").is_file();
    if has_engines || has_internal || has_webview2 || has_electron {
        return true;
    }
    exe_is_launcher && (dir.join("mods").is_dir() || dir.join("bin").is_dir() || dir.join("bins").is_dir())
}

/// Scans standard engine subfolders (`engines\*\bin`, `engines\*`, `bins\*`, `bins`, `bin`)
/// under a desktop launcher root for actual game/runner binary folders.
pub fn find_engine_bin_candidates(launcher_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_if_has_exe = |cand: PathBuf| {
        if !cand.is_dir() || out.iter().any(|p| p == &cand) {
            return;
        }
        let has_exe = std::fs::read_dir(&cand)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .any(|e| {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                e.path().is_file()
                    && name.ends_with(".exe")
                    && !name.contains("launcher")
                    && !name.contains("installer")
                    && !name.contains("updater")
                    && !name.starts_with("unins")
            });
        if has_exe {
            out.push(cand);
        }
    };
    for container in ["engines", "bins"] {
        let cdir = launcher_root.join(container);
        if let Ok(rd) = std::fs::read_dir(&cdir) {
            for ent in rd.filter_map(|e| e.ok()) {
                let p = ent.path();
                if p.is_dir() {
                    push_if_has_exe(p.join("bin"));
                    push_if_has_exe(p.join("bins"));
                    push_if_has_exe(p);
                }
            }
        }
    }
    for direct in ["bin", "bins"] {
        push_if_has_exe(launcher_root.join(direct));
    }
    out
}

/// Stages the pure Online-Only DLL (if available and safe to place) and writes
/// `<runner_dir>/menyooStuff/auto_join.json` (schema v1).
pub fn stage_join_files(
    runner_exe: &Path,
    bundled_online_dll: Option<&Path>,
    install_mode: DllInstallMode,
    payload: &AutoJoinPayload,
) -> anyhow::Result<StagedJoinSummary> {
    let runner_dir = runner_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("Configured runner executable has no parent directory")?;
    let launcher_root = is_desktop_launcher_root(runner_dir, runner_exe);
    let mods_dir = runner_dir.join("mods");
    let use_mods_coex = launcher_root
        && (mods_dir.is_dir() || mods_dir.join("MenyooDX12.dll").is_file());
    if launcher_root && !use_mods_coex {
        let engines = find_engine_bin_candidates(runner_dir);
        if let Some(first_eng) = engines.first() {
            bail!(
                "This folder looks like a desktop game launcher, not the game engine folder. Installing {} next to the launcher can break its UI. Pick the engine .exe inside {} in Settings (or create a mods\\ folder for mods\\MenyooDX12.dll coexistence).",
                install_mode.filename(),
                first_eng.display()
            );
        }
        bail!(
            "This folder looks like a desktop game launcher, not the game engine folder. Installing {} next to the launcher can break its UI. Pick your game engine .exe in Settings instead (or use a mods\\ folder).",
            install_mode.filename()
        );
    }

    let stuff_dir = if use_mods_coex {
        mods_dir.join("menyooStuff")
    } else {
        runner_dir.join("menyooStuff")
    };
    std::fs::create_dir_all(&stuff_dir)
        .with_context(|| format!("Failed to create {}", stuff_dir.display()))?;

    let mut staged_dll_path = None;
    let dll_note;

    if let Some(src_dll) = bundled_online_dll
        && src_dll.is_file()
    {
        let (dst_dll, target_label) = if use_mods_coex {
            std::fs::create_dir_all(&mods_dir)
                .with_context(|| format!("Failed to create {}", mods_dir.display()))?;
            (mods_dir.join("MenyooDX12.dll"), "mods\\MenyooDX12.dll")
        } else {
            (runner_dir.join(install_mode.filename()), install_mode.filename())
        };
        let dst_exists = dst_dll.exists();
        if dst_exists && !is_menyoo_proxy_dll(&dst_dll) {
            bail!(
                "Refusing to overwrite non-Menyoo {} at {}. Switch Install Mode to {} in Settings.",
                target_label,
                dst_dll.display(),
                match install_mode {
                    DllInstallMode::DxgiDll => DllInstallMode::VersionDll.filename(),
                    DllInstallMode::VersionDll => DllInstallMode::DxgiDll.filename(),
                }
            );
        }
        let needs_copy = if !dst_exists {
            true
        } else {
            let src_meta = std::fs::metadata(src_dll).ok();
            let dst_meta = std::fs::metadata(&dst_dll).ok();
            match (src_meta, dst_meta) {
                (Some(s), Some(d)) => {
                    s.len() != d.len()
                        || s.modified().ok() > d.modified().ok()
                }
                _ => true,
            }
        };
        if needs_copy {
            std::fs::copy(src_dll, &dst_dll).with_context(|| {
                format!(
                    "Failed to stage Online-Only DLL to {}",
                    dst_dll.display()
                )
            })?;
            dll_note = if use_mods_coex {
                "Launcher root detected — staged Online-Only mods\\MenyooDX12.dll (launcher UI untouched)".to_owned()
            } else {
                format!("Staged Online-Only {target_label}")
            };
        } else {
            dll_note = format!("{target_label} already up to date");
        }
        staged_dll_path = Some(dst_dll);
    } else {
        dll_note = "Using existing DLL in runner folder".to_owned();
    }

    let auto_join_path = stuff_dir.join("auto_join.json");
    let json = serde_json::to_string_pretty(payload)?;
    write_file_atomic(&auto_join_path, &json)
        .with_context(|| format!("Failed to write {}", auto_join_path.display()))?;

    Ok(StagedJoinSummary {
        auto_join_path,
        staged_dll_path,
        dll_note,
    })
}

fn validate_runner_exe(profile: &LauncherProfile) -> anyhow::Result<PathBuf> {
    let exe_str = profile.runner_exe_path.trim();
    if exe_str.is_empty() {
        bail!("Set your DirectX 12 runner executable path in Settings first.");
    }
    let runner_exe = PathBuf::from(exe_str);
    if !runner_exe.is_file() {
        bail!("Configured runner executable was not found: {}", runner_exe.display());
    }
    if is_console_pe_binary(&runner_exe) {
        bail!(
            "Selected file is a console PE binary, not a Windows DirectX 12 runner executable. Pick your PC runner/launcher .exe in Settings."
        );
    }
    Ok(runner_exe)
}

/// Writes `menyooStuff/auto_join.json` directly into `<runner_dir>/menyooStuff/` WITHOUT
/// overwriting the already-loaded `dxgi.dll`/`version.dll` (avoiding Windows
/// `ERROR_SHARING_VIOLATION` while the game is running!).
pub fn stage_join_running_game(
    server: &ServerEntry,
    password: &str,
    profile: &LauncherProfile,
) -> anyhow::Result<StagedJoinSummary> {
    let runner_exe = validate_runner_exe(profile)?;
    let runner_dir = runner_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("Configured runner executable has no parent directory")?;

    // Check that a proxy DLL exists in the runner folder without opening it for write!
    let mods_dll = runner_dir.join("mods").join("MenyooDX12.dll");
    let use_mods_coex = is_desktop_launcher_root(runner_dir, &runner_exe)
        && (mods_dll.is_file() || runner_dir.join("mods").join("menyooStuff").is_dir());
    let preferred_dll = runner_dir.join(profile.install_mode.filename());
    let alt_dll = runner_dir.join(match profile.install_mode {
        DllInstallMode::DxgiDll => DllInstallMode::VersionDll.filename(),
        DllInstallMode::VersionDll => DllInstallMode::DxgiDll.filename(),
    });
    let existing_dll = if use_mods_coex && mods_dll.is_file() {
        Some(mods_dll)
    } else if preferred_dll.is_file() {
        Some(preferred_dll)
    } else if alt_dll.is_file() {
        Some(alt_dll)
    } else if mods_dll.is_file() {
        Some(mods_dll)
    } else {
        None
    };
    let stuff_dir = if use_mods_coex {
        runner_dir.join("mods").join("menyooStuff")
    } else {
        runner_dir.join("menyooStuff")
    };
    std::fs::create_dir_all(&stuff_dir)
        .with_context(|| format!("Failed to create {}", stuff_dir.display()))?;
    let payload = AutoJoinPayload::from_server(server, password, profile);
    let auto_join_path = stuff_dir.join("auto_join.json");
    let json = serde_json::to_string_pretty(&payload)?;
    write_file_atomic(&auto_join_path, &json)
        .with_context(|| format!("Failed to write {}", auto_join_path.display()))?;

    let dll_note = if let Some(ref active_dll) = existing_dll {
        let dll_name = active_dll
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("dxgi.dll");
        format!("Detected {dll_name} (left untouched for running game)")
    } else {
        format!(
            "Warning: no {} or {} found in {} — launch via Join once if the game does not auto-connect.",
            DllInstallMode::DxgiDll.filename(),
            DllInstallMode::VersionDll.filename(),
            runner_dir.display()
        )
    };
    Ok(StagedJoinSummary {
        auto_join_path,
        staged_dll_path: existing_dll,
        dll_note,
    })
}

/// Stages `auto_join.json` + Online-Only DLL and spawns the configured DirectX 12 runner `.exe`.
pub fn launch_join_server(
    server: &ServerEntry,
    password: &str,
    profile: &LauncherProfile,
) -> anyhow::Result<StagedJoinSummary> {
    let runner_exe = validate_runner_exe(profile)?;
    let payload = AutoJoinPayload::from_server(server, password, profile);
    let launcher_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let bundled = find_bundled_online_dll(&launcher_dir);
    let summary = stage_join_files(
        &runner_exe,
        bundled.as_deref(),
        profile.install_mode,
        &payload,
    )?;

    let args = split_launch_args(&profile.runner_launch_args);
    let mut cmd = Command::new(&runner_exe);
    if let Some(dir) = runner_exe.parent() {
        cmd.current_dir(dir);
    }
    cmd.args(&args);
    cmd.spawn()
        .with_context(|| format!("Failed to launch {}", runner_exe.display()))?;
    Ok(summary)
}

/// Builds a synthetic `ServerEntry` from a `DirectConnectTarget` so direct joins share the exact
/// same `auto_join.json` + staging pipeline as browser joins.
pub fn server_entry_from_direct(target: DirectConnectTarget) -> (ServerEntry, String) {
    match target {
        DirectConnectTarget::RoomCode { code, password } => (
            ServerEntry {
                id: format!("direct-code-{code}"),
                name: format!("Room {code}"),
                description: "Direct Room Code join.".to_owned(),
                address: String::new(),
                room_code: code,
                relay_addr: String::new(),
                region: "Direct".to_owned(),
                players: 0,
                max_players: 8,
                ping_ms: None,
                version: concat!("v", env!("CARGO_PKG_VERSION")).to_owned(),
                tags: vec!["direct".into()],
                is_public: false,
                password_required: !password.is_empty(),
                is_dedicated: false,
                has_lua: false,
                source_relay: String::new(),
            },
            password,
        ),
        DirectConnectTarget::IpPort { address, password } => (
            ServerEntry {
                id: format!("direct-ip-{address}"),
                name: address.clone(),
                description: "Direct IP:Port join (Dedicated Server or LAN/VPN Host).".to_owned(),
                address,
                room_code: String::new(),
                relay_addr: String::new(),
                region: "Direct".to_owned(),
                players: 0,
                max_players: 64,
                ping_ms: None,
                version: concat!("v", env!("CARGO_PKG_VERSION")).to_owned(),
                tags: vec!["direct".into()],
                is_public: false,
                password_required: !password.is_empty(),
                is_dedicated: false,
                has_lua: false,
                source_relay: String::new(),
            },
            password,
        ),
    }
}

#[cfg(test)]
mod v426_direct_connect_tests {
    use super::*;

    #[test]
    fn direct_room_code_leaves_relay_addr_empty_for_cross_region_fanout() {
        let target = parse_direct_connect("K7M-9P2:SecretPass", "").expect("valid CODE:PASSWORD");
        let (entry, pw) = server_entry_from_direct(target);
        assert_eq!(entry.room_code, "K7M-9P2");
        assert_eq!(pw, "SecretPass");
        assert!(entry.password_required);
        assert!(
            entry.relay_addr.is_empty(),
            "direct room code must leave relay_addr empty for US/EU/custom cross-region fan-out"
        );
        assert!(entry.source_relay.is_empty());
    }

    #[test]
    fn direct_ip_port_emits_direct_mode_for_dedicated_and_p2p_fallback() {
        let target = parse_direct_connect("192.168.1.50:7788", "pw").expect("valid IP:Port");
        let (entry, pw) = server_entry_from_direct(target);
        assert!(!entry.is_dedicated);
        assert_eq!(entry.join_mode(), "direct");
        let profile = LauncherProfile::default();
        let payload = AutoJoinPayload::from_server(&entry, &pw, &profile);
        assert_eq!(payload.mode, "direct");
        assert_eq!(payload.address, "192.168.1.50:7788");
        assert_eq!(payload.password, "pw");
    }

    #[test]
    fn stage_join_running_game_succeeds_with_locked_readonly_dll_and_warns_when_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let runner_dir = tmp.path().join("runner");
        std::fs::create_dir_all(&runner_dir).unwrap();
        let runner_exe = runner_dir.join("dx12_runner.exe");
        std::fs::write(&runner_exe, b"MZ").unwrap();

        let mut profile = LauncherProfile::default();
        profile.runner_exe_path = runner_exe.display().to_string();
        let srv = &crate::model::demo_servers()[0];

        // 1. Missing proxy DLL -> still writes auto_join.json cleanly AND warns clearly in dll_note.
        let missing = stage_join_running_game(srv, "", &profile)
            .expect("stage_join_running_game must write auto_join.json with missing-DLL warning");
        assert!(missing.auto_join_path.is_file());
        assert!(missing.staged_dll_path.is_none());
        assert!(missing.dll_note.contains("Warning: no dxgi.dll or version.dll"));

        // 2. Existing read-only / locked dxgi.dll -> MUST NOT overwrite or fail!
        let dll_path = runner_dir.join("dxgi.dll");
        std::fs::write(&dll_path, b"MZ...Menyoo DX12 Online-Only Proxy...").unwrap();
        let mut perms = std::fs::metadata(&dll_path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&dll_path, perms).unwrap();
        // Keep an open read handle too (simulates OS-loaded DLL lock on Windows).
        let _open_lock = std::fs::File::open(&dll_path).unwrap();

        let summary = stage_join_running_game(srv, "pass123", &profile)
            .expect("stage_join_running_game must succeed even when dxgi.dll is read-only/locked");
        assert!(summary.auto_join_path.is_file());
        assert_eq!(summary.staged_dll_path.as_deref(), Some(dll_path.as_path()));
        assert!(summary.dll_note.contains("left untouched"));
        let parsed: AutoJoinPayload =
            serde_json::from_str(&std::fs::read_to_string(&summary.auto_join_path).unwrap())
                .expect("valid auto_join.json");
        assert_eq!(parsed.password, "pass123");
        assert_eq!(parsed.address, srv.address);

        // Clean up readonly attribute so tempdir removal succeeds on Windows.
        drop(_open_lock);
        let mut rw = std::fs::metadata(&dll_path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rw.set_readonly(false);
        std::fs::set_permissions(&dll_path, rw).unwrap();
    }

    #[test]
    fn resolve_server_toml_path_uses_server_exe_parent_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let srv_dir = tmp.path().join("dedicated");
        std::fs::create_dir_all(&srv_dir).unwrap();
        let srv_exe = srv_dir.join("menyoo-server.exe");
        std::fs::write(&srv_exe, b"MZ").unwrap();

        let mut cfg = HostServerConfig::default();
        cfg.server_exe_path = srv_exe.display().to_string();
        cfg.server_toml_path = "server.toml".to_owned();
        assert_eq!(resolve_server_toml_path(&cfg), srv_dir.join("server.toml"));
    }

    #[test]
    fn v429_atomic_write_direct_connect_host_port_and_masked_uid() {
        use crate::model::{MASKED_PLAYER_UID, display_player_uid};

        // P2-3: `host:port` and dotted domains take priority over Crockford room codes!
        assert_eq!(
            parse_direct_connect("srv123:27025", "pw"),
            Ok(DirectConnectTarget::IpPort {
                address: "srv123:27025".to_owned(),
                password: "pw".to_owned(),
            })
        );
        assert_eq!(
            parse_direct_connect("myhost:7788", ""),
            Ok(DirectConnectTarget::IpPort {
                address: "myhost:7788".to_owned(),
                password: String::new(),
            })
        );
        assert_eq!(
            parse_direct_connect("ab.cd", ""),
            Ok(DirectConnectTarget::IpPort {
                address: "ab.cd:27025".to_owned(),
                password: String::new(),
            })
        );
        assert_eq!(
            parse_direct_connect("k7m9p2:mysecret", ""),
            Ok(DirectConnectTarget::RoomCode {
                code: "K7M-9P2".to_owned(),
                password: "mysecret".to_owned(),
            })
        );

        // P1-14: atomic temp+rename write overwrites cleanly without leaving .tmp remnants!
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("auto_join.json");
        write_file_atomic(&target, r#"{"schema":1,"mode":"dedicated"}"#).unwrap();
        write_file_atomic(&target, r#"{"schema":1,"mode":"direct"}"#).unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            r#"{"schema":1,"mode":"direct"}"#
        );
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "atomic write must leave zero .tmp files behind");

        // UID default masking helper
        let uid = "0123456789abcdef0123456789abcdef";
        assert_eq!(display_player_uid(uid, false), MASKED_PLAYER_UID);
        assert_eq!(display_player_uid(uid, true), uid);
    }

    #[test]
    fn v431_desktop_launcher_root_uses_mods_coex_or_blocks_root_dxgi() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("bundled_online.dll");
        std::fs::write(&bundled, b"MZ...MenyooDX12ProxyMarker...").unwrap();
        let profile = LauncherProfile::default();
        let srv = &crate::model::demo_servers()[0];
        let payload = AutoJoinPayload::from_server(srv, "", &profile);

        // 1. PyInstaller + WebView2 launcher root WITH mods\ -> stages mods\MenyooDX12.dll + mods\menyooStuff\auto_join.json, NEVER root dxgi.dll!
        let lr_mods = tmp.path().join("DesktopLauncherWithMods");
        std::fs::create_dir_all(lr_mods.join("_internal")).unwrap();
        std::fs::create_dir_all(lr_mods.join("mods")).unwrap();
        std::fs::write(lr_mods.join("_internal").join("WebView2Loader.dll"), b"MZ").unwrap();
        let lr_exe = lr_mods.join("MyDesktopApp.exe");
        std::fs::write(&lr_exe, b"MZ").unwrap();
        assert!(is_desktop_launcher_root(&lr_mods, &lr_exe));

        let res = stage_join_files(&lr_exe, Some(&bundled), DllInstallMode::DxgiDll, &payload)
            .expect("launcher root with mods\\ must stage safely into mods\\MenyooDX12.dll");
        assert!(!lr_mods.join("dxgi.dll").exists(), "dxgi.dll must NEVER be written in launcher root");
        assert!(lr_mods.join("mods").join("MenyooDX12.dll").is_file());
        assert_eq!(res.auto_join_path, lr_mods.join("mods").join("menyooStuff").join("auto_join.json"));
        assert!(res.auto_join_path.is_file());

        // 2. Launcher root WITH engines\runner1\bin\engine.exe (and NO mods\) -> refuses root dxgi.dll and names the engine folder!
        let lr_eng = tmp.path().join("DesktopLauncherWithEngines");
        let eng_bin = lr_eng.join("engines").join("runner1").join("bin");
        std::fs::create_dir_all(&eng_bin).unwrap();
        std::fs::write(lr_eng.join("GameLauncher.exe"), b"MZ").unwrap();
        std::fs::write(eng_bin.join("dx12_engine.exe"), b"MZ").unwrap();
        std::fs::write(eng_bin.join("D3D12Core.dll"), b"MZ").unwrap();
        assert!(is_desktop_launcher_root(&lr_eng, &lr_eng.join("GameLauncher.exe")));
        let cands = find_engine_bin_candidates(&lr_eng);
        assert_eq!(cands, vec![eng_bin.clone()]);

        let err = stage_join_files(
            &lr_eng.join("GameLauncher.exe"),
            Some(&bundled),
            DllInstallMode::DxgiDll,
            &payload,
        )
        .expect_err("launcher root without mods\\ must refuse staging dxgi.dll next to launcher");
        let msg = err.to_string();
        assert!(msg.contains("desktop game launcher"), "unexpected error: {msg}");
        assert!(msg.contains("runner1"), "error should point to detected engine dir: {msg}");
        assert!(!lr_eng.join("dxgi.dll").exists());

        // 3. Real engine bin\ folder inside engines\runner1\bin\ -> NOT a launcher root, stages dxgi.dll normally!
        assert!(!is_desktop_launcher_root(&eng_bin, &eng_bin.join("dx12_engine.exe")));
        let ok_eng = stage_join_files(
            &eng_bin.join("dx12_engine.exe"),
            Some(&bundled),
            DllInstallMode::DxgiDll,
            &payload,
        )
        .expect("real engine bin\\ folder must stage dxgi.dll normally");
        assert!(eng_bin.join("dxgi.dll").is_file());
        assert_eq!(ok_eng.auto_join_path, eng_bin.join("menyooStuff").join("auto_join.json"));
    }
}
