//! The AmericasM multiplayer client, natively inside the runtime: the
//! open-source project's LMP2 encrypted UDP transport
//! ([`americasm_proto`]) driven by our own thread - no `.asi` and no
//! injected DLL.
//!
//! Opt-in: `AMERICASM_NICK` (the launcher's nickname box) or
//! `AMERICASM_SERVER=<host[:port]>`; with a nick and no server the official
//! server is used. The Ed25519 identity (`identity.key`) and the pinned
//! server keys (`known_servers.json`) live in `<data dir>\americasm\`.
//!
//! [`toggle`] (the menu's F12) connects or disconnects the session while
//! the title runs. This is the transport: the AmericasM client's world
//! sync (its `WorldSyncEvent`s applied to the title through the title's
//! own hooks) is not ported here yet, so they are counted and logged. It
//! runs on the host side of the process, so the title's sockets do not
//! affect it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use americasm_proto::browser::parse_server_listings_json;
use americasm_proto::client::{ClientEvent, ClientTransport, PollOutput};
use americasm_proto::{PlayerId, RemotePlayer, WorldSyncEvent};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};

/// Sent in the handshake; 0 lets the server use its default model.
const PED_MODEL: u64 = 0;
/// The transport is polled at the game's own rate (60 Hz).
const POLL: Duration = Duration::from_millis(16);
/// How often the session's numbers are logged while connected.
const REPORT: Duration = Duration::from_secs(5);
/// The AmericasM official server, as the masterlist
/// (`https://americasm.tech/v1/servers`) listed it on 2026-12-14;
/// `AMERICASM_SERVER` overrides it.
const OFFICIAL_SERVER: &str = "136.148.214.244:30120";

/// What the menu's key asks of the session's thread.
enum Command {
    Toggle,
    /// Leave the session and connect to this endpoint.
    Connect(String),
    /// Send a chat line to the session.
    Chat(String),
}

/// One public server from the AmericasM masterlist.
#[derive(Clone, Default)]
pub struct ServerEntry {
    pub name: String,
    pub endpoint: String,
    pub players: u16,
    pub max_players: u16,
}

/// One remote player as the HUD shows them: the nickname the session knows
/// them by and where they are on the ground plane (X, Z; Y is up).
#[derive(Clone, Default)]
pub struct PlayerMark {
    pub name: String,
    pub x: f32,
    pub z: f32,
}

impl PlayerMark {
    /// Whether a pose arrived for them (the first snapshot has not, yet).
    pub fn has_position(&self) -> bool {
        self.x.is_finite() && self.z.is_finite()
    }
}

/// The tracked remote players as marks, by name: every peer the session
/// knows, with a position once a snapshot arrived (not a number before).
fn player_marks(players: &BTreeMap<PlayerId, RemotePlayer>) -> Vec<PlayerMark> {
    let mut marks: Vec<PlayerMark> = players
        .values()
        .map(|player| {
            let state = player.latest_state();
            PlayerMark {
                name: player.nickname.clone(),
                x: state.map_or(f32::NAN, |s| s.pos[0]),
                z: state.map_or(f32::NAN, |s| s.pos[2]),
            }
        })
        .collect();
    marks.sort_by(|a, b| a.name.cmp(&b.name));
    marks
}

/// The session's command queue; `None` until [`start`] ran.
static COMMANDS: OnceLock<Sender<Command>> = OnceLock::new();

/// What the F11 screen shows, kept by the session's thread.
#[derive(Clone, Default)]
pub struct Snapshot {
    /// One line of how the session stands.
    pub line: String,
    pub server: String,
    pub nick: String,
    /// The `cta:...` identity, once loaded.
    pub identity: String,
    pub rtt_ms: u32,
    pub players: u32,
    pub max_players: u32,
    /// World-sync events received so far (not applied yet).
    pub world: u64,
    /// The world events' counts by kind, most frequent first.
    pub world_kinds: Vec<(String, u64)>,
    /// The remote players as last polled: name, and position once one arrived.
    pub online: Vec<PlayerMark>,
    /// The newest chat lines, oldest first.
    pub chat: Vec<String>,
    /// The masterlist's servers, as last fetched.
    pub servers: Vec<ServerEntry>,
    /// A masterlist fetch is in flight.
    pub fetching: bool,
}

