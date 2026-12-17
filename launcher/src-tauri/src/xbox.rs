//! Local Xbox identities and the optional Microsoft sign-in.
//!
//! The runtime reads the selected identity from `LARP_XBOX_*` environment
//! variables. This module validates that identity and implements the OAuth
//! flows behind the launcher's sign-in button. Access and refresh tokens are
//! written only to the Windows Credential Manager: never to the launcher
//! configuration, the environment, a file or the frontend.
//!
//! The authorization-code + PKCE half of the OAuth support is exercised by
//! tests until the launcher UI asks for it; sign-in currently uses the device
//! code flow.
#![cfg_attr(not(test), allow(dead_code))]

use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{Xbox, XboxMode};

/// The longest gamertag Xbox allows.
pub const MAX_GAMERTAG: usize = 15;
/// The default profile's name.
pub const DEFAULT_GAMERTAG: &str = "Player";
/// The offline identity existing saves are scoped by. Never change it.
pub const DEFAULT_XUID: u64 = 0x0009_0000_0000_0001;

const AUTHORITY: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
const SCOPE: &str = "XboxLive.signin offline_access";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a profile value was rejected. The messages mirror the runtime's.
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
                write!(
                    f,
                    "the gamertag is {len} characters, at most {MAX_GAMERTAG} are allowed"
                )
            }
            Self::GamertagCharacter(c) => {
                write!(
                    f,
                    "the gamertag contains {c:?}; use letters, digits and spaces"
                )
            }
            Self::GamertagMustStartWithALetter(c) => {
                write!(
                    f,
                    "the gamertag starts with {c:?}; it must start with a letter"
                )
            }
            Self::ZeroXuid => f.write_str("the XUID cannot be zero"),
            Self::MalformedXuid(text) => {
                write!(f, "{text:?} is not a decimal or 0x hexadecimal XUID")
            }
        }
    }
}

impl std::error::Error for ProfileError {}

/// A gamertag is 1..=15 characters: letters, digits and spaces, starting
/// with a letter, without leading, trailing or repeated spaces.
pub fn validate_gamertag(gamertag: &str) -> std::result::Result<(), ProfileError> {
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
pub fn parse_xuid(text: &str) -> std::result::Result<u64, ProfileError> {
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

/// The identity the runtime will present, resolved the same way it resolves
/// its environment: empty values mean "not set".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveProfile {
    pub gamertag: String,
    /// `None` when the runtime must derive it from the gamertag.
    pub xuid: Option<u64>,
    pub profile_id: String,
}

impl EffectiveProfile {
    pub fn from_config(xbox: &Xbox) -> std::result::Result<Self, ProfileError> {
        let gamertag = xbox.gamertag.trim();
        let gamertag = if gamertag.is_empty() {
            DEFAULT_GAMERTAG
        } else {
            gamertag
        };
        validate_gamertag(gamertag)?;
        let xuid_text = xbox.xuid.trim();
        let xuid = if xuid_text.is_empty() {
            // The runtime derives a BLAKE3-based XUID for custom names; the
            // default profile keeps the established offline one.
            gamertag
                .eq_ignore_ascii_case(DEFAULT_GAMERTAG)
                .then_some(DEFAULT_XUID)
        } else {
            Some(parse_xuid(xuid_text)?)
        };
        let configured = xbox.profile_id.trim();
        let profile_id = if !configured.is_empty() {
            configured.to_owned()
        } else if let Some(xuid) = xuid {
            format!("{xuid:016x}")
        } else {
            local_profile_id(gamertag)
        };
        Ok(Self {
            gamertag: gamertag.to_owned(),
            xuid,
            profile_id,
        })
    }
}

fn local_profile_id(gamertag: &str) -> String {
    let slug: String = gamertag
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c == ' ' { '-' } else { c })
        .collect();
    format!("local-{slug}")
}

/// Validates the profile values stored in the configuration.
pub fn effective_profile(xbox: &Xbox) -> Result<EffectiveProfile> {
    EffectiveProfile::from_config(xbox).map_err(Into::into)
}

/// Where a session is. Serializes to the frontend's `signedOut`, `signingIn`,
/// `signedInOffline` and `signedInOnline`.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum XboxSession {
    #[default]
    SignedOut,
    SigningIn,
    SignedInOffline,
    SignedInOnline,
}

/// The frontend-facing state of the local identity and the optional session.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct XboxStatus {
    pub mode: String,
    pub gamertag: String,
    pub xuid: String,
    pub profile_id: String,
    pub session: XboxSession,
    pub online: bool,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub error: Option<String>,
}

impl XboxStatus {
    fn for_profile(xbox: &Xbox, profile: Option<&EffectiveProfile>, session: XboxSession) -> Self {
        Self {
            mode: xbox.mode.as_str().to_owned(),
            gamertag: profile
                .map(|profile| profile.gamertag.clone())
                .unwrap_or_else(|| xbox.gamertag.trim().to_owned()),
            xuid: profile
                .and_then(|profile| profile.xuid)
                .map(|xuid| format!("{xuid:016x}"))
                .unwrap_or_else(|| xbox.xuid.trim().to_owned()),
            profile_id: profile
                .map(|profile| profile.profile_id.clone())
                .unwrap_or_else(|| xbox.profile_id.trim().to_owned()),
            session,
            online: session == XboxSession::SignedInOnline,
            user_code: None,
            verification_uri: None,
            error: None,
        }
    }

