use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::settings;

pub const ACTION_KEYS: &[&str] = &[
    "MoveUp",
    "MoveDown",
    "MoveLeft",
    "MoveRight",
    "Sprint",
    "RT",
    "LT",
    "A",
    "B",
    "X",
    "Y",
    "LB",
    "RB",
    "LS",
    "RS",
    "Menu",
    "View",
    "DpadUp",
    "DpadDown",
    "DpadLeft",
    "DpadRight",
    "LookUp",
    "LookDown",
    "LookLeft",
    "LookRight",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingsPayload {
    pub path: PathBuf,
    pub exists: bool,
    pub bindings: Bindings,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Bindings {
    pub sensitivity: f32,
    pub native_aim: bool,
    pub aim_sensitivity: f32,
    pub invert_y: bool,
    pub menu_mouse: bool,
    pub sprint_mode: String,
    pub keys: BTreeMap<String, Vec<String>>,
}

impl Default for Bindings {
    fn default() -> Self {
        let mut keys = BTreeMap::new();
        for &(action, list) in &[
            ("MoveUp", &["W"][..]),
            ("MoveDown", &["S"][..]),
            ("MoveLeft", &["A"][..]),
            ("MoveRight", &["D"][..]),
            ("Sprint", &["Shift"][..]),
            ("RT", &["Mouse1"][..]),
            ("LT", &["Mouse2"][..]),
            ("A", &["Enter"][..]),
            ("B", &["R", "Backspace"][..]),
            ("X", &["Space"][..]),
            ("Y", &["F"][..]),
            ("LB", &["Tab"][..]),
            ("RB", &["Q"][..]),
            ("LS", &["Ctrl"][..]),
            ("RS", &["Mouse3"][..]),
            ("Menu", &["Esc"][..]),
            ("View", &["V"][..]),
            ("DpadUp", &["Up"][..]),
            ("DpadDown", &["Down"][..]),
            ("DpadLeft", &["Left"][..]),
            ("DpadRight", &["Right"][..]),
            ("LookUp", &[][..]),
            ("LookDown", &[][..]),
            ("LookLeft", &[][..]),
            ("LookRight", &[][..]),
        ] {
            keys.insert(
                action.to_owned(),
                list.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
        Self {
            sensitivity: 0.135,
            native_aim: true,
            aim_sensitivity: 0.0015,
            invert_y: false,
            menu_mouse: true,
            sprint_mode: "click".to_owned(),
            keys,
        }
    }
}

pub fn resolve_path(bindings: &Path, game_dir: &Path, base: &Path) -> PathBuf {
    if !bindings.as_os_str().is_empty() {
        return bindings.to_owned();
    }
    if !game_dir.as_os_str().is_empty() {
        return game_dir.join("bindings.ini");
    }
    base.join("bindings.ini")
}

fn parse_flag(input: &str) -> Option<bool> {
    match input.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

fn normalize_sprint_mode(input: &str) -> Option<&'static str> {
    match input.trim().to_ascii_lowercase().as_str() {
        "click" => Some("click"),
        "hold" | "holdls" => Some("hold"),
        "tap" | "tapa" => Some("tap"),
        "holda" => Some("holda"),
        _ => None,
    }
}

pub fn normalize_key(token: &str) -> Result<String> {
    let trimmed = token.trim();
    ensure!(!trimmed.is_empty(), "Key binding cannot be empty");
    let upper = trimmed.to_ascii_uppercase();
    if upper.len() == 1 && upper.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(upper);
    }
    if let Some(hex) = upper.strip_prefix("0X") {
        let code = u8::from_str_radix(hex, 16)
            .with_context(|| format!("Invalid hex virtual key code: {trimmed}"))?;
        ensure!(
            code > 0 && code < 255,
            "Virtual key code must be between 0x01 and 0xFE: {trimmed}"
        );
        return Ok(format!("0x{code:02X}"));
    }
    let named = match upper.as_str() {
        "MOUSE1" => "Mouse1",
        "MOUSE2" => "Mouse2",
        "MOUSE3" => "Mouse3",
        "MOUSE4" => "Mouse4",
        "MOUSE5" => "Mouse5",
        "WHEELUP" => "WheelUp",
        "WHEELDOWN" => "WheelDown",
        "BACKSPACE" => "Backspace",
        "TAB" => "Tab",
        "ENTER" => "Enter",
        "SHIFT" => "Shift",
        "CTRL" => "Ctrl",
        "ALT" => "Alt",
        "ESC" => "Esc",
        "SPACE" => "Space",
        "LEFT" => "Left",
        "UP" => "Up",
        "RIGHT" => "Right",
        "DOWN" => "Down",
        _ => bail!("Unsupported key binding: {trimmed}"),
    };
    Ok(named.to_owned())
}

fn canonical_action(name: &str) -> Option<&'static str> {
    ACTION_KEYS
        .iter()
        .copied()
        .find(|candidate| candidate.eq_ignore_ascii_case(name))
}

pub fn parse(text: &str) -> Result<Bindings> {
    let mut b = Bindings {
        sensitivity: 0.045,
        native_aim: true,
        aim_sensitivity: 0.0015,
        invert_y: false,
        menu_mouse: true,
        sprint_mode: "click".to_owned(),
        keys: ACTION_KEYS
            .iter()
            .map(|&k| (k.to_owned(), Vec::new()))
            .collect(),
    };
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let line_no = idx + 1;
        let Some((lhs, rhs)) = line.split_once('=') else {
            bail!("bindings.ini line {line_no}: expected Key = Value");
        };
        let key = lhs.trim();
        let val = rhs.trim();
        if key.eq_ignore_ascii_case("Sensitivity") {
            let parsed: f32 = val
                .parse()
                .ok()
                .filter(|v: &f32| v.is_finite() && *v > 0.0)
                .with_context(|| format!("bindings.ini line {line_no}: invalid Sensitivity"))?;
            b.sensitivity = parsed;
            continue;
        }
        if key.eq_ignore_ascii_case("AimSensitivity") {
            let parsed: f32 = val
                .parse()
                .ok()
                .filter(|v: &f32| v.is_finite() && *v > 0.0)
                .with_context(|| format!("bindings.ini line {line_no}: invalid AimSensitivity"))?;
            b.aim_sensitivity = parsed;
            continue;
        }
        if key.eq_ignore_ascii_case("NativeAim") {
            b.native_aim = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid NativeAim"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("InvertY") {
            b.invert_y = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid InvertY"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("MenuMouse") {
            b.menu_mouse = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid MenuMouse"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("SprintMode") {
            b.sprint_mode = normalize_sprint_mode(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid SprintMode"))?
                .to_owned();
            continue;
        }
        let Some(action) = canonical_action(key) else {
            bail!("bindings.ini line {line_no}: unknown binding '{key}'");
        };
        let entry = b.keys.entry(action.to_owned()).or_default();
        for part in val.split(',') {
            let norm = normalize_key(part)
                .with_context(|| format!("bindings.ini line {line_no}: invalid key"))?;
            if !entry.iter().any(|k| k.eq_ignore_ascii_case(&norm)) {
                entry.push(norm);
            }
        }
    }
    Ok(b)
}

pub fn validate_and_normalize(mut b: Bindings) -> Result<Bindings> {
    ensure!(
        b.sensitivity.is_finite() && b.sensitivity > 0.0 && b.sensitivity <= 5.0,
        "Stick sensitivity must be between 0.005 and 5.0"
    );
    ensure!(
        b.aim_sensitivity.is_finite() && (0.00005..=0.05).contains(&b.aim_sensitivity),
        "1:1 Aim sensitivity must be between 0.00005 and 0.05"
    );
    b.sprint_mode = normalize_sprint_mode(&b.sprint_mode)
        .context("Sprint mode must be click, hold, tap, or holda")?
        .to_owned();

    let mut normalized_keys: BTreeMap<String, Vec<String>> = ACTION_KEYS
        .iter()
        .map(|&k| (k.to_owned(), Vec::new()))
        .collect();
    for (action, list) in b.keys {
        let Some(canon) = canonical_action(&action) else {
            bail!("Unknown keybind action '{action}'");
        };
        let mut out = Vec::new();
        for token in list {
            if token.trim().is_empty() {
                continue;
            }
            let norm = normalize_key(&token)?;
            if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&norm)) {
                out.push(norm);
            }
        }
        normalized_keys.insert(canon.to_owned(), out);
    }
    b.keys = normalized_keys;
    Ok(b)
}