/// The newest snapshot, for the F11 screen.
static SNAPSHOT: Mutex<Snapshot> = Mutex::new(Snapshot {
    line: String::new(),
    server: String::new(),
    nick: String::new(),
    identity: String::new(),
    rtt_ms: 0,
    players: 0,
    max_players: 0,
    world: 0,
    world_kinds: Vec::new(),
    online: Vec::new(),
    chat: Vec::new(),
    servers: Vec::new(),
    fetching: false,
});

fn update(change: impl FnOnce(&mut Snapshot)) {
    change(&mut SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()));
}

/// The F11 screen's data.
pub fn snapshot() -> Snapshot {
    SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn say(line: String) {
    tracing::info!("{line}");
    update(|s| s.line = line);
}

/// How the AmericasM session stands, one line (empty when not started).
pub fn status() -> String {
    let s = snapshot();
    if s.line.is_empty() {
        return s.line;
    }
    format!("{}; {} ms, {} players", s.line, s.rtt_ms, s.players)
}

/// Connects or disconnects the session now (the menu's F12); nothing
/// when no server was configured at the start.
pub fn toggle() {
    match COMMANDS.get() {
        Some(commands) => {
            let _ = commands.send(Command::Toggle);
        }
        None => tracing::info!(
            "AmericasM: no server configured (AMERICASM_SERVER, or a nickname in the launcher)"
        ),
    }
}

/// Connects to `endpoint`, leaving whatever session is on (the F11 list's
/// Enter); nothing when no session was started.
pub fn connect_to(endpoint: &str) {
    if let Some(commands) = COMMANDS.get() {
        let _ = commands.send(Command::Connect(endpoint.to_owned()));
    }
}

/// Sends a chat line to the session (the F11 chat page's Enter); nothing
/// when no session was started.
pub fn send_chat(message: &str) {
    if let Some(commands) = COMMANDS.get() {
        let _ = commands.send(Command::Chat(message.to_owned()));
    }
}

/// Whether a masterlist fetch is in flight (one at a time).
static FETCHING: AtomicBool = AtomicBool::new(false);

/// Fetches the AmericasM masterlist into the snapshot's server list (the
/// F11 screen's Tab); does nothing while a fetch runs.
pub fn refresh_servers() {
    if FETCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    update(|s| s.fetching = true);
    let spawned = std::thread::Builder::new()
        .name("americasm-list".to_owned())
        .spawn(|| {
            let servers = fetch_servers();
            update(|s| {
                s.fetching = false;
                if let Some(list) = servers {
                    s.servers = list;
                }
            });
            FETCHING.store(false, Ordering::Release);
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "americasm: could not start the server list thread");
        FETCHING.store(false, Ordering::Release);
        update(|s| s.fetching = false);
    }
}

/// The public servers, `/v1/servers` first and `/api/v1/servers` as the
/// masterlist's documented fallback; sorted by name.
fn fetch_servers() -> Option<Vec<ServerEntry>> {
    for path in ["/v1/servers", "/api/v1/servers"] {
        let Some(body) = https_get("americasm.tech", path) else {
            continue;
        };
        let Ok(mut listings) = parse_server_listings_json(&body) else {
            continue;
        };
        listings.sort_by(|a, b| a.name.cmp(&b.name));
        return Some(
            listings
                .into_iter()
                .map(|s| ServerEntry {
                    name: s.name,
                    endpoint: s.endpoint,
                    players: s.players,
                    max_players: s.max_players,
                })
                .collect(),
        );
    }
    None
}

/// GETs `path` from `host_name` over HTTPS with the host's WinHTTP (our
/// own call: the title's network policy is not involved); `None` on failure.
fn https_get(host_name: &str, path: &str) -> Option<String> {
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }
    // SAFETY: every handle is checked before use and closed on the way out;
    // the string buffers outlive the calls that read them.
    unsafe {
        let agent = wide("VODKA AmericasM");
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        // A masterlist that hangs must not keep the fetch forever.
        WinHttpSetTimeouts(session, 5_000, 5_000, 5_000, 5_000);
        let host = wide(host_name);
        let connection = WinHttpConnect(session, host.as_ptr(), 443, 0);
        let body = if connection.is_null() {
            None
        } else {
            let (verb, target) = (wide("GET"), wide(path));
            let request = WinHttpOpenRequest(
                connection,
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            );
            let body = read_body(request);
            if !request.is_null() {
                WinHttpCloseHandle(request);
            }
            WinHttpCloseHandle(connection);
            body
        };
        WinHttpCloseHandle(session);
        body
    }
}