    fn with_pending(mut self, user_code: String, verification_uri: String) -> Self {
        self.session = XboxSession::SigningIn;
        self.online = false;
        self.user_code = Some(user_code);
        self.verification_uri = Some(verification_uri);
        self
    }

    fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    /// A status when no configuration could be read at all.
    pub fn failed(error: impl Into<String>) -> Self {
        Self::default().with_error(error)
    }
}

/// What a Microsoft sign-in is doing while it waits for the user.
struct PendingSignIn {
    generation: u64,
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_at: Instant,
    interval: Duration,
    cancel: Arc<AtomicBool>,
    client_id: String,
    profile_id: String,
}

#[derive(Default)]
struct ServiceState {
    pending: Option<PendingSignIn>,
    error: Option<String>,
    generation: u64,
}

/// The launcher's Xbox state, shared by the Tauri commands and the background
/// device-code poller. Cloning shares the same state.
#[derive(Clone, Default)]
pub struct Service {
    state: Arc<Mutex<ServiceState>>,
}

impl Service {
    pub fn status(&self, xbox: &Xbox) -> XboxStatus {
        let profile = match EffectiveProfile::from_config(xbox) {
            Ok(profile) => profile,
            Err(error) => {
                return XboxStatus::for_profile(xbox, None, XboxSession::SignedOut)
                    .with_error(error.to_string());
            }
        };
        let pending = {
            let mut state = self.state.lock().unwrap();
            if state
                .pending
                .as_ref()
                .is_some_and(|pending| pending.expires_at <= Instant::now())
            {
                state.pending = None;
            }
            state
                .pending
                .as_ref()
                .map(|pending| (pending.user_code.clone(), pending.verification_uri.clone()))
        };
        if let Some((user_code, verification_uri)) = pending {
            return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SigningIn)
                .with_pending(user_code, verification_uri);
        }
        if xbox.mode == XboxMode::Local {
            return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedInOffline);
        }
        let mut error = self.state.lock().unwrap().error.clone();
        let online = if xbox.client_id.trim().is_empty() {
            error.get_or_insert_with(|| {
                "Enter your Microsoft OAuth client ID to sign in.".to_owned()
            });
            false
        } else {
            match load_credential(xbox.client_id.trim(), &profile.profile_id) {
                Ok(Some(credential)) if !credential.is_expired() => true,
                Ok(Some(_)) => {
                    error = Some("The Microsoft session expired. Sign in again.".to_owned());
                    false
                }
                Ok(None) => false,
                Err(failure) => {
                    error = Some(format!("{failure:#}"));
                    false
                }
            }
        };
        let session = if online {
            XboxSession::SignedInOnline
        } else {
            XboxSession::SignedOut
        };
        let status = XboxStatus::for_profile(xbox, Some(&profile), session);
        match error {
            Some(error) => status.with_error(error),
            None => status,
        }
    }

    /// The status of `xbox` with an explicit error, for a command that failed
    /// before a session operation could report it.
    pub fn failure(&self, xbox: &Xbox, error: impl Into<String>) -> XboxStatus {
        let mut status = self.status(xbox);
        status.error = Some(error.into());
        status
    }

    /// Starts a sign-in, or refreshes a still-usable stored session. The
    /// device-code request is the only network call made before returning.
    pub fn sign_in(&self, xbox: &Xbox) -> XboxStatus {
        let profile = match EffectiveProfile::from_config(xbox) {
            Ok(profile) => profile,
            Err(error) => {
                return XboxStatus::for_profile(xbox, None, XboxSession::SignedOut)
                    .with_error(error.to_string());
            }
        };
        if xbox.mode != XboxMode::Microsoft {
            return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedInOffline)
                .with_error("Switch the Xbox mode to Microsoft to sign in.");
        }
        let client_id = xbox.client_id.trim();
        if client_id.is_empty() {
            return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedOut)
                .with_error("Enter your Microsoft OAuth client ID first.");
        }
        let generation = {
            let mut state = self.state.lock().unwrap();
            if let Some(previous) = state.pending.take() {
                previous.cancel.store(true, Ordering::SeqCst);
            }
            state.error = None;
            state.generation += 1;
            state.generation
        };
        // A stored session that can still be refreshed avoids a new code.
        match load_credential(client_id, &profile.profile_id) {
            Ok(Some(credential)) if !credential.is_expired() => {
                return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedInOnline);
            }
            Ok(Some(credential)) => {
                if let Some(refresh_token) = credential.refresh_token.as_deref() {
                    match refresh_access_token(client_id, refresh_token) {
                        Ok(tokens) => {
                            match store_credential(client_id, &profile.profile_id, &tokens) {
                                Ok(()) => {
                                    return XboxStatus::for_profile(
                                        xbox,
                                        Some(&profile),
                                        XboxSession::SignedInOnline,
                                    );
                                }
                                Err(error) => {
                                    return XboxStatus::for_profile(
                                        xbox,
                                        Some(&profile),
                                        XboxSession::SignedOut,
                                    )
                                    .with_error(format!("{error:#}"));
                                }
                            }
                        }
                        // An expired or revoked refresh token falls back to
                        // the device-code flow below.
                        Err(_) => {}
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedOut)
                    .with_error(format!("{error:#}"));
            }
        }
        let device = match request_device_code(client_id) {
            Ok(device) => device,
            Err(error) => {
                return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedOut)
                    .with_error(format!("{error:#}"));
            }
        };
        let user_code = device.user_code.clone();
        let verification_uri = device.verification_uri.clone();
        let pending = PendingSignIn {
            generation,
            device_code: device.device_code,
            user_code: user_code.clone(),
            verification_uri: verification_uri.clone(),
            expires_at: Instant::now() + Duration::from_secs(device.expires_in.clamp(60, 3600)),
            interval: Duration::from_secs(device.interval.clamp(1, 60)),
            cancel: Arc::new(AtomicBool::new(false)),
            client_id: client_id.to_owned(),
            profile_id: profile.profile_id.clone(),
        };
        {
            let mut state = self.state.lock().unwrap();
            if state.generation != generation {
                // A newer attempt (or a cancel) superseded this one while the
                // device code was requested; the code simply expires.
                return XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SignedOut);
            }
            state.pending = Some(pending);
        }
        self.spawn_poller();
        XboxStatus::for_profile(xbox, Some(&profile), XboxSession::SigningIn)
            .with_pending(user_code, verification_uri)
    }

    /// Stops a pending device-code poll. A late answer is discarded.
    pub fn cancel_sign_in(&self, xbox: &Xbox) -> XboxStatus {
        {
            let mut state = self.state.lock().unwrap();
            if let Some(pending) = state.pending.take() {
                pending.cancel.store(true, Ordering::SeqCst);
            }
            state.error = None;
        }
        self.status(xbox)
    }

    /// Deletes the stored session for the selected profile.
    pub fn sign_out(&self, xbox: &Xbox) -> XboxStatus {
        {
            let mut state = self.state.lock().unwrap();
            if let Some(pending) = state.pending.take() {
                pending.cancel.store(true, Ordering::SeqCst);
            }
            state.error = None;
        }
        if !xbox.client_id.trim().is_empty()
            && let Ok(profile) = EffectiveProfile::from_config(xbox)
            && let Err(error) = delete_credential(xbox.client_id.trim(), &profile.profile_id)
        {
            return self.status(xbox).with_error(format!("{error:#}"));
        }
        self.status(xbox)
    }

    /// Deletes the stored session of one profile under the configured client.
    pub fn delete_credentials(&self, client_id: &str, profile_id: &str) -> Result<()> {
        if client_id.trim().is_empty() || profile_id.trim().is_empty() {
            return Ok(());
        }
        delete_credential(client_id.trim(), profile_id.trim())
    }

    fn spawn_poller(&self) {
        let service = self.clone();
        std::thread::spawn(move || {
            let (device_code, client_id, interval, expires_at, cancel, generation, profile_id) = {
                let state = service.state.lock().unwrap();
                let Some(pending) = state.pending.as_ref() else {
                    return;
                };
                (
                    pending.device_code.clone(),
                    pending.client_id.clone(),
                    pending.interval,
                    pending.expires_at,
                    pending.cancel.clone(),
                    pending.generation,
                    pending.profile_id.clone(),
                )
            };
            let result = poll_device_code(interval, expires_at, &cancel, || {
                poll_token_endpoint(&client_id, &device_code)
            });
            // Never commit a session the user cancelled or a newer attempt
            // replaced while the last poll was in flight.
            let still_current = {
                let state = service.state.lock().unwrap();
                state.generation == generation
                    && state
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.generation == generation)
            };
            let stored = match &result {
                Ok(tokens) if still_current && !cancel.load(Ordering::SeqCst) => {
                    Some(store_credential(&client_id, &profile_id, tokens))
                }
                Ok(_) | Err(_) => None,
            };
            let mut state = service.state.lock().unwrap();
            if state
                .pending
                .as_ref()
                .is_none_or(|pending| pending.generation != generation)
            {
                return;
            }
            state.pending = None;
            match result {
                Ok(_) => match stored {
                    Some(Err(error)) => state.error = Some(format!("{error:#}")),
                    Some(Ok(())) => state.error = None,
                    None => {}
                },
                Err(error) if !cancel.load(Ordering::SeqCst) => {
                    state.error = Some(format!("{error:#}"));
                }
                Err(_) => {}
            }
        });
    }
}

