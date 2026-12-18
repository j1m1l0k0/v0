//! Dedicated server configuration (`server.toml`) loader, validator, and default generator.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use menyoo_mp_proto::{
    MAX_DEDICATED_PLAYERS, SERVER_FLAG_ADMIN_TRAINER, SERVER_FLAG_DISALLOW_TRAINER,
    SERVER_FLAG_REQUIRE_ACCOUNT_AUTH, derive_static_room_code_and_hash,
};
use serde::{Deserialize, Deserializer, Serialize};

/// Accepts either a comma-separated string (`tags = "freeroam,rp"`) OR a TOML array
/// (`tags = ["freeroam", "rp"]`, emitted by `v4.2.0`/`v4.2.1` launcher configs) cleanly.
fn deserialize_tags<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum TagsField {
        Str(String),
        List(Vec<String>),
    }
    match TagsField::deserialize(deserializer)? {
        TagsField::Str(s) => Ok(s),
        TagsField::List(list) => Ok(list
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(",")),
    }
}

pub const DEFAULT_BIND_ADDR: &str = "0.0.0.0:27025";
pub const DEFAULT_MASTER_RELAYS: &[&str] = &[
    "147.224.15.4:27019",
    "130.61.47.123:27019",
    "152.67.61.235:27019",
];
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Full configuration loaded from `server.toml`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Server display title advertised on the master list (`<= 40` UTF-8 bytes).
    pub name: String,
    /// Short server summary shown in the Server Browser (`<= 96` UTF-8 bytes).
    pub description: String,
    /// Comma-separated tags, e.g. `"freeroam,rp,lua"` (`<= 48` UTF-8 bytes).
    /// Also accepts a TOML array (`tags = ["freeroam", "rp"]`) for backward compatibility.
    #[serde(deserialize_with = "deserialize_tags")]
    pub tags: String,
    /// Operator / community label advertised in master-list metadata (`<= 20` UTF-8 bytes).
    pub host_name: String,
    /// Local UDP bind address (default `0.0.0.0:27025`).
    pub bind_addr: String,
    /// Optional explicit public `host:port` advertised to master relays.
    /// Leave empty to let the relay infer your observed public IP + local listen port.
    pub public_addr: String,
    /// Maximum concurrent players (`1..=64`, default `32`).
    pub max_players: u16,
    /// Optional join password (empty = open server).
    pub password: String,
    /// Advertise this server on configured `master_relays` (default `true`).
    pub public: bool,
    /// Enable PvP / Friendly Fire session policy flag.
    pub friendly_fire: bool,
    /// Enable Fair-Play (no god-mode) session policy flag.
    pub fair_play_no_godmode: bool,
    /// Master relay endpoints to heartbeat every `heartbeat_secs`.
    pub master_relays: Vec<String>,
    /// Path to the embedded SQLite persistence database.
    pub db_path: String,
    /// Directory scanned for Lua 5.4 resource packages (`<dir>/<name>/resource.toml`).
    pub resources_dir: String,
    /// Periodic player-state autosave interval in seconds (default `60`).
    pub autosave_secs: u64,
    /// Master-list heartbeat interval in seconds (default `12`).
    pub heartbeat_secs: u64,
    /// Idle client timeout in seconds before automatic disconnect & save (default `45`).
    pub peer_timeout_secs: u64,
    /// Maximum Lua VM instructions allowed per script load or callback before aborting (default `250_000`).
    pub lua_instruction_limit: u32,
    /// `v4.2.9` (`P0-12`): Maximum Lua VM heap memory in MiB (default `64`, clamped `4..=1024`).
    pub lua_memory_limit_mb: usize,
    /// `v4.2.9` (`P1-13`): Teleport returning players back to their last saved world coordinates on login (default `true`).
    pub restore_saved_position: bool,
    /// `v4.2.9`: Allow clients without a persistent `player_uid` to use fallback `name_*`/`peer_*` IDs (default `true`).
    /// Set `false` on public servers to require launcher/persistent UIDs.
    pub allow_name_fallback_uid: bool,
    /// `v4.2.9`: Require per-account `/register <pass>` and `/login <pass>` authentication before gameplay actions (default `false`).
    pub require_account_auth: bool,
    /// `v4.2.9`: Allow players to use client trainer menus on this server (default `true`).
    pub allow_trainer: bool,
    /// `v4.2.9`: Allow server admins to use trainer menus even when `allow_trainer = false` (default `true`).
    pub admin_trainer: bool,
    /// Optional explicit non-zero server ID for master-list deduplication (`0` = derive automatically).
    pub server_id: u64,
    /// Admin player UIDs or case-insensitive display names granted server operator privileges (`SummonAll`, etc.).
    #[serde(default)]
    pub admins: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "Menyoo Dedicated Server".to_owned(),
            description: "Persistent freeroam & sandbox multiplayer with Lua 5.4".to_owned(),
            tags: "freeroam,lua,sandbox".to_owned(),
            host_name: "Dedicated".to_owned(),
            bind_addr: DEFAULT_BIND_ADDR.to_owned(),
            public_addr: String::new(),
            max_players: 32,
            password: String::new(),
            public: true,
            friendly_fire: false,
            fair_play_no_godmode: false,
            master_relays: DEFAULT_MASTER_RELAYS.iter().map(|s| (*s).to_owned()).collect(),
            db_path: "data/menyoo_server.db".to_owned(),
            resources_dir: "resources".to_owned(),
            autosave_secs: 60,
            heartbeat_secs: 12,
            peer_timeout_secs: 45,
            lua_instruction_limit: 250_000,
            lua_memory_limit_mb: 64,
            restore_saved_position: true,
            allow_name_fallback_uid: true,
            require_account_auth: false,
            allow_trainer: true,
            admin_trainer: true,
            server_id: 0,
            admins: Vec::new(),
        }
    }
}

