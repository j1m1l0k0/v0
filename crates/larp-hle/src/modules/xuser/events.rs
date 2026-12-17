//! Change events: the callbacks a title registers for user changes, and the
//! queue tasks that deliver them.
//!
//! As the GDK documents, `XUserRegisterForChangeEvent` takes the task queue
//! the callbacks run on, the title's context and callback, and returns a
//! token. `XUserChangeEventCallback` receives that context, the local id
//! (`XUserLocalId`, one uint64_t passed by value) and the event. A delivery
//! is an ordinary task on the queue's completion port: a title that never
//! dispatches sees no callback, and a terminated queue runs the tasks
//! canceled instead.
//!
//! The device-association registration has the same slot shape but its own
//! registry: the runtime serves one user that owns every device, so the
//! association never changes and nothing is ever queued for it.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

use super::super::xasync;
use super::super::xgameruntime::{HRESULT, S_OK};
use super::{This, profile};

/// `XUserChangeEventCallback`:
/// `void(void* context, XUserLocalId userLocalId, XUserChangeEvent event)`.
/// `XUserLocalId` holds one uint64_t, which the x64 ABI passes as a `u64`.
pub(super) type ChangeCallback = extern "system" fn(*mut c_void, u64, u32);

/// `XUserChangeEvent` values (GDK docs).
pub(super) const CHANGE_SIGNED_IN_AGAIN: u32 = 0;
pub(super) const CHANGE_SIGNING_OUT: u32 = 1;
pub(super) const CHANGE_SIGNED_OUT: u32 = 2;

/// The completion port of a task queue: `XTaskQueuePortCompletion` is 1
/// (the work port is 0). `xasync`'s constant for it is private.
const COMPLETION_PORT: u32 = 1;

/// One registration: the token handed out, and the title's queue, context
/// and callback as addresses (delivery tasks run on the queue's threads).
#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    queue: usize,
    context: usize,
    callback: usize,
}

/// The change-event registrations and the callbacks running for them.
struct ChangeState {
    registrations: Vec<Registration>,
    /// Per token, how many of its callbacks are inside the title right now.
    running: Vec<(u64, usize)>,
}

static CHANGES: Mutex<ChangeState> = Mutex::new(ChangeState {
    registrations: Vec::new(),
    running: Vec::new(),
});
/// Wakes `XUserUnregisterForChangeEvent(wait = true)` when a callback ends.
static CHANGES_DONE: Condvar = Condvar::new();
/// Tokens are unique for the process and never zero: a title may zero its
/// out-parameter, and zero must never look registered.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Device-association registrations: kept only so registration returns a
/// token and unregistration can answer; no event is ever queued for them.
static DEVICES: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

thread_local! {
    /// Tokens whose callback runs on this thread (innermost last): a callback
    /// unregistering its own token must not wait for its own return.
    static INSIDE: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

fn next_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// `XUserRegisterForChangeEvent`: stores the title's queue, context and
/// callback and returns a unique token. The title keeps the queue open
/// until it unregisters.
pub(super) extern "system" fn register_change_event(
    _: This,
    queue: *const xasync::Queue,
    context: *mut c_void,
    callback: Option<ChangeCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return xasync::E_INVALIDARG;
    };
    if out.is_null() {
        return xasync::E_INVALIDARG;
    }
    let token = next_token();
    lock(&CHANGES).registrations.push(Registration {
        token,
        queue: queue as usize,
        context: context as usize,
        callback: callback as usize,
    });
    // SAFETY: checked non-null; the title passes room for a token.
    unsafe { out.write(token) };
    S_OK
}