// ---------------------------------------------------------------------------
// PKCE and base64url (no extra dependency).

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Unpadded base64url, as RFC 7636 requires for the PKCE challenge.
pub fn base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(BASE64URL[((n >> 18) & 63) as usize] as char);
        out.push(BASE64URL[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64URL[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(BASE64URL[(n & 63) as usize] as char);
        }
    }
    out
}

/// Decodes unpadded base64url; the inverse of [`base64url`].
pub fn base64url_decode(text: &str) -> Result<Vec<u8>> {
    let mut values = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => bail!("invalid base64url character"),
        };
        values.push(value);
    }
    ensure!(values.len() % 4 != 1, "truncated base64url input");
    let mut out = Vec::with_capacity(values.len() * 3 / 4);
    for chunk in values.chunks(4) {
        let mut n = 0u32;
        for (index, value) in chunk.iter().enumerate() {
            n |= u32::from(*value) << (18 - 6 * index);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

/// `base64url(sha256(verifier))`, the S256 code challenge.
pub fn code_challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

/// A fresh verifier (43..=128 unreserved characters) and its challenge.
pub fn pkce_pair() -> Result<PkcePair> {
    let verifier = random_string(64)?;
    Ok(PkcePair {
        challenge: code_challenge(&verifier),
        verifier,
    })
}

const UNRESERVED: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

fn random_string(len: usize) -> Result<String> {
    ensure!(
        (43..=128).contains(&len),
        "random token length out of range"
    );
    let mut bytes = vec![0u8; len];
    random_bytes(&mut bytes)?;
    Ok(bytes
        .into_iter()
        .map(|byte| UNRESERVED[usize::from(byte) % UNRESERVED.len()] as char)
        .collect())
}

#[cfg(windows)]
fn random_bytes(buffer: &mut [u8]) -> Result<()> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut core::ffi::c_void,
            buffer: *mut u8,
            len: u32,
            flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let len = u32::try_from(buffer.len()).context("random buffer too large")?;
    // SAFETY: `buffer` is a live writable slice of `len` bytes; the system
    // preferred RNG accepts a null algorithm handle.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buffer.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    ensure!(status >= 0, "Could not generate secure random bytes");
    Ok(())
}

#[cfg(not(windows))]
fn random_bytes(buffer: &mut [u8]) -> Result<()> {
    use std::io::Read;
    let mut source =
        std::fs::File::open("/dev/urandom").context("Opening the system random source")?;
    source
        .read_exact(buffer)
        .context("Reading the system random source")
}

// ---------------------------------------------------------------------------
// OAuth 2.0: device authorization grant and authorization code + PKCE.

fn http_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .build()
        .context("Preparing the Microsoft sign-in request")
}