/// Sends a GET and reads all of its body; `None` unless every step succeeds.
///
/// # Safety
/// `request` must be an open request handle or null.
unsafe fn read_body(request: *mut std::ffi::c_void) -> Option<String> {
    if request.is_null() {
        return None;
    }
    // SAFETY: an open request; no headers and no request body.
    if unsafe { WinHttpSendRequest(request, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) } == 0 {
        return None;
    }
    // SAFETY: the same request, no reserved context.
    if unsafe { WinHttpReceiveResponse(request, std::ptr::null_mut()) } == 0 {
        return None;
    }
    let mut body = Vec::new();
    loop {
        let mut buffer = [0u8; 16 * 1024];
        let mut read = 0u32;
        // SAFETY: the buffer and the count are ours and writable.
        if unsafe {
            WinHttpReadData(
                request,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            )
        } == 0
        {
            return None;
        }
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read as usize]);
    }
    String::from_utf8(body).ok()
}

/// Starts the AmericasM client's thread: it connects at once when
/// `AMERICASM_NICK` (the launcher's box) or `AMERICASM_SERVER` asks for it,
/// and otherwise waits, so the F11 list can still connect anywhere.
pub fn start(data_dir: &Path) {
    let asked_nick = std::env::var("AMERICASM_NICK")
        .ok()
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty());
    let server = std::env::var("AMERICASM_SERVER")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| asked_nick.as_ref().map(|_| OFFICIAL_SERVER.to_owned()))
        .unwrap_or_default();
    let nick = asked_nick.unwrap_or_else(|| "Player".to_owned());
    let dir = data_dir.join("americasm");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), error = %e, "americasm: could not make its folder");
        return;
    }
    let (commands, queue) = channel();
    if COMMANDS.set(commands).is_err() {
        return;
    }
    update(|s| {
        s.nick = nick.clone();
        s.server = server.clone();
    });
    let spawned = std::thread::Builder::new()
        .name("americasm".to_owned())
        .spawn(move || run(server, nick, dir, queue));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "americasm: could not start its thread");
    }
}

/// Opens the transport to `server` as `nick`, `None` with the reason logged.
fn connect(server: &str, nick: &str, dir: &Path) -> Option<ClientTransport> {
    let mut client = ClientTransport::new();
    if let Err(e) = client.load_or_create_identity(&dir.join("identity.key")) {
        say(format!("AmericasM: no identity, not connecting ({e})"));
        return None;
    }
    if let Some(id) = client.identity_id() {
        update(|s| s.identity = id.to_string());
    }
    client.set_known_servers_path(dir.join("known_servers.json"));
    match client.connect(server, nick, PED_MODEL) {
        Ok(()) => {
            say(format!("AmericasM: connecting to {server}"));
            Some(client)
        }
        Err(e) => {
            say(format!("AmericasM: could not connect to {server}: {e}"));
            None
        }
    }
}

/// The AmericasM team (the repository's contributors on GitHub), thanked
/// where the F11 screen's credits show them - not in the status line, which
/// reports the session.
pub const CREDITS: [&str; 3] = [
    "AmericasM multiplayer",
    "Vonsek, Dom-in, LeonardoFangueiro, claude, alecspw, TeamViceM",
    "github.com/Vonsek/AmericasM",
];

