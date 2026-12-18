// SPDX-License-Identifier: GPL-3.0-or-later
//! The character picker's list (0.5.0): `mp/data/characters.txt`, people only, built from
//! Kerosene's peds.txt (MIT, see `mp/data/LICENSE-Kerosene.txt`).
//!
//! A name is the game's 64-bit model key by [`model_key`] (MurmurHash3 x64-128 low half of the
//! lowercased name, seed 0: Kerosene `util::modelKey`). Not every name is a model in 1.0.2.1, so
//! `sync::character` asks the game (`IS_MODEL_A_PED`) a few per frame and the picker shows only
//! the ones it accepts ([`checked`]).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::profile::is_story_lead;

const LIST: &str = include_str!("../data/characters.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub category: &'static str,
    pub name: &'static str,
    pub key: u64,
}

pub fn model_key(name: &str) -> u64 {
    let s = name.to_ascii_lowercase();
    let d = s.as_bytes();
    let len = d.len();
    let (c1, c2) = (0x87c3_7b91_1142_53d5u64, 0x4cf5_ad43_2745_937fu64);
    let (mut h1, mut h2) = (0u64, 0u64);
    let blocks = len / 16;
    let u64_at = |i: usize| u64::from_le_bytes(d[i..i + 8].try_into().unwrap_or([0; 8]));
    for b in 0..blocks {
        let k1 = u64_at(b * 16).wrapping_mul(c1).rotate_left(31).wrapping_mul(c2);
        h1 ^= k1;
        h1 = h1.rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52dc_e729);
        let k2 = u64_at(b * 16 + 8).wrapping_mul(c2).rotate_left(33).wrapping_mul(c1);
        h2 ^= k2;
        h2 = h2.rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5ab5);
    }
    let tail = &d[blocks * 16..];
    let (mut k1, mut k2) = (0u64, 0u64);
    for (i, &b) in tail.iter().enumerate() {
        if i < 8 {
            k1 ^= u64::from(b) << (8 * i);
        } else {
            k2 ^= u64::from(b) << (8 * (i - 8));
        }
    }
    if tail.len() > 8 {
        h2 ^= k2.wrapping_mul(c2).rotate_left(33).wrapping_mul(c1);
    }
    if !tail.is_empty() {
        h1 ^= k1.wrapping_mul(c1).rotate_left(31).wrapping_mul(c2);
    }
    let fmix = |mut k: u64| {
        k ^= k >> 33;
        k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
        k ^= k >> 33;
        k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        k ^ (k >> 33)
    };
    h1 ^= len as u64;
    h2 ^= len as u64;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1.wrapping_add(h2)
}

pub fn all() -> &'static [Entry] {
    static ALL: OnceLock<Vec<Entry>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v: Vec<Entry> = Vec::new();
        for line in LIST.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((category, name)) = line.split_once('|') else { continue };
            let name = name.split('|').next().unwrap_or("").trim();
            let key = model_key(name);
            if name.is_empty() || is_story_lead(key) || v.iter().any(|e| e.key == key) {
                continue;
            }
            v.push(Entry { category: category.trim(), name, key });
        }
        v
    })
}

/// Categories in list order.
pub fn categories() -> Vec<&'static str> {
    let mut c: Vec<&'static str> = Vec::new();
    for e in all() {
        if !c.contains(&e.category) {
            c.push(e.category);
        }
    }
    c
}

pub fn by_key(key: u64) -> Option<&'static Entry> {
    all().iter().find(|e| e.key == key)
}

/// Shown name for a model name: `cs_abe_gonzales` -> `Abe Gonzales`.
pub fn pretty(name: &str) -> String {
    let core = name.strip_prefix("cs_").unwrap_or(name);
    core.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---- the game's answers (IS_MODEL_A_PED), filled by sync::character ---------------------------

static CHECKED: Mutex<Option<HashMap<u64, bool>>> = Mutex::new(None);

/// `Some(true)` the game has it, `Some(false)` it doesn't, `None` not asked yet.
pub fn checked(key: u64) -> Option<bool> {
    CHECKED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&key).copied())
}

pub fn set_checked(key: u64, ok: bool) {
    CHECKED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(key, ok);
}

/// `(asked, accepted)`.
pub fn check_progress() -> (usize, usize) {
    let g = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().map_or((0, 0), |m| (m.len(), m.values().filter(|v| **v).count()))
}

/// Next keys nobody asked about yet (at most `n`).
pub fn unchecked(n: usize) -> Vec<u64> {
    let g = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    all().iter().map(|e| e.key).filter(|k| g.as_ref().is_none_or(|m| !m.contains_key(k))).take(n).collect()
}

/// Entries of `category` the game accepted (or not asked yet when `include_unchecked`).
pub fn shown_in(category: &str, include_unchecked: bool) -> Vec<&'static Entry> {
    all()
        .iter()
        .filter(|e| e.category == category)
        .filter(|e| match checked(e.key) {
            Some(ok) => ok,
            None => include_unchecked,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::LUCIA_MODEL;

    #[test]
    fn model_key_matches_the_game() {
        assert_eq!(model_key("player_story000_00"), LUCIA_MODEL);
        assert_eq!(model_key("PLAYER_STORY000_00"), LUCIA_MODEL);
    }

    #[test]
    fn list_is_people_only_and_has_no_story_leads() {
        let a = all();
        assert!(a.len() > 1000, "{}", a.len());
        assert!(a.iter().all(|e| !e.category.starts_with("Animals") && !is_story_lead(e.key)));
        assert_eq!(categories().len(), 6);
        assert_eq!(pretty("cs_abe_gonzales"), "Abe Gonzales");
    }
}