/// `XUserUnregisterForChangeEvent`: removes the registration; `wait` also
/// waits for a callback already running for it to return. A callback that
/// unregisters its own token never waits for itself (the thread-local
/// guard): it would wait for its own return. Two callbacks waiting for each
/// other's tokens can still deadlock, as the GDK's reentrancy rules imply.
pub(super) extern "system" fn unregister_change_event(_: This, token: u64, wait: bool) -> bool {
    let inside = INSIDE.with_borrow(|tokens| tokens.contains(&token));
    let mut state = lock(&CHANGES);
    let Some(index) = state
        .registrations
        .iter()
        .position(|registration| registration.token == token)
    else {
        return false;
    };
    state.registrations.remove(index);
    if wait && !inside {
        while state
            .running
            .iter()
            .any(|(running, _)| *running == token)
        {
            state = CHANGES_DONE
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
        }
    }
    true
}

/// `XUserRegisterForDeviceAssociationChanged`: the association never
/// changes here (one user owns every device), so this only hands out a
/// token, kept apart from the change events above and never queued.
pub(super) extern "system" fn register_device_association(
    _: This,
    queue: *const xasync::Queue,
    context: *mut c_void,
    callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return xasync::E_INVALIDARG;
    }
    let token = next_token();
    lock(&DEVICES).push(Registration {
        token,
        queue: queue as usize,
        context: context as usize,
        callback: callback as usize,
    });
    // SAFETY: checked non-null; the title passes room for a token.
    unsafe { out.write(token) };
    S_OK
}

pub(super) extern "system" fn unregister_device_association(
    _: This,
    token: u64,
    _wait: bool,
) -> bool {
    let mut registrations = lock(&DEVICES);
    let before = registrations.len();
    registrations.retain(|registration| registration.token != token);
    registrations.len() != before
}

/// Queues one delivery task per current registration on the completion port
/// of its queue. Called on real user transitions.
pub(super) fn notify(event: u32) {
    // Snapshot under the lock, submit without it: an immediate queue may run
    // a callback (which can register or unregister) before this returns.
    let registrations = lock(&CHANGES).registrations.clone();
    for registration in registrations {
        let context = Box::into_raw(Box::new((registration.token, event))).cast::<c_void>();
        let queue = registration.queue as *const xasync::Queue;
        let hr = xasync::XTaskQueueSubmitDelayedCallback(
            queue,
            COMPLETION_PORT,
            0,
            context,
            Some(deliver),
        );
        if hr != S_OK {
            // Refused (a terminated queue): the box is still ours to free.
            // SAFETY: just boxed above and no task owns it on refusal.
            drop(unsafe { Box::from_raw(context.cast::<(u64, u32)>()) });
        }
    }
}

