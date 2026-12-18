//! The Xbox profile this process presents to a title: one local identity,
//! stable across runs, chosen by the launcher through `LARP_XBOX_*`
//! environment variables (or `julia.ini`'s `[env]` section).
//!
//! The launcher owns the profile list and its persistence; the runtime only
//! reads the selection. Nothing here writes configuration back.

use std::fmt;
use std::sync::OnceLock;

/// The longest gamertag Xbox allows.
pub const MAX_GAMERTAG: usize = 15;

/// The offline identity titles have always received from this runtime. The
/// default profile keeps it so existing saves, kept under the XUID, resolve.
pub const DEFAULT_XUID: u64 = 0x0009_0000_0000_0001;
pub const DEFAULT_GAMERTAG: &str = "Player";
pub const DEFAULT_LOCAL_ID: u64 = 1;

/// One local Xbox identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// What the title shows and compares.
    pub gamertag: String,
    /// The player-facing name; the gamertag unless the launcher sets another.
    pub display_name: String,
    /// The 64-bit Xbox user id: the identity saves are scoped by.
    pub xuid: u64,
    /// The console-local id (`XUserLocalId`).
    pub local_id: u64,
    /// A stable local account identifier, independent of the gamertag.
    pub profile_id: String,
}

/// Why a profile could not be built. The title never sees one: an invalid
/// selection falls back to the default profile with a warning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    EmptyGamertag,
    GamertagTooLong(usize),
    GamertagCharacter(char),
    GamertagMustStartWithALetter(char),
    ZeroXuid,
    MalformedXuid(String),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyGamertag => f.write_str("the gamertag is empty"),
            Self::GamertagTooLong(len) => {
                write!(f, "the gamertag is {len} characters, at most {MAX_GAMERTAG} are allowed")
            }
            Self::GamertagCharacter(c) => {
                write!(f, "the gamertag contains {c:?}; use letters, digits and spaces")
            }
            Self::GamertagMustStartWithALetter(c) => {
                write!(f, "the gamertag starts with {c:?}; it must start with a letter")
            }
            Self::ZeroXuid => f.write_str("the XUID cannot be zero"),
            Self::MalformedXuid(text) => {
                write!(f, "{text:?} is not a decimal or 0x hexadecimal XUID")
            }
        }
    }
}

impl std::error::Error for ProfileError {}

impl Default for Profile {
    fn default() -> Self {
        Self {
            gamertag: DEFAULT_GAMERTAG.to_owned(),
            display_name: DEFAULT_GAMERTAG.to_owned(),
            xuid: DEFAULT_XUID,
            local_id: DEFAULT_LOCAL_ID,
            profile_id: format!("{DEFAULT_XUID:016x}"),
        }
    }
}

/// A gamertag is 1..=15 characters: letters, digits and spaces, starting
/// with a letter, without leading, trailing or repeated spaces.
pub fn validate_gamertag(gamertag: &str) -> Result<(), ProfileError> {
    if gamertag.is_empty() {
        return Err(ProfileError::EmptyGamertag);
    }
    let count = gamertag.chars().count();
    if count > MAX_GAMERTAG {
        return Err(ProfileError::GamertagTooLong(count));
    }
    let first = gamertag.chars().next().expect("not empty");
    if !first.is_ascii_alphabetic() {
        return Err(ProfileError::GamertagMustStartWithALetter(first));
    }
    let mut previous_space = false;
    for c in gamertag.chars() {
        if !(c.is_ascii_alphanumeric() || c == ' ') {
            return Err(ProfileError::GamertagCharacter(c));
        }
        if c == ' ' && previous_space {
            return Err(ProfileError::GamertagCharacter(c));
        }
        previous_space = c == ' ';
    }
    if gamertag.ends_with(' ') {
        return Err(ProfileError::GamertagCharacter(' '));
    }
    Ok(())
}

/// A decimal (`1234`) or hexadecimal (`0x4d2`) XUID.
pub fn parse_xuid(text: &str) -> Result<u64, ProfileError> {
    let text = text.trim();
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    };
    match parsed {
        Ok(0) => Err(ProfileError::ZeroXuid),
        Ok(xuid) => Ok(xuid),
        Err(_) => Err(ProfileError::MalformedXuid(text.to_owned())),
    }
}

/// The XUID of a gamertag when none was given: a BLAKE3 prefix of the
/// case-folded name, so the same name gets the same identity on every
/// machine. The default profile keeps the established offline XUID instead,
/// so the saves written under it keep resolving.
pub fn derived_xuid(gamertag: &str) -> u64 {
    if gamertag.eq_ignore_ascii_case(DEFAULT_GAMERTAG) {
        return DEFAULT_XUID;
    }
    let normalized = gamertag.trim().to_lowercase();
    let digest = blake3::hash(format!("julia-xuid:{normalized}").as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest.as_bytes()[..8]);
    u64::from_le_bytes(bytes).max(1)
}

