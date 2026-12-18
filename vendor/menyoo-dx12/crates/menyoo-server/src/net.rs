//! Authoritative UDP `MYCP v3` dedicated server loop, master-list heartbeats, SQLite autosave,
//! and interactive admin console command processing.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use menyoo_mp_proto::{
    ACT_DEAD, ACT_IN_VEH, BagKind, CHAT_FLAG_SYSTEM, COOP_MAGIC, COOP_PROTO_VER, ChatPacket,
    CoopEvent, CoopEventKind, CoopStatePacket, DEDICATED_AUTH_MAGIC, DedicatedAuthReply,
    DedicatedAuthRequest, FLAG_EMPTY_WORLD, FLAG_FAIR_PLAY_NO_GODMODE, FLAG_FRIENDLY_FIRE,
    FLAG_IN_VEHICLE, FLAG_IS_HOST, FLAG_SHARED_WANTED, FLAG_STORY_COOP, FLAG_STORY_WANTED_SYNC,
    FLAG_SYNC_WORLD, FLAG_WORLD_POLICY_AUTH, KillNoticePacket, MAX_UDP_PAYLOAD, PKT_BYE, PKT_CHAT,
    PKT_EVENT, PKT_HELLO, PKT_KILL_NOTICE, PKT_PARTY_SYNC, PKT_STATE, PKT_STATE_BAG,
    PKT_STORY_SYNC, PKT_WORLD_SYNC, PartySyncMsg, PartySyncPacket, PlatformTag, RELAY_MAGIC,
    RLY_FLAG_DEDICATED, RLY_FLAG_FAIR_PLAY_NO_GODMODE, RLY_FLAG_FRIENDLY_FIRE, RLY_FLAG_LUA,
    RLY_FLAG_PASSWORD, RLY_FLAG_PUBLIC, RelayMessage, RoomCode, RoomErrorCode, StateBagPacket,
    StorySyncMsg, StorySyncPacket,
};

/// `v4.2.8` Client policy/authority bits stripped on Dedicated Server relay & `existing_hellos`
/// so no client can spoof Host/Empty-World/Shared-Wanted/Story-Coop/FF/FairPlay policy!
const DEDICATED_STRIPPED_CLIENT_POLICY_FLAGS: u16 = FLAG_WORLD_POLICY_AUTH
    | FLAG_EMPTY_WORLD
    | FLAG_SYNC_WORLD
    | FLAG_SHARED_WANTED
    | FLAG_STORY_COOP
    | FLAG_STORY_WANTED_SYNC
    | FLAG_IS_HOST
    | FLAG_FRIENDLY_FIRE
    | FLAG_FAIR_PLAY_NO_GODMODE;

/// `v4.2.8` Spatial AOI full-rate radius (`350 m`) and far map-blip heartbeat interval (`2 Hz` = `500 ms`).
const AOI_FULL_RATE_DIST_SQ: f32 = 350.0 * 350.0;
const AOI_FAR_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(500);
/// `v4.2.8` Maximum server-permitted PvP `DamageHit` payload per shot.
const SERVER_MAX_DAMAGE_HIT: f32 = 500.0;

use crate::config::{SERVER_VERSION, ServerConfig};
use crate::db::{
    ServerDb, generate_password_salt, hash_account_password, verify_account_password,
};
use crate::lua_rt::LuaRuntime;
use crate::state::{LivePlayer, ServerAction, ServerShared, fallback_player_uid};

/// Admin console commands accepted via stdin or programmatic `DedicatedServerHandle::send_command`.
#[derive(Clone, Debug)]
pub enum ConsoleCommand {
    Status,
    Players,
    Say(String),
    Kick { target_id: u32, reason: String },
    Ban { target_uid_or_id: String, reason: String },
    BanIp { target: String, reason: String },
    UnbanIp { ip: String },
    Op { target_uid_or_id: String },
    Deop { target_uid_or_id: String },
    Reload,
    Stop,
}

/// Snapshot of live dedicated server status returned by `DedicatedServerHandle::status_snapshot`.
#[derive(Clone, Debug)]
pub struct ServerStatusSnapshot {
    pub name: String,
    pub bind_addr: SocketAddr,
    pub player_count: usize,
    pub max_players: u16,
    pub loaded_resources: Vec<String>,
    pub password_protected: bool,
}

/// Running dedicated server handle (stops cleanly & unregisters from master relays on `stop()` / `Drop`).
pub struct DedicatedServerHandle {
    local_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    cmd_tx: Sender<ConsoleCommand>,
    shared: Arc<Mutex<ServerShared>>,
    thread: Option<JoinHandle<()>>,
}