impl ServerConfig {
    /// Clamps numeric bounds and normalizes empty strings cleanly.
    pub fn sanitize(&mut self) {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            self.name = "Menyoo Dedicated Server".to_owned();
        }
        self.description = self.description.trim().to_owned();
        self.tags = self.tags.trim().to_owned();
        self.host_name = self.host_name.trim().to_owned();
        if self.host_name.is_empty() {
            self.host_name = "Dedicated".to_owned();
        }
        self.bind_addr = self.bind_addr.trim().to_owned();
        if self.bind_addr.is_empty() {
            self.bind_addr = DEFAULT_BIND_ADDR.to_owned();
        }
        self.public_addr = self.public_addr.trim().to_owned();
        self.max_players = self.max_players.clamp(1, MAX_DEDICATED_PLAYERS);
        self.autosave_secs = self.autosave_secs.max(5);
        self.heartbeat_secs = self.heartbeat_secs.clamp(3, 30);
        self.peer_timeout_secs = self.peer_timeout_secs.clamp(5, 300);
        self.lua_instruction_limit = self.lua_instruction_limit.clamp(10_000, 10_000_000);
        self.lua_memory_limit_mb = self.lua_memory_limit_mb.clamp(4, 1024);
        self.master_relays
            .retain(|addr| !addr.trim().is_empty());
        self.admins = self
            .admins
            .iter()
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty())
            .collect();
    }

    /// Returns the configured Lua VM memory ceiling in bytes (`4 MiB ..= 1024 MiB`).
    #[inline]
    pub fn lua_memory_limit_bytes(&self) -> usize {
        self.lua_memory_limit_mb.clamp(4, 1024) * 1024 * 1024
    }

    /// Encodes server policy flags transmitted on `DedicatedAuthReply` (`SERVER_FLAG_*`).
    #[inline]
    pub fn server_policy_flags(&self) -> u8 {
        let mut flags = 0u8;
        if !self.allow_trainer {
            flags |= SERVER_FLAG_DISALLOW_TRAINER;
        }
        if self.admin_trainer {
            flags |= SERVER_FLAG_ADMIN_TRAINER;
        }
        if self.require_account_auth {
            flags |= SERVER_FLAG_REQUIRE_ACCOUNT_AUTH;
        }
        flags
    }

    /// Returns `true` if `uid` (case-insensitive) is configured in `self.admins`.
    /// When a real persistent `uid` is present (not empty and not a `name_`/`peer_` fallback),
    /// matches strictly by `uid` so another player cannot impersonate an admin by changing display name.
    pub fn is_configured_admin(&self, uid: &str, name: &str) -> bool {
        let u = uid.trim();
        let n = name.trim();
        let has_real_uid =
            !u.is_empty() && !u.starts_with("name_") && !u.starts_with("peer_");
        self.admins.iter().any(|entry| {
            let e = entry.trim();
            if e.is_empty() {
                return false;
            }
            if !u.is_empty() && e.eq_ignore_ascii_case(u) {
                return true;
            }
            !has_real_uid && !n.is_empty() && e.eq_ignore_ascii_case(n)
        })
    }

    /// Computes the 64-bit password hash (`0` if password is empty) matching `MYRL` / `MYSA`.
    pub fn password_hash64(&self) -> u64 {
        let trimmed = self.password.trim();
        if trimmed.is_empty() {
            return 0;
        }
        derive_static_room_code_and_hash(trimmed).1
    }

    /// Returns a stable non-zero 64-bit server ID for master-list registration updates.
    pub fn effective_server_id(&self) -> u64 {
        if self.server_id != 0 {
            return self.server_id;
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for part in [&self.name, &self.bind_addr, &self.public_addr] {
            for &b in part.as_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
            h ^= 0xFF;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        if h == 0 { 1 } else { h }
    }

    /// Loads `server.toml` from `path`, auto-generating a commented default file if missing.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if !path.exists() {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).with_context(|| {
                    format!("creating config directory {}", parent.display())
                })?;
            }
            fs::write(path, default_server_toml())
                .with_context(|| format!("writing default config {}", path.display()))?;
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("parsing TOML config {}", path.display()))?;
        cfg.sanitize();
        Ok(cfg)
    }
}

