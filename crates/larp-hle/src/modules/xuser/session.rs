//! The user session: the state the `XUser` queries report and the
//! transitions a sign-in goes through.
//!
//! A process always starts with the local identity signed in. The online
//! states are entered only by the launcher's authentication service, which
//! hands its outcome to the runtime through configuration - never through
//! tokens in the environment. A generation counter makes a late completion
//! (after a cancel or a newer attempt) a no-op.
//!
//! The online transitions are the model the launcher's authentication
//! service drives; only the offline states are reachable in the runtime
//! today, so the unused half is exercised by the tests below.
#![allow(dead_code)]

use std::sync::Mutex;

/// The documented `XUserState` values the getter reports.
pub const SIGNED_IN: u32 = 0;
pub const SIGNING_OUT: u32 = 1;
pub const SIGNED_OUT: u32 = 2;

/// Where a session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    SignedOut,
    SigningIn,
    SignedInOffline,
    SignedInOnline,
}

impl State {
    /// What `XUserGetState` reports: a user exists in every state but
    /// `SignedOut`; a sign-in in progress still has the local one.
    pub fn xuser_state(self) -> u32 {
        match self {
            Self::SignedOut => SIGNED_OUT,
            Self::SigningIn | Self::SignedInOffline | Self::SignedInOnline => SIGNED_IN,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SignedOut => "signed out",
            Self::SigningIn => "signing in",
            Self::SignedInOffline => "signed in (offline)",
            Self::SignedInOnline => "signed in (online)",
        }
    }
}

#[derive(Debug)]
struct Inner {
    state: State,
    generation: u64,
}

/// The process's one session. Threads take the lock for a state read or a
/// transition only; no network or file work happens under it.
pub struct Session {
    inner: Mutex<Inner>,
}

static SESSION: Session = Session {
    inner: Mutex::new(Inner {
        state: State::SignedInOffline,
        generation: 0,
    }),
};

impl Session {
    pub fn current(&self) -> State {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .state
    }

    fn set(&self, state: State) -> State {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if inner.state != state {
            tracing::info!(from = inner.state.label(), to = state.label(), "XUser: session");
            inner.state = state;
        }
        inner.state
    }

    /// The local profile is (again) the active identity.
    pub fn sign_in_local(&self) -> State {
        self.set(State::SignedInOffline)
    }

    /// Starts an online attempt. The returned generation must be quoted by
    /// its completion or cancellation.
    pub fn begin_online(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.generation += 1;
        if inner.state != State::SigningIn {
            tracing::info!(from = inner.state.label(), "XUser: session signing in");
        }
        inner.state = State::SigningIn;
        inner.generation
    }

    /// Completes the attempt `generation` started: `SignedInOnline` on
    /// success, back to the local identity on failure. False when the
    /// attempt was cancelled or superseded.
    pub fn complete_online(&self, generation: u64, online: bool) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if inner.generation != generation || inner.state != State::SigningIn {
            return false;
        }
        let state = if online {
            State::SignedInOnline
        } else {
            State::SignedInOffline
        };
        tracing::info!(
            from = inner.state.label(),
            to = state.label(),
            "XUser: session"
        );
        inner.state = state;
        true
    }

    /// Abandons the attempt `generation` started; the local identity stays.
    pub fn cancel(&self, generation: u64) -> bool {
        self.complete_online(generation, false)
    }

    /// Forgets the session's identity. The profile itself is the launcher's.
    pub fn sign_out(&self) -> State {
        self.set(State::SignedOut)
    }
}

pub fn current() -> State {
    SESSION.current()
}

pub fn sign_in_local() -> State {
    SESSION.sign_in_local()
}

pub fn begin_online() -> u64 {
    SESSION.begin_online()
}

pub fn complete_online(generation: u64, online: bool) -> bool {
    SESSION.complete_online(generation, online)
}

pub fn cancel(generation: u64) -> bool {
    SESSION.cancel(generation)
}

/// The process-level sign-out: the documented `SigningOut` then `SignedOut`
/// change events surround the transition. The method above is only the state
/// machine (its unit tests use private sessions), so it does not touch the
/// process-wide event registry.
pub fn sign_out() -> State {
    let was_signed_out = SESSION.current() == State::SignedOut;
    if !was_signed_out {
        super::events::notify(super::events::CHANGE_SIGNING_OUT);
    }
    let state = SESSION.sign_out();
    if !was_signed_out {
        super::events::notify(super::events::CHANGE_SIGNED_OUT);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_starts_with_the_local_identity() {
        assert_eq!(
            Session {
                inner: Mutex::new(Inner {
                    state: State::SignedInOffline,
                    generation: 0
                })
            }
            .current(),
            State::SignedInOffline
        );
        assert_eq!(State::SignedInOffline.xuser_state(), SIGNED_IN);
        assert_eq!(State::SignedOut.xuser_state(), SIGNED_OUT);
    }

    #[test]
    fn xuser_state_values_match_the_documented_enum() {
        assert_eq!(SIGNED_IN, 0);
        assert_eq!(SIGNING_OUT, 1);
        assert_eq!(SIGNED_OUT, 2);
        for state in [
            State::SignedInOffline,
            State::SignedInOnline,
            // The local user still exists during an online attempt.
            State::SigningIn,
        ] {
            assert_eq!(state.xuser_state(), SIGNED_IN, "{state:?}");
        }
        assert_eq!(State::SignedOut.xuser_state(), SIGNED_OUT);
    }

    #[test]
    fn an_online_attempt_completes_only_once_and_only_when_current() {
        let session = Session {
            inner: Mutex::new(Inner {
                state: State::SignedInOffline,
                generation: 0,
            }),
        };
        let first = session.begin_online();
        assert_eq!(session.current(), State::SigningIn);
        let second = session.begin_online();
        assert!(!session.complete_online(first, true), "a superseded attempt");
        assert!(session.complete_online(second, true));
        assert_eq!(session.current(), State::SignedInOnline);
        assert!(!session.complete_online(second, true), "an attempt completes once");
    }

    #[test]
    fn cancel_returns_to_the_local_identity_and_discards_the_attempt() {
        let session = Session {
            inner: Mutex::new(Inner {
                state: State::SignedInOffline,
                generation: 0,
            }),
        };
        let attempt = session.begin_online();
        assert!(session.cancel(attempt));
        assert_eq!(session.current(), State::SignedInOffline);
        assert!(!session.complete_online(attempt, true));
        assert!(!session.cancel(attempt));
    }

    #[test]
    fn a_failed_attempt_falls_back_offline_and_sign_out_forgets_the_identity() {
        let session = Session {
            inner: Mutex::new(Inner {
                state: State::SignedInOffline,
                generation: 0,
            }),
        };
        let attempt = session.begin_online();
        assert!(session.complete_online(attempt, false));
        assert_eq!(session.current(), State::SignedInOffline);
        assert_eq!(session.sign_out(), State::SignedOut);
        assert_eq!(session.sign_in_local(), State::SignedInOffline);
    }
}
