# Xbox user identity

How the runtime presents an Xbox user to a title, where the identity comes
from, and what is (and is not) authenticated.

## Today's model

The runtime serves **one local user**, always present, never a guest, with
every privilege granted. Titles reach it through `xgameruntime`'s
`QueryApiImpl` provider objects (`crates/larp-hle/src/modules/xuser/`).

| Piece | Where | What it does |
|---|---|---|
| Profile | `xuser/profile.rs` | Gamertag, XUID, local id, profile id. Read once from the environment. |
| Session | `xuser/session.rs` | `SignedOut` / `SigningIn` / `SignedInOffline` / `SignedInOnline`, with a generation counter so late completions are no-ops. |
| Devices | `xuser/devices.rs` | Input device association: one user owns every device. |
| API surface | `xuser.rs` | The `XUser` vtable: add/result, ids, state, gamertag, privileges, token, change events. |
| Saves | `xgamesave.rs` | Containers under `<data>\7952987A\saves\<XUID>\...`, bound to the active profile's XUID. |

## Configuration

The launcher owns the profile list and its persistence. The runtime only
reads the selection, as `LARP_*` variables (the environment, or `vodka.ini`'s
`[env]` section):

| Variable | Meaning |
|---|---|
| `LARP_XBOX_GAMERTAG` | The profile's gamertag. Empty = `Player`. |
| `LARP_XBOX_XUID` | Decimal or `0x` hexadecimal XUID. Empty = derived. |
| `LARP_XBOX_PROFILE_ID` | A stable local account id. Empty = the XUID in hex. |
| `LARP_XBOX_AUTH_MODE` | `local` (default) or `microsoft`; informational for the runtime. |

Rules, validated in both the launcher and the runtime:

- Gamertag: 1-15 characters, letters, digits and single spaces, starting
  with a letter.
- XUID: not zero. Without one, it is derived from the case-folded gamertag
  with BLAKE3, so the same name is the same identity on every machine.
- **The default profile keeps the established offline XUID
  `0x0009000000000001`**, so existing saves (scoped by XUID) keep resolving.
- An invalid selection falls back to the default profile with a warning: a
  launcher mistake never stops a title.

No token or credential is ever passed through the environment.

## Saves

`XGameSave` providers are folders per user (`<XUID>`) under the title's data
directory. A profile switch therefore selects a different save tree, and the
default profile keeps reading the existing one. Legacy files are never
moved or deleted. Persistent local storage (`storage.rs`) is not
profile-scoped: it is the title's own storage directory.

## What is not implemented

- **Xbox Live tokens.** The runtime's token slot answers
  `FAILED_TO_GET_TOKEN` (0x89245111), as it always has: tokens come from the
  Microsoft service. The launcher's optional Microsoft mode performs the
  documented OAuth 2.0 device-code / PKCE flow with a client id you provide,
  and keeps tokens in the Windows Credential Manager - never in the
  frontend, files, logs or environment. Serving them to the title needs the
  token ABI and an official service contract, which is future work.
- **Change events.** `XUserRegisterForChangeEvent` returns a token, but the
  event structure's exact ABI is not established here, so callbacks are
  never invoked.
- **Gamer pictures and UTF-16 token calls**: the vtable slots are unset and
  reported as missing.

## Compatibility matrix

| API | Implementation | Offline | Online | Status |
|---|---|---|---|---|
| User state | `get_state` from the session | Yes | Yes | Implemented |
| User identity | profile XUID/local id | Yes | Yes | Implemented |
| Gamertag | profile gamertag | Yes | Yes | Implemented |
| Sign-in | `XUserAddAsync` options; no system picker | Yes | - | Offline implemented |
| Privileges | every privilege granted | Yes | Yes | Implemented |
| Device association | every device maps to the user | Yes | Yes | Implemented |
| Async auth (token) | documented offline failure | Yes | - | Requires token ABI research |
| Change events | token returned, callback never fired | - | - | Requires event ABI research |

## Evidence from the 2026 title

Four instrumented runs of the title (direct DLL start) showed **no calls to
any XUser slot**: its Xbox sign-in dialog belongs to its own Microsoft
stack, not to the runtime. This subsystem improves fidelity for titles that
do use `XUser`; it cannot change that dialog.