/// Renders a cleanly commented starter `server.toml`.
pub fn default_server_toml() -> String {
    r#"# Menyoo Online Dedicated Server Configuration (v4.2.0)

name = "Menyoo Dedicated Server"
description = "Persistent freeroam & sandbox multiplayer with Lua 5.4"
tags = "freeroam,lua,sandbox"
host_name = "Dedicated"

# UDP gameplay listen socket (open this UDP port in your firewall/router).
bind_addr = "0.0.0.0:27025"

# Optional public "ip:port" or "domain:port". Leave empty to auto-detect from master relay.
public_addr = ""

# Maximum concurrent players (1..=64).
max_players = 32

# Optional server password. Leave empty for an open server.
password = ""

# Advertise this server on the public Master List (visible in Desktop Launcher & in-game browser).
public = true

# Optional session gameplay flags.
friendly_fire = false
fair_play_no_godmode = false

# Master relays that list this server (US-West, EU-Central & South America official relays by default).
master_relays = [
    "147.224.15.4:27019",
    "130.61.47.123:27019",
    "152.67.61.235:27019",
]

# Server admins (prefer persistent player_uid entries for security; also editable via console `op` / `deop`).
admins = []

# Embedded SQLite database path (WAL mode, created automatically).
db_path = "data/menyoo_server.db"

# Directory containing Lua 5.4 resource packages (<resources_dir>/<name>/resource.toml).
resources_dir = "resources"

# Periodic SQLite player autosave interval (seconds).
autosave_secs = 60

# Master-list heartbeat interval (seconds).
heartbeat_secs = 12

# Idle client timeout (seconds).
peer_timeout_secs = 45

# Sandboxed Lua 5.4 instruction & memory caps per VM (guards against runaway loops/allocations).
lua_instruction_limit = 250000
lua_memory_limit_mb = 64

# Restore returning players to their last saved world coordinates on login.
restore_saved_position = true

# Security & Trainer Policy (`v4.2.9`):
# Set `allow_name_fallback_uid = false` to reject clients without a persistent player_uid.
allow_name_fallback_uid = true
# Set `require_account_auth = true` to require `/register <pass>` / `/login <pass>` before play.
require_account_auth = false
# Set `allow_trainer = false` to restrict client trainer features on RP/survival servers (`admin_trainer = true` exempts admins).
allow_trainer = true
admin_trainer = true
"#
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_deserializes_both_string_and_sequence() {
        let s1: ServerConfig = toml::from_str("name = \"A\"\ntags = \"freeroam,lua\"\n").unwrap();
        assert_eq!(s1.tags, "freeroam,lua");
        let s2: ServerConfig =
            toml::from_str("name = \"B\"\ntags = [\"freeroam\", \" rp \", \"\"]\n").unwrap();
        assert_eq!(s2.tags, "freeroam,rp");
    }
}