/// The queue task for one event: its context is the boxed `(token, event)`.
extern "system" fn deliver(context: *mut c_void, canceled: bool) {
    // SAFETY: `notify` boxed exactly this tuple and the queue runs the task
    // once; taking it back frees it on every path.
    let (token, event) = *unsafe { Box::from_raw(context.cast::<(u64, u32)>()) };
    let registration = {
        let mut state = lock(&CHANGES);
        let Some(registration) = state
            .registrations
            .iter()
            .find(|registration| registration.token == token)
            .copied()
        else {
            // Unregistered after the event was queued: deliver nothing.
            return;
        };
        if canceled {
            // The queue was terminated: the title wants no more callbacks.
            return;
        }
        match state
            .running
            .iter_mut()
            .find(|(running, _)| *running == token)
        {
            Some((_, count)) => *count += 1,
            None => state.running.push((token, 1)),
        }
        registration
    };
    INSIDE.with_borrow_mut(|tokens| tokens.push(token));
    // SAFETY: stored from a `ChangeCallback` in `register_change_event`.
    let callback: ChangeCallback = unsafe { std::mem::transmute(registration.callback) };
    callback(
        registration.context as *mut c_void,
        profile::active().local_id,
        event,
    );
    INSIDE.with_borrow_mut(|tokens| tokens.pop());
    let mut state = lock(&CHANGES);
    if let Some((_, count)) = state
        .running
        .iter_mut()
        .find(|(running, _)| *running == token)
    {
        *count -= 1;
        if *count == 0 {
            state.running.retain(|(running, _)| *running != token);
            CHANGES_DONE.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DEVICE_OBJECT, OBJECT};
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// The registry and the session are process-wide; these tests take turns.
    static EVENT_TESTS: Mutex<()> = Mutex::new(());

    fn exclusive() -> MutexGuard<'static, ()> {
        lock(&EVENT_TESTS)
    }

    fn manual_queue() -> *const xasync::Queue {
        let mut queue = std::ptr::null();
        assert_eq!(xasync::XTaskQueueCreate(0, 0, &mut queue), S_OK);
        queue
    }

    fn context<T>(value: &T) -> *mut c_void {
        std::ptr::from_ref(value).cast_mut().cast()
    }

    fn local_id() -> u64 {
        profile::active().local_id
    }

    #[derive(Default)]
    struct Received {
        calls: Mutex<Vec<(u64, u32)>>,
    }

    impl Received {
        fn calls(&self) -> Vec<(u64, u32)> {
            lock(&self.calls).clone()
        }
    }

    extern "system" fn record(context: *mut c_void, local_id: u64, event: u32) {
        // SAFETY: the test keeps `Received` alive until its queue is drained.
        let received = unsafe { &*context.cast::<Received>() };
        lock(&received.calls).push((local_id, event));
    }

    fn register(
        queue: *const xasync::Queue,
        context: *mut c_void,
        callback: ChangeCallback,
    ) -> u64 {
        let mut token = 0;
        assert_eq!(
            register_change_event(&raw const OBJECT, queue, context, Some(callback), &mut token),
            S_OK
        );
        assert_ne!(token, 0, "tokens are nonzero");
        token
    }

    #[test]
    fn a_registered_callback_receives_the_event_once() {
        let _exclusive = exclusive();
        let queue = manual_queue();
        let received = Received::default();
        let token = register(queue, context(&received), record);

        notify(CHANGE_SIGNED_OUT);
        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert_eq!(
            received.calls(),
            [(local_id(), CHANGE_SIGNED_OUT)],
            "the callback gets the title's context, the local id and the event"
        );
        assert!(
            !xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0),
            "one task per event"
        );

        assert!(unregister_change_event(&raw const OBJECT, token, true));
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[test]
    fn an_unregistered_token_delivers_nothing_even_when_the_event_was_queued_first() {
        let _exclusive = exclusive();
        let queue = manual_queue();
        let received = Received::default();
        let token = register(queue, context(&received), record);
        notify(CHANGE_SIGNED_OUT);
        assert!(unregister_change_event(&raw const OBJECT, token, true));
        // The task still runs (it was queued), but its token is gone.
        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert!(received.calls().is_empty());
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[test]
    fn every_registration_receives_the_event() {
        let _exclusive = exclusive();
        let queue = manual_queue();
        let first = Received::default();
        let second = Received::default();
        let a = register(queue, context(&first), record);
        let b = register(queue, context(&second), record);
        assert_ne!(a, b);

        notify(CHANGE_SIGNING_OUT);
        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert!(!xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        let expected = [(local_id(), CHANGE_SIGNING_OUT)];
        assert_eq!(first.calls(), expected);
        assert_eq!(second.calls(), expected);

        assert!(unregister_change_event(&raw const OBJECT, a, true));
        assert!(unregister_change_event(&raw const OBJECT, b, true));
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[test]
    fn registration_rejects_a_null_callback_or_token() {
        let _exclusive = exclusive();
        let queue = manual_queue();
        let mut token = 7;
        assert_eq!(
            register_change_event(
                &raw const OBJECT,
                queue,
                std::ptr::null_mut(),
                None,
                &mut token
            ),
            xasync::E_INVALIDARG
        );
        assert_eq!(token, 7, "a failed registration writes nothing");
        assert_eq!(
            register_change_event(
                &raw const OBJECT,
                queue,
                std::ptr::null_mut(),
                Some(record),
                std::ptr::null_mut()
            ),
            xasync::E_INVALIDARG
        );
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[test]
    fn device_association_registrations_never_queue_events() {
        let _exclusive = exclusive();
        let queue = manual_queue();
        let mut token = 0;
        assert_eq!(
            register_device_association(
                &raw const DEVICE_OBJECT,
                queue,
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut token
            ),
            S_OK
        );
        assert_ne!(token, 0);
        notify(CHANGE_SIGNED_OUT);
        assert!(
            !xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0),
            "nothing is queued for a device registration"
        );
        assert!(unregister_device_association(
            &raw const DEVICE_OBJECT,
            token,
            true
        ));
        assert!(
            !unregister_device_association(&raw const DEVICE_OBJECT, token, true),
            "a token unregisters once"
        );
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[derive(Default)]
    struct SelfUnregister {
        token: AtomicU64,
        unregistered: AtomicBool,
    }

    extern "system" fn unregister_self(context: *mut c_void, _: u64, _: u32) {
        // SAFETY: the test keeps the probe alive until its dispatch returns.
        let probe = unsafe { &*context.cast::<SelfUnregister>() };
        let token = probe.token.load(Ordering::Relaxed);
        let unregistered = unregister_change_event(&raw const OBJECT, token, true);
        probe.unregistered.store(unregistered, Ordering::Relaxed);
    }

    #[test]
    fn a_callback_can_unregister_itself_with_wait() {
        let _exclusive = exclusive();
        let queue = manual_queue();
        let probe = SelfUnregister::default();
        let token = register(queue, context(&probe), unregister_self);
        probe.token.store(token, Ordering::Relaxed);
        notify(CHANGE_SIGNED_OUT);
        // Waiting for itself would never return; dispatch on another thread
        // so a regression fails the test instead of hanging it.
        let (done, finished) = std::sync::mpsc::channel();
        let handle = queue as usize;
        std::thread::spawn(move || {
            let dispatched =
                xasync::XTaskQueueDispatch(handle as *const xasync::Queue, COMPLETION_PORT, 0);
            let _ = done.send(dispatched);
        });
        assert!(
            finished
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("a callback must not wait for its own return")
        );
        assert!(probe.unregistered.load(Ordering::Relaxed));
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[test]
    fn adding_a_user_after_sign_out_reports_signed_in_again() {
        let _exclusive = exclusive();
        // Start signed out: the sign-out events go nowhere yet.
        super::super::session::sign_out();
        let queue = manual_queue();
        let received = Received::default();
        let token = register(queue, context(&received), record);

        let mut block = xasync::AsyncBlock {
            queue,
            context: std::ptr::null_mut(),
            callback: None,
            internal: [0; 4],
        };
        assert_eq!(super::super::add_async(&raw const OBJECT, 0, &mut block), S_OK);
        let mut handle: super::super::Handle = std::ptr::null();
        assert_eq!(
            super::super::add_result(&raw const OBJECT, &mut block, &mut handle),
            S_OK
        );
        assert!(!handle.is_null());

        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert_eq!(
            received.calls(),
            [(local_id(), CHANGE_SIGNED_IN_AGAIN)]
        );
        assert!(unregister_change_event(&raw const OBJECT, token, true));
        xasync::XTaskQueueCloseHandle(queue);
    }

    #[test]
    fn signing_out_reports_signing_out_then_signed_out() {
        let _exclusive = exclusive();
        super::super::session::sign_in_local();
        let queue = manual_queue();
        let received = Received::default();
        let token = register(queue, context(&received), record);

        super::super::session::sign_out();
        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert!(xasync::XTaskQueueDispatch(queue, COMPLETION_PORT, 0));
        assert_eq!(
            received.calls(),
            [
                (local_id(), CHANGE_SIGNING_OUT),
                (local_id(), CHANGE_SIGNED_OUT)
            ]
        );

        assert!(unregister_change_event(&raw const OBJECT, token, true));
        xasync::XTaskQueueCloseHandle(queue);
        // Leave the process as it started for the other tests.
        super::super::session::sign_in_local();
    }
}