fn run(mut server: String, nick: String, dir: PathBuf, commands: Receiver<Command>) {
    update(|s| {
        s.server = server.clone();
        s.nick = nick.clone();
    });
    // Asked for at the start (the launcher's nickname or AMERICASM_SERVER):
    // connect now; with no server the F11 list chooses one.
    let mut client: Option<ClientTransport> = (!server.is_empty())
        .then(|| connect(&server, &nick, &dir))
        .flatten();
    let mut world = 0u64;
    let mut world_kinds: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut reported = Instant::now();
    loop {
        // Every queued command, in order; a closed queue ends the thread
        // without dropping the command that came with it.
        loop {
            match commands.try_recv() {
                Ok(Command::Toggle) => match client.as_mut() {
                    Some(c) => {
                        c.disconnect("left from the menu");
                        client = None;
                        update(|s| s.online.clear());
                        say("AmericasM: disconnected".to_owned());
                    }
                    None if server.is_empty() => {
                        say("AmericasM: choose a server in the F11 list".to_owned());
                    }
                    None => client = connect(&server, &nick, &dir),
                },
                Ok(Command::Connect(endpoint)) => {
                    if let Some(c) = client.as_mut() {
                        c.disconnect("another server was chosen");
                    }
                    server = endpoint;
                    update(|s| {
                        s.server = server.clone();
                        s.players = 0;
                        s.max_players = 0;
                        s.online.clear();
                    });
                    client = connect(&server, &nick, &dir);
                }
                Ok(Command::Chat(message)) => {
                    if let Some(c) = client.as_mut()
                        && let Err(e) = c.send_chat(&message)
                    {
                        say(format!("AmericasM: could not send chat: {e}"));
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if let Some(c) = client.as_mut() {
            let PollOutput { events, summary } = c.poll();
            // Every peer the session tracks, for the HUD's list and
            // mini-map: the ped's ground position (X, Z) once a snapshot
            // arrived - the protocol keeps it whether or not the world
            // sync is applied.
            let online = player_marks(c.remote_players());
            update(|s| {
                s.rtt_ms = summary.rtt_ms;
                s.players = summary.player_count as u32;
                s.max_players = summary.max_players.into();
                s.online = online;
            });
            let mut left = None;
            for event in events {
                match event {
                    ClientEvent::Connected { local_player_id, .. } => {
                        say(format!(
                            "AmericasM: connected to {server} as player {local_player_id}"
                        ));
                    }
                    ClientEvent::Disconnected { reason } => left = Some(reason),
                    ClientEvent::Chat { sender_name, message, .. } => {
                        tracing::info!("AmericasM chat: {sender_name}: {message}");
                        update(|s| {
                            s.chat.push(format!("{sender_name}: {message}"));
                            if s.chat.len() > 5 {
                                s.chat.remove(0);
                            }
                        });
                    }
                    _ => {}
                }
            }
            if let Some(reason) = left {
                // A server key that changed under the pinned one never
                // connects until the old pin is forgotten: say how.
                let hint = if c.last_disconnect_is_tofu_mismatch() {
                    " (delete known_servers.json in the AmericasM data folder to trust the server's new key)"
                } else {
                    ""
                };
                say(format!("AmericasM: disconnected: {reason}{hint}"));
                client = None;
                update(|s| s.online.clear());
            } else {
                let drained = c.drain_world_events();
                if !drained.is_empty() {
                    world += drained.len() as u64;
                    for event in &drained {
                        *world_kinds.entry(world_kind(event)).or_default() += 1;
                    }
                    let mut kinds: Vec<(String, u64)> = world_kinds
                        .iter()
                        .map(|(&kind, &n)| (kind.to_owned(), n))
                        .collect();
                    kinds.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                    update(|s| {
                        s.world = world;
                        s.world_kinds = kinds;
                    });
                }
            }
        }
        if reported.elapsed() >= REPORT {
            reported = Instant::now();
            if let Some(c) = client.as_ref() {
                tracing::debug!(
                    rtt = c.rtt_ms(),
                    players = c.remote_players().len() + 1,
                    world,
                    "AmericasM session"
                );
            }
        }
        std::thread::sleep(POLL);
    }
}

/// A world event's name, for the session's per-kind counts.
fn world_kind(event: &WorldSyncEvent) -> &'static str {
    match event {
        WorldSyncEvent::OwnershipTransfer(_) => "ownership",
        WorldSyncEvent::DamageAck(_) => "damage",
        WorldSyncEvent::PlayerDied(_) => "died",
        WorldSyncEvent::ServerRespawn(_) => "respawn",
        WorldSyncEvent::AnimSync(_) => "anim",
        WorldSyncEvent::DoorState(_) => "door",
        WorldSyncEvent::WorldEnvState(_) => "env",
        WorldSyncEvent::CharacterResult(_) => "character",
        WorldSyncEvent::VehicleSnapshot { .. } => "vehicle",
    }
}

/// The remote players on a text grid `width` columns by `height` rows: each
/// a digit (its place in the list, `o` past the ninth), `*` where two share
/// a cell. X runs to the right and Z up (the ground plane; Y is up in the
/// world), and the players' own bounding box fills the grid - there is no
/// local player to centre it on yet, so the dots show where the others are
/// relative to each other. Rows top to bottom; non-finite positions are left
/// out.
pub fn radar_lines(marks: &[PlayerMark], width: usize, height: usize) -> Vec<String> {
    let mut grid = vec![vec![' '; width]; height];
    let points: Vec<(f32, f32)> = marks
        .iter()
        .map(|m| (m.x, m.z))
        .filter(|(x, z)| x.is_finite() && z.is_finite())
        .collect();
    if points.is_empty() || width == 0 || height == 0 {
        return grid.into_iter().map(|row| row.into_iter().collect()).collect();
    }
    let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY);
    for &(x, z) in &points {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_z = min_z.min(z);
        max_z = max_z.max(z);
    }
    // A span smaller than half a metre is one place: centre it instead of
    // dividing by it.
    let along = |v: f32, min: f32, max: f32, cells: usize| -> usize {
        let span = max - min;
        if span < 0.5 {
            cells / 2
        } else {
            (((v - min) / span) * (cells - 1) as f32).round() as usize
        }
    };
    for (i, m) in marks.iter().enumerate() {
        if !(m.x.is_finite() && m.z.is_finite()) {
            continue;
        }
        let column = along(m.x, min_x, max_x, width);
        let row = height - 1 - along(m.z, min_z, max_z, height);
        let dot = if i < 9 { char::from(b'1' + i as u8) } else { 'o' };
        let cell = &mut grid[row][column];
        *cell = if *cell == ' ' { dot } else { '*' };
    }
    grid.into_iter().map(|row| row.into_iter().collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(name: &str, x: f32, z: f32) -> PlayerMark {
        PlayerMark {
            name: name.to_owned(),
            x,
            z,
        }
    }

    #[test]
    fn radar_puts_x_to_the_right_and_z_up() {
        let grid = radar_lines(
            &[mark("a", 0.0, 0.0), mark("b", 100.0, 0.0), mark("c", 0.0, 100.0)],
            11,
            5,
        );
        assert_eq!(grid.len(), 5);
        assert_eq!(grid[0].chars().next(), Some('3')); // the highest z is the top row
        assert_eq!(grid[4].chars().next(), Some('1')); // the lowest z is the bottom row
        assert_eq!(grid[4].chars().nth(10), Some('2')); // the highest x is the right edge
    }

    #[test]
    fn radar_centres_one_place() {
        let grid = radar_lines(&[mark("a", 12.0, -3.0), mark("b", 12.0, -3.0)], 11, 5);
        assert_eq!(grid[2].chars().nth(5), Some('*')); // same cell: both marks
        assert!(grid.iter().all(|row| row.chars().filter(|c| *c != ' ').count() <= 1));
    }

    #[test]
    fn radar_skips_what_has_no_position_and_handles_empty() {
        let grid = radar_lines(&[mark("a", f32::NAN, 0.0)], 6, 3);
        assert!(grid.iter().all(|row| row.chars().all(|c| c == ' ')));
        assert_eq!(grid[0].chars().count(), 6);
        let empty = radar_lines(&[], 4, 2);
        assert_eq!(empty, vec!["    ".to_owned(), "    ".to_owned()]);
    }

    #[test]
    fn radar_marks_players_past_the_ninth_with_o() {
        let marks: Vec<PlayerMark> =
            (0..10).map(|i| mark(&format!("p{i}"), i as f32 * 10.0, 0.0)).collect();
        let grid = radar_lines(&marks, 10, 3);
        assert_eq!(grid[1].chars().last(), Some('o'));
    }

    /// Every tracked peer is listed by name, a position once one arrives;
    /// the list is by name, not by the server's ids.
    #[test]
    fn player_marks_list_every_peer_by_name_with_a_position_once_one_arrives() {
        use americasm_proto::{PlayerState, RemotePlayer};
        let mut players = BTreeMap::new();
        players.insert(PlayerId(2), RemotePlayer::new(PlayerId(2), "zed", 0));
        players.insert(PlayerId(1), RemotePlayer::new(PlayerId(1), "amy", 0));
        players.get_mut(&PlayerId(2)).unwrap().push_snapshot(
            PlayerState {
                pos: [1.0, 2.0, 3.0],
                ..PlayerState::default()
            },
            0,
        );
        let marks = player_marks(&players);
        assert_eq!(
            marks.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["amy", "zed"]
        );
        assert!(!marks[0].has_position());
        assert!(marks[1].has_position());
        // The ground plane: X and Z, Y (up) left out.
        assert_eq!((marks[1].x, marks[1].z), (1.0, 3.0));
    }
}
