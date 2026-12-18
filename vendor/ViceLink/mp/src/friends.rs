// SPDX-License-Identifier: GPL-3.0-or-later
//! Friend codes without accounts: every install has a random 64-bit friend id saved in `mp.ini`
//! (`friend_key`). Players see it as `Name#1234` (the last 4 decimal digits of the id). In a
//! session each client announces its id (`FriendId` event); friends are matched by id, or by
//! `Name#1234` for a code typed by hand until that player is first seen (then the id is kept).
//!
//! shortcut: ids are announced, not proven; a modded client that saw your id could reuse it.
//! Good for sorting and notices, not for permissions. Sign a challenge if friends-only servers
//! ever need it.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// One saved friend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Friend {
    pub name: String,
    pub tag: u16,
    /// Known once the friend has been seen in a session (or added from the Players page).
    pub id: Option<u64>,
}

impl Friend {
    pub fn code(&self) -> String {
        format!("{}#{:04}", self.name, self.tag)
    }
}

/// `#1234` part of the code for `id`.
pub fn tag_of(id: u64) -> u16 {
    (id % 10_000) as u16
}

pub fn code_of(name: &str, id: u64) -> String {
    format!("{name}#{:04}", tag_of(id))
}

/// A new random non-zero friend id.
pub fn new_friend_id() -> u64 {
    loop {
        let id = RandomState::new().hash_one(std::time::SystemTime::now());
        if id != 0 {
            return id;
        }
    }
}

/// Parses `Name#1234` (spaces around `#` allowed). Names keep their case; the tag needs 4 digits.
pub fn parse_code(raw: &str) -> Option<(String, u16)> {
    let (name, tag) = raw.trim().rsplit_once('#')?;
    let (name, tag) = (name.trim(), tag.trim());
    if name.is_empty() || name.len() > 32 || tag.len() != 4 || !tag.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if name.chars().any(|c| matches!(c, ',' | '=' | ';' | '#') || c.is_control()) {
        return None;
    }
    Some((name.to_owned(), tag.parse().ok()?))
}

/// `mp.ini` form: `Name#1234=00ab..ff, Other#0042` (id in hex when known).
pub fn parse_list(raw: &str) -> Vec<Friend> {
    let mut out: Vec<Friend> = Vec::new();
    for item in raw.split(',') {
        let (code, id) = match item.split_once('=') {
            Some((c, id)) => (c, u64::from_str_radix(id.trim(), 16).ok().filter(|&v| v != 0)),
            None => (item, None),
        };
        if let Some((name, tag)) = parse_code(code)
            && id.is_none_or(|v| tag_of(v) == tag)
        {
            upsert(&mut out, Friend { name, tag, id });
        }
    }
    out
}

/// Adds `f` or merges it into the entry with the same code (name case ignored) or id. A known id
/// and the name as the player really writes it win, so `SAM#2468` typed by hand and `sam#2468`
/// added from the Players page end up as one friend. Returns `true` when a new entry was added.
pub fn upsert(list: &mut Vec<Friend>, f: Friend) -> bool {
    let same = |e: &Friend| {
        (f.id.is_some() && e.id == f.id) || (e.tag == f.tag && e.name.eq_ignore_ascii_case(&f.name) && (e.id.is_none() || f.id.is_none()))
    };
    match list.iter().position(same) {
        Some(i) => {
            if f.id.is_some() {
                list[i] = f;
            }
            // Drop any other duplicate of the same friend left from older saves.
            let keep = list[i].clone();
            let mut seen = false;
            list.retain(|e| {
                let dup = e.tag == keep.tag && e.name.eq_ignore_ascii_case(&keep.name);
                if dup && seen { return false; }
                seen |= dup;
                true
            });
            false
        }
        None => {
            list.push(f);
            true
        }
    }
}