#[derive(Clone, Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default = "default_expires_in")]
    expires_in: u64,
    #[serde(default = "default_interval")]
    interval: u64,
}

impl fmt::Debug for DeviceCodeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The device code is a secret until it is redeemed.
        f.debug_struct("DeviceCodeResponse")
            .field("device_code", &"<redacted>")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

fn default_expires_in() -> u64 {
    900
}

fn default_interval() -> u64 {
    5
}

#[derive(Clone, Default, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

/// A provider token pair. Its `Debug` never prints the secrets.
#[derive(Clone)]
pub struct TokenSet {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

impl TokenSet {
    fn from_response(response: TokenResponse) -> Result<Self> {
        let access_token = response
            .access_token
            .context("Microsoft returned no access token")?;
        Ok(Self {
            access_token,
            refresh_token: response.refresh_token.filter(|token| !token.is_empty()),
            expires_in: response.expires_in,
        })
    }
}

/// One answer of the token endpoint while a device code is pending.
#[derive(Clone, Debug)]
enum TokenPoll {
    Pending,
    SlowDown,
    Expired,
    Declined,
    Failed(String),
    Success(TokenSet),
}

fn oauth_failure(status: u16, body: &str) -> anyhow::Error {
    #[derive(Deserialize)]
    struct OAuthError {
        error: String,
        #[serde(default)]
        error_description: String,
    }
    match serde_json::from_str::<OAuthError>(body) {
        Ok(error) if !error.error_description.is_empty() => {
            anyhow!(
                "Microsoft sign-in failed: {} (HTTP {status})",
                error.error_description
            )
        }
        Ok(error) => anyhow!("Microsoft sign-in failed: {} (HTTP {status})", error.error),
        Err(_) => anyhow!("Microsoft sign-in failed (HTTP {status})"),
    }
}

fn parse_device_code_body(status: u16, body: &str) -> Result<DeviceCodeResponse> {
    if !(200..300).contains(&status) {
        return Err(oauth_failure(status, body));
    }
    serde_json::from_str(body).context("Reading the Microsoft sign-in response")
}

fn classify_token_body(status: u16, body: &str) -> Result<TokenPoll> {
    let response: TokenResponse = match serde_json::from_str(body) {
        Ok(response) => response,
        Err(_) => return Err(oauth_failure(status, body)),
    };
    if response.access_token.is_some() {
        return Ok(TokenPoll::Success(TokenSet::from_response(response)?));
    }
    let code = response.error.unwrap_or_else(|| format!("HTTP {status}"));
    Ok(match code.as_str() {
        "authorization_pending" => TokenPoll::Pending,
        "slow_down" => TokenPoll::SlowDown,
        "expired_token" => TokenPoll::Expired,
        "authorization_declined" | "access_denied" => TokenPoll::Declined,
        _ => TokenPoll::Failed(
            response
                .error_description
                .filter(|description| !description.is_empty())
                .unwrap_or(code),
        ),
    })
}

fn request_device_code(client_id: &str) -> Result<DeviceCodeResponse> {
    ensure!(
        !client_id.trim().is_empty(),
        "Enter your Microsoft OAuth client ID first."
    );
    let response = http_client()?
        .post(format!("{AUTHORITY}/devicecode"))
        .form(&[("client_id", client_id), ("scope", SCOPE)])
        .send()
        .context("Contacting Microsoft sign-in")?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .context("Reading the Microsoft sign-in response")?;
    parse_device_code_body(status, &body)
}

fn poll_token_endpoint(client_id: &str, device_code: &str) -> Result<TokenPoll> {
    let response = http_client()?
        .post(format!("{AUTHORITY}/token"))
        .form(&[
            ("grant_type", DEVICE_CODE_GRANT),
            ("client_id", client_id),
            ("device_code", device_code),
        ])
        .send()
        .context("Contacting Microsoft sign-in")?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .context("Reading the Microsoft sign-in response")?;
    classify_token_body(status, &body)
}

fn refresh_access_token(client_id: &str, refresh_token: &str) -> Result<TokenSet> {
    let response = http_client()?
        .post(format!("{AUTHORITY}/token"))
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("scope", SCOPE),
        ])
        .send()
        .context("Contacting Microsoft sign-in")?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .context("Reading the Microsoft sign-in response")?;
    match classify_token_body(status, &body)? {
        TokenPoll::Success(tokens) => Ok(tokens),
        _ => bail!("The Microsoft session could not be refreshed. Sign in again."),
    }
}

