// SPDX-License-Identifier: GPL-3.0-or-later
//! Weapon names for admin commands (`/give bob weapon klose`): the mod's own table, read from
//! the game files (`mp/src/weapons_table.rs`).

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponClass {
    Unarmed,
    Pistol,
    Revolver,
    Smg,
    Rifle,
    Shotgun,
    Sniper,
    Heavy,
    Launcher,
    Thrown,
    Melee,
    Sports,
    Tool,
    Special,
    Cause,
    Animal,
}

#[path = "../../../mp/src/weapons_table.rs"]
mod table;

fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn givable(c: WeaponClass) -> bool {
    !matches!(c, WeaponClass::Unarmed | WeaponClass::Cause | WeaponClass::Animal | WeaponClass::Special)
}

/// The weapon `query` names: a hex hash (`0x362c337e`), an exact name, or a part only one
/// name has (spaces and case ignored). `Err` says why not.
pub fn find(query: &str) -> Result<u32, String> {
    let q = query.trim();
    if let Some(h) = q.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()) {
        return table::WEAPONS.iter().any(|(w, c, _)| *w == h && givable(*c)).then_some(h).ok_or_else(|| format!("{q} is not a weapon"));
    }
    let want = squash(q);
    if want.is_empty() {
        return Err("Name a weapon".into());
    }
    let named = || table::WEAPONS.iter().filter(|(_, c, n)| !n.is_empty() && givable(*c));
    if let Some((h, _, _)) = named().find(|(_, _, n)| squash(n) == want) {
        return Ok(*h);
    }
    let hits: Vec<&(u32, WeaponClass, &str)> = named().filter(|(_, _, n)| squash(n).contains(&want)).collect();
    match hits.as_slice() {
        [(h, _, _)] => Ok(*h),
        [] => Err(format!("No weapon called '{q}'")),
        many => Err(format!("'{q}' could be: {}", many.iter().take(6).map(|e| e.2).collect::<Vec<_>>().join(", "))),
    }
}

/// Display name of `hash` (its hex when the table has no name).
pub fn name(hash: u32) -> String {
    table::WEAPONS.iter().find(|(h, _, n)| *h == hash && !n.is_empty()).map_or_else(|| format!("{hash:#010x}"), |e| e.2.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_by_name_part_and_hex() {
        assert_eq!(super::find("Girardi ES9"), Ok(0x362c_337e));
        assert_eq!(super::find("girardies9"), Ok(0x362c_337e));
        assert_eq!(super::find("0x362c337e"), Ok(0x362c_337e));
        assert!(super::find("girardi").is_err(), "two Girardi weapons");
        assert!(super::find("nothing like it").is_err());
        assert_eq!(super::name(0x362c_337e), "Girardi ES9");
    }
}