pub fn format_ini(b: &Bindings) -> String {
    let mut out = String::new();
    out.push_str("# Edit while the game is closed, or save for your next launch.\n");
    out.push_str("# Multiple keys for one button are separated by commas. Mouse1 = left, Mouse2 = right.\n");
    out.push_str("# A-Z, 0-9, named keys below, or Windows virtual key codes such as 0xA2.\n");
    out.push_str("# WheelUp and WheelDown are the mouse wheel: each notch is one short press (about 70 ms,\n");
    out.push_str("# 40 ms apart when queued), e.g. \"DpadUp = Up, WheelUp\". Bound to nothing by default.\n");
    out.push_str("# Sensitivity is stick deflection per cursor pixel over an 8 ms polling interval.\n");
    out.push_str("# LookUp, LookDown, LookLeft and LookRight push the right stick from keys (the mouse still\n");
    out.push_str("# looks), e.g. \"LookUp = I\". Bound to nothing by default.\n");
    out.push_str(&format!("Sensitivity = {}\n", b.sensitivity));
    out.push_str("# NativeAim = 1 aims 1:1 through the game's own camera (raw mouse, no stick acceleration);\n");
    out.push_str("# 0 uses the right stick as above. AimSensitivity is radians per mouse count (0.00005 to 0.05).\n");
    out.push_str("# InvertY = 1 swaps up and down for the 1:1 aim.\n");
    out.push_str(&format!("NativeAim = {}\n", u8::from(b.native_aim)));
    out.push_str(&format!("AimSensitivity = {}\n", b.aim_sensitivity));
    out.push_str(&format!("InvertY = {}\n", u8::from(b.invert_y)));
    out.push_str("# MenuMouse = 1 shows the cursor on the game's menus and map: hover selects, left click = A,\n");
    out.push_str("# right click = B, wheel = up/down; on the map drag to pan, wheel zooms, click sets a waypoint.\n");
    out.push_str(&format!("MenuMouse = {}\n", u8::from(b.menu_mouse)));

    let write_action = |out: &mut String, action: &str| {
        if let Some(list) = b.keys.get(action)
            && !list.is_empty()
        {
            out.push_str(&format!("{action} = {}\n", list.join(", ")));
        }
    };

    for action in ["MoveUp", "MoveDown", "MoveLeft", "MoveRight"] {
        write_action(&mut out, action);
    }
    out.push_str("# Sprint: held while moving, sprints as SprintMode says: click (LS clicked once as you start\n");
    out.push_str("# moving), hold (LS held in), tap (A tapped over and over, GTA V style) or holda (A held).\n");
    write_action(&mut out, "Sprint");
    out.push_str(&format!("SprintMode = {}\n", b.sprint_mode));
    for action in [
        "RT",
        "LT",
        "A",
        "B",
        "X",
        "Y",
        "LB",
        "RB",
        "LS",
        "RS",
        "Menu",
        "View",
        "DpadUp",
        "DpadDown",
        "DpadLeft",
        "DpadRight",
        "LookUp",
        "LookDown",
        "LookLeft",
        "LookRight",
    ] {
        write_action(&mut out, action);
    }
    out
}