/// The browser URL and verifier of an authorization-code + PKCE sign-in.
pub struct AuthorizationRequest {
    pub url: String,
    pub verifier: String,
    pub state: String,
}

fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn authorization_request(client_id: &str, redirect_uri: &str) -> Result<AuthorizationRequest> {
    ensure!(
        !client_id.trim().is_empty(),
        "Enter your Microsoft OAuth client ID first."
    );
    let pkce = pkce_pair()?;
    let state = random_string(43)?;
    let url = format!(
        "{AUTHORITY}/authorize?client_id={}&response_type=code&redirect_uri={}&response_mode=query&scope={}&code_challenge={}&code_challenge_method=S256&state={}",
        encode_component(client_id),
        encode_component(redirect_uri),
        encode_component(SCOPE),
        pkce.challenge,
        state,
    );
    Ok(AuthorizationRequest {
        url,
        verifier: pkce.verifier,
        state,
    })
}

// The authorization-code path is available to the launcher UI, which
// currently starts sign-ins with the device code.
#[allow(dead_code)]
pub fn exchange_authorization_code(
    client_id: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
) -> Result<TokenSet> {
    let response = http_client()?
        .post(format!("{AUTHORITY}/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ])
        .send()
        .context("Contacting Microsoft sign-in")?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .context("Reading the Microsoft sign-in response")?;
    match classify_token_body(status, &body)? {
        TokenPoll::Success(tokens) => Ok(tokens),
        _ => bail!("Microsoft sign-in did not return a token."),
    }
}

fn sleep_cancellable(total: Duration, cancel: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + total;
    loop {
        if cancel.load(Ordering::SeqCst) {
            bail!("Sign-in canceled");
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(100)));
    }
}

fn poll_device_code(
    interval: Duration,
    expires_at: Instant,
    cancel: &AtomicBool,
    mut poll: impl FnMut() -> Result<TokenPoll>,
) -> Result<TokenSet> {
    let mut interval = interval.max(Duration::from_millis(1));
    loop {
        sleep_cancellable(interval, cancel)?;
        if Instant::now() >= expires_at {
            bail!("The sign-in code expired. Try again.");
        }
        match poll()? {
            TokenPoll::Pending => {}
            TokenPoll::SlowDown => interval += Duration::from_secs(5),
            TokenPoll::Expired => bail!("The sign-in code expired. Try again."),
            TokenPoll::Declined => bail!("Microsoft sign-in was declined."),
            TokenPoll::Failed(message) => bail!("{message}"),
            TokenPoll::Success(tokens) => return Ok(tokens),
        }
    }
}

// ---------------------------------------------------------------------------
// Credentials: Windows Credential Manager only.

#[derive(Clone, Serialize, Deserialize)]
struct StoredCredential {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_at: u64,
}

impl StoredCredential {
    fn from_tokens(tokens: &TokenSet) -> Self {
        Self {
            access_token: tokens.access_token.clone(),
            refresh_token: tokens.refresh_token.clone(),
            expires_at: now_secs().saturating_add(tokens.expires_in),
        }
    }

    /// Refresh a minute early so a token cannot expire mid-request.
    fn is_expired(&self) -> bool {
        self.expires_at <= now_secs().saturating_add(60)
    }
}

impl fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredential")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn short_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A target name scoped to one client id and profile, without either in it.
fn credential_target(client_id: &str, profile_id: &str) -> String {
    format!(
        "larp-xbox/{}/{}",
        short_hash(client_id.trim().as_bytes()),
        short_hash(profile_id.trim().as_bytes())
    )
}

/// A credential blob is limited to 2560 bytes, less than a token pair, so the
/// stored JSON is split. The manifest is written last: a partial write never
/// looks like a complete session.
const SECRET_CHUNK: usize = 2048;

#[derive(Serialize, Deserialize)]
struct SecretManifest {
    version: u8,
    chunks: usize,
    len: usize,
}

fn store_credential(client_id: &str, profile_id: &str, tokens: &TokenSet) -> Result<()> {
    let secret = serde_json::to_vec(&StoredCredential::from_tokens(tokens))
        .context("Preparing the Xbox session")?;
    store_secret(&credential_target(client_id, profile_id), &secret)
}

fn load_credential(client_id: &str, profile_id: &str) -> Result<Option<StoredCredential>> {
    let Some(secret) = load_secret(&credential_target(client_id, profile_id))? else {
        return Ok(None);
    };
    serde_json::from_slice(&secret)
        .map(Some)
        .context("Reading the saved Xbox session")
}

fn delete_credential(client_id: &str, profile_id: &str) -> Result<()> {
    delete_secret(&credential_target(client_id, profile_id))
}

fn chunk_target(target: &str, index: usize) -> String {
    format!("{target}/{index}")
}

fn store_secret(target: &str, secret: &[u8]) -> Result<()> {
    let previous = read_manifest(target)
        .unwrap_or(None)
        .map_or(0, |manifest| manifest.chunks);
    let chunks: Vec<&[u8]> = secret.chunks(SECRET_CHUNK).collect();
    let chunks = chunks.len().max(1);
    for index in 0..chunks {
        let start = index * SECRET_CHUNK;
        let end = (start + SECRET_CHUNK).min(secret.len());
        credential_write(&chunk_target(target, index), &secret[start..end])?;
    }
    let manifest = SecretManifest {
        version: 1,
        chunks,
        len: secret.len(),
    };
    credential_write(
        target,
        &serde_json::to_vec(&manifest).context("Preparing the Xbox session")?,
    )?;
    for index in chunks..previous {
        let _ = credential_delete(&chunk_target(target, index));
    }
    Ok(())
}

fn read_manifest(target: &str) -> Result<Option<SecretManifest>> {
    let Some(bytes) = credential_read(target)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .context("Reading the saved Xbox session")
}

fn load_secret(target: &str) -> Result<Option<Vec<u8>>> {
    let Some(manifest) = read_manifest(target)? else {
        return Ok(None);
    };
    ensure!(
        manifest.version == 1,
        "The saved Xbox session is not supported"
    );
    let mut secret = Vec::with_capacity(manifest.len);
    for index in 0..manifest.chunks {
        let chunk = credential_read(&chunk_target(target, index))?
            .context("The saved Xbox session is incomplete")?;
        secret.extend_from_slice(&chunk);
    }
    ensure!(
        secret.len() == manifest.len,
        "The saved Xbox session is incomplete"
    );
    Ok(Some(secret))
}

fn delete_secret(target: &str) -> Result<()> {
    let chunks = read_manifest(target)
        .unwrap_or(None)
        .map_or(0, |manifest| manifest.chunks);
    credential_delete(target)?;
    for index in 0..chunks {
        credential_delete(&chunk_target(target, index))?;
    }
    Ok(())
}

#[cfg(windows)]
fn credential_write(target: &str, secret: &[u8]) -> Result<()> {
    use windows::{
        Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
        },
        core::{HSTRING, PWSTR},
    };
    let target = HSTRING::from(target);
    let mut blob = secret.to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_ptr() as *mut u16),
        CredentialBlobSize: u32::try_from(blob.len()).context("Xbox session too large")?,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: the target string and blob stay alive for the call.
    unsafe { CredWriteW(&credential, 0) }
        .context("Saving the Xbox session in the Windows Credential Manager")
}