pub fn format_list(friends: &[Friend]) -> String {
    friends
        .iter()
        .map(|f| match f.id {
            Some(id) => format!("{}={id:016x}", f.code()),
            None => f.code(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Index of the friend matching a player `name` announcing `id`.
pub fn find(friends: &[Friend], name: &str, id: u64) -> Option<usize> {
    friends.iter().position(|f| f.id == Some(id)).or_else(|| {
        friends
            .iter()
            .position(|f| f.id.is_none() && f.tag == tag_of(id) && f.name.eq_ignore_ascii_case(name))
    })
}

// ---------------------------------------------------------------------------------------------
// Shared state between the menu (UI thread) and the friends sync module (game thread).

static FRIENDS: Mutex<Vec<Friend>> = Mutex::new(Vec::new());
/// Our own friend id (`mp.ini` `friend_key`).
static MY_ID: AtomicU64 = AtomicU64::new(0);

pub fn set_my_id(id: u64) {
    MY_ID.store(id, Ordering::Release);
}

pub fn my_id() -> u64 {
    MY_ID.load(Ordering::Acquire)
}
/// Set when the game thread learned a friend's id; the runtime then saves `mp.ini`.
static DIRTY: AtomicBool = AtomicBool::new(false);
/// Friend id announced by each player in the current session.
static PLAYER_IDS: Mutex<Option<HashMap<u16, u64>>> = Mutex::new(None);

pub fn set_friends(list: Vec<Friend>) {
    *FRIENDS.lock().unwrap_or_else(|e| e.into_inner()) = list;
}

pub fn friends() -> Vec<Friend> {
    FRIENDS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether the friends list changed on the game thread since the last call.
pub fn take_dirty() -> bool {
    DIRTY.swap(false, Ordering::AcqRel)
}

pub fn player_id_of(player: u16) -> Option<u64> {
    PLAYER_IDS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&player).copied()
}

pub fn clear_player_ids() {
    *PLAYER_IDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn forget_player(player: u16) {
    if let Some(m) = PLAYER_IDS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&player);
    }
}

/// Records that `player` (shown as `name`) announced `id`. Returns `true` when that player is a
/// saved friend (and fills in the friend's id if it was only known by code).
pub fn note_player_id(player: u16, name: &str, id: u64) -> bool {
    PLAYER_IDS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(player, id);
    let mut list = FRIENDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(i) = find(&list, name, id) else { return false };
    if list[i].id.is_none() || list[i].name != name {
        list[i].id = Some(id);
        list[i].name = name.to_owned();
        DIRTY.store(true, Ordering::Release);
    }
    true
}

/// Whether `player` in the current session is a saved friend.
pub fn is_friend_player(player: u16) -> bool {
    let Some(id) = player_id_of(player) else { return false };
    FRIENDS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|f| f.id == Some(id))
}

/// Whether a server hosted by `host_name` is probably a friend's (by name: listings have no ids).
pub fn is_friend_name(host_name: &str) -> bool {
    FRIENDS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|f| f.name.eq_ignore_ascii_case(host_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicates_merge_and_the_known_id_wins() {
        let list = parse_list("SAM#4821, sam#4821=00000002dfdc0c45");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "sam");
        assert_eq!(list[0].id, Some(0x2dfdc0c45));
        let mut l = list.clone();
        assert!(!upsert(&mut l, Friend { name: "Sam".into(), tag: 4821, id: None }), "code-only re-add is not new");
        assert_eq!(l[0].id, Some(0x2dfdc0c45));
    }

    #[test]
    fn codes_parse_and_lists_roundtrip() {
        assert_eq!(parse_code(" sam # 0042 "), Some(("sam".into(), 42)));
        assert_eq!(parse_code("sam#42"), None);
        assert_eq!(parse_code("#1234"), None);
        assert_eq!(parse_code("a,b#1234"), None);
        assert_eq!(code_of("Alex", 98_765_434_821), "Alex#4821");

        let list = parse_list("sam#4821=00000002dfdc0c45, Kim#0007, bad, sam#4821, x#1111=0000000000000001");
        assert_eq!(list.len(), 2, "duplicate, bad code and tag/id mismatch dropped: {list:?}");
        assert_eq!(list[0].id, Some(0x2dfdc0c45));
        assert_eq!(parse_list(&format_list(&list)), list);
    }

    #[test]
    fn friends_match_by_id_or_by_code_until_seen() {
        let id = 1_234_560_042u64; // tag 0042
        let list = vec![Friend { name: "Ali".into(), tag: 42, id: None }];
        assert_eq!(find(&list, "ali", id), Some(0));
        assert_eq!(find(&list, "ali", id + 1), None, "wrong tag");
        assert_eq!(find(&list, "bob", id), None, "wrong name");
        let seen = vec![Friend { name: "Ali".into(), tag: 42, id: Some(id) }];
        assert_eq!(find(&seen, "Renamed", id), Some(0), "known id survives a rename");
        assert_eq!(find(&seen, "Ali", 9_990_042), None, "same code, other id: not the friend");
    }
}