impl DedicatedServerHandle {
    /// Spawns the authoritative UDP dedicated server, SQLite database, and sandboxed Lua 5.4 runtime.
    pub fn spawn(mut cfg: ServerConfig) -> Result<Self> {
        cfg.sanitize();
        let sock = UdpSocket::bind(&cfg.bind_addr)
            .with_context(|| format!("binding dedicated UDP socket on {}", cfg.bind_addr))?;
        tune_server_socket(&sock);
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .context("setting UDP read timeout")?;
        let local_addr = sock.local_addr().context("querying local UDP addr")?;

        let db = if cfg.db_path == ":memory:" {
            ServerDb::open_in_memory()?
        } else {
            ServerDb::open(std::path::Path::new(&cfg.db_path))?
        };

        let shared = Arc::new(Mutex::new(ServerShared::new(&cfg, db)));

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let shared_bg = Arc::clone(&shared);
        let (cmd_tx, cmd_rx) = mpsc::channel::<ConsoleCommand>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<()>>(1);

        let thread = thread::Builder::new()
            .name("menyoo-server-udp".to_owned())
            .spawn(move || {
                let lua_rt = match LuaRuntime::new_with_limits(
                    Arc::clone(&shared_bg),
                    &cfg.resources_dir,
                    cfg.lua_instruction_limit,
                    cfg.lua_memory_limit_bytes(),
                ) {
                    Ok(rt) => {
                        let _ = ready_tx.send(Ok(()));
                        rt
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                run_server_loop(sock, local_addr, cfg, shared_bg, lua_rt, stop_bg, cmd_rx);
            })
            .context("spawning server worker thread")?;

        ready_rx
            .recv()
            .context("waiting for Lua runtime initialization")??;

        Ok(Self {
            local_addr,
            stop,
            cmd_tx,
            shared,
            thread: Some(thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }

    pub fn send_command(&self, cmd: ConsoleCommand) -> bool {
        self.cmd_tx.send(cmd).is_ok()
    }

    pub fn status_snapshot(&self) -> ServerStatusSnapshot {
        let guard = self.shared.lock().expect("shared mutex");
        ServerStatusSnapshot {
            name: guard.server_name.clone(),
            bind_addr: self.local_addr,
            player_count: guard.players.len(),
            max_players: guard.max_players,
            loaded_resources: guard
                .loaded_resources
                .iter()
                .map(|r| r.name.clone())
                .collect(),
            password_protected: guard.password_protected,
        }
    }

    pub fn recent_logs(&self) -> Vec<String> {
        self.shared
            .lock()
            .map(|g| g.logs.clone())
            .unwrap_or_default()
    }

    /// Returns the currently elected lowest-ID World-Sync authority player (`0` if empty).
    pub fn world_sync_authority_id(&self) -> u32 {
        self.shared
            .lock()
            .map(|g| g.world_sync_authority_id)
            .unwrap_or(0)
    }

    /// Signals graceful shutdown (autosaves SQLite, unregisters from master relays, joins worker thread).
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.cmd_tx.send(ConsoleCommand::Stop);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for DedicatedServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.cmd_tx.send(ConsoleCommand::Stop);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// Parses a console line (`status`, `players`, `say ...`, `kick ...`, `ban ...`, `op ...`, `deop ...`, `reload`, `stop`).
pub fn parse_console_command(line: &str) -> Option<ConsoleCommand> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next()?.to_ascii_lowercase();
    let rest = parts.next().unwrap_or("").trim();
    match head.as_str() {
        "status" => Some(ConsoleCommand::Status),
        "players" | "list" => Some(ConsoleCommand::Players),
        "say" | "broadcast" if !rest.is_empty() => Some(ConsoleCommand::Say(rest.to_owned())),
        "kick" => {
            let mut kp = rest.splitn(2, char::is_whitespace);
            let id = kp.next()?.parse::<u32>().ok()?;
            let reason = kp.next().unwrap_or("Kicked by console").trim().to_owned();
            Some(ConsoleCommand::Kick {
                target_id: id,
                reason,
            })
        }
        "ban" => {
            let mut bp = rest.splitn(2, char::is_whitespace);
            let target = bp.next()?.trim();
            if target.is_empty() {
                return None;
            }
            let reason = bp.next().unwrap_or("Banned by console").trim().to_owned();
            Some(ConsoleCommand::Ban {
                target_uid_or_id: target.to_owned(),
                reason,
            })
        }
        "banip" => {
            let mut bp = rest.splitn(2, char::is_whitespace);
            let target = bp.next()?.trim();
            if target.is_empty() {
                return None;
            }
            let reason = bp.next().unwrap_or("IP banned by console").trim().to_owned();
            Some(ConsoleCommand::BanIp {
                target: target.to_owned(),
                reason,
            })
        }
        "unbanip" => {
            let ip = rest.split_whitespace().next()?.trim();
            if ip.is_empty() {
                return None;
            }
            Some(ConsoleCommand::UnbanIp { ip: ip.to_owned() })
        }
        "op" => {
            let target = rest.split_whitespace().next()?.trim();
            if target.is_empty() {
                return None;
            }
            Some(ConsoleCommand::Op {
                target_uid_or_id: target.to_owned(),
            })
        }
        "deop" => {
            let target = rest.split_whitespace().next()?.trim();
            if target.is_empty() {
                return None;
            }
            Some(ConsoleCommand::Deop {
                target_uid_or_id: target.to_owned(),
            })
        }
        "reload" => Some(ConsoleCommand::Reload),
        "stop" | "quit" | "exit" => Some(ConsoleCommand::Stop),
        _ => None,
    }
}

struct ServerLoopCtx {
    sock: UdpSocket,
    local_addr: SocketAddr,
    cfg: ServerConfig,
    pass_hash64: u64,
    server_id: u64,
    shared: Arc<Mutex<ServerShared>>,
    lua_rt: LuaRuntime,
    addr_to_id: HashMap<SocketAddr, u32>,
    next_peer_id: u32,
    chat_seq: u16,
    world_sync_authority_id: u32,
    active_tag_active: bool,
    active_tag_it_peer_id: u32,
    resolved_master_relays: Arc<Mutex<Vec<SocketAddr>>>,
    kick_ip_cooldowns: HashMap<IpAddr, Instant>,
    kick_uid_cooldowns: HashMap<String, Instant>,
    aoi_far_last_tx: HashMap<(u32, u32), Instant>,
}

/// Resolves literal `ip:port` master relay entries synchronously (`0.00 ms`) and refreshes any DNS
/// hostnames strictly on a background thread so `send_master_heartbeat` NEVER blocks the UDP loop!
fn spawn_master_relay_resolver(
    relays: Vec<String>,
    stop: Arc<AtomicBool>,
) -> Arc<Mutex<Vec<SocketAddr>>> {
    let mut initial: Vec<SocketAddr> = Vec::new();
    let mut dns_entries: Vec<String> = Vec::new();
    for entry in &relays {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(sa) = trimmed.parse::<SocketAddr>() {
            initial.push(sa);
        } else {
            dns_entries.push(trimmed.to_owned());
        }
    }
    let resolved = Arc::new(Mutex::new(initial.clone()));
    if !dns_entries.is_empty() {
        let resolved_bg = Arc::clone(&resolved);
        let _ = thread::Builder::new()
            .name("menyoo-server-dns".to_owned())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let mut out = initial.clone();
                    for host in &dns_entries {
                        if let Ok(mut addrs) = host.to_socket_addrs()
                            && let Some(sa) = addrs.next()
                            && !out.contains(&sa)
                        {
                            out.push(sa);
                        }
                    }
                    if let Ok(mut guard) = resolved_bg.lock() {
                        *guard = out;
                    }
                    // Sleep 60 s in 250 ms steps so graceful shutdown exits promptly.
                    for _ in 0..240 {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(250));
                    }
                }
            });
    }
    resolved
}

impl ServerLoopCtx {
    /// `v4.2.8` (P0-9): Strictly monotonic server-side `player_id` allocation (completely ignores
    /// client-chosen `requested_peer_id` so no player can hijack `id=1` authority or collide IDs!).
    fn alloc_peer_id(&mut self) -> u32 {
        let guard = self.shared.lock().expect("shared mutex");
        loop {
            let candidate = self.next_peer_id.max(1);
            self.next_peer_id = candidate.wrapping_add(1).max(1);
            if !guard.players.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    /// Strips all client-supplied session/world policy bits and stamps authoritative server config
    /// & elected World-Sync authority bits onto `st`.
    fn stamp_server_state_flags(&self, st: &mut CoopStatePacket, player_id: u32, authority_id: u32) {
        st.peer_id = player_id;
        st.flags &= !DEDICATED_STRIPPED_CLIENT_POLICY_FLAGS;
        if authority_id != 0 && player_id == authority_id {
            st.flags |= FLAG_IS_HOST;
        }
        if self.cfg.friendly_fire {
            st.flags |= FLAG_FRIENDLY_FIRE;
        }
        if self.cfg.fair_play_no_godmode {
            st.flags |= FLAG_FAIR_PLAY_NO_GODMODE;
        }
    }

    /// Sends a critical one-shot UDP control frame redundantly (2x) so single-packet UDP loss
    /// never leaves stale joiners, missed cash/world sync, or lingering ghosts.
    #[inline]
    fn send_critical(&self, addr: SocketAddr, bytes: &[u8]) {
        let _ = self.sock.send_to(bytes, addr);
        let _ = self.sock.send_to(bytes, addr);
    }

    fn broadcast_critical_except(&self, exclude_id: u32, bytes: &[u8]) {
        let addrs: Vec<SocketAddr> = match self.shared.lock() {
            Ok(g) => g
                .players
                .values()
                .filter(|p| p.id != exclude_id)
                .map(|p| p.addr)
                .collect(),
            Err(_) => return,
        };
        for addr in addrs {
            self.send_critical(addr, bytes);
        }
    }

    /// `v4.2.8` (P0-9): Spatial AOI fan-out for `PKT_STATE` (`<= 350 m` full rate; `> 350 m`
    /// throttled to `2 Hz` map-blip heartbeat; `PKT_HELLO` always sends immediately).
    fn broadcast_state_aoi(
        &mut self,
        sender_id: u32,
        sender_pos: [f32; 3],
        is_hello: bool,
        bytes: &[u8],
        now: Instant,
    ) {
        let sender_valid =
            sender_pos[0].abs() > 0.25 || sender_pos[1].abs() > 0.25 || sender_pos[2].abs() > 0.25;
        let recipients: Vec<(u32, SocketAddr, [f32; 3])> = match self.shared.lock() {
            Ok(g) => g
                .players
                .values()
                .filter(|p| p.id != sender_id)
                .map(|p| (p.id, p.addr, p.pos))
                .collect(),
            Err(_) => return,
        };
        for (recv_id, addr, recv_pos) in recipients {
            if is_hello || !sender_valid {
                let _ = self.sock.send_to(bytes, addr);
                continue;
            }
            let recv_valid =
                recv_pos[0].abs() > 0.25 || recv_pos[1].abs() > 0.25 || recv_pos[2].abs() > 0.25;
            let dx = sender_pos[0] - recv_pos[0];
            let dy = sender_pos[1] - recv_pos[1];
            let dz = sender_pos[2] - recv_pos[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if !recv_valid || !dist_sq.is_finite() || dist_sq <= AOI_FULL_RATE_DIST_SQ {
                let _ = self.sock.send_to(bytes, addr);
                self.aoi_far_last_tx.remove(&(sender_id, recv_id));
            } else {
                let due = self
                    .aoi_far_last_tx
                    .get(&(sender_id, recv_id))
                    .map_or(true, |&prev| now.duration_since(prev) >= AOI_FAR_HEARTBEAT_INTERVAL);
                if due {
                    self.aoi_far_last_tx.insert((sender_id, recv_id), now);
                    let _ = self.sock.send_to(bytes, addr);
                }
            }
        }
    }

    fn send_master_heartbeat(&self) {
        if !self.cfg.public || self.cfg.master_relays.is_empty() {
            return;
        }
        let (player_count, has_lua) = match self.shared.lock() {
            Ok(g) => (
                g.players.len().min(usize::from(u16::MAX)) as u16,
                !g.loaded_resources.is_empty(),
            ),
            Err(_) => return,
        };
        let mut flags = RLY_FLAG_PUBLIC | RLY_FLAG_DEDICATED;
        if has_lua {
            flags |= RLY_FLAG_LUA;
        }
        if self.pass_hash64 != 0 {
            flags |= RLY_FLAG_PASSWORD;
        }
        if self.cfg.friendly_fire {
            flags |= RLY_FLAG_FRIENDLY_FIRE;
        }
        if self.cfg.fair_play_no_godmode {
            flags |= RLY_FLAG_FAIR_PLAY_NO_GODMODE;
        }
        let pkt = RelayMessage::RegisterDedicated {
            server_id: self.server_id,
            flags,
            player_count,
            max_players: self.cfg.max_players,
            game_port: self.local_addr.port(),
            room_code: RoomCode::ZERO,
            name: self.cfg.name.clone(),
            host_name: self.cfg.host_name.clone(),
            description: self.cfg.description.clone(),
            tags: self.cfg.tags.clone(),
            public_addr: self.cfg.public_addr.clone(),
            version: SERVER_VERSION.to_owned(),
        }
        .encode();
        let addrs: Vec<SocketAddr> = self
            .resolved_master_relays
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for sa in addrs {
            let _ = self.sock.send_to(&pkt, sa);
        }
    }

    fn send_master_unregister(&self) {
        if self.cfg.master_relays.is_empty() {
            return;
        }
        let pkt = RelayMessage::UnregisterDedicated {
            server_id: self.server_id,
        }
        .encode();
        let addrs: Vec<SocketAddr> = self
            .resolved_master_relays
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for sa in addrs {
            let _ = self.sock.send_to(&pkt, sa);
        }
    }

    fn send_server_chat(&mut self, addr: SocketAddr, text: String) {
        self.chat_seq = self.chat_seq.wrapping_add(1).max(1);
        let pkt = ChatPacket {
            sender_peer_id: 0,
            platform: PlatformTag::Unknown,
            flags: CHAT_FLAG_SYSTEM,
            seq: self.chat_seq,
            name: "Server".to_owned(),
            text,
        }
        .encode();
        let _ = self.sock.send_to(&pkt, addr);
    }

    fn send_restore_saved_position(&self, addr: SocketAddr, pos: [f32; 3]) {
        if !self.cfg.restore_saved_position
            || !pos[0].is_finite()
            || !pos[1].is_finite()
            || !pos[2].is_finite()
        {
            return;
        }
        if pos[0].hypot(pos[1]) > 1.0 || pos[2].abs() > 1.0 {
            let tp_pkt = CoopEvent {
                peer_id: 0,
                kind: CoopEventKind::ServerTeleport { pos },
            }
            .encode();
            self.send_critical(addr, &tp_pkt);
        }
    }

    fn autosave_all(&self) {
        let mut guard = match self.shared.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        // Never persist unauthenticated sessions so an unlogged-in joiner cannot overwrite saved state.
        let records: Vec<_> = guard
            .players
            .values()
            .filter(|p| p.authenticated)
            .map(LivePlayer::to_db_record)
            .collect();
        if records.is_empty() {
            return;
        }
        if let Err(e) = guard.db.save_players_batch(&records) {
            let msg = format!("[db] autosave failed: {e}");
            eprintln!("{msg}");
            guard.push_log(msg);
        }
    }

    fn drain_actions(&mut self) {
        let actions: Vec<ServerAction> = {
            let Ok(mut guard) = self.shared.lock() else {
                return;
            };
            std::mem::take(&mut guard.actions)
        };
        for act in actions {
            match act {
                ServerAction::Notify {
                    target_id,
                    title,
                    body,
                } => {
                    let pkt = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerNotify { title, body },
                    }
                    .encode();
                    self.send_to_target(target_id, &pkt);
                }
                ServerAction::Chat {
                    target_id,
                    sender,
                    text,
                    system,
                } => {
                    self.chat_seq = self.chat_seq.wrapping_add(1).max(1);
                    let pkt = ChatPacket {
                        sender_peer_id: 0,
                        platform: PlatformTag::Unknown,
                        flags: if system { CHAT_FLAG_SYSTEM } else { 0 },
                        seq: self.chat_seq,
                        name: sender,
                        text,
                    }
                    .encode();
                    self.send_to_target(target_id, &pkt);
                }
                ServerAction::Teleport { target_id, pos } => {
                    let pkt = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerTeleport { pos },
                    }
                    .encode();
                    self.send_to_target(target_id, &pkt);
                }
                ServerAction::SpawnVehicle {
                    target_id,
                    model_hash,
                    pos,
                    heading_deg,
                } => {
                    let pkt = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerSpawnVeh {
                            model_hash,
                            pos,
                            heading_deg,
                        },
                    }
                    .encode();
                    self.send_to_target(target_id, &pkt);
                }
                ServerAction::SetCash {
                    target_id,
                    cash,
                    bank,
                } => {
                    let pkt = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerSetCash { cash, bank },
                    }
                    .encode();
                    self.send_to_target_critical(target_id, &pkt);
                }
                ServerAction::SyncWorld {
                    weather_idx,
                    hour,
                    minute,
                } => {
                    let pkt = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerWorldState {
                            weather_idx,
                            hour,
                            minute,
                        },
                    }
                    .encode();
                    self.send_to_target_critical(0, &pkt);
                }
                ServerAction::Kick { target_id, reason } => {
                    self.disconnect_player(target_id, &reason, false);
                }
                ServerAction::Ban { target_id, reason } => {
                    self.disconnect_player(target_id, &reason, true);
                }
            }
        }
    }

    fn send_to_target(&self, target_id: u32, bytes: &[u8]) {
        let addrs: Vec<SocketAddr> = match self.shared.lock() {
            Ok(g) => {
                if target_id == 0 {
                    g.players.values().map(|p| p.addr).collect()
                } else {
                    g.players.get(&target_id).map(|p| p.addr).into_iter().collect()
                }
            }
            Err(_) => return,
        };
        for addr in addrs {
            let _ = self.sock.send_to(bytes, addr);
        }
    }

    fn send_to_target_critical(&self, target_id: u32, bytes: &[u8]) {
        let addrs: Vec<SocketAddr> = match self.shared.lock() {
            Ok(g) => {
                if target_id == 0 {
                    g.players.values().map(|p| p.addr).collect()
                } else {
                    g.players.get(&target_id).map(|p| p.addr).into_iter().collect()
                }
            }
            Err(_) => return,
        };
        for addr in addrs {
            self.send_critical(addr, bytes);
        }
    }

    fn broadcast_except(&self, exclude_id: u32, bytes: &[u8]) {
        let addrs: Vec<SocketAddr> = match self.shared.lock() {
            Ok(g) => g
                .players
                .values()
                .filter(|p| p.id != exclude_id)
                .map(|p| p.addr)
                .collect(),
            Err(_) => return,
        };
        for addr in addrs {
            let _ = self.sock.send_to(bytes, addr);
        }
    }

    /// Sends an authoritative `EVT_WORLD_SYNC_AUTHORITY` packet to one connected player
    /// carrying the current `world_sync_authority_id` and that player's own `is_admin` flag.
    fn send_authority_sync_to_player(&self, target_id: u32) {
        let info: Option<(SocketAddr, bool)> = self.shared.lock().ok().and_then(|g| {
            g.players.get(&target_id).map(|p| {
                (
                    p.addr,
                    p.is_admin() || self.cfg.is_configured_admin(&p.uid, &p.name),
                )
            })
        });
        if let Some((addr, is_admin)) = info {
            let pkt = CoopEvent {
                peer_id: 0,
                kind: CoopEventKind::WorldSyncAuthority {
                    authority_peer_id: self.world_sync_authority_id,
                    is_admin,
                },
            }
            .encode();
            self.send_critical(addr, &pkt);
        }
    }

    /// Broadcasts personalized `EVT_WORLD_SYNC_AUTHORITY` updates to all connected players.
    fn send_authority_sync_to_all(&self) {
        let targets: Vec<(SocketAddr, bool)> = match self.shared.lock() {
            Ok(g) => g
                .players
                .values()
                .map(|p| {
                    (
                        p.addr,
                        p.is_admin() || self.cfg.is_configured_admin(&p.uid, &p.name),
                    )
                })
                .collect(),
            Err(_) => return,
        };
        for (addr, is_admin) in targets {
            let pkt = CoopEvent {
                peer_id: 0,
                kind: CoopEventKind::WorldSyncAuthority {
                    authority_peer_id: self.world_sync_authority_id,
                    is_admin,
                },
            }
            .encode();
            self.send_critical(addr, &pkt);
        }
    }

    /// Elects the lowest connected `player_id` as the single authoritative World-Sync host
    /// (`0` when empty OR when `max_players > 16`, so large servers run local ambient traffic
    /// across the whole map instead of deserting areas >100 m from Player #1!).
    fn sync_world_sync_authority(&mut self) -> bool {
        let elected_notify: Option<(u32, SocketAddr)> = {
            let Ok(mut guard) = self.shared.lock() else {
                return false;
            };
            let lowest = if self.cfg.max_players > 16 {
                0
            } else {
                guard.players.keys().copied().min().unwrap_or(0)
            };
            if lowest == self.world_sync_authority_id {
                return false;
            }
            self.world_sync_authority_id = lowest;
            guard.world_sync_authority_id = lowest;
            if lowest != 0
                && let Some(p) = guard.players.get(&lowest)
            {
                let addr = p.addr;
                let name = p.name.clone();
                guard.push_log(format!(
                    "[server] world-sync authority elected: '{name}' (id={lowest})"
                ));
                Some((lowest, addr))
            } else {
                guard.push_log("[server] world-sync authority cleared (0 players online)".to_owned());
                None
            }
        };
        self.send_authority_sync_to_all();
        if let Some((_id, addr)) = elected_notify {
            let notify = CoopEvent {
                peer_id: 0,
                kind: CoopEventKind::ServerNotify {
                    title: "World Sync Host".to_owned(),
                    body: "You are now the server World-Sync authority.".to_owned(),
                },
            }
            .encode();
            let _ = self.sock.send_to(&notify, addr);
        }
        true
    }

    fn disconnect_player(&mut self, target_id: u32, reason: &str, ban: bool) {
        let removed = {
            let Ok(mut guard) = self.shared.lock() else {
                return;
            };
            let Some(player) = guard.players.remove(&target_id) else {
                return;
            };
            if player.authenticated {
                let rec = player.to_db_record();
                let _ = guard.db.save_player(&rec);
            }
            if ban {
                let _ = guard.db.set_player_ban(&player.uid, true, reason);
            }
            guard.push_log(format!(
                "[server] {} player '{}' (id={}, uid={}): {}",
                if ban { "banned" } else { "disconnected" },
                player.name,
                player.id,
                player.uid,
                reason
            ));
            player
        };
        self.addr_to_id.remove(&removed.addr);
        self.aoi_far_last_tx
            .retain(|&(s, r), _| s != removed.id && r != removed.id);
        if self.active_tag_active && self.active_tag_it_peer_id == removed.id {
            let next_it = self
                .shared
                .lock()
                .ok()
                .and_then(|g| g.players.keys().copied().min())
                .unwrap_or(0);
            self.active_tag_it_peer_id = next_it;
            if next_it == 0 {
                self.active_tag_active = false;
            }
        }
        let is_explicit_kick = !ban
            && reason != "Left server"
            && reason != "Connection timed out"
            && reason != "Reconnected from another session";
        if is_explicit_kick {
            let until = Instant::now() + Duration::from_secs(5);
            self.kick_ip_cooldowns.insert(removed.addr.ip(), until);
            if !removed.uid.is_empty() {
                self.kick_uid_cooldowns.insert(removed.uid.clone(), until);
            }
        }
        let _ = self.sync_world_sync_authority();

        let reject = DedicatedAuthReply {
            accepted: false,
            assigned_peer_id: 0,
            max_players: self.cfg.max_players,
            message: if ban {
                format!("Banned: {reason}")
            } else {
                reason.to_owned()
            },
        }
        .encode();
        self.send_critical(removed.addr, &reject);

        let notify = CoopEvent {
            peer_id: 0,
            kind: CoopEventKind::ServerNotify {
                title: if ban { "Banned" } else { "Disconnected" }.to_owned(),
                body: reason.to_owned(),
            },
        }
        .encode();
        let _ = self.sock.send_to(&notify, removed.addr);

        let bye = CoopStatePacket {
            kind: PKT_BYE,
            peer_id: removed.id,
            name: removed.name.clone(),
            ..CoopStatePacket::default()
        }
        .encode();
        self.broadcast_critical_except(removed.id, &bye);

        self.lua_rt.emit_player_leave(&removed, reason);
        self.drain_actions();
    }

    fn admit_player(
        &mut self,
        src: SocketAddr,
        requested_peer_id: u32,
        player_uid: String,
        display_name: String,
        platform: PlatformTag,
        supplied_pass_hash64: u64,
        send_auth_reply: bool,
        now: Instant,
    ) -> std::result::Result<(u32, bool), (RoomErrorCode, String)> {
        if self.pass_hash64 != 0 && supplied_pass_hash64 != self.pass_hash64 {
            return Err((RoomErrorCode::Unauthorized, "Invalid server password".to_owned()));
        }
        let src_ip_str = src.ip().to_string();
        if let Ok(guard) = self.shared.lock()
            && let Ok(Some(ip_reason)) = guard.db.is_ip_banned(&src_ip_str)
        {
            let msg = if ip_reason.is_empty() {
                "Your IP address is banned from this server".to_owned()
            } else {
                format!("IP Banned: {ip_reason}")
            };
            return Err((RoomErrorCode::Banned, msg));
        }
        self.kick_ip_cooldowns.retain(|_, &mut until| until > now);
        self.kick_uid_cooldowns.retain(|_, &mut until| until > now);
        if self.kick_ip_cooldowns.contains_key(&src.ip()) {
            return Err((
                RoomErrorCode::Banned,
                "Recently kicked — please wait 5 seconds before rejoining.".to_owned(),
            ));
        }

        // If already connected from this address, refresh and return existing ID.
        if let Some(&existing_id) = self.addr_to_id.get(&src)
            && let Ok(mut guard) = self.shared.lock()
            && let Some(p) = guard.players.get_mut(&existing_id)
        {
            p.last_pkt = now;
            if !display_name.trim().is_empty() {
                p.name = display_name.trim().to_owned();
            }
            if send_auth_reply {
                let reply = DedicatedAuthReply {
                    accepted: true,
                    assigned_peer_id: existing_id,
                    max_players: self.cfg.max_players,
                    message: format!("Connected to {}", self.cfg.name),
                }
                .encode_with_flags(self.cfg.server_policy_flags());
                let _ = self.sock.send_to(&reply, src);
            }
            return Ok((existing_id, false));
        }

        let trimmed_uid = player_uid.trim();
        let is_fallback_uid = trimmed_uid.is_empty()
            || trimmed_uid.starts_with("name_")
            || trimmed_uid.starts_with("peer_");
        if !self.cfg.allow_name_fallback_uid && is_fallback_uid {
            return Err((
                RoomErrorCode::Unauthorized,
                "This server requires a persistent player UID (join via Launcher).".to_owned(),
            ));
        }

        let _ = requested_peer_id;
        let assigned_id = self.alloc_peer_id();
        // `v4.2.9` (`P0-9`): Compute `eff_uid` BEFORE kick-cooldown, UID ban, and duplicate-session
        // eviction so fallback `name_*` UIDs obey identical ban, cooldown, and dedup rules!
        let eff_uid = if trimmed_uid.is_empty() {
            fallback_player_uid(&display_name, assigned_id)
        } else {
            trimmed_uid.to_owned()
        };
        if self.kick_uid_cooldowns.contains_key(&eff_uid) {
            return Err((
                RoomErrorCode::Banned,
                "Recently kicked — please wait 5 seconds before rejoining.".to_owned(),
            ));
        }
        // Check persistent UID ban BEFORE evicting any existing session!
        if let Ok(guard) = self.shared.lock()
            && let Ok(Some(rec)) = guard.db.get_player(&eff_uid)
            && rec.banned
        {
            let msg = if rec.ban_reason.is_empty() {
                "You are banned from this server".to_owned()
            } else {
                format!("Banned: {}", rec.ban_reason)
            };
            return Err((RoomErrorCode::Banned, msg));
        }

        // `v4.2.8` (P0-8) + `v4.2.9` (P0-9): If the same `eff_uid` is already connected from a
        // DIFFERENT `SocketAddr` (e.g. crash/reconnect), evict & save the old session FIRST
        // before loading the SQLite row for the new session!
        let dup_old_id = self
            .shared
            .lock()
            .ok()
            .and_then(|g| g.find_player_id_by_uid(&eff_uid));
        if let Some(old_id) = dup_old_id {
            self.disconnect_player(old_id, "Reconnected from another session", false);
        }

        let eff_name = if display_name.trim().is_empty() {
            format!("Player{assigned_id}")
        } else {
            display_name.trim().to_owned()
        };

        let (player, is_new, has_account_pw, world_state, existing_hellos, existing_bags) = {
            let mut guard = self.shared.lock().expect("shared mutex");
            if guard.players.len() >= usize::from(self.cfg.max_players) {
                return Err((RoomErrorCode::RoomFull, "Server is full".to_owned()));
            }
            let (rec, is_new) = guard
                .db
                .upsert_player_login(&eff_uid, &eff_name)
                .map_err(|e| (RoomErrorCode::InvalidPacket, format!("DB error: {e}")))?;
            let _ = guard.db.set_player_last_ip(&eff_uid, &src_ip_str);
            let has_pw = guard
                .db
                .get_player_auth(&eff_uid)
                .ok()
                .flatten()
                .is_some();
            let mut live = LivePlayer::from_db_record(assigned_id, src, platform, rec, now);
            live.authenticated = !self.cfg.require_account_auth;
            if self.cfg.is_configured_admin(&live.uid, &live.name) && !live.is_admin() {
                live.role = "admin".to_owned();
                let _ = guard.db.set_player_role(&live.uid, "admin");
            }
            let next_auth_id = if self.cfg.max_players > 16 {
                0
            } else {
                guard
                    .players
                    .keys()
                    .copied()
                    .chain(std::iter::once(assigned_id))
                    .min()
                    .unwrap_or(0)
            };
            let existing: Vec<[u8; 160]> = guard
                .players
                .values()
                .filter_map(|other| {
                    other.last_state.as_ref().map(|prev| {
                        let mut stamped = prev.clone();
                        self.stamp_server_state_flags(&mut stamped, other.id, next_auth_id);
                        stamped.encode()
                    })
                })
                .collect();
            let mut bags: Vec<Vec<u8>> = Vec::new();
            for other in guard.players.values() {
                if let Some(ref b) = other.cached_ped_bag {
                    bags.push(b.clone());
                }
                if let Some(ref b) = other.cached_veh_bag {
                    bags.push(b.clone());
                }
                if let Some(ref b) = other.cached_meta_bag {
                    bags.push(b.clone());
                }
            }
            let world = guard.world;
            guard.players.insert(assigned_id, live.clone());
            guard.push_log(format!(
                "[server] player '{}' joined (id={}, uid={}, ip={}, role={}, new={})",
                live.name, live.id, live.uid, src_ip_str, live.role, is_new
            ));
            (live, is_new, has_pw, world, existing, bags)
        };

        self.addr_to_id.insert(src, assigned_id);

        // Send auth acknowledgement FIRST so clients waiting on handshake never drop welcome RPCs!
        if send_auth_reply {
            let reply = DedicatedAuthReply {
                accepted: true,
                assigned_peer_id: assigned_id,
                max_players: self.cfg.max_players,
                message: format!("Connected to {}", self.cfg.name),
            }
            .encode_with_flags(self.cfg.server_policy_flags());
            let _ = self.sock.send_to(&reply, src);
        }

        if !self.sync_world_sync_authority() {
            self.send_authority_sync_to_player(assigned_id);
        }

        // Send initial cash balance & world state redundantly (2x) so UDP loss never drops welcome RPCs.
        let cash_pkt = CoopEvent {
            peer_id: 0,
            kind: CoopEventKind::ServerSetCash {
                cash: player.cash,
                bank: player.bank,
            },
        }
        .encode();
        self.send_critical(src, &cash_pkt);

        // `v4.2.9` (`P1-13`): Restore returning player's last saved position when enabled & authenticated!
        if !is_new && player.authenticated {
            self.send_restore_saved_position(src, player.pos);
        }

        if self.cfg.require_account_auth && !player.authenticated {
            let prompt = if has_account_pw {
                "Account protected: type /login <password> in chat to unlock gameplay."
            } else {
                "Account required: type /register <password> in chat to create your login."
            };
            let auth_notify = CoopEvent {
                peer_id: 0,
                kind: CoopEventKind::ServerNotify {
                    title: "Account Login Required".to_owned(),
                    body: prompt.to_owned(),
                },
            }
            .encode();
            self.send_critical(src, &auth_notify);
            self.send_server_chat(src, prompt.to_owned());
        }

        if world_state.weather_idx >= 0 || world_state.hour >= 0 || world_state.minute >= 0 {
            let ws_pkt = CoopEvent {
                peer_id: 0,
                kind: CoopEventKind::ServerWorldState {
                    weather_idx: world_state.weather_idx,
                    hour: world_state.hour,
                    minute: world_state.minute,
                },
            }
            .encode();
            self.send_critical(src, &ws_pkt);
        }

        // Introduce currently connected players & unicast their cached StateBags directly to the newcomer!
        for pkt in existing_hellos {
            let _ = self.sock.send_to(&pkt, src);
        }
        for bag in existing_bags {
            let _ = self.sock.send_to(&bag, src);
        }

        self.lua_rt.emit_player_join(&player, is_new);
        self.drain_actions();
        Ok((assigned_id, true))
    }

    fn handle_datagram(&mut self, src: SocketAddr, buf: &[u8], now: Instant) {
        if buf.len() < 6 {
            return;
        }

        // 1. Dedicated auth handshake (`MYSA` v1) — carries persistent `player_uid` + optional `pass_hash64`.
        if buf[0..4] == DEDICATED_AUTH_MAGIC {
            let Some(req) = DedicatedAuthRequest::decode(buf) else {
                return;
            };
            if let Err((_code, reason)) = self.admit_player(
                src,
                req.peer_id,
                req.player_uid,
                req.display_name,
                req.platform,
                req.pass_hash64,
                true,
                now,
            ) {
                let reply = DedicatedAuthReply {
                    accepted: false,
                    assigned_peer_id: 0,
                    max_players: self.cfg.max_players,
                    message: reason.clone(),
                }
                .encode();
                let _ = self.sock.send_to(&reply, src);
                let notify = CoopEvent {
                    peer_id: 0,
                    kind: CoopEventKind::ServerNotify {
                        title: "Connection Rejected".to_owned(),
                        body: reason,
                    },
                }
                .encode();
                let _ = self.sock.send_to(&notify, src);
            }
            return;
        }

        // 2. `MYRL` v1 Ping/Pong so the Desktop Launcher & clients can measure direct server RTT!
        if buf[0..4] == RELAY_MAGIC {
            if let Some(RelayMessage::Ping { nonce, client_ms }) = RelayMessage::decode(buf) {
                let pong = RelayMessage::Pong { nonce, client_ms }.encode();
                let _ = self.sock.send_to(&pong, src);
            }
            return;
        }

        // 3. `MYCP` v3 gameplay datagrams.
        if buf[0..4] != COOP_MAGIC || buf[4] != COOP_PROTO_VER {
            return;
        }
        let pkt_kind = buf[5];
        match pkt_kind {
            PKT_HELLO | PKT_STATE => {
                let Some(mut st) = CoopStatePacket::decode(buf) else {
                    return;
                };
                // `v4.2.9` (`P0-8`): Reject non-finite `pos`/`heading` on UDP ingress so malformed
                // packets can never poison SQLite autosave batches or other players' world coordinates!
                if !st.pos[0].is_finite()
                    || !st.pos[1].is_finite()
                    || !st.pos[2].is_finite()
                    || !st.heading_deg.is_finite()
                {
                    return;
                }
                for v in &mut st.vel {
                    if !v.is_finite() {
                        *v = 0.0;
                    }
                }
                for v in &mut st.veh_pos {
                    if !v.is_finite() {
                        *v = 0.0;
                    }
                }
                if !st.veh_heading_deg.is_finite() {
                    st.veh_heading_deg = 0.0;
                }
                let player_id = if let Some(&id) = self.addr_to_id.get(&src) {
                    id
                } else {
                    // Auto-admit passwordless direct MYCP clients seamlessly!
                    match self.admit_player(
                        src,
                        st.peer_id,
                        String::new(),
                        st.name.clone(),
                        st.platform,
                        0,
                        false,
                        now,
                    ) {
                        Ok((id, _)) => id,
                        Err((_code, reason)) => {
                            let reply = DedicatedAuthReply {
                                accepted: false,
                                assigned_peer_id: 0,
                                max_players: self.cfg.max_players,
                                message: reason.clone(),
                            }
                            .encode();
                            let _ = self.sock.send_to(&reply, src);
                            return;
                        }
                    }
                };

                // Strip ALL client policy bits & stamp authoritative server policy flags,
                // elected World-Sync authority `FLAG_IS_HOST`, and canonical `peer_id` before forwarding.
                self.stamp_server_state_flags(&mut st, player_id, self.world_sync_authority_id);
                let fwd_bytes = st.encode();

                let mut fire_move: Option<LivePlayer> = None;
                let mut fire_veh: Option<(LivePlayer, u64)> = None;
                let mut fire_death: Option<LivePlayer> = None;
                {
                    let mut guard = self.shared.lock().expect("shared mutex");
                    if let Some(p) = guard.players.get_mut(&player_id) {
                        let was_in_veh = p.in_vehicle;
                        let was_dead = p.dead;
                        let now_in_veh = (st.flags & FLAG_IN_VEHICLE) != 0
                            || (st.action_flags & ACT_IN_VEH) != 0;
                        let now_dead = (st.action_flags & ACT_DEAD) != 0;

                        p.last_pkt = now;
                        if !p.authenticated {
                            return;
                        }
                        p.pos = st.pos;
                        p.heading = st.heading_deg;
                        if st.ped_model != 0 {
                            p.model_hash = st.ped_model;
                        }
                        p.in_vehicle = now_in_veh;
                        p.veh_model = if now_in_veh { st.veh_model } else { 0 };
                        p.dead = now_dead;
                        if !st.name.trim().is_empty() {
                            p.name = st.name.trim().to_owned();
                        }
                        p.last_state = Some(st.clone());

                        let dx = p.pos[0] - p.last_move_emit_pos[0];
                        let dy = p.pos[1] - p.last_move_emit_pos[1];
                        let dz = p.pos[2] - p.last_move_emit_pos[2];
                        let dist_sq = dx * dx + dy * dy + dz * dz;
                        if dist_sq >= 25.0
                            && now.duration_since(p.last_move_emit_at) >= Duration::from_millis(500)
                        {
                            p.last_move_emit_pos = p.pos;
                            p.last_move_emit_at = now;
                            fire_move = Some(p.clone());
                        }
                        if !was_in_veh && now_in_veh {
                            fire_veh = Some((p.clone(), p.veh_model));
                        }
                        if !was_dead && now_dead {
                            fire_death = Some(p.clone());
                        }
                    }
                }

                self.broadcast_state_aoi(
                    player_id,
                    st.pos,
                    pkt_kind == PKT_HELLO,
                    &fwd_bytes,
                    now,
                );

                if let Some(p) = fire_move {
                    self.lua_rt.emit_player_move(&p);
                }
                if let Some((p, vm)) = fire_veh {
                    self.lua_rt.emit_vehicle_enter(&p, vm);
                }
                if let Some(p) = fire_death {
                    self.lua_rt.emit_player_death(&p);
                }
                self.drain_actions();
            }

            PKT_BYE => {
                if let Some(&player_id) = self.addr_to_id.get(&src) {
                    self.disconnect_player(player_id, "Left server", false);
                }
            }

            PKT_CHAT => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                let Some(mut chat) = ChatPacket::decode(buf) else {
                    return;
                };
                let player = {
                    let mut guard = self.shared.lock().expect("shared mutex");
                    let Some(p) = guard.players.get_mut(&player_id) else {
                        return;
                    };
                    p.last_pkt = now;
                    p.clone()
                };
                let text = chat.text.trim().to_owned();
                if text.is_empty() {
                    return;
                }

                // Slash command routing: `/cmd arg1 arg2 ...`
                if let Some(stripped) = text.strip_prefix('/') {
                    let mut tokens = stripped.split_whitespace();
                    let cmd = tokens.next().unwrap_or("");
                    let args: Vec<String> = tokens.map(str::to_owned).collect();
                    let cmd_lower = cmd.to_ascii_lowercase();
                    // `v4.2.9`: Built-in `/register <pass>` & `/login <pass>` account auth commands
                    // (handled before Lua dispatch and NEVER broadcast to chat!).
                    if self.cfg.require_account_auth
                        && (cmd_lower == "register" || cmd_lower == "login")
                    {
                        let pass = args.first().map(String::as_str).unwrap_or("");
                        if cmd_lower == "register" {
                            if player.authenticated {
                                self.send_server_chat(
                                    src,
                                    "You are already logged in.".to_owned(),
                                );
                                return;
                            }
                            if pass.len() < 4 || pass.len() > 64 {
                                self.send_server_chat(
                                    src,
                                    "Usage: /register <password> (4..64 characters).".to_owned(),
                                );
                                return;
                            }
                            let mut registered_ok = false;
                            let mut err_msg: Option<String> = None;
                            if let Ok(mut guard) = self.shared.lock() {
                                if guard
                                    .db
                                    .get_player_auth(&player.uid)
                                    .ok()
                                    .flatten()
                                    .is_some()
                                {
                                    err_msg = Some(
                                        "Account already registered. Use /login <password>."
                                            .to_owned(),
                                    );
                                } else {
                                    let salt = generate_password_salt(&player.uid);
                                    let hash_hex = hash_account_password(&salt, pass);
                                    if guard
                                        .db
                                        .set_player_auth(&player.uid, &salt, &hash_hex)
                                        .is_ok()
                                    {
                                        if let Some(p) = guard.players.get_mut(&player_id) {
                                            p.authenticated = true;
                                        }
                                        registered_ok = true;
                                    } else {
                                        err_msg = Some("Failed saving account password.".to_owned());
                                    }
                                }
                            }
                            if registered_ok {
                                self.send_server_chat(
                                    src,
                                    "Account registered and logged in!".to_owned(),
                                );
                            } else if let Some(msg) = err_msg {
                                self.send_server_chat(src, msg);
                            }
                            return;
                        }
                        if cmd_lower == "login" {
                            if player.authenticated {
                                self.send_server_chat(
                                    src,
                                    "You are already logged in.".to_owned(),
                                );
                                return;
                            }
                            if pass.is_empty() {
                                self.send_server_chat(
                                    src,
                                    "Usage: /login <password>.".to_owned(),
                                );
                                return;
                            }
                            let mut restored_pos: Option<[f32; 3]> = None;
                            let mut err_msg: Option<String> = None;
                            if let Ok(mut guard) = self.shared.lock() {
                                match guard.db.get_player_auth(&player.uid).ok().flatten() {
                                    None => {
                                        err_msg = Some(
                                            "No password set yet. Use /register <password> first."
                                                .to_owned(),
                                        );
                                    }
                                    Some((salt, expected_hash)) => {
                                        if verify_account_password(&salt, pass, &expected_hash) {
                                            if let Some(p) = guard.players.get_mut(&player_id) {
                                                p.authenticated = true;
                                                restored_pos = Some(p.pos);
                                            }
                                        } else {
                                            err_msg = Some("Incorrect password.".to_owned());
                                        }
                                    }
                                }
                            }
                            if let Some(pos) = restored_pos {
                                self.send_server_chat(src, "Login successful! Welcome back.".to_owned());
                                self.send_restore_saved_position(src, pos);
                            } else if let Some(msg) = err_msg {
                                self.send_server_chat(src, msg);
                            }
                            return;
                        }
                    }
                    if !player.authenticated {
                        self.send_server_chat(
                            src,
                            "Please /register <password> or /login <password> first.".to_owned(),
                        );
                        return;
                    }
                    let handled = self.lua_rt.dispatch_command(&player, cmd, &args);
                    if !handled {
                        self.send_server_chat(
                            src,
                            format!("Unknown command '/{cmd}'. Type /help for commands."),
                        );
                    }
                    self.drain_actions();
                    return;
                }

                if !player.authenticated {
                    self.send_server_chat(
                        src,
                        "Please /register <password> or /login <password> before chatting."
                            .to_owned(),
                    );
                    return;
                }

                // Normal chat message: allow Lua `chatMessage` handlers to inspect or cancel.
                let allow_broadcast = self.lua_rt.emit_chat_message(&player, &text);
                self.drain_actions();
                if allow_broadcast {
                    chat.sender_peer_id = player_id;
                    chat.name = player.name;
                    let encoded = chat.encode();
                    self.broadcast_except(player_id, &encoded);
                }
            }

            PKT_EVENT => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                let (is_admin, is_auth) = if let Ok(mut guard) = self.shared.lock()
                    && let Some(p) = guard.players.get_mut(&player_id)
                {
                    p.last_pkt = now;
                    (
                        p.is_admin() || self.cfg.is_configured_admin(&p.uid, &p.name),
                        p.authenticated,
                    )
                } else {
                    (false, false)
                };
                if !is_auth {
                    return;
                }
                let is_authority =
                    self.world_sync_authority_id != 0 && player_id == self.world_sync_authority_id;
                // Never allow clients to spoof `EVT_SERVER_*`, `WorldSyncAuthority`, or `PeerKicked`.
                if let Some(mut evt) = CoopEvent::decode(buf) {
                    if matches!(
                        evt.kind,
                        CoopEventKind::ServerNotify { .. }
                            | CoopEventKind::ServerTeleport { .. }
                            | CoopEventKind::ServerWorldState { .. }
                            | CoopEventKind::ServerSpawnVeh { .. }
                            | CoopEventKind::ServerSetCash { .. }
                            | CoopEventKind::WorldSyncAuthority { .. }
                            | CoopEventKind::PeerKicked { .. }
                    ) {
                        return;
                    }
                    if matches!(evt.kind, CoopEventKind::SummonAll { .. }) && !is_admin {
                        return;
                    }
                    if matches!(
                        evt.kind,
                        CoopEventKind::CutsceneStart { .. }
                            | CoopEventKind::CutsceneSync { .. }
                            | CoopEventKind::CutsceneEnd { .. }
                            | CoopEventKind::MissionObjective { .. }
                            | CoopEventKind::WorldNpcCombatState { .. }
                    ) && !(is_admin || is_authority)
                    {
                        return;
                    }
                    // `v4.2.8` (P0-6): Authoritative DamageHit security — drop when PvP is disabled,
                    // reject broadcast `target_peer_id == 0`, clamp `damage <= 500.0`, and preserve
                    // trailing `hit_seq` for full-auto client deduplication!
                    if let CoopEventKind::DamageHit {
                        target_peer_id,
                        damage,
                        weapon_hash,
                        bone_tag,
                        lethal,
                    } = evt.kind
                    {
                        if !self.cfg.friendly_fire
                            || target_peer_id == 0
                            || !damage.is_finite()
                            || damage <= 0.0
                        {
                            return;
                        }
                        let clamped_dmg = damage.clamp(0.0, SERVER_MAX_DAMAGE_HIT);
                        let hit_seq = CoopEvent::peek_damage_hit_seq(buf).unwrap_or(0);
                        let sanitized = CoopEvent::encode_damage_hit_with_seq(
                            player_id,
                            target_peer_id,
                            clamped_dmg,
                            weapon_hash,
                            bone_tag,
                            lethal,
                            hit_seq,
                        );
                        self.broadcast_except(player_id, &sanitized);
                        return;
                    }
                    // `v4.3.0`: Preserve trailing `hit_seq` on `EVT_WORLD_NPC_DAMAGE` so high-ROF
                    // Guest->Host NPC damage deduplicates by `(peer_id, hit_seq)` without dropping hits.
                    if let CoopEventKind::WorldNpcDamage {
                        net_ent_id,
                        damage,
                        weapon_hash,
                        lethal,
                    } = evt.kind
                    {
                        let hit_seq = CoopEvent::peek_world_npc_damage_seq(buf).unwrap_or(0);
                        let sanitized = CoopEvent::encode_world_npc_damage_with_seq(
                            player_id,
                            net_ent_id,
                            damage,
                            weapon_hash,
                            lethal,
                            hit_seq,
                        );
                        self.broadcast_except(player_id, &sanitized);
                        return;
                    }
                    // `v4.3.0`: Preserve self-healing trailing `(playback_list_hash, origin, yaw_deg)`
                    // on `EVT_CUTSCENE_SYNC` when relayed from authority/admin.
                    if let CoopEventKind::CutsceneSync {
                        scene_hash,
                        time_ms,
                    } = evt.kind
                        && let Some((pb_hash, origin, yaw_deg)) =
                            CoopEvent::peek_cutscene_sync_ext(buf)
                    {
                        let sanitized = CoopEvent::encode_cutscene_sync_full(
                            player_id,
                            scene_hash,
                            time_ms,
                            pb_hash,
                            origin,
                            yaw_deg,
                        );
                        self.broadcast_except(player_id, &sanitized);
                        return;
                    }
                    // Authoritatively stamp the sender's assigned `player_id` so no client can
                    // spoof another peer's `peer_id` on relayed `PKT_EVENT` frames!
                    evt.peer_id = player_id;
                    let sanitized = evt.encode();
                    self.broadcast_except(player_id, &sanitized);
                }
            }

            PKT_WORLD_SYNC => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                let is_auth = if let Ok(mut guard) = self.shared.lock()
                    && let Some(p) = guard.players.get_mut(&player_id)
                {
                    p.last_pkt = now;
                    p.authenticated
                } else {
                    false
                };
                if !is_auth {
                    return;
                }
                // Only forward `PKT_WORLD_SYNC` from the single elected World-Sync authority so
                // dedicated servers get clean 1:1 traffic & NPC sync with zero conflicts!
                if self.world_sync_authority_id != 0 && player_id == self.world_sync_authority_id {
                    self.broadcast_except(player_id, buf);
                }
            }

            PKT_STATE_BAG => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                if let Some(mut bag) = StateBagPacket::decode(buf) {
                    bag.peer_id = player_id;
                    let encoded = if matches!(bag.bag, BagKind::VehicleAppearance { .. }) {
                        bag.encode_with_veh_type_icon(StateBagPacket::peek_veh_type_icon(buf))
                    } else {
                        bag.encode()
                    };
                    if let Ok(mut guard) = self.shared.lock()
                        && let Some(p) = guard.players.get_mut(&player_id)
                    {
                        p.last_pkt = now;
                        match bag.bag {
                            BagKind::PedAppearance { .. } => {
                                p.cached_ped_bag = Some(encoded.clone());
                            }
                            BagKind::VehicleAppearance { .. } => {
                                p.cached_veh_bag = Some(encoded.clone());
                            }
                            BagKind::PlayerMeta { .. } => {
                                p.cached_meta_bag = Some(encoded.clone());
                            }
                        }
                    }
                    self.broadcast_except(player_id, &encoded);
                }
            }

            PKT_KILL_NOTICE => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                let is_auth = if let Ok(mut guard) = self.shared.lock()
                    && let Some(p) = guard.players.get_mut(&player_id)
                {
                    p.last_pkt = now;
                    p.authenticated
                } else {
                    false
                };
                if !is_auth {
                    return;
                }
                if let Some(mut kn) = KillNoticePacket::decode(buf) {
                    if kn.killer_peer_id != player_id && kn.victim_peer_id != player_id {
                        kn.killer_peer_id = player_id;
                    }
                    self.broadcast_except(player_id, &kn.encode());
                }
            }

            PKT_STORY_SYNC => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                let (is_admin, is_auth) = if let Ok(mut guard) = self.shared.lock()
                    && let Some(p) = guard.players.get_mut(&player_id)
                {
                    p.last_pkt = now;
                    (
                        p.is_admin() || self.cfg.is_configured_admin(&p.uid, &p.name),
                        p.authenticated,
                    )
                } else {
                    (false, false)
                };
                if !is_auth {
                    return;
                }
                let is_authority =
                    self.world_sync_authority_id != 0 && player_id == self.world_sync_authority_id;
                if let Some(mut sp) = StorySyncPacket::decode(buf) {
                    if matches!(
                        sp.msg,
                        StorySyncMsg::MissionState { .. }
                            | StorySyncMsg::MissionRetrySync { .. }
                            | StorySyncMsg::StoryModeConfig { .. }
                            | StorySyncMsg::MissionLifecycle { .. }
                            | StorySyncMsg::PartnerControl { .. }
                            | StorySyncMsg::MissionFeed { .. }
                            | StorySyncMsg::MissionBlips { .. }
                            | StorySyncMsg::DoorSync { .. }
                            | StorySyncMsg::InteriorPin { .. }
                            | StorySyncMsg::MissionObjects { .. }
                            | StorySyncMsg::ScreenFade { .. }
                            | StorySyncMsg::ScriptCamFallback { .. }
                            | StorySyncMsg::WorldEnvSync { .. }
                            | StorySyncMsg::SeatedMissionOccupants { .. }
                    ) && !(is_admin || is_authority)
                    {
                        return;
                    }
                    sp.peer_id = player_id;
                    self.broadcast_except(player_id, &sp.encode());
                }
            }

            PKT_PARTY_SYNC => {
                let Some(&player_id) = self.addr_to_id.get(&src) else {
                    return;
                };
                let (is_admin, is_auth) = if let Ok(mut guard) = self.shared.lock()
                    && let Some(p) = guard.players.get_mut(&player_id)
                {
                    p.last_pkt = now;
                    (
                        p.is_admin() || self.cfg.is_configured_admin(&p.uid, &p.name),
                        p.authenticated,
                    )
                } else {
                    (false, false)
                };
                if !is_auth {
                    return;
                }
                let is_authority =
                    self.world_sync_authority_id != 0 && player_id == self.world_sync_authority_id;
                if let Some(mut pp) = PartySyncPacket::decode(buf) {
                    // `v4.2.9` (`P0-4`): Gate ALL SpoonerPropBatch (`clear_existing: true` AND `false`),
                    // Chaos, RaceControl, and Tag start/stop on `is_admin || is_authority`, while allowing
                    // the current `[IT]` non-admin player to broadcast valid Tag bump transfers!
                    let allowed = match pp.msg {
                        PartySyncMsg::RaceProgress { .. } => true,
                        PartySyncMsg::ChaosEventBroadcast { .. }
                        | PartySyncMsg::RaceControl { .. }
                        | PartySyncMsg::SpoonerPropBatch { .. } => is_admin || is_authority,
                        PartySyncMsg::TagState {
                            active,
                            it_peer_id,
                            ..
                        } => {
                            if is_admin || is_authority {
                                self.active_tag_active = active;
                                self.active_tag_it_peer_id = if active { it_peer_id } else { 0 };
                                true
                            } else if active
                                && self.active_tag_active
                                && player_id == self.active_tag_it_peer_id
                                && it_peer_id != 0
                                && it_peer_id != player_id
                                && self
                                    .shared
                                    .lock()
                                    .ok()
                                    .is_some_and(|g| g.players.contains_key(&it_peer_id))
                            {
                                self.active_tag_it_peer_id = it_peer_id;
                                true
                            } else {
                                false
                            }
                        }
                    };
                    if !allowed {
                        return;
                    }
                    pp.peer_id = player_id;
                    self.broadcast_except(player_id, &pp.encode());
                }
            }

            _ => {}
        }
    }

    fn handle_console_command(&mut self, cmd: ConsoleCommand, stop: &AtomicBool) {
        match cmd {
            ConsoleCommand::Status => {
                let guard = self.shared.lock().expect("shared mutex");
                let res_names: Vec<&str> = guard
                    .loaded_resources
                    .iter()
                    .map(|r| r.name.as_str())
                    .collect();
                println!(
                    "[status] '{}' addr={} players={}/{} ws_auth={} resources=[{}]",
                    guard.server_name,
                    self.local_addr,
                    guard.players.len(),
                    guard.max_players,
                    self.world_sync_authority_id,
                    res_names.join(", ")
                );
            }
            ConsoleCommand::Players => {
                let guard = self.shared.lock().expect("shared mutex");
                if guard.players.is_empty() {
                    println!("[players] 0 players online.");
                } else {
                    println!("[players] {} online:", guard.players.len());
                    let mut list: Vec<&LivePlayer> = guard.players.values().collect();
                    list.sort_by_key(|p| p.id);
                    for p in list {
                        println!(
                            "  id={} uid={} name='{}' role={} cash=${} bank=${} pos=({:.1},{:.1},{:.1})",
                            p.id, p.uid, p.name, p.role, p.cash, p.bank, p.pos[0], p.pos[1], p.pos[2]
                        );
                    }
                }
            }
            ConsoleCommand::Say(msg) => {
                self.chat_seq = self.chat_seq.wrapping_add(1).max(1);
                let pkt = ChatPacket {
                    sender_peer_id: 0,
                    platform: PlatformTag::Unknown,
                    flags: CHAT_FLAG_SYSTEM,
                    seq: self.chat_seq,
                    name: "Console".to_owned(),
                    text: msg.clone(),
                }
                .encode();
                self.send_to_target(0, &pkt);
                println!("[say] {msg}");
            }
            ConsoleCommand::Kick { target_id, reason } => {
                self.disconnect_player(target_id, &reason, false);
            }
            ConsoleCommand::Ban {
                target_uid_or_id,
                reason,
            } => {
                // `v4.2.9` (`P1-13`): Resolve by ID, UID, or display name cleanly; warn on unknown
                // numeric IDs instead of inserting a bogus numeric UID tombstone row!
                let online_id = self
                    .shared
                    .lock()
                    .ok()
                    .and_then(|g| g.find_player_id_by_uid_or_name(&target_uid_or_id));
                if let Some(pid) = online_id {
                    self.disconnect_player(pid, &reason, true);
                } else if target_uid_or_id.trim().parse::<u32>().is_ok() {
                    let msg = format!(
                        "[ban] unknown numeric player ID '{target_uid_or_id}' (not online; use persistent player_uid for offline bans)"
                    );
                    eprintln!("{msg}");
                    if let Ok(mut guard) = self.shared.lock() {
                        guard.push_log(msg);
                    }
                } else if let Ok(mut guard) = self.shared.lock() {
                    let _ = guard.db.set_player_ban(&target_uid_or_id, true, &reason);
                    guard.push_log(format!(
                        "[server] offline-banned uid '{target_uid_or_id}': {reason}"
                    ));
                    println!("[ban] offline-banned '{target_uid_or_id}'");
                }
            }
            ConsoleCommand::BanIp { target, reason } => {
                let resolved_ip: Option<String> = if let Ok(ip) = target.trim().parse::<IpAddr>() {
                    Some(ip.to_string())
                } else if let Ok(guard) = self.shared.lock() {
                    if let Some(pid) = guard.find_player_id_by_uid_or_name(&target) {
                        guard.players.get(&pid).map(|p| p.addr.ip().to_string())
                    } else {
                        guard.db.get_player_last_ip(&target).ok().flatten()
                    }
                } else {
                    None
                };
                if let Some(ip_str) = resolved_ip {
                    let victims: Vec<u32> = if let Ok(mut guard) = self.shared.lock() {
                        let _ = guard.db.ban_ip(&ip_str, &reason);
                        guard.push_log(format!("[server] banned IP '{ip_str}': {reason}"));
                        println!("[banip] banned IP '{ip_str}' ({reason})");
                        guard
                            .players
                            .values()
                            .filter(|p| p.addr.ip().to_string() == ip_str)
                            .map(|p| p.id)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    for vid in victims {
                        self.disconnect_player(vid, &format!("IP Banned: {reason}"), false);
                    }
                } else {
                    let msg = format!("[banip] could not resolve IP for '{target}'");
                    eprintln!("{msg}");
                    if let Ok(mut guard) = self.shared.lock() {
                        guard.push_log(msg);
                    }
                }
            }
            ConsoleCommand::UnbanIp { ip } => {
                if let Ok(parsed_ip) = ip.trim().parse::<IpAddr>() {
                    self.kick_ip_cooldowns.remove(&parsed_ip);
                }
                if let Ok(mut guard) = self.shared.lock() {
                    match guard.db.unban_ip(&ip) {
                        Ok(true) => {
                            guard.push_log(format!("[server] unbanned IP '{ip}'"));
                            println!("[unbanip] removed IP ban for '{ip}'");
                        }
                        Ok(false) => {
                            println!("[unbanip] IP '{ip}' was not banned");
                        }
                        Err(e) => {
                            eprintln!("[unbanip] failed: {e}");
                        }
                    }
                }
            }
            ConsoleCommand::Op { target_uid_or_id } => {
                let mut notify_target: Option<(u32, SocketAddr)> = None;
                if let Ok(mut guard) = self.shared.lock() {
                    if let Some(pid) = guard.find_player_id_by_uid_or_name(&target_uid_or_id)
                        && let Some(p) = guard.players.get_mut(&pid)
                    {
                        p.role = "admin".to_owned();
                        let uid = p.uid.clone();
                        let name = p.name.clone();
                        notify_target = Some((pid, p.addr));
                        let _ = guard.db.set_player_role(&uid, "admin");
                        if !self.cfg.admins.iter().any(|a| a.eq_ignore_ascii_case(&uid)) {
                            self.cfg.admins.push(uid.clone());
                        }
                        guard.push_log(format!(
                            "[server] granted admin role to '{name}' (id={pid}, uid={uid})"
                        ));
                        println!("[op] granted admin role to '{name}' (id={pid}, uid={uid})");
                    } else {
                        let _ = guard.db.set_player_role(&target_uid_or_id, "admin");
                        if !self
                            .cfg
                            .admins
                            .iter()
                            .any(|a| a.eq_ignore_ascii_case(&target_uid_or_id))
                        {
                            self.cfg.admins.push(target_uid_or_id.clone());
                        }
                        guard.push_log(format!(
                            "[server] granted admin role to offline target '{target_uid_or_id}'"
                        ));
                        println!("[op] granted admin role to '{target_uid_or_id}'");
                    }
                }
                if let Some((pid, addr)) = notify_target {
                    self.send_authority_sync_to_player(pid);
                    let notify = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerNotify {
                            title: "Admin Role".to_owned(),
                            body: "You have been granted server admin privileges.".to_owned(),
                        },
                    }
                    .encode();
                    let _ = self.sock.send_to(&notify, addr);
                }
            }
            ConsoleCommand::Deop { target_uid_or_id } => {
                let mut notify_target: Option<(u32, SocketAddr)> = None;
                self.cfg
                    .admins
                    .retain(|a| !a.eq_ignore_ascii_case(&target_uid_or_id));
                if let Ok(mut guard) = self.shared.lock() {
                    if let Some(pid) = guard.find_player_id_by_uid_or_name(&target_uid_or_id)
                        && let Some(p) = guard.players.get_mut(&pid)
                    {
                        p.role = "player".to_owned();
                        let uid = p.uid.clone();
                        let name = p.name.clone();
                        notify_target = Some((pid, p.addr));
                        self.cfg.admins.retain(|a| {
                            !a.eq_ignore_ascii_case(&uid) && !a.eq_ignore_ascii_case(&name)
                        });
                        let _ = guard.db.set_player_role(&uid, "player");
                        guard.push_log(format!(
                            "[server] revoked admin role from '{name}' (id={pid}, uid={uid})"
                        ));
                        println!("[deop] revoked admin role from '{name}' (id={pid}, uid={uid})");
                    } else {
                        let _ = guard.db.set_player_role(&target_uid_or_id, "player");
                        guard.push_log(format!(
                            "[server] revoked admin role from offline target '{target_uid_or_id}'"
                        ));
                        println!("[deop] revoked admin role from '{target_uid_or_id}'");
                    }
                }
                if let Some((pid, addr)) = notify_target {
                    self.send_authority_sync_to_player(pid);
                    let notify = CoopEvent {
                        peer_id: 0,
                        kind: CoopEventKind::ServerNotify {
                            title: "Admin Role".to_owned(),
                            body: "Your server admin privileges were revoked.".to_owned(),
                        },
                    }
                    .encode();
                    let _ = self.sock.send_to(&notify, addr);
                }
            }
            ConsoleCommand::Reload => match self.lua_rt.reload() {
                Ok(res) => {
                    println!("[reload] reloaded {} Lua resource(s).", res.len());
                    self.send_master_heartbeat();
                }
                Err(e) => eprintln!("[reload] failed: {e}"),
            },
            ConsoleCommand::Stop => {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }

    fn evict_timed_out_peers(&mut self, now: Instant) {
        let timeout = Duration::from_secs(self.cfg.peer_timeout_secs);
        let expired: Vec<u32> = match self.shared.lock() {
            Ok(g) => g
                .players
                .values()
                .filter(|p| now.duration_since(p.last_pkt) >= timeout)
                .map(|p| p.id)
                .collect(),
            Err(_) => return,
        };
        for id in expired {
            self.disconnect_player(id, "Connection timed out", false);
        }
    }
}

fn run_server_loop(
    sock: UdpSocket,
    local_addr: SocketAddr,
    cfg: ServerConfig,
    shared: Arc<Mutex<ServerShared>>,
    lua_rt: LuaRuntime,
    stop: Arc<AtomicBool>,
    cmd_rx: Receiver<ConsoleCommand>,
) {
    let pass_hash64 = cfg.password_hash64();
    let server_id = cfg.effective_server_id();
    let heartbeat_interval = Duration::from_secs(cfg.heartbeat_secs);
    let autosave_interval = Duration::from_secs(cfg.autosave_secs);

    let resolved_master_relays =
        spawn_master_relay_resolver(cfg.master_relays.clone(), Arc::clone(&stop));

    let mut ctx = ServerLoopCtx {
        sock,
        local_addr,
        cfg,
        pass_hash64,
        server_id,
        shared,
        lua_rt,
        addr_to_id: HashMap::new(),
        next_peer_id: 1,
        chat_seq: 0,
        world_sync_authority_id: 0,
        active_tag_active: false,
        active_tag_it_peer_id: 0,
        resolved_master_relays,
        kick_ip_cooldowns: HashMap::new(),
        kick_uid_cooldowns: HashMap::new(),
        aoi_far_last_tx: HashMap::new(),
    };

    ctx.send_master_heartbeat();
    let mut last_heartbeat = Instant::now();
    let mut last_autosave = Instant::now();
    let mut last_tick = Instant::now();
    let mut last_timeout_check = Instant::now();
    let mut buf = [0u8; MAX_UDP_PAYLOAD + 64];

    while !stop.load(Ordering::Relaxed) {
        // Drain console commands without blocking.
        while let Ok(cmd) = cmd_rx.try_recv() {
            ctx.handle_console_command(cmd, &stop);
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }

        // Receive & process UDP datagrams.
        match ctx.sock.recv_from(&mut buf) {
            Ok((n, src)) => {
                let now = Instant::now();
                ctx.handle_datagram(src, &buf[..n], now);
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => {}
        }

        let now = Instant::now();
        if now.duration_since(last_tick) >= Duration::from_secs(1) {
            let dt = now.duration_since(last_tick).as_secs_f64();
            last_tick = now;
            ctx.lua_rt.emit_tick(dt);
            ctx.drain_actions();
        }
        if now.duration_since(last_timeout_check) >= Duration::from_secs(2) {
            last_timeout_check = now;
            ctx.evict_timed_out_peers(now);
        }
        if now.duration_since(last_heartbeat) >= heartbeat_interval {
            last_heartbeat = now;
            ctx.send_master_heartbeat();
        }
        if now.duration_since(last_autosave) >= autosave_interval {
            last_autosave = now;
            ctx.autosave_all();
        }
    }

    // Graceful shutdown: save all players & unregister from master relays.
    ctx.autosave_all();
    ctx.send_master_unregister();
}

#[cfg(windows)]
fn tune_server_socket(sock: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_SNDBUF: i32 = 0x1001;
    const SO_RCVBUF: i32 = 0x1002;
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
        fn WSAIoctl(
            s: usize,
            dw_io_control_code: u32,
            lpv_in_buffer: *const u8,
            cb_in_buffer: u32,
            lpv_out_buffer: *mut u8,
            cb_out_buffer: u32,
            lpcb_bytes_returned: *mut u32,
            lp_overlapped: *mut u8,
            lp_completion_routine: *mut u8,
        ) -> i32;
    }

    let raw = sock.as_raw_socket() as usize;
    let buf_sz: i32 = 1_048_576;
    let disable_reset: u32 = 0;
    let mut bytes_returned: u32 = 0;
    unsafe {
        let _ = setsockopt(
            raw,
            SOL_SOCKET,
            SO_RCVBUF,
            (&buf_sz as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>() as i32,
        );
        let _ = setsockopt(
            raw,
            SOL_SOCKET,
            SO_SNDBUF,
            (&buf_sz as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>() as i32,
        );
        let _ = WSAIoctl(
            raw,
            SIO_UDP_CONNRESET,
            (&disable_reset as *const u32).cast::<u8>(),
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
}

#[cfg(not(windows))]
fn tune_server_socket(_sock: &UdpSocket) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v426_dedicated_server_blocks_client_summon_all_and_stamps_event_peer_id() {
        let cfg = ServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            public: false,
            master_relays: Vec::new(),
            db_path: ":memory:".into(),
            resources_dir: "nonexistent_test_resources_dir".into(),
            ..ServerConfig::default()
        };
        let srv = DedicatedServerHandle::spawn(cfg).expect("spawn dedicated server");
        let srv_addr = srv.local_addr();

        let c1 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c2 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let _ = c2.set_read_timeout(Some(Duration::from_millis(250)));

        for (sock, pid, name) in [(&c1, 101u32, "One"), (&c2, 202u32, "Two")] {
            let hello = CoopStatePacket {
                kind: PKT_HELLO,
                peer_id: pid,
                name: name.into(),
                pos: [10.0, 20.0, 5.0],
                ..CoopStatePacket::default()
            };
            sock.send_to(&hello.encode(), srv_addr).unwrap();
        }
        std::thread::sleep(Duration::from_millis(60));
        let mut buf = [0u8; MAX_UDP_PAYLOAD + 64];
        // Drain initial hello/cash packets on c2.
        let _ = c2.set_nonblocking(true);
        while c2.recv_from(&mut buf).is_ok() {}
        let _ = c2.set_nonblocking(false);
        let _ = c2.set_read_timeout(Some(Duration::from_millis(250)));

        // 1. Client 1 sends `SummonAll` (spoofing peer_id=999) -> MUST be blocked by server!
        let bad_summon = CoopEvent {
            peer_id: 999,
            kind: CoopEventKind::SummonAll {
                pos: [500.0, 600.0, 20.0],
            },
        };
        c1.send_to(&bad_summon.encode(), srv_addr).unwrap();

        // 2. Client 1 sends `EmoteTrigger` spoofing peer_id=777 -> MUST arrive at c2 stamped as peer_id=101!
        let spoofed_emote = CoopEvent {
            peer_id: 777,
            kind: CoopEventKind::EmoteTrigger { anim_id: 42 },
        };
        c1.send_to(&spoofed_emote.encode(), srv_addr).unwrap();

        let mut got_summon = false;
        let mut got_emote_peer: Option<u32> = None;
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            match c2.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Some(evt) = CoopEvent::decode(&buf[..n]) {
                        match evt.kind {
                            CoopEventKind::SummonAll { .. } => got_summon = true,
                            CoopEventKind::EmoteTrigger { anim_id: 42 } => {
                                got_emote_peer = Some(evt.peer_id);
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                Err(_) => break,
            }
        }
        assert!(!got_summon, "dedicated server must block client SummonAll events");
        assert_eq!(
            got_emote_peer,
            Some(1),
            "dedicated server must re-stamp evt.peer_id with server-assigned monotonic player_id"
        );
        srv.stop();
    }

    #[test]
    fn v426_world_sync_authority_election_failover_and_admin_roles() {
        assert!(matches!(
            parse_console_command("op uid_boss"),
            Some(ConsoleCommand::Op { ref target_uid_or_id }) if target_uid_or_id == "uid_boss"
        ));
        assert!(matches!(
            parse_console_command("deop 202"),
            Some(ConsoleCommand::Deop { ref target_uid_or_id }) if target_uid_or_id == "202"
        ));

        let cfg = ServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            max_players: 16,
            public: false,
            master_relays: Vec::new(),
            db_path: ":memory:".into(),
            resources_dir: "nonexistent_test_resources_dir".into(),
            admins: vec!["uid_boss".into()],
            ..ServerConfig::default()
        };
        assert!(cfg.is_configured_admin("UID_BOSS", "Nobody"));
        assert!(!cfg.is_configured_admin("uid_imposter", "uid_boss"), "real UID must never allow display-name admin spoofing");
        assert!(cfg.is_configured_admin("", "uid_boss"));
        assert!(!cfg.is_configured_admin("uid_guest", "Guest"));

        let srv = DedicatedServerHandle::spawn(cfg).expect("spawn dedicated server");
        let srv_addr = srv.local_addr();
        assert_eq!(srv.world_sync_authority_id(), 0);

        let c1 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c2 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c3 = UdpSocket::bind("127.0.0.1:0").unwrap();

        // Admit 3 players sequentially via MYSA: server assigns monotonic IDs 1 (elected authority),
        // 2 (regular), 3 (configured admin) — ignoring spoofed client `requested_peer_id`!
        let mut assigned = [0u32; 3];
        for (idx, (sock, spoof_pid, uid, name)) in [
            (&c1, 901u32, "uid_auth_101", "Alpha"),
            (&c2, 50u32, "uid_reg_202", "Bravo"),
            (&c3, 1u32, "uid_boss", "Charlie"),
        ]
        .into_iter()
        .enumerate()
        {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
            let auth = DedicatedAuthRequest {
                peer_id: spoof_pid,
                pass_hash64: 0,
                platform: PlatformTag::PcWindows,
                player_uid: uid.into(),
                display_name: name.into(),
            };
            sock.send_to(&auth.encode(), srv_addr).unwrap();
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let dl = Instant::now() + Duration::from_millis(300);
            while Instant::now() < dl {
                if let Ok((n, _)) = sock.recv_from(&mut b)
                    && let Some(rep) = DedicatedAuthReply::decode(&b[..n])
                {
                    assert!(rep.accepted);
                    assigned[idx] = rep.assigned_peer_id;
                    break;
                }
            }
        }
        assert_eq!(assigned, [1, 2, 3], "server must assign strictly monotonic peer IDs ignoring client choice");
        assert_eq!(
            srv.world_sync_authority_id(),
            1,
            "lowest connected player_id must be elected World-Sync authority (max_players <= 16)"
        );

        let drain = |s: &UdpSocket| {
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let _ = s.set_nonblocking(true);
            while s.recv_from(&mut b).is_ok() {}
            let _ = s.set_nonblocking(false);
            let _ = s.set_read_timeout(Some(Duration::from_millis(220)));
        };
        drain(&c1);
        drain(&c2);
        drain(&c3);

        // 1. State packets: 1 (authority) gets FLAG_IS_HOST stamped; 2 has FLAG_IS_HOST & policy bits stripped!
        let st101 = CoopStatePacket {
            kind: PKT_STATE,
            flags: 0,
            peer_id: 1,
            name: "Alpha".into(),
            pos: [10.0, 20.0, 5.0],
            ..CoopStatePacket::default()
        };
        let st202 = CoopStatePacket {
            kind: PKT_STATE,
            flags: FLAG_IS_HOST | FLAG_EMPTY_WORLD | FLAG_WORLD_POLICY_AUTH | FLAG_SHARED_WANTED,
            peer_id: 2,
            name: "Bravo".into(),
            pos: [30.0, 40.0, 5.0],
            ..CoopStatePacket::default()
        };
        c1.send_to(&st101.encode(), srv_addr).unwrap();
        c2.send_to(&st202.encode(), srv_addr).unwrap();

        let mut c3_saw_101_host = None;
        let mut c3_saw_202_flags = None;
        let mut buf = [0u8; MAX_UDP_PAYLOAD + 64];
        let dl = Instant::now() + Duration::from_millis(450);
        while Instant::now() < dl && (c3_saw_101_host.is_none() || c3_saw_202_flags.is_none()) {
            if let Ok((n, _)) = c3.recv_from(&mut buf)
                && let Some(st) = CoopStatePacket::decode(&buf[..n])
            {
                if st.peer_id == 1 {
                    c3_saw_101_host = Some((st.flags & FLAG_IS_HOST) != 0);
                } else if st.peer_id == 2 {
                    c3_saw_202_flags = Some(st.flags);
                }
            }
        }
        assert_eq!(c3_saw_101_host, Some(true), "authority state MUST carry FLAG_IS_HOST");
        let f2 = c3_saw_202_flags.expect("c3 must receive Bravo state");
        assert_eq!(f2 & (FLAG_IS_HOST | FLAG_EMPTY_WORLD | FLAG_WORLD_POLICY_AUTH | FLAG_SHARED_WANTED), 0);

        // 2. PKT_WORLD_SYNC: forwarded from 1 (authority), dropped from 2 (non-authority)!
        drain(&c3);
        let ws_from_202 = [COOP_MAGIC[0], COOP_MAGIC[1], COOP_MAGIC[2], COOP_MAGIC[3], COOP_PROTO_VER, PKT_WORLD_SYNC, 0x22, 0x22];
        let ws_from_101 = [COOP_MAGIC[0], COOP_MAGIC[1], COOP_MAGIC[2], COOP_MAGIC[3], COOP_PROTO_VER, PKT_WORLD_SYNC, 0x11, 0x11];
        c2.send_to(&ws_from_202, srv_addr).unwrap();
        c1.send_to(&ws_from_101, srv_addr).unwrap();
        let mut saw_ws_202 = false;
        let mut saw_ws_101 = false;
        let dl2 = Instant::now() + Duration::from_millis(350);
        while Instant::now() < dl2 {
            match c3.recv_from(&mut buf) {
                Ok((n, _)) if n >= 8 && buf[5] == PKT_WORLD_SYNC => {
                    if buf[6] == 0x22 { saw_ws_202 = true; }
                    if buf[6] == 0x11 { saw_ws_101 = true; break; }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert!(!saw_ws_202, "non-authority PKT_WORLD_SYNC must be dropped");
        assert!(saw_ws_101, "elected authority PKT_WORLD_SYNC must be forwarded");

        // 3. Authority disconnects (PKT_BYE) -> 2 automatically elected, notified, gets FLAG_IS_HOST & PKT_WORLD_SYNC!
        drain(&c2);
        drain(&c3);
        let bye101 = CoopStatePacket {
            kind: PKT_BYE,
            peer_id: 1,
            name: "Alpha".into(),
            ..CoopStatePacket::default()
        };
        c1.send_to(&bye101.encode(), srv_addr).unwrap();
        let mut c2_got_auth_notify = false;
        let dl3 = Instant::now() + Duration::from_millis(500);
        while Instant::now() < dl3 {
            match c2.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Some(CoopEvent {
                        kind: CoopEventKind::ServerNotify { title, .. },
                        ..
                    }) = CoopEvent::decode(&buf[..n])
                        && title.contains("World Sync")
                    {
                        c2_got_auth_notify = true;
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        assert_eq!(srv.world_sync_authority_id(), 2, "authority must fail over to lowest remaining ID (2)");
        assert!(c2_got_auth_notify, "newly elected authority must receive World Sync Host ServerNotify");

        drain(&c3);
        c2.send_to(&ws_from_202, srv_addr).unwrap();
        c2.send_to(&st202.encode(), srv_addr).unwrap();
        let mut c3_saw_202_ws_after = false;
        let mut c3_saw_202_host_after = false;
        let dl4 = Instant::now() + Duration::from_millis(450);
        while Instant::now() < dl4 && (!c3_saw_202_ws_after || !c3_saw_202_host_after) {
            if let Ok((n, _)) = c3.recv_from(&mut buf) {
                if n >= 8 && buf[5] == PKT_WORLD_SYNC && buf[6] == 0x22 {
                    c3_saw_202_ws_after = true;
                } else if let Some(st) = CoopStatePacket::decode(&buf[..n])
                    && st.peer_id == 2
                    && (st.flags & FLAG_IS_HOST) != 0
                {
                    c3_saw_202_host_after = true;
                }
            }
        }
        assert!(c3_saw_202_ws_after, "new authority 2 PKT_WORLD_SYNC must now forward");
        assert!(c3_saw_202_host_after, "new authority 2 PKT_STATE must now carry FLAG_IS_HOST");

        // 4. Admin SummonAll gating: 3 (configured admin) allowed, 2 (non-admin) blocked -> op 2 allows -> deop 2 blocks!
        drain(&c2);
        drain(&c3);
        let summon_303 = CoopEvent {
            peer_id: 999,
            kind: CoopEventKind::SummonAll { pos: [100.0, 200.0, 15.0] },
        };
        c3.send_to(&summon_303.encode(), srv_addr).unwrap();
        let mut c2_got_303_summon = None;
        let dl5 = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl5 {
            if let Ok((n, _)) = c2.recv_from(&mut buf)
                && let Some(CoopEvent {
                    peer_id,
                    kind: CoopEventKind::SummonAll { .. },
                }) = CoopEvent::decode(&buf[..n])
            {
                c2_got_303_summon = Some(peer_id);
                break;
            }
        }
        assert_eq!(c2_got_303_summon, Some(3), "configured admin 3 SummonAll must be relayed & peer-stamped");

        // Promote 2 via console `op 2` -> 2's SummonAll now reaches c3!
        assert!(srv.send_command(ConsoleCommand::Op { target_uid_or_id: "2".into() }));
        std::thread::sleep(Duration::from_millis(60));
        drain(&c3);
        let summon_202 = CoopEvent {
            peer_id: 2,
            kind: CoopEventKind::SummonAll { pos: [200.0, 300.0, 18.0] },
        };
        c2.send_to(&summon_202.encode(), srv_addr).unwrap();
        let mut c3_got_202_summon = false;
        let dl6 = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl6 {
            if let Ok((n, _)) = c3.recv_from(&mut buf)
                && let Some(CoopEvent {
                    peer_id: 2,
                    kind: CoopEventKind::SummonAll { .. },
                }) = CoopEvent::decode(&buf[..n])
            {
                c3_got_202_summon = true;
                break;
            }
        }
        assert!(c3_got_202_summon, "console `op 2` must allow 2 to send SummonAll");

        // Revoke via console `deop 2` -> 2's SummonAll is blocked again!
        assert!(srv.send_command(ConsoleCommand::Deop { target_uid_or_id: "2".into() }));
        std::thread::sleep(Duration::from_millis(60));
        drain(&c3);
        c2.send_to(&summon_202.encode(), srv_addr).unwrap();
        let emote_marker = CoopEvent {
            peer_id: 2,
            kind: CoopEventKind::EmoteTrigger { anim_id: 7 },
        };
        c2.send_to(&emote_marker.encode(), srv_addr).unwrap();
        let mut c3_got_summon_after_deop = false;
        let mut c3_got_marker = false;
        let dl7 = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl7 {
            if let Ok((n, _)) = c3.recv_from(&mut buf)
                && let Some(evt) = CoopEvent::decode(&buf[..n])
            {
                match evt.kind {
                    CoopEventKind::SummonAll { .. } => c3_got_summon_after_deop = true,
                    CoopEventKind::EmoteTrigger { anim_id: 7 } => {
                        c3_got_marker = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        assert!(c3_got_marker, "marker event must arrive");
        assert!(!c3_got_summon_after_deop, "console `deop 2` must block SummonAll again");

        // 5. Kick cooldown & DedicatedAuthReply { accepted: false } + privileged PartySync/StorySync gating + password_protected!
        let snap = srv.status_snapshot();
        assert!(!snap.password_protected);
        let c4 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let auth4 = DedicatedAuthRequest {
            peer_id: 404,
            pass_hash64: 0,
            platform: PlatformTag::PcWindows,
            player_uid: "uid_guest_404".into(),
            display_name: "Delta".into(),
        };
        c4.send_to(&auth4.encode(), srv_addr).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        drain(&c3);
        drain(&c4);
        let bad_race = PartySyncPacket {
            peer_id: 999,
            seq: 1,
            flags: 0,
            msg: PartySyncMsg::RaceControl {
                phase: 1,
                start_pos: [0.0; 3],
                finish_pos: [100.0, 0.0, 0.0],
                countdown_ms: 3000,
                race_id: 1,
            },
        };
        let bad_story = StorySyncPacket {
            peer_id: 999,
            seq: 1,
            flags: 0,
            msg: StorySyncMsg::MissionState {
                mission_hash: 0xDEAD,
                active: true,
                stage: 1,
                cutscene_active: false,
                wanted_level: 3,
                anchor_pos: [1.0, 2.0, 3.0],
                objective_pos: [4.0, 5.0, 6.0],
                has_objective: true,
                partner_protag_slot: 0,
            },
        };
        let spoof_bag = StateBagPacket {
            peer_id: 999,
            bag_seq: 1,
            flags: 0,
            bag: menyoo_mp_proto::BagKind::PlayerMeta {
                display_name: "Delta".into(),
                platform: PlatformTag::PcWindows,
                protag_slot: 0,
                friendly_fire: false,
                party_role: 0,
            },
        };
        c4.send_to(&bad_race.encode(), srv_addr).unwrap();
        c4.send_to(&bad_story.encode(), srv_addr).unwrap();
        c4.send_to(&spoof_bag.encode(), srv_addr).unwrap();
        let mut saw_bad_race = false;
        let mut saw_bad_story = false;
        let mut bag_peer_id: Option<u32> = None;
        let dl8 = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl8 {
            if let Ok((n, _)) = c3.recv_from(&mut buf) {
                if PartySyncPacket::decode(&buf[..n]).is_some() {
                    saw_bad_race = true;
                } else if StorySyncPacket::decode(&buf[..n]).is_some() {
                    saw_bad_story = true;
                } else if let Some(b) = StateBagPacket::decode(&buf[..n]) {
                    bag_peer_id = Some(b.peer_id);
                    break;
                }
            }
        }
        assert!(!saw_bad_race, "non-admin non-authority RaceControl must be dropped");
        assert!(!saw_bad_story, "non-admin non-authority StorySync::MissionState must be dropped");
        assert_eq!(bag_peer_id, Some(4), "StateBagPacket must be stamped with server-assigned player_id 4");

        drain(&c4);
        assert!(srv.send_command(ConsoleCommand::Kick { target_id: 4, reason: "Testing kick".into() }));
        let mut got_kick_reject = false;
        let dl9 = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl9 {
            if let Ok((n, _)) = c4.recv_from(&mut buf)
                && let Some(rep) = DedicatedAuthReply::decode(&buf[..n])
                && !rep.accepted
            {
                got_kick_reject = true;
                break;
            }
        }
        assert!(got_kick_reject, "kicked player must receive DedicatedAuthReply(accepted=false)");
        drain(&c4);
        c4.send_to(&auth4.encode(), srv_addr).unwrap();
        let mut rejoin_blocked = false;
        let dl10 = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl10 {
            if let Ok((n, _)) = c4.recv_from(&mut buf)
                && let Some(rep) = DedicatedAuthReply::decode(&buf[..n])
                && !rep.accepted
            {
                rejoin_blocked = true;
                break;
            }
        }
        assert!(rejoin_blocked, "kicked player must hit 5 s reconnect cooldown");

        srv.stop();
    }

    #[test]
    fn v428_dedicated_64slot_security_reconnect_aoi_and_bag_cache() {
        let cfg = ServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            max_players: 64,
            friendly_fire: true,
            fair_play_no_godmode: true,
            public: false,
            master_relays: Vec::new(),
            db_path: ":memory:".into(),
            resources_dir: "nonexistent_test_resources_dir".into(),
            ..ServerConfig::default()
        };
        let srv = DedicatedServerHandle::spawn(cfg).expect("spawn 64-slot server");
        let addr = srv.local_addr();
        let mut buf = [0u8; MAX_UDP_PAYLOAD + 64];

        let auth_join = |s: &UdpSocket, uid: &str, name: &str| -> u32 {
            let _ = s.set_read_timeout(Some(Duration::from_millis(400)));
            s.send_to(
                &DedicatedAuthRequest {
                    peer_id: 9999,
                    pass_hash64: 0,
                    platform: PlatformTag::PcWindows,
                    player_uid: uid.into(),
                    display_name: name.into(),
                }
                .encode(),
                addr,
            )
            .unwrap();
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let dl = Instant::now() + Duration::from_millis(400);
            while Instant::now() < dl {
                if let Ok((n, _)) = s.recv_from(&mut b)
                    && let Some(r) = DedicatedAuthReply::decode(&b[..n])
                {
                    assert!(r.accepted);
                    return r.assigned_peer_id;
                }
            }
            panic!("missing DedicatedAuthReply for {name}");
        };
        let drain = |s: &UdpSocket| {
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let _ = s.set_nonblocking(true);
            while s.recv_from(&mut b).is_ok() {}
            let _ = s.set_nonblocking(false);
            let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
        };

        // 1. >16 max_players disables single-player World-Sync authority (0) so local traffic stays alive!
        let c1 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c2 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let id1 = auth_join(&c1, "uid_reconn_1", "One");
        let id2 = auth_join(&c2, "uid_two", "Two");
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert_eq!(
            srv.world_sync_authority_id(),
            0,
            "servers with max_players > 16 must disable global single-player World-Sync authority"
        );

        // Cache PedAppearance on server for player 1 + position player 1 at [100, 100, 10] and player 2 far away at [1000, 100, 10].
        let bag1 = StateBagPacket {
            peer_id: 999,
            bag_seq: 1,
            flags: 0,
            bag: BagKind::PedAppearance {
                ped_model_hash: 0xDEAD_1111,
                outfit_hash: 0xBEEF_2222,
                walk_arch_hash: 0,
                items: Vec::new(),
                body: menyoo_mp_proto::PedBodyParams::DEFAULT,
                donor_model_hash: 0,
                donor_outfit_handle: 0,
                hair_color_primary: 9,
                appearance_flags: 0,
            },
        };
        c1.send_to(&bag1.encode(), addr).unwrap();
        c1.send_to(
            &CoopStatePacket {
                kind: PKT_STATE,
                flags: FLAG_EMPTY_WORLD | FLAG_WORLD_POLICY_AUTH | FLAG_IS_HOST,
                peer_id: id1,
                name: "One".into(),
                pos: [100.0, 100.0, 10.0],
                ..CoopStatePacket::default()
            }
            .encode(),
            addr,
        )
        .unwrap();
        c2.send_to(
            &CoopStatePacket {
                kind: PKT_STATE,
                peer_id: id2,
                name: "Two".into(),
                pos: [1000.0, 100.0, 10.0], // 900 m > 350 m AOI!
                ..CoopStatePacket::default()
            }
            .encode(),
            addr,
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(60));

        // 2. New joiner c3 MUST immediately receive cached PedAppearance of player 1 AND sanitized existing_hellos!
        let c3 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let _ = c3.set_read_timeout(Some(Duration::from_millis(250)));
        c3.send_to(
            &DedicatedAuthRequest {
                peer_id: 777,
                pass_hash64: 0,
                platform: PlatformTag::PcWindows,
                player_uid: "uid_three".into(),
                display_name: "Three".into(),
            }
            .encode(),
            addr,
        )
        .unwrap();
        let mut saw_cached_bag = false;
        let mut saw_clean_hello1 = false;
        let dl = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl && (!saw_cached_bag || !saw_clean_hello1) {
            if let Ok((n, _)) = c3.recv_from(&mut buf) {
                if let Some(sb) = StateBagPacket::decode(&buf[..n])
                    && sb.peer_id == 1
                    && matches!(sb.bag, BagKind::PedAppearance { hair_color_primary: 9, .. })
                {
                    saw_cached_bag = true;
                } else if let Some(st) = CoopStatePacket::decode(&buf[..n])
                    && st.peer_id == 1
                {
                    assert_eq!(st.flags & (FLAG_EMPTY_WORLD | FLAG_WORLD_POLICY_AUTH | FLAG_IS_HOST), 0);
                    assert_ne!(st.flags & FLAG_FRIENDLY_FIRE, 0);
                    assert_ne!(st.flags & FLAG_FAIR_PLAY_NO_GODMODE, 0);
                    saw_clean_hello1 = true;
                }
            }
        }
        assert!(saw_cached_bag, "server must unicast cached StateBags directly to new joiner");
        assert!(saw_clean_hello1, "existing_hellos must strip client policy bits and stamp server config");

        // 3. Spatial AOI: blast 8 PKT_STATE from c1 (`[100,100,10]`) within 40 ms -> far c2 (`900 m`) gets <= 1 heartbeat!
        drain(&c2);
        for seq in 10..18u16 {
            c1.send_to(
                &CoopStatePacket {
                    kind: PKT_STATE,
                    peer_id: id1,
                    name: "One".into(),
                    pos: [100.0 + seq as f32, 100.0, 10.0],
                    seq,
                    ..CoopStatePacket::default()
                }
                .encode(),
                addr,
            )
            .unwrap();
        }
        std::thread::sleep(Duration::from_millis(60));
        let mut far_rx = 0usize;
        let _ = c2.set_nonblocking(true);
        while let Ok((n, _)) = c2.recv_from(&mut buf) {
            if let Some(st) = CoopStatePacket::decode(&buf[..n])
                && st.peer_id == id1
            {
                far_rx += 1;
            }
        }
        let _ = c2.set_nonblocking(false);
        assert!(far_rx <= 1, "far (>350 m) peer must be AOI-throttled to 2 Hz, got {far_rx} packets in 60 ms");

        // 4. DamageHit security: reject target=0, clamp damage <= 500.0, preserve hit_seq!
        drain(&c2);
        let bad_target = CoopEvent::encode_damage_hit_with_seq(id1, 0, 50.0, 0x1111, 24818, false, 77);
        let huge_dmg = CoopEvent::encode_damage_hit_with_seq(id1, id2, 9999.0, 0x2222, 31086, true, 88);
        c1.send_to(&bad_target, addr).unwrap();
        c1.send_to(&huge_dmg, addr).unwrap();
        let mut saw_zero_target = false;
        let mut clamped_seen: Option<(f32, Option<u16>)> = None;
        let _ = c2.set_read_timeout(Some(Duration::from_millis(200)));
        let dl_d = Instant::now() + Duration::from_millis(350);
        while Instant::now() < dl_d {
            match c2.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Some(CoopEvent {
                        kind: CoopEventKind::DamageHit { target_peer_id, damage, .. },
                        ..
                    }) = CoopEvent::decode(&buf[..n])
                    {
                        if target_peer_id == 0 {
                            saw_zero_target = true;
                        } else if target_peer_id == id2 {
                            clamped_seen = Some((damage, CoopEvent::peek_damage_hit_seq(&buf[..n])));
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        assert!(!saw_zero_target, "server must drop DamageHit with target_peer_id == 0");
        assert_eq!(clamped_seen, Some((500.0, Some(88))), "server must clamp damage <= 500 and preserve hit_seq");

        // 5. Reconnect duplicate UID from a NEW socket evicts old session FIRST & broadcasts PKT_BYE for old ID!
        drain(&c1);
        drain(&c2);
        let c1_reconn = UdpSocket::bind("127.0.0.1:0").unwrap();
        let id1_new = auth_join(&c1_reconn, "uid_reconn_1", "One");
        assert_ne!(id1_new, id1, "reconnecting session gets fresh monotonic peer_id");
        let mut c2_saw_old_bye = false;
        let dl_r = Instant::now() + Duration::from_millis(350);
        while Instant::now() < dl_r {
            match c2.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Some(st) = CoopStatePacket::decode(&buf[..n])
                        && st.kind == PKT_BYE
                        && st.peer_id == id1
                    {
                        c2_saw_old_bye = true;
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        assert!(c2_saw_old_bye, "duplicate UID reconnect must evict old session and broadcast PKT_BYE");
        assert_eq!(srv.status_snapshot().player_count, 3, "duplicate UID must NOT leave ghost slot");

        srv.stop();
    }

    #[test]
    fn v429_server_hardening_tag_transfer_nan_uid_lua_ipban_auth_and_flags() {
        use crate::db::{
            PlayerRecord, ServerDb, generate_password_salt, hash_account_password, sha256_bytes,
            verify_account_password,
        };
        use menyoo_mp_proto::{
            SERVER_FLAG_ADMIN_TRAINER, SERVER_FLAG_DISALLOW_TRAINER,
            SERVER_FLAG_REQUIRE_ACCOUNT_AUTH, SpoonerPropEntry,
        };

        // 0. Pure-Rust FIPS 180-4 SHA-256 known-answer test + salted password verification.
        let digest = sha256_bytes(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let salt = generate_password_salt("uid_sha_test");
        let hash = hash_account_password(&salt, "MySecret!42");
        assert!(verify_account_password(&salt, "MySecret!42", &hash));
        assert!(!verify_account_password(&salt, "WrongPass", &hash));

        // 1. P0-8 DB sanitization: NaN/Inf in batch save MUST NOT abort the 64-player SQLite tx!
        {
            let mut db = ServerDb::open_in_memory().expect("mem db");
            let (mut r1, _) = db.upsert_player_login("uid_good", "Good").unwrap();
            let (mut r2, _) = db.upsert_player_login("uid_nan", "BadCoords").unwrap();
            r1.last_x = 123.5;
            r1.cash = 999;
            r2.last_x = f64::NAN;
            r2.last_y = f64::INFINITY;
            r2.last_z = f64::NEG_INFINITY;
            r2.last_heading = f64::NAN;
            db.save_players_batch(&[r1, r2])
                .expect("batch save must sanitize NaN/Inf without failing transaction");
            let loaded_good = db.get_player("uid_good").unwrap().unwrap();
            let loaded_bad = db.get_player("uid_nan").unwrap().unwrap();
            assert_eq!(loaded_good.cash, 999);
            assert_eq!(loaded_bad.last_x, 0.0);
            assert_eq!(loaded_bad.last_y, 0.0);
            assert_eq!(loaded_bad.last_z, 0.0);
            assert_eq!(loaded_bad.last_heading, 0.0);
        }

        // 2. P0-12 Lua sandbox: reject \x1b bytecode, reject "b" mode, enforce memory limit,
        //    validate finite coords in vehicles.spawn, while keeping text load() working!
        {
            let tmp_res = tempfile::tempdir().unwrap();
            let mut cfg = ServerConfig::default();
            cfg.db_path = ":memory:".into();
            cfg.lua_memory_limit_mb = 4;
            let db = ServerDb::open_in_memory().unwrap();
            let sh = Arc::new(Mutex::new(ServerShared::new(&cfg, db)));
            let lua = LuaRuntime::new_with_limits(sh, tmp_res.path(), 250_000, 4 * 1024 * 1024)
                .expect("lua sandbox");
            assert!(
                lua.eval_chunk("text_load", r#"assert(load("return 2 + 2")() == 4)"#)
                    .is_ok(),
                "text-only load() must remain functional"
            );
            assert!(
                lua.eval_chunk("bytecode_hdr", r#"load("\27LuaQ")"#).is_err(),
                "Lua load() must reject \\x1b binary bytecode"
            );
            assert!(
                lua.eval_chunk("bytecode_mode", r#"load("return 1", "x", "bt")"#)
                    .is_err(),
                "Lua load() must reject 'b'/'bt' mode"
            );
            assert!(
                lua.eval_chunk("nan_veh", r#"vehicles.spawn(1, "adder", 0/0, 0, 0, 0)"#)
                    .is_err(),
                "vehicles.spawn must reject NaN coordinates"
            );
            assert!(
                lua.eval_chunk(
                    "oom_bomb",
                    r#"local t = {}; for i = 1, 200000 do t[i] = string.rep("A", 1024) end"#
                )
                .is_err(),
                "Lua VM memory limit must abort runaway allocation"
            );
        }

        // 3. P0-4 + P0-8 UDP ingress + P0-9 eff_uid ordering + P1-13 Ban + restore_saved_position
        //    + Item 13 (IP bans, policy flags, allow_name_fallback_uid, require_account_auth)!
        let tmp_dir = tempfile::tempdir().unwrap();
        let db_file = tmp_dir.path().join("v429_test.db");
        let mut cfg = ServerConfig::default();
        cfg.name = "V429 Hardened".into();
        cfg.bind_addr = "127.0.0.1:0".into();
        cfg.public = false;
        cfg.master_relays = vec!["nonexistent.invalid.local:27019".into()]; // DNS background thread must NOT stall spawn!
        cfg.db_path = db_file.display().to_string();
        cfg.resources_dir = tmp_dir.path().join("res").display().to_string();
        cfg.max_players = 16;
        cfg.allow_trainer = false;
        cfg.admin_trainer = true;
        cfg.restore_saved_position = true;
        cfg.admins = vec!["uid_admin_1".into()];

        let t0 = Instant::now();
        let srv = DedicatedServerHandle::spawn(cfg.clone()).expect("spawn hardened server");
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "DNS master_relay resolution must run on background thread and NEVER stall startup!"
        );
        let addr = srv.local_addr();
        let mut buf = [0u8; MAX_UDP_PAYLOAD + 64];

        let join_with_flags = |sock: &UdpSocket, uid: &str, name: &str| -> Result<(u32, u8), String> {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
            let req = DedicatedAuthRequest {
                peer_id: 0,
                pass_hash64: 0,
                platform: PlatformTag::PcWindows,
                player_uid: uid.into(),
                display_name: name.into(),
            }
            .encode();
            sock.send_to(&req, addr).unwrap();
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let dl = Instant::now() + Duration::from_millis(700);
            while Instant::now() < dl {
                if let Ok((n, _)) = sock.recv_from(&mut b)
                    && b[0..4] == DEDICATED_AUTH_MAGIC
                    && let Some(rep) = DedicatedAuthReply::decode(&b[..n])
                {
                    if rep.accepted {
                        return Ok((rep.assigned_peer_id, DedicatedAuthReply::peek_server_flags(&b[..n])));
                    }
                    return Err(rep.message);
                }
            }
            Err("timeout".into())
        };
        let drain = |sock: &UdpSocket| {
            let _ = sock.set_nonblocking(true);
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            while sock.recv_from(&mut b).is_ok() {}
            let _ = sock.set_nonblocking(false);
            let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
        };

        let c_admin = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c_p2 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c_p3 = UdpSocket::bind("127.0.0.1:0").unwrap();

        let (id_adm, srv_flags) = join_with_flags(&c_admin, "uid_admin_1", "AdminOne").unwrap();
        assert_eq!(
            srv_flags,
            SERVER_FLAG_DISALLOW_TRAINER | SERVER_FLAG_ADMIN_TRAINER,
            "DedicatedAuthReply must carry allow_trainer=false & admin_trainer=true flags"
        );
        let (id_p2, _) = join_with_flags(&c_p2, "uid_regular_2", "RegTwo").unwrap();
        let (id_p3, _) = join_with_flags(&c_p3, "uid_regular_3", "RegThree").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        drain(&c_admin);
        drain(&c_p2);
        drain(&c_p3);

        // P0-4a: Non-admin SpoonerPropBatch with clear_existing=false MUST be dropped!
        let bad_sp = PartySyncPacket {
            peer_id: id_p2,
            seq: 1,
            flags: 0,
            msg: PartySyncMsg::SpoonerPropBatch {
                batch_id: 99,
                chunk_index: 0,
                clear_existing: false,
                props: vec![SpoonerPropEntry {
                    model_hash: 0x1234,
                    pos: [1.0, 2.0, 3.0],
                    rot_deg: [0.0; 3],
                }],
            },
        };
        c_p2.send_to(&bad_sp.encode(), addr).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        let _ = c_p3.set_read_timeout(Some(Duration::from_millis(80)));
        let mut saw_bad_spooner = false;
        while let Ok((n, _)) = c_p3.recv_from(&mut buf) {
            if matches!(
                PartySyncPacket::decode(&buf[..n]),
                Some(PartySyncPacket {
                    msg: PartySyncMsg::SpoonerPropBatch { .. },
                    ..
                })
            ) {
                saw_bad_spooner = true;
            }
        }
        assert!(
            !saw_bad_spooner,
            "non-admin SpoonerPropBatch (clear_existing=false) must be dropped!"
        );

        // P0-4b: Admin starts Tag with P2 as [IT] -> P2 (non-admin!) bump-transfers [IT] to P3 -> ACCEPTED!
        //        Meanwhile P3 (NOT currently [IT]) trying to transfer MUST be blocked!
        let start_tag = PartySyncPacket {
            peer_id: id_adm,
            seq: 2,
            flags: 0,
            msg: PartySyncMsg::TagState {
                active: true,
                it_peer_id: id_p2,
                round_rem_ms: 60_000,
                transfers: 0,
                mode_flags: 0,
            },
        };
        c_admin.send_to(&start_tag.encode(), addr).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        drain(&c_admin);
        drain(&c_p2);
        drain(&c_p3);

        // Spoofed TagState from P3 (not [IT]) -> MUST be dropped!
        let spoof_tag = PartySyncPacket {
            peer_id: id_p3,
            seq: 3,
            flags: 0,
            msg: PartySyncMsg::TagState {
                active: true,
                it_peer_id: id_adm,
                round_rem_ms: 59_000,
                transfers: 1,
                mode_flags: 0,
            },
        };
        c_p3.send_to(&spoof_tag.encode(), addr).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        let _ = c_admin.set_read_timeout(Some(Duration::from_millis(80)));
        assert!(c_admin.recv_from(&mut buf).is_err(), "non-[IT] non-admin TagState must be blocked");

        // Valid bump transfer from P2 (current [IT]) to P3 -> MUST be broadcast to Admin & P3!
        let bump_tag = PartySyncPacket {
            peer_id: id_p2,
            seq: 4,
            flags: 0,
            msg: PartySyncMsg::TagState {
                active: true,
                it_peer_id: id_p3,
                round_rem_ms: 58_000,
                transfers: 1,
                mode_flags: 0,
            },
        };
        c_p2.send_to(&bump_tag.encode(), addr).unwrap();
        let _ = c_admin.set_read_timeout(Some(Duration::from_millis(300)));
        let (n, _) = c_admin
            .recv_from(&mut buf)
            .expect("current [IT] non-admin bump transfer must be broadcast!");
        assert!(matches!(
            PartySyncPacket::decode(&buf[..n]),
            Some(PartySyncPacket {
                msg: PartySyncMsg::TagState { active: true, it_peer_id, .. },
                ..
            }) if it_peer_id == id_p3
        ));

        // P0-8 UDP ingress: NaN state packet from P2 MUST be dropped (not relayed, not overwriting valid pos)!
        let valid_st = CoopStatePacket {
            kind: PKT_STATE,
            peer_id: id_p2,
            pos: [512.0, -320.0, 24.0],
            heading_deg: 90.0,
            seq: 1,
            ..CoopStatePacket::default()
        };
        c_p2.send_to(&valid_st.encode(), addr).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        drain(&c_admin);
        let nan_st = CoopStatePacket {
            kind: PKT_STATE,
            peer_id: id_p2,
            pos: [f32::NAN, 0.0, 0.0],
            heading_deg: f32::INFINITY,
            seq: 2,
            ..CoopStatePacket::default()
        };
        c_p2.send_to(&nan_st.encode(), addr).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        let _ = c_admin.set_read_timeout(Some(Duration::from_millis(80)));
        assert!(c_admin.recv_from(&mut buf).is_err(), "NaN/Inf PKT_STATE must be dropped on UDP ingress");

        // P1-13 returning-player ServerTeleport: P2 disconnects (saves [512, -320, 24]) and rejoins -> receives ServerTeleport!
        let bye_p2 = CoopStatePacket {
            kind: PKT_BYE,
            peer_id: id_p2,
            ..CoopStatePacket::default()
        };
        c_p2.send_to(&bye_p2.encode(), addr).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let c_p2_ret = UdpSocket::bind("127.0.0.1:0").unwrap();
        let _ = join_with_flags(&c_p2_ret, "uid_regular_2", "RegTwo").unwrap();
        let mut saw_restore_tp = false;
        let _ = c_p2_ret.set_read_timeout(Some(Duration::from_millis(250)));
        let dl_tp = Instant::now() + Duration::from_millis(400);
        while Instant::now() < dl_tp {
            if let Ok((n, _)) = c_p2_ret.recv_from(&mut buf)
                && let Some(CoopEvent {
                    kind: CoopEventKind::ServerTeleport { pos },
                    ..
                }) = CoopEvent::decode(&buf[..n])
                && (pos[0] - 512.0).abs() < 0.5
            {
                saw_restore_tp = true;
                break;
            }
        }
        assert!(saw_restore_tp, "returning player must receive ServerTeleport to saved coordinates");

        // P0-9: Fallback `name_*` UID obeys duplicate eviction AND ban!
        let c_fb1 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (id_fb1, _) = join_with_flags(&c_fb1, "", "FallbackJoe").unwrap();
        let c_fb2 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (id_fb2, _) = join_with_flags(&c_fb2, "", "FallbackJoe").unwrap();
        assert_ne!(id_fb1, id_fb2);
        // Console Ban by display name resolves FallbackJoe (P1-13) and bans `name_fallbackjoe`!
        srv.send_command(ConsoleCommand::Ban {
            target_uid_or_id: "FallbackJoe".into(),
            reason: "name ban test".into(),
        });
        // Unknown numeric ID logs warning instead of writing bogus tombstone!
        srv.send_command(ConsoleCommand::Ban {
            target_uid_or_id: "99999".into(),
            reason: "bad num".into(),
        });
        std::thread::sleep(Duration::from_millis(80));
        let c_fb3 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let ban_err = join_with_flags(&c_fb3, "", "FallbackJoe").unwrap_err();
        assert!(ban_err.to_ascii_lowercase().contains("banned"), "fallback name_ UID must obey ban: {ban_err}");
        assert!(
            srv.recent_logs()
                .iter()
                .any(|l| l.contains("unknown numeric player ID '99999'")),
            "unknown numeric Ban ID must log warning"
        );

        // Item 13: IP Ban (`banip` / `unbanip`) drops banned IP on handshake and restores on `unbanip`!
        assert!(matches!(
            parse_console_command("banip 127.0.0.1 griefing"),
            Some(ConsoleCommand::BanIp { .. })
        ));
        assert!(matches!(
            parse_console_command("unbanip 127.0.0.1"),
            Some(ConsoleCommand::UnbanIp { .. })
        ));
        srv.send_command(ConsoleCommand::BanIp {
            target: "127.0.0.1".into(),
            reason: "ip test".into(),
        });
        std::thread::sleep(Duration::from_millis(80));
        let c_ip = UdpSocket::bind("127.0.0.1:0").unwrap();
        let ip_err = join_with_flags(&c_ip, "uid_brand_new", "NewGuy").unwrap_err();
        assert!(ip_err.to_ascii_lowercase().contains("ip banned"), "banned IP must be dropped on handshake: {ip_err}");
        srv.send_command(ConsoleCommand::UnbanIp {
            ip: "127.0.0.1".into(),
        });
        std::thread::sleep(Duration::from_millis(80));
        assert!(join_with_flags(&c_ip, "uid_brand_new", "NewGuy").is_ok(), "unbanip must allow reconnect");

        srv.stop();

        // Item 13b: `allow_name_fallback_uid = false` + `require_account_auth = true` (`/register` & `/login`)!
        let mut cfg_auth = ServerConfig::default();
        cfg_auth.bind_addr = "127.0.0.1:0".into();
        cfg_auth.public = false;
        cfg_auth.master_relays.clear();
        cfg_auth.db_path = ":memory:".into();
        cfg_auth.resources_dir = tmp_dir.path().join("res2").display().to_string();
        cfg_auth.allow_name_fallback_uid = false;
        cfg_auth.require_account_auth = true;
        let srv_auth = DedicatedServerHandle::spawn(cfg_auth).expect("spawn auth server");
        let a_addr = srv_auth.local_addr();

        let auth_try = |sock: &UdpSocket, uid: &str, name: &str| -> Result<(u32, u8), String> {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
            let req = DedicatedAuthRequest {
                peer_id: 0,
                pass_hash64: 0,
                platform: PlatformTag::PcWindows,
                player_uid: uid.into(),
                display_name: name.into(),
            }
            .encode();
            sock.send_to(&req, a_addr).unwrap();
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let dl = Instant::now() + Duration::from_millis(600);
            while Instant::now() < dl {
                if let Ok((n, _)) = sock.recv_from(&mut b)
                    && b[0..4] == DEDICATED_AUTH_MAGIC
                    && let Some(rep) = DedicatedAuthReply::decode(&b[..n])
                {
                    if rep.accepted {
                        return Ok((rep.assigned_peer_id, DedicatedAuthReply::peek_server_flags(&b[..n])));
                    }
                    return Err(rep.message);
                }
            }
            Err("timeout".into())
        };

        let c_nofb = UdpSocket::bind("127.0.0.1:0").unwrap();
        assert!(
            auth_try(&c_nofb, "", "NoUid").is_err(),
            "allow_name_fallback_uid=false must reject empty UID"
        );
        assert!(
            auth_try(&c_nofb, "name_spoof", "Spoof").is_err(),
            "allow_name_fallback_uid=false must reject name_* UID"
        );

        let c_u1 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c_u2 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (u1_id, u1_flags) = auth_try(&c_u1, "0123456789abcdef0123456789abcdef", "AuthOne").unwrap();
        assert_ne!(u1_flags & SERVER_FLAG_REQUIRE_ACCOUNT_AUTH, 0);
        let (u2_id, _) = auth_try(&c_u2, "fedcba9876543210fedcba9876543210", "AuthTwo").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        drain(&c_u1);
        drain(&c_u2);

        // Chat before /register MUST NOT broadcast to u2!
        let pre_chat = ChatPacket {
            sender_peer_id: u1_id,
            platform: PlatformTag::PcWindows,
            flags: 0,
            seq: 1,
            name: "AuthOne".into(),
            text: "unauth spam".into(),
        };
        c_u1.send_to(&pre_chat.encode(), a_addr).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        let _ = c_u2.set_read_timeout(Some(Duration::from_millis(80)));
        let mut saw_unauth_chat = false;
        while let Ok((n, _)) = c_u2.recv_from(&mut buf) {
            if ChatPacket::decode(&buf[..n]).is_some_and(|c| c.text.contains("unauth spam")) {
                saw_unauth_chat = true;
            }
        }
        assert!(!saw_unauth_chat, "unauthenticated chat must be blocked");

        // /register unlocks u1 -> chat now broadcasts to u2 (and /register password NEVER leaked to u2)!
        let reg_cmd = ChatPacket {
            sender_peer_id: u1_id,
            platform: PlatformTag::PcWindows,
            flags: 0,
            seq: 2,
            name: "AuthOne".into(),
            text: "/register hunter42".into(),
        };
        c_u1.send_to(&reg_cmd.encode(), a_addr).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let mut saw_pw_leak = false;
        while let Ok((n, _)) = c_u2.recv_from(&mut buf) {
            if ChatPacket::decode(&buf[..n]).is_some_and(|c| c.text.contains("hunter42")) {
                saw_pw_leak = true;
            }
        }
        assert!(!saw_pw_leak, "/register password must NEVER leak to other peers");
        let post_chat = ChatPacket {
            sender_peer_id: u1_id,
            platform: PlatformTag::PcWindows,
            flags: 0,
            seq: 3,
            name: "AuthOne".into(),
            text: "hello after login".into(),
        };
        c_u1.send_to(&post_chat.encode(), a_addr).unwrap();
        let _ = c_u2.set_read_timeout(Some(Duration::from_millis(300)));
        let (n, _) = c_u2.recv_from(&mut buf).expect("authenticated chat must broadcast");
        let rx_chat = ChatPacket::decode(&buf[..n]).expect("decode chat");
        assert_eq!(rx_chat.text, "hello after login");
        let _ = u2_id;
        let _ = PlayerRecord::clone;
        srv_auth.stop();
    }

    #[test]
    fn v430_server_gates_story_coop_packets_and_preserves_trailing_ext() {
        use menyoo_mp_proto::{BAG_FLAG_FULL_SNAPSHOT, VEH_TYPE_ICON_PLANE};
        let mut cfg = ServerConfig::default();
        cfg.bind_addr = "127.0.0.1:0".into();
        cfg.max_players = 4;
        cfg.public = false;
        cfg.master_relays.clear();
        cfg.db_path = ":memory:".into();
        let srv = DedicatedServerHandle::spawn(cfg).expect("spawn v430 server");
        let addr = srv.local_addr();

        let drain = |sock: &UdpSocket| {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(25)));
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            while sock.recv_from(&mut b).is_ok() {}
        };
        let auth = |sock: &UdpSocket, uid: &str, name: &str| -> u32 {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
            let req = DedicatedAuthRequest {
                peer_id: 0,
                pass_hash64: 0,
                platform: PlatformTag::PcWindows,
                player_uid: uid.into(),
                display_name: name.into(),
            }
            .encode();
            sock.send_to(&req, addr).unwrap();
            let mut b = [0u8; MAX_UDP_PAYLOAD + 64];
            let dl = Instant::now() + Duration::from_millis(600);
            while Instant::now() < dl {
                if let Ok((n, _)) = sock.recv_from(&mut b)
                    && b[0..4] == DEDICATED_AUTH_MAGIC
                    && let Some(rep) = DedicatedAuthReply::decode(&b[..n])
                    && rep.accepted
                {
                    return rep.assigned_peer_id;
                }
            }
            panic!("auth timeout for {name}");
        };

        let c_auth = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c_guest = UdpSocket::bind("127.0.0.1:0").unwrap();
        let id_auth = auth(&c_auth, "11111111111111111111111111111111", "HostAuth");
        let id_guest = auth(&c_guest, "22222222222222222222222222222222", "GuestTwo");
        std::thread::sleep(Duration::from_millis(40));
        drain(&c_auth);
        drain(&c_guest);

        let mut buf = [0u8; MAX_UDP_PAYLOAD + 64];

        // 1. Non-authority Guest sending StoryModeConfig / WorldEnvSync MUST be dropped!
        let spoof_story = StorySyncPacket {
            peer_id: id_guest,
            seq: 1,
            flags: 0,
            msg: StorySyncMsg::WorldEnvSync {
                weather_id: 5,
                hour: 22,
                minute: 15,
                snow_active: true,
                clock_paused: false,
                rain_level: 0.5,
            },
        }
        .encode();
        c_guest.send_to(&spoof_story, addr).unwrap();
        let _ = c_auth.set_read_timeout(Some(Duration::from_millis(80)));
        assert!(
            c_auth.recv_from(&mut buf).is_err(),
            "non-authority WorldEnvSync must be dropped by server"
        );

        // 2. Authority sending MissionLifecycle MUST relay to Guest!
        let auth_lc = StorySyncPacket {
            peer_id: id_auth,
            seq: 2,
            flags: 0,
            msg: StorySyncMsg::MissionLifecycle {
                active: true,
                script_hash: 0xDEAD_1234,
                stage: 3,
                mission_retry_seq: 1,
                host_pos: [10.0, 20.0, 30.0],
                partner_pos: [12.0, 21.0, 30.0],
                partner_veh_nid: 5,
                partner_seat: 0,
            },
        }
        .encode();
        c_auth.send_to(&auth_lc, addr).unwrap();
        let _ = c_guest.set_read_timeout(Some(Duration::from_millis(300)));
        let (n, _) = c_guest.recv_from(&mut buf).expect("authority MissionLifecycle must relay");
        let dec = StorySyncPacket::decode(&buf[..n]).expect("decode relayed StorySync");
        assert!(matches!(
            dec.msg,
            StorySyncMsg::MissionLifecycle {
                active: true,
                script_hash: 0xDEAD_1234,
                ..
            }
        ));

        // 3. Guest EVT_WORLD_NPC_DAMAGE trailing hit_seq MUST survive server relay!
        let npc_hit = CoopEvent::encode_world_npc_damage_with_seq(
            id_guest, 999, 45.0, 0xBEEF, false, 1234,
        );
        c_guest.send_to(&npc_hit, addr).unwrap();
        let _ = c_auth.set_read_timeout(Some(Duration::from_millis(300)));
        let (n, _) = c_auth.recv_from(&mut buf).expect("WorldNpcDamage must relay");
        assert_eq!(CoopEvent::peek_world_npc_damage_seq(&buf[..n]), Some(1234));

        // 4. VehicleAppearance reserved byte [53] veh_type_icon MUST survive server relay!
        let veh_bag = StateBagPacket {
            peer_id: id_guest,
            bag_seq: 1,
            flags: BAG_FLAG_FULL_SNAPSHOT,
            bag: BagKind::VehicleAppearance {
                veh_model_hash: 0x4444,
                primary_rgb: [1, 2, 3],
                secondary_rgb: [4, 5, 6],
                pearl_rgb: [0, 0, 0],
                wheel_rgb: [0, 0, 0],
                neon_rgb: [0, 0, 0],
                neon_flags: 0,
                plate: *b"JET00001",
                mod_kit: 0,
                mods: Vec::new(),
                custom_paint_flags: 0,
            },
        }
        .encode_with_veh_type_icon(VEH_TYPE_ICON_PLANE);
        c_guest.send_to(&veh_bag, addr).unwrap();
        let (n, _) = c_auth.recv_from(&mut buf).expect("VehicleAppearance must relay");
        assert_eq!(StateBagPacket::peek_veh_type_icon(&buf[..n]), VEH_TYPE_ICON_PLANE);

        srv.stop();
    }
}