#[cfg(windows)]
fn credential_read(target: &str) -> Result<Option<Vec<u8>>> {
    use windows::{
        Win32::{
            Foundation::ERROR_NOT_FOUND,
            Security::Credentials::{CRED_TYPE_GENERIC, CredFree, CredReadW},
        },
        core::{HRESULT, HSTRING},
    };
    let name = HSTRING::from(target);
    let mut credential = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and `credential` is a valid out pointer.
    match unsafe { CredReadW(&name, CRED_TYPE_GENERIC, None, &mut credential) } {
        Ok(()) => {}
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => return Ok(None),
        Err(error) => {
            return Err(error)
                .context("Reading the Xbox session from the Windows Credential Manager");
        }
    }
    // SAFETY: a successful CredReadW returns one allocated credential.
    let credential = unsafe { &*credential };
    let bytes = if credential.CredentialBlobSize == 0 {
        Vec::new()
    } else {
        // SAFETY: the blob has CredentialBlobSize readable bytes.
        unsafe {
            std::slice::from_raw_parts(
                credential.CredentialBlob,
                credential.CredentialBlobSize as usize,
            )
        }
        .to_vec()
    };
    // SAFETY: the pointer came from CredReadW and is freed once.
    unsafe { CredFree(credential as *const _ as *const core::ffi::c_void) };
    Ok(Some(bytes))
}

#[cfg(windows)]
fn credential_delete(target: &str) -> Result<()> {
    use windows::{
        Win32::{
            Foundation::ERROR_NOT_FOUND,
            Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW},
        },
        core::{HRESULT, HSTRING},
    };
    let name = HSTRING::from(target);
    // SAFETY: `name` is NUL-terminated.
    match unsafe { CredDeleteW(&name, CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => Ok(()),
        Err(error) => {
            Err(error).context("Deleting the Xbox session from the Windows Credential Manager")
        }
    }
}

#[cfg(not(windows))]
fn credential_write(_target: &str, _secret: &[u8]) -> Result<()> {
    bail!("Secure credential storage is unavailable on this platform. Xbox sign-in stays offline.")
}

#[cfg(not(windows))]
fn credential_read(_target: &str) -> Result<Option<Vec<u8>>> {
    bail!("Secure credential storage is unavailable on this platform. Xbox sign-in stays offline.")
}