impl Profile {
    /// Builds a profile from launcher values. Empty strings mean "not set".
    pub fn from_values(
        gamertag: Option<&str>,
        xuid: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<Self, ProfileError> {
        let gamertag = gamertag.map(str::trim).filter(|name| !name.is_empty());
        let gamertag = gamertag.unwrap_or(DEFAULT_GAMERTAG);
        validate_gamertag(gamertag)?;
        let xuid = match xuid.map(str::trim).filter(|text| !text.is_empty()) {
            Some(text) => parse_xuid(text)?,
            None => derived_xuid(gamertag),
        };
        let profile_id = profile_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{xuid:016x}"));
        Ok(Self {
            gamertag: gamertag.to_owned(),
            display_name: gamertag.to_owned(),
            xuid,
            local_id: DEFAULT_LOCAL_ID,
            profile_id,
        })
    }

    /// The profile the process environment selects, with the default profile
    /// for anything invalid (a bad launcher value must not stop a title).
    pub fn from_environment() -> Self {
        let gamertag = std::env::var("LARP_XBOX_GAMERTAG").ok();
        let xuid = std::env::var("LARP_XBOX_XUID").ok();
        let profile_id = std::env::var("LARP_XBOX_PROFILE_ID").ok();
        match Self::from_values(gamertag.as_deref(), xuid.as_deref(), profile_id.as_deref()) {
            Ok(profile) => profile,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "XUser: the selected profile is invalid, the default is used"
                );
                Self::default()
            }
        }
    }
}

static ACTIVE: OnceLock<Profile> = OnceLock::new();

/// The active profile. It is read once, from the environment, on first use,
/// so both entry paths (the `shader_compiler.exe` host and the DLL runtime) agree
/// without an explicit initialization step.
pub fn active() -> &'static Profile {
    ACTIVE.get_or_init(Profile::from_environment)
}

/// The XUID of the active profile: what saves and user handles carry.
pub fn active_xuid() -> u64 {
    active().xuid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_profile_keeps_the_established_offline_identity() {
        let profile = Profile::default();
        assert_eq!(profile.xuid, DEFAULT_XUID);
        assert_eq!(profile.gamertag, DEFAULT_GAMERTAG);
        assert_eq!(derived_xuid("Player"), DEFAULT_XUID);
        assert_eq!(derived_xuid("player"), DEFAULT_XUID);
    }

    #[test]
    fn a_custom_gamertag_derives_a_stable_xuid() {
        let first = derived_xuid("SaveTester");
        assert_eq!(first, derived_xuid("savetester"));
        assert_ne!(first, 0);
        assert_ne!(first, derived_xuid("Another One"));
        let profile = Profile::from_values(Some("SaveTester"), None, None).unwrap();
        assert_eq!(profile.xuid, first);
        assert_eq!(profile.profile_id, format!("{first:016x}"));
    }

    #[test]
    fn an_explicit_xuid_wins() {
        let profile = Profile::from_values(Some("SaveTester"), Some("0x1234"), None).unwrap();
        assert_eq!(profile.xuid, 0x1234);
        let decimal = Profile::from_values(Some("SaveTester"), Some("4660"), Some("local-a")).unwrap();
        assert_eq!(decimal.xuid, 4660);
        assert_eq!(decimal.profile_id, "local-a");
    }

    #[test]
    fn empty_values_mean_not_set() {
        let profile = Profile::from_values(Some(""), Some(""), Some(" ")).unwrap();
        assert_eq!(profile, Profile::default());
        let profile = Profile::from_values(None, None, None).unwrap();
        assert_eq!(profile, Profile::default());
    }

    #[test]
    fn invalid_profiles_are_rejected_with_a_reason() {
        // An empty gamertag means "not set" (see `empty_values_mean_not_set`);
        // the validator itself still rejects it.
        assert_eq!(validate_gamertag(""), Err(ProfileError::EmptyGamertag));
        // Values are trimmed before use, so only the validator sees this one.
        assert_eq!(validate_gamertag("Trailing "), Err(ProfileError::GamertagCharacter(' ')));
        for (gamertag, xuid, expected) in [
            ("ThisNameIsWayTooLong", None, ProfileError::GamertagTooLong(20)),
            ("1Player", None, ProfileError::GamertagMustStartWithALetter('1')),
            ("Play_er", None, ProfileError::GamertagCharacter('_')),
            ("Two  Spaces", None, ProfileError::GamertagCharacter(' ')),
            ("SaveTester", Some("0"), ProfileError::ZeroXuid),
            ("SaveTester", Some("0x0"), ProfileError::ZeroXuid),
            ("SaveTester", Some("nope"), ProfileError::MalformedXuid("nope".into())),
        ] {
            assert_eq!(
                Profile::from_values(Some(gamertag), xuid, None),
                Err(expected.clone()),
                "{gamertag:?} {xuid:?}"
            );
        }
    }

    #[test]
    fn the_longest_gamertag_is_accepted() {
        let name = "A".repeat(MAX_GAMERTAG);
        assert!(Profile::from_values(Some(&name), None, None).is_ok());
        let too_long = format!("{name}B");
        assert!(Profile::from_values(Some(&too_long), None, None).is_err());
    }
}