pub fn load(path: &Path) -> Result<BindingsPayload> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(BindingsPayload {
            path: path.to_owned(),
            exists: true,
            bindings: parse(&text)?,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BindingsPayload {
            path: path.to_owned(),
            exists: false,
            bindings: Bindings::default(),
        }),
        Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
    }
}

pub fn save(path: &Path, bindings: Bindings) -> Result<BindingsPayload> {
    let clean = validate_and_normalize(bindings)?;
    let ini = format_ini(&clean);
    settings::atomic_write(path, ini.as_bytes())?;
    Ok(BindingsPayload {
        path: path.to_owned(),
        exists: true,
        bindings: clean,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bindings_roundtrip_and_omit_empty_actions() {
        let def = Bindings::default();
        let text = format_ini(&def);
        assert!(!text.lines().any(|line| line.starts_with("LookUp =")));
        let parsed = parse(&text).expect("default ini should parse cleanly");
        assert_eq!(parsed, def);
    }

    #[test]
    fn normalizes_named_alpha_and_hex_keys() {
        assert_eq!(normalize_key("w").unwrap(), "W");
        assert_eq!(normalize_key("mouse1").unwrap(), "Mouse1");
        assert_eq!(normalize_key("wheelup").unwrap(), "WheelUp");
        assert_eq!(normalize_key("0xa2").unwrap(), "0xA2");
        assert!(normalize_key("0x00").is_err());
        assert!(normalize_key("0xFF").is_err());
        assert!(normalize_key("NotAKey").is_err());
    }
}