#[cfg(not(windows))]
fn credential_delete(_target: &str) -> Result<()> {
    bail!("Secure credential storage is unavailable on this platform. Xbox sign-in stays offline.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Xbox;

    #[test]
    fn gamertags_follow_the_runtime_rules() {
        for valid in ["A", "Player", "Save Tester", "Player123"] {
            validate_gamertag(valid).unwrap();
        }
        let longest = "A".repeat(MAX_GAMERTAG);
        validate_gamertag(&longest).unwrap();
        let too_long = format!("{longest}B");
        for (invalid, expected) in [
            ("", ProfileError::EmptyGamertag),
            (too_long.as_str(), ProfileError::GamertagTooLong(16)),
            ("1Player", ProfileError::GamertagMustStartWithALetter('1')),
            ("Play_er", ProfileError::GamertagCharacter('_')),
            ("Two  Spaces", ProfileError::GamertagCharacter(' ')),
            ("Trailing ", ProfileError::GamertagCharacter(' ')),
        ] {
            assert_eq!(validate_gamertag(invalid), Err(expected), "{invalid:?}");
        }
    }

    #[test]
    fn xuids_are_decimal_or_hex_and_never_zero() {
        assert_eq!(parse_xuid("4660"), Ok(4660));
        assert_eq!(parse_xuid("0x1234"), Ok(0x1234));
        assert_eq!(parse_xuid("0X1234"), Ok(0x1234));
        assert_eq!(parse_xuid(" 0x1234 "), Ok(0x1234));
        assert_eq!(parse_xuid("0"), Err(ProfileError::ZeroXuid));
        assert_eq!(parse_xuid("0x0"), Err(ProfileError::ZeroXuid));
        assert_eq!(
            parse_xuid("nope"),
            Err(ProfileError::MalformedXuid("nope".into()))
        );
    }

    #[test]
    fn the_default_profile_keeps_the_legacy_identity() {
        let profile = EffectiveProfile::from_config(&Xbox::default()).unwrap();
        assert_eq!(profile.gamertag, DEFAULT_GAMERTAG);
        assert_eq!(profile.xuid, Some(DEFAULT_XUID));
        assert_eq!(profile.profile_id, "0009000000000001");
    }

    #[test]
    fn a_custom_gamertag_leaves_the_derived_xuid_to_the_runtime() {
        let xbox = Xbox {
            gamertag: "SaveTester".into(),
            ..Xbox::default()
        };
        let profile = EffectiveProfile::from_config(&xbox).unwrap();
        assert_eq!(profile.xuid, None);
        assert_eq!(profile.profile_id, "local-savetester");
        let xbox = Xbox {
            xuid: "0x1234".into(),
            ..xbox
        };
        let profile = EffectiveProfile::from_config(&xbox).unwrap();
        assert_eq!(profile.xuid, Some(0x1234));
        assert_eq!(profile.profile_id, "0000000000001234");
        let xbox = Xbox {
            profile_id: "account-a".into(),
            ..xbox
        };
        assert_eq!(
            EffectiveProfile::from_config(&xbox).unwrap().profile_id,
            "account-a"
        );
    }

    #[test]
    fn base64url_matches_rfc_4648_without_padding() {
        for (bytes, expected) in [
            (&b""[..], ""),
            (b"f", "Zg"),
            (b"fo", "Zm8"),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg"),
            (b"fooba", "Zm9vYmE"),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64url(bytes), expected);
            assert_eq!(base64url_decode(expected).unwrap(), bytes);
        }
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn pkce_challenge_is_the_rfc_7636_s256_value() {
        // RFC 7636, Appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            code_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let challenge = code_challenge(verifier);
        assert_eq!(challenge.len(), 43);
        assert!(
            challenge
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        );
        assert!(!challenge.contains('='));
    }

    #[test]
    fn generated_pkce_verifiers_have_the_allowed_shape() {
        let first = pkce_pair().unwrap();
        let second = pkce_pair().unwrap();
        assert_ne!(first.verifier, second.verifier);
        for pair in [&first, &second] {
            assert!((43..=128).contains(&pair.verifier.len()));
            assert!(
                pair.verifier.bytes().all(|byte| UNRESERVED.contains(&byte)),
                "{}",
                pair.verifier
            );
            assert_eq!(pair.challenge, code_challenge(&pair.verifier));
        }
    }

    #[test]
    fn authorization_requests_use_pkce_s256() {
        let request = authorization_request(
            "00000000-0000-0000-0000-000000000000",
            "http://localhost:43210/callback",
        )
        .unwrap();
        assert!(request.url.starts_with(&format!("{AUTHORITY}/authorize?")));
        assert!(request.url.contains("code_challenge_method=S256"));
        assert!(request.url.contains("response_type=code"));
        assert!(request.url.contains(&format!(
            "code_challenge={}",
            code_challenge(&request.verifier)
        )));
        assert!(
            request
                .url
                .contains("redirect_uri=http%3A%2F%2Flocalhost%3A43210%2Fcallback")
        );
        assert!(request.url.contains(&format!("state={}", request.state)));
        assert_eq!(request.state.len(), 43);
    }

    #[test]
    fn device_code_responses_parse_and_redact_the_device_code() {
        let body = r#"{
            "user_code": "ABCD-EFGH",
            "device_code": "secret-device-code",
            "verification_uri": "https://microsoft.com/devicelogin",
            "expires_in": 900,
            "interval": 5,
            "message": "To sign in, use a web browser."
        }"#;
        let response = parse_device_code_body(200, body).unwrap();
        assert_eq!(response.user_code, "ABCD-EFGH");
        assert_eq!(
            response.verification_uri,
            "https://microsoft.com/devicelogin"
        );
        assert_eq!(response.expires_in, 900);
        assert_eq!(response.interval, 5);
        let debug = format!("{response:?}");
        assert!(!debug.contains("secret-device-code"), "{debug}");
        assert!(debug.contains("ABCD-EFGH"));
        // Missing optional fields fall back to the provider defaults.
        let minimal = parse_device_code_body(
            200,
            r#"{"device_code":"d","user_code":"U","verification_uri":"https://example.test"}"#,
        )
        .unwrap();
        assert_eq!((minimal.expires_in, minimal.interval), (900, 5));
        // Error bodies become readable errors without echoing the body.
        let error = parse_device_code_body(
            400,
            r#"{"error":"invalid_client","error_description":"Bad client"}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Bad client"), "{error}");
    }

    #[test]
    fn token_replies_classify_pending_slow_down_and_success() {
        assert!(matches!(
            classify_token_body(400, r#"{"error":"authorization_pending"}"#).unwrap(),
            TokenPoll::Pending
        ));
        assert!(matches!(
            classify_token_body(400, r#"{"error":"slow_down"}"#).unwrap(),
            TokenPoll::SlowDown
        ));
        assert!(matches!(
            classify_token_body(400, r#"{"error":"expired_token"}"#).unwrap(),
            TokenPoll::Expired
        ));
        assert!(matches!(
            classify_token_body(400, r#"{"error":"authorization_declined"}"#).unwrap(),
            TokenPoll::Declined
        ));
        match classify_token_body(
            400,
            r#"{"error":"invalid_grant","error_description":"Bad code"}"#,
        )
        .unwrap()
        {
            TokenPoll::Failed(message) => assert_eq!(message, "Bad code"),
            other => panic!("{other:?}"),
        }
        let success = classify_token_body(
            200,
            r#"{"access_token":"secret-access","refresh_token":"secret-refresh","expires_in":3600}"#,
        )
        .unwrap();
        match success {
            TokenPoll::Success(tokens) => {
                assert_eq!(tokens.access_token, "secret-access");
                assert_eq!(tokens.refresh_token.as_deref(), Some("secret-refresh"));
                let debug = format!("{tokens:?}");
                assert!(!debug.contains("secret-access"), "{debug}");
                assert!(!debug.contains("secret-refresh"), "{debug}");
                let stored = StoredCredential::from_tokens(&tokens);
                let debug = format!("{stored:?}");
                assert!(!debug.contains("secret-access"), "{debug}");
                assert!(!debug.contains("secret-refresh"), "{debug}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn polling_honors_slow_down_and_succeeds() {
        let cancel = AtomicBool::new(false);
        let mut replies = [
            TokenPoll::Pending,
            TokenPoll::SlowDown,
            TokenPoll::Success(TokenSet {
                access_token: "a".into(),
                refresh_token: None,
                expires_in: 60,
            }),
        ]
        .into_iter();
        let mut calls = 0;
        let tokens = poll_device_code(
            Duration::from_millis(1),
            Instant::now() + Duration::from_secs(60),
            &cancel,
            || {
                calls += 1;
                Ok(replies.next().unwrap())
            },
        )
        .unwrap();
        assert_eq!(tokens.access_token, "a");
        assert_eq!(calls, 3);
    }

    #[test]
    fn polling_stops_when_the_flow_is_cancelled() {
        let cancel = AtomicBool::new(false);
        let mut calls = 0;
        let result = poll_device_code(
            Duration::from_millis(1),
            Instant::now() + Duration::from_secs(60),
            &cancel,
            || {
                calls += 1;
                cancel.store(true, Ordering::SeqCst);
                Ok(TokenPoll::Pending)
            },
        );
        assert!(result.unwrap_err().to_string().contains("canceled"));
        assert_eq!(calls, 1);
    }

    #[test]
    fn polling_gives_up_when_the_code_expired() {
        let result = poll_device_code(
            Duration::from_millis(1),
            Instant::now(),
            &AtomicBool::new(false),
            || panic!("polled an expired code"),
        );
        assert!(result.unwrap_err().to_string().contains("expired"));
    }

    #[test]
    fn status_defaults_to_the_local_profile() {
        let status = Service::default().status(&Xbox::default());
        assert_eq!(status.mode, "local");
        assert_eq!(status.gamertag, "Player");
        assert_eq!(status.xuid, "0009000000000001");
        assert_eq!(status.profile_id, "0009000000000001");
        assert_eq!(status.session, XboxSession::SignedInOffline);
        assert!(!status.online);
        assert!(status.error.is_none());
    }

    #[test]
    fn status_asks_for_a_client_id_in_microsoft_mode() {
        let xbox = Xbox {
            mode: XboxMode::Microsoft,
            ..Xbox::default()
        };
        let status = Service::default().status(&xbox);
        assert_eq!(status.session, XboxSession::SignedOut);
        assert!(!status.online);
        assert!(status.error.unwrap().contains("client ID"));
    }

    #[test]
    fn status_serializes_with_camel_case_fields() {
        let status = Service::default().status(&Xbox::default());
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["profileId"], "0009000000000001");
        assert_eq!(value["session"], "signedInOffline");
        assert_eq!(value["online"], false);
        for key in [
            "mode",
            "gamertag",
            "xuid",
            "profileId",
            "session",
            "online",
            "userCode",
            "verificationUri",
            "error",
        ] {
            assert!(value.get(key).is_some(), "{key}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn credentials_round_trip_in_the_windows_store() {
        let target = format!(
            "larp-xbox-test-{}-{}",
            std::process::id(),
            short_hash(&random_string(43).unwrap().into_bytes())
        );
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_secret(&self.0);
            }
        }
        let _cleanup = Cleanup(target.clone());
        assert_eq!(load_secret(&target).unwrap(), None);
        // Longer than one credential blob, so the chunking is exercised.
        let secret = vec![b'x'; SECRET_CHUNK + 17];
        store_secret(&target, &secret).unwrap();
        assert_eq!(load_secret(&target).unwrap(), Some(secret));
        delete_secret(&target).unwrap();
        assert_eq!(load_secret(&target).unwrap(), None);
    }
}
