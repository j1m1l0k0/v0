//! The last snapshot, shared by the sampler thread and the panel's worker.
//! The worker only copies it (once a second at most is written), so a plain
//! lock is cheaper than any lock-free scheme here.

use std::sync::Mutex;

use super::ThermalSnapshot;

static SNAPSHOT: Mutex<Option<ThermalSnapshot>> = Mutex::new(None);

pub(super) fn store(snapshot: ThermalSnapshot) {
    *SNAPSHOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(snapshot);
}

pub(super) fn snapshot() -> Option<ThermalSnapshot> {
    *SNAPSHOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
