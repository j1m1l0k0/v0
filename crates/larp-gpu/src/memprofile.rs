//! The card's memory profile: what the system allows the layer, which tier
//! that budget puts the card in, and how pressed the card is.
//!
//! The system's DXGI budget is the source of truth, not the card's physical
//! memory: other programs share the card, the system moves what does not fit
//! into the PC's memory, and a card of 10 GB may be given 9. The budget is
//! read once at startup and then followed by a monitor thread the system
//! wakes when the budget changes ([`start`]), so what the layer sizes itself
//! by is what it is allowed now.
//!
//! The budget falls in bands, [`Tier`] T0 to T3, which other parts of the
//! layer use for sizes and defaults. A budget sitting at a band's edge would
//! otherwise flip the tier, and every choice made from it, on every frame: a
//! tier changes only once the budget clears the boundary by a margin
//! ([`Tier::classify`]).
//!
//! [`Pressure`] is the faster signal, from the system's use against its
//! budget: NORMAL, PRESSURE once the use is over the budget for a while,
//! CRITICAL once it is well over. It is raised and lowered only after the
//! condition is sustained, so a spike cannot flap it.
//!
//! The figures are `pub(crate)` and read through atomics: title threads ask
//! them every frame ([`tier`], [`budget`], [`usage`], [`target`],
//! [`pressure`], [`may_place`], [`over_target`]), while [`observe`] writes
//! them, from the monitor thread or from the frame's own figures.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::HRESULT;

/// One gibibyte, for the tiers' and margins' sizes.
pub(crate) const GIB: u64 = 1 << 30;

/// The budgets at which the tiers begin, in bytes: below 6 GiB is T0, below
/// 10 GiB T1, below 12 GiB T2, T3 from there.
const BOUNDARIES: [u64; 3] = [6 * GIB, 10 * GIB, 12 * GIB];

/// How far a budget must clear a boundary to change the tier: a budget that
/// hovers at 10 GiB does not move between T1 and T2 every frame.
const HYSTERESIS: u64 = 512 << 20;

/// The card's memory band, from the system's budget (module comment).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    T0,
    T1,
    T2,
    T3,
}

impl Tier {
    /// Every tier, low to high.
    const ALL: [Tier; 4] = [Tier::T0, Tier::T1, Tier::T2, Tier::T3];

    /// The tier a budget falls in, with no hysteresis: the bands are
    /// half-open (`[0, 6 GiB)` T0, `[6, 10 GiB)` T1, `[10, 12 GiB)` T2,
    /// `[12 GiB, ..)` T3).
    pub(crate) fn of(budget: u64) -> Tier {
        if budget < BOUNDARIES[0] {
            Tier::T0
        } else if budget < BOUNDARIES[1] {
            Tier::T1
        } else if budget < BOUNDARIES[2] {
            Tier::T2
        } else {
            Tier::T3
        }
    }

    /// The tier `current` moves to for `budget`, with [`HYSTERESIS`]: up
    /// only once the budget is the next boundary plus the margin, down only
    /// once the budget plus the margin is this tier's boundary. Between
    /// them the tier holds, so choices sized by it do not change back and
    /// forth.
    pub(crate) fn classify(current: Tier, budget: u64) -> Tier {
        let mut tier = current;
        // Up: the next boundary must be cleared by the margin.
        while (tier as usize) < BOUNDARIES.len()
            && budget >= BOUNDARIES[tier as usize].saturating_add(HYSTERESIS)
        {
            tier = Tier::ALL[tier as usize + 1];
        }
        // Down: this tier's floor must be above the budget and the margin.
        while tier as usize > 0
            && budget.saturating_add(HYSTERESIS) <= BOUNDARIES[tier as usize - 1]
        {
            tier = Tier::ALL[tier as usize - 1];
        }
        tier
    }

    /// The tier's name in the logs: "T0" to "T3".
    pub(crate) fn name(self) -> &'static str {
        match self {
            Tier::T0 => "T0",
            Tier::T1 => "T1",
            Tier::T2 => "T2",
            Tier::T3 => "T3",
        }
    }

    /// The number stored in [`TIER`].
    const fn bits(self) -> u64 {
        self as u64
    }

    /// The tier of a number stored in [`TIER`].
    const fn from_bits(bits: u64) -> Tier {
        match bits {
            0 => Tier::T0,
            1 => Tier::T1,
            2 => Tier::T2,
            _ => Tier::T3,
        }
    }
}

/// How pressed the card is, from the system's use against its budget
/// ([`Machine`]): normal, over the budget for a while, or well over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
// The states the brief and the logs name: NORMAL, PRESSURE, CRITICAL.
#[allow(clippy::enum_variant_names)]
pub(crate) enum Pressure {
    Normal,
    Pressure,
    Critical,
}

impl Pressure {
    /// The name the line and the logs give it.
    fn name(self) -> &'static str {
        match self {
            Pressure::Normal => "normal",
            Pressure::Pressure => "pressure",
            Pressure::Critical => "critical",
        }
    }

    /// The number stored in [`PRESSURE`].
    const fn bits(self) -> u64 {
        self as u64
    }

    /// The pressure of a number stored in [`PRESSURE`].
    const fn from_bits(bits: u64) -> Pressure {
        match bits {
            0 => Pressure::Normal,
            1 => Pressure::Pressure,
            _ => Pressure::Critical,
        }
    }
}

/// Where the tier in force comes from: the card's budget itself, a pin
/// named for the run (`LARP_VRAM_PROFILE`), or the conservative fallback
/// taken when the system gives no figures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Auto,
    Override,
    Fallback,
}

/// What the run's environment asks for, read once ([`config`]).
#[derive(Debug, Clone, Copy, Default)]
struct Config {
    /// The tier pinned for the run, whatever the card.
    pin: Option<Tier>,
    /// The margin asked for, in bytes, in place of the tier's.
    margin: Option<u64>,
    /// The low-VRAM choice: some(true) on, some(false) off, none by tier.
    low: Option<bool>,
}

impl Config {
    /// Reads the environment: `LARP_VRAM_PROFILE` (auto, t0..t3 or 0..3),
    /// `LARP_VRAM_MARGIN_MB` (a margin in MiB), and `LOW_VRAM` or
    /// `LARP_LOW_VRAM` (auto, 0 or 1).
    fn from_env() -> Config {
        let pin = std::env::var("LARP_VRAM_PROFILE").ok().and_then(|value| {
            match value.trim().to_ascii_lowercase().as_str() {
                "" | "auto" => None,
                "t0" | "0" => Some(Tier::T0),
                "t1" | "1" => Some(Tier::T1),
                "t2" | "2" => Some(Tier::T2),
                "t3" | "3" => Some(Tier::T3),
                other => {
                    tracing::warn!(
                        value = other,
                        "vram profile: LARP_VRAM_PROFILE is not auto, t0..t3 or 0..3; the card's budget decides"
                    );
                    None
                }
            }
        });
        let margin = std::env::var("LARP_VRAM_MARGIN_MB").ok().and_then(|value| match value.trim().parse::<u64>() {
            Ok(mib) => Some(mib.saturating_mul(1 << 20)),
            Err(_) => {
                tracing::warn!(
                    value = %value,
                    "vram profile: LARP_VRAM_MARGIN_MB is not a number of MB; the tier's margin holds"
                );
                None
            }
        });
        let low = std::env::var("LOW_VRAM")
            .or_else(|_| std::env::var("LARP_LOW_VRAM"))
            .ok()
            .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
                "" | "auto" => None,
                "1" => Some(true),
                "0" => Some(false),
                other => {
                    tracing::warn!(
                        value = other,
                        "vram profile: LOW_VRAM is not auto, 0 or 1; the tier decides"
                    );
                    None
                }
            });
        Config { pin, margin, low }
    }
}

/// The run's [`Config`], read once.
fn config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(Config::from_env)
}

/// The margin kept between the budget and the target for `tier` with
/// `budget`: the override if one is set, else 768 MiB for T0, 512 MiB for
/// T1, and `(budget/32).max(160 MiB)` for T2 and T3; at most a quarter of the
/// budget.
fn margin_with(cfg: &Config, tier: Tier, budget: u64) -> u64 {
    let base = match cfg.margin {
        Some(margin) => margin,
        None => match tier {
            Tier::T0 => 768 << 20,
            Tier::T1 => 512 << 20,
            Tier::T2 | Tier::T3 => (budget / 32).max(160 << 20),
        },
    };
    base.min(budget / 4)
}

/// The margin for `budget`'s own band ([`margin_with`]): the profile held with
/// hysteresis may be a band away, so [`target`] can differ from
/// `budget() - margin(budget())` at a boundary.
pub(crate) fn margin(budget: u64) -> u64 {
    margin_with(config(), Tier::of(budget), budget)
}

/// The tier held (or pinned) now.
static TIER: AtomicU64 = AtomicU64::new(Tier::T3.bits());
/// The system's budget for the card's own memory now, in bytes; 0 before
/// the first figure.
static BUDGET: AtomicU64 = AtomicU64::new(0);
/// The card's memory in use, by the system's count, in bytes.
static USAGE: AtomicU64 = AtomicU64::new(0);
/// What the layer aims to stay under: the budget less the margin.
static TARGET: AtomicU64 = AtomicU64::new(0);
/// The card's [`Pressure`] now.
static PRESSURE: AtomicU64 = AtomicU64::new(Pressure::Normal.bits());

/// The tier the budget puts the card in now ([`Tier`]); T3 until a figure is
/// read, so nothing is tightened on a large card before detection.
pub(crate) fn tier() -> Tier {
    Tier::from_bits(TIER.load(Relaxed))
}

/// The system's budget for the card's own memory, in bytes; 0 before the
/// first figure.
pub(crate) fn budget() -> u64 {
    BUDGET.load(Relaxed)
}

/// The card's memory in use, by the system's count, in bytes.
pub(crate) fn usage() -> u64 {
    USAGE.load(Relaxed)
}

/// What the layer aims to stay under: the budget less the margin.
pub(crate) fn target() -> u64 {
    TARGET.load(Relaxed)
}

/// The card's [`Pressure`] now.
pub(crate) fn pressure() -> Pressure {
    Pressure::from_bits(PRESSURE.load(Relaxed))
}

/// The player's low-VRAM choice (`settings.ini` `low_vram`): 0 auto, 1 on,
/// 2 off. It wins over the environment and the tier, and is read at once.
static ASKED_LOW: AtomicU64 = AtomicU64::new(0);

/// The player's low-VRAM choice: on, off, or whatever the card's tier says
/// (`None`). The menu calls it while the title runs; what is sized once
/// (heaps, the alias pool) keeps its first answer.
pub fn ask_low_vram(on: Option<bool>) {
    ASKED_LOW.store(on.map_or(0, |on| if on { 1 } else { 2 }), Relaxed);
    tracing::info!(mode = on.map_or("auto", |on| if on { "on" } else { "off" }), "vram profile: low-VRAM mode asked for");
}

/// Whether the run is to behave as a low-VRAM one: the player's choice, else
/// the `LOW_VRAM` override, else T1 and below.
pub(crate) fn low_vram() -> bool {
    match ASKED_LOW.load(Relaxed) {
        1 => true,
        2 => false,
        _ => config().low.unwrap_or_else(|| tier() <= Tier::T1),
    }
}

/// Whether `bytes` more may be placed on the card: the use with it stays
/// under eight tenths of the budget (the rest is what the frame's targets and
/// the runtime's own memory take).
pub(crate) fn may_place(bytes: u64) -> bool {
    usage().saturating_add(bytes) <= budget().saturating_mul(8) / 10
}

/// Whether the card's use is past the layer's target.
pub(crate) fn over_target() -> bool {
    usage() > target()
}

/// The margin under which pressure lowers: a thirty-second of the budget,
/// at least 160 MiB.
fn under_limit(budget: u64) -> u64 {
    (budget / 32).max(160 << 20)
}

/// How far over the budget pressure turns critical: a twentieth, at least
/// 256 MiB.
fn over_limit(budget: u64) -> u64 {
    (budget / 20).max(256 << 20)
}

/// How long a raise condition must hold before the pressure rises.
const RAISE_MS: u64 = 2_000;
/// How long a calm must hold before the pressure lowers.
const LOWER_MS: u64 = 5_000;
/// How long a critical pressure warns again.
const CRITICAL_WARN_MS: u64 = 3 * 60_000;
/// How long an allocation failure holds the tier down, no figure raising it.
const DEGRADED_MS: u64 = 30_000;
/// How far the budget must move to count as a change (the RAM controller is
/// held off after one).
const BUDGET_MOVE: u64 = 64 << 20;

/// One look at the card for [`Machine::step`].
#[derive(Debug, Clone, Copy)]
struct Sample {
    budget: u64,
    used: u64,
}

/// The pressure state machine, pure and stepped with a clock (the caller's,
/// so tests run it in simulated time): NORMAL, PRESSURE once `used > budget`
/// has held for [`RAISE_MS`], CRITICAL once it has held as long again while
/// `used > budget + max(budget/20, 256 MiB)`; back down one step at a time
/// once `used + max(budget/32, 160 MiB) <= budget` has held for
/// [`LOWER_MS`]. Between the two conditions it holds, which is what keeps a
/// use that oscillates around the budget from flapping it.
#[derive(Debug, Clone, Copy)]
struct Machine {
    level: Pressure,
    /// When the raise condition began, if it holds now.
    hot_since: Option<u64>,
    /// When the calm began, if it holds now.
    calm_since: Option<u64>,
    /// When the critical pressure last warned ([`Machine::warn_due`]).
    warned_at: Option<u64>,
}

impl Machine {
    /// At NORMAL, with no condition behind it.
    const NEW: Machine = Machine {
        level: Pressure::Normal,
        hot_since: None,
        calm_since: None,
        warned_at: None,
    };

    /// Steps by one sample at `now_ms`; the new pressure if it changed. The
    /// caller logs the change ([`observe`]).
    fn step(&mut self, s: Sample, now_ms: u64) -> Option<Pressure> {
        let raising = s.used > s.budget;
        let calm = s.used.saturating_add(under_limit(s.budget)) <= s.budget;
        if raising {
            self.calm_since = None;
            let since = *self.hot_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) < RAISE_MS {
                return None;
            }
            let next = match self.level {
                Pressure::Normal => Some(Pressure::Pressure),
                Pressure::Pressure if s.used > s.budget.saturating_add(over_limit(s.budget)) => {
                    Some(Pressure::Critical)
                }
                _ => None,
            };
            let next = next?;
            self.level = next;
            // The next step needs its own two seconds.
            self.hot_since = Some(now_ms);
            if next == Pressure::Critical {
                self.warned_at = Some(now_ms);
            }
            return Some(next);
        }
        self.hot_since = None;
        if calm {
            let since = *self.calm_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) < LOWER_MS || self.level == Pressure::Normal {
                return None;
            }
            self.level = match self.level {
                Pressure::Critical => Pressure::Pressure,
                _ => Pressure::Normal,
            };
            self.calm_since = Some(now_ms);
            if self.level != Pressure::Critical {
                self.warned_at = None;
            }
            return Some(self.level);
        }
        // Between the two: hold.
        self.calm_since = None;
        None
    }

    /// Whether a warning of a long critical stretch is due at `now_ms`: one
    /// every [`CRITICAL_WARN_MS`] while the pressure stays CRITICAL.
    fn warn_due(&mut self, now_ms: u64) -> bool {
        if self.level != Pressure::Critical {
            self.warned_at = None;
            return false;
        }
        match self.warned_at {
            None => {
                self.warned_at = Some(now_ms);
                false
            }
            Some(at) if now_ms.saturating_sub(at) >= CRITICAL_WARN_MS => {
                self.warned_at = Some(now_ms);
                true
            }
            Some(_) => false,
        }
    }
}

/// What [`observe`] and [`fallback`] keep between figures.
struct State {
    /// The tier held (with hysteresis) or pinned.
    tier: Tier,
    /// Where `tier` comes from.
    origin: Origin,
    /// The last figures, in bytes.
    budget: u64,
    used: u64,
    target: u64,
    /// A figure has been read at least once.
    detected: bool,
    /// The system's query failed before any figure was read.
    failed: bool,
    /// The pressure state machine.
    machine: Machine,
    /// Until when an allocation failure holds the tier down
    /// ([`note_allocation_failure`]): no figure raises it before then.
    hold_until_ms: u64,
}

impl State {
    /// Before any figure: T3 (nothing is tightened), nothing seen.
    const NEW: State = State {
        tier: Tier::T3,
        origin: Origin::Auto,
        budget: 0,
        used: 0,
        target: 0,
        detected: false,
        failed: false,
        machine: Machine::NEW,
        hold_until_ms: 0,
    };
}

/// The figures and what was made of them, under a lock: [`observe`] writes
/// it and the atomics from it, readers take only the atomics.
static STATE: Mutex<State> = Mutex::new(State::NEW);

/// The tier and origin for an observation: a pin wins over all; a figure is
/// classified with hysteresis; a failed detection falls back to T1; before
/// either, the tier stays as it is (T3 at the start).
fn resolve(
    cfg: Config,
    current: Tier,
    detected: bool,
    failed: bool,
    budget: u64,
) -> (Tier, Origin) {
    if let Some(pin) = cfg.pin {
        return (pin, Origin::Override);
    }
    if detected {
        return (Tier::classify(current, budget), Origin::Auto);
    }
    if failed {
        return (Tier::T1, Origin::Fallback);
    }
    (current, Origin::Auto)
}

/// Takes one look at the card: `budget` and `used` in bytes, as the system
/// counts them, at `now_ms` on the caller's clock. Cheap enough for every
/// frame: a lock, a few atomic stores and the pressure's arithmetic. A zero
/// budget is no figure and is ignored.
pub(crate) fn observe(budget: u64, used: u64, now_ms: u64) {
    if budget == 0 {
        return;
    }
    let cfg = *config();
    let mut state = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.detected = true;
    let held = state.tier;
    let (mut tier, origin) = resolve(cfg, held, true, state.failed, budget);
    // A failure just seen keeps the tier down for a while even if the budget
    // looks large: the driver's own memory does not show in it.
    if cfg.pin.is_none() && now_ms < state.hold_until_ms && tier > held {
        tier = held;
    }
    // The budget moved by a real amount (another program took memory, the
    // window lost focus): the RAM controller holds off for a few seconds,
    // as the title rearranges around the new figures
    // (`crate::ramtrim::pause`).
    let moved = state.budget != 0 && state.budget.abs_diff(budget) >= BUDGET_MOVE;
    state.tier = tier;
    state.origin = origin;
    state.budget = budget;
    state.used = used;
    state.target = budget.saturating_sub(margin_with(&cfg, tier, budget));
    TIER.store(tier.bits(), Relaxed);
    BUDGET.store(budget, Relaxed);
    USAGE.store(used, Relaxed);
    TARGET.store(state.target, Relaxed);
    if tier != held {
        tracing::info!(
            tier = tier.name(),
            budget_mb = budget >> 20,
            origin = ?origin,
            "vram profile: the card's memory budget puts it in tier {}",
            tier.name()
        );
    }
    if moved {
        crate::ramtrim::pause(5_000);
    }
    if let Some(changed) = state.machine.step(Sample { budget, used }, now_ms) {
        PRESSURE.store(changed.bits(), Relaxed);
        if changed == Pressure::Critical {
            tracing::warn!(
                pressure = changed.name(),
                use_mb = used >> 20,
                budget_mb = budget >> 20,
                "vram profile: the card is critically short of memory; expect stutter and paging"
            );
        } else {
            tracing::info!(
                pressure = changed.name(),
                use_mb = used >> 20,
                budget_mb = budget >> 20,
                "vram profile: memory pressure {}",
                changed.name()
            );
        }
    }
    if state.machine.warn_due(now_ms) {
        tracing::warn!(
            use_mb = used >> 20,
            budget_mb = budget >> 20,
            "vram profile: the card has been critically short of memory for 3 minutes; the layer keeps to what fits, expect lower detail"
        );
    }
}

/// The conservative profile for a system that gives no figures: T1 (unless a
/// pin says otherwise), said with `reason`.
fn fallback(reason: &str) {
    let cfg = *config();
    let mut state = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.failed = true;
    let (tier, origin) = resolve(cfg, state.tier, state.detected, true, state.budget);
    state.tier = tier;
    state.origin = origin;
    TIER.store(tier.bits(), Relaxed);
    tracing::warn!(
        reason,
        tier = tier.name(),
        origin = ?origin,
        "vram profile: the system gave no figures for the card's memory; the conservative profile holds until it does"
    );
}

/// The system named no adapter for the device: the conservative profile holds
/// ([`fallback`]), said with the reason.
pub(crate) fn no_adapter() {
    fallback("the system does not name the device's adapter");
}

/// A heap or texture growth failed for want of memory: the profile steps one
/// tier down for [`DEGRADED_MS`] (unless a tier is pinned) and the pressure is
/// raised to PRESSURE at once, so the next choices are made for a card with
/// less room. The next figures may raise the tier again once the hold is over,
/// and the pressure's own calm lowers that.
pub(crate) fn note_allocation_failure(error: Option<HRESULT>) {
    if error != Some(HRESULT(crate::object::E_OUTOFMEMORY)) {
        return;
    }
    let cfg = *config();
    let now = crate::host::now_ms();
    let mut state = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let lower = match state.tier {
        Tier::T3 => Tier::T2,
        Tier::T2 => Tier::T1,
        Tier::T1 | Tier::T0 => Tier::T0,
    };
    if cfg.pin.is_none() && lower != state.tier {
        let from = state.tier;
        state.tier = lower;
        state.hold_until_ms = now.saturating_add(DEGRADED_MS);
        TIER.store(lower.bits(), Relaxed);
        tracing::warn!(
            from = from.name(),
            to = lower.name(),
            hold_ms = DEGRADED_MS,
            "vram profile: an allocation failed for want of memory; the profile steps down for a while"
        );
    }
    if state.machine.level < Pressure::Pressure {
        state.machine.level = Pressure::Pressure;
        state.machine.hot_since = None;
        state.machine.calm_since = None;
        PRESSURE.store(Pressure::Pressure.bits(), Relaxed);
        tracing::warn!("vram profile: an allocation failed for want of memory; memory pressure raised");
    }
}

/// Reads the card's own memory group from `adapter`: the budget and the use.
fn query(adapter: &IDXGIAdapter3) -> windows::core::Result<DXGI_QUERY_VIDEO_MEMORY_INFO> {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: a plain query that fills our structure.
    unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)? };
    Ok(info)
}

/// The adapter's name, from its description; "unknown" where it cannot be
/// asked.
fn adapter_name(adapter: &IDXGIAdapter3) -> String {
    // SAFETY: a plain query of the adapter's description.
    let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
        return "unknown".to_owned();
    };
    let end = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    String::from_utf16_lossy(&desc.Description[..end])
}

/// How often the monitor looks when the system says nothing, in ms.
const POLL_MS: u32 = 250;
/// The least between two lines of a failing query, in ms.
const ERROR_SAY_MS: u64 = 10_000;

/// The monitor thread: waits on the system's budget-change event (or polls
/// every [`POLL_MS`] when there is none) and observes the card's own memory
/// group. Query errors are said at most every [`ERROR_SAY_MS`] and leave the
/// last figures in place. The thread lives for the process: the event and the
/// notification cookie are the system's to release at exit (a stop path would
/// unregister the cookie and close the event).
fn monitor(adapter: IDXGIAdapter3) {
    // SAFETY: plain creation of an unnamed, auto-reset, unsignalled event.
    let event = unsafe { CreateEventW(None, false, false, None) }.ok();
    let cookie = event.and_then(|event| {
        // SAFETY: a live event and a live adapter; the system writes the cookie.
        match unsafe { adapter.RegisterVideoMemoryBudgetChangeNotificationEvent(event) } {
            Ok(cookie) => Some(cookie),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "vram profile: the system takes no budget-change notification; the monitor polls every {POLL_MS} ms"
                );
                None
            }
        }
    });
    if let Some(cookie) = cookie {
        tracing::debug!(
            cookie,
            "vram profile: the monitor wakes on the system's budget changes"
        );
    }
    let mut said_error: Option<u64> = None;
    loop {
        match event {
            // SAFETY: a live event; the wait times out after POLL_MS.
            Some(event) => {
                let _ = unsafe { WaitForSingleObject(event, POLL_MS) };
            }
            None => std::thread::sleep(Duration::from_millis(u64::from(POLL_MS))),
        }
        let now = crate::host::now_ms();
        match query(&adapter) {
            Ok(info) => observe(info.Budget, info.CurrentUsage, now),
            Err(error) => {
                if said_error.is_none_or(|at| now.saturating_sub(at) >= ERROR_SAY_MS) {
                    said_error = Some(now);
                    tracing::warn!(
                        error = %error,
                        "vram profile: the system gave no figures for the card's memory; the last ones hold"
                    );
                }
            }
        }
    }
}

/// Begins the profile: reads the figures once, logs them, and starts the
/// monitor thread.
fn begin(adapter: IDXGIAdapter3) {
    let gpu = adapter_name(&adapter);
    match query(&adapter) {
        Ok(info) => observe(info.Budget, info.CurrentUsage, crate::host::now_ms()),
        Err(error) => fallback(&error.to_string()),
    }
    let cfg = *config();
    let (tier, budget, margin, origin) = {
        let state = STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            state.tier,
            state.budget,
            margin_with(&cfg, state.tier, state.budget),
            state.origin,
        )
    };
    tracing::info!(
        gpu = %gpu,
        budget_mb = budget >> 20,
        tier = tier.name(),
        margin_mb = margin >> 20,
        origin = ?origin,
        "vram profile: the card's memory as the system accounts it"
    );
    // The adapter is a COM object, free-threaded (the windows crate has it
    // `Send` and `Sync`), so it moves into the monitor thread as it is.
    if let Err(error) = std::thread::Builder::new()
        .name("larp-vram-monitor".to_owned())
        .spawn(move || monitor(adapter))
    {
        tracing::warn!(error = %error, "vram profile: no monitor thread; the figures read at startup hold");
    }
}

/// Starts the VRAM monitor for `adapter`, the card's `IDXGIAdapter3`: once
/// only, whatever the calls after it ([`begin`]).
pub(crate) fn start(adapter: IDXGIAdapter3) {
    static ONCE: Once = Once::new();
    ONCE.call_once(move || begin(adapter));
}

/// The profile in one compact line for the periodic memory log: tier,
/// budget, use, target, pressure, and the room the placement cap still
/// leaves, in MB.
pub(crate) fn line() -> String {
    let mb = |b: u64| b >> 20;
    let place_cap = budget().saturating_mul(8) / 10;
    format!(
        "vram tier {}, budget {} MB, use {} MB, target {} MB ({}), pressure {}, may place {} MB",
        tier().name(),
        mb(budget()),
        mb(usage()),
        mb(target()),
        if over_target() { "over" } else { "under" },
        pressure().name(),
        if may_place(0) { mb(place_cap.saturating_sub(usage())) } else { 0 }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    /// `tenths` GiB, in bytes (truncated).
    fn at(tenths: u64) -> u64 {
        GIB * tenths / 10
    }

    #[test]
    fn tiers_are_half_open_bands() {
        assert_eq!(Tier::of(at(59)), Tier::T0, "5.9 GiB");
        assert_eq!(Tier::of(at(60)), Tier::T1, "6.0 GiB");
        assert_eq!(Tier::of(at(99)), Tier::T1, "9.9 GiB");
        assert_eq!(Tier::of(at(100)), Tier::T2, "10.0 GiB");
        assert_eq!(Tier::of(at(119)), Tier::T2, "11.9 GiB");
        assert_eq!(Tier::of(at(120)), Tier::T3, "12.0 GiB");
        assert_eq!(Tier::of(0), Tier::T0);
        assert_eq!(Tier::of(64 * GIB), Tier::T3);
    }

    #[test]
    fn a_tier_changes_only_past_the_margin() {
        // Up: the next boundary plus 512 MiB.
        assert_eq!(Tier::classify(Tier::T0, at(64)), Tier::T0);
        assert_eq!(Tier::classify(Tier::T0, at(65)), Tier::T1);
        assert_eq!(Tier::classify(Tier::T1, at(104)), Tier::T1);
        assert_eq!(Tier::classify(Tier::T1, at(105)), Tier::T2);
        assert_eq!(Tier::classify(Tier::T2, at(124)), Tier::T2);
        assert_eq!(Tier::classify(Tier::T2, at(125)), Tier::T3);
        // Down: the boundary less 512 MiB.
        assert_eq!(Tier::classify(Tier::T1, at(56)), Tier::T1);
        assert_eq!(Tier::classify(Tier::T1, at(55)), Tier::T0);
        assert_eq!(Tier::classify(Tier::T2, at(96)), Tier::T2);
        assert_eq!(Tier::classify(Tier::T2, at(95)), Tier::T1);
        assert_eq!(Tier::classify(Tier::T3, at(116)), Tier::T3);
        assert_eq!(Tier::classify(Tier::T3, at(115)), Tier::T2);
        // Well inside a band, the tier holds wherever it came from.
        assert_eq!(Tier::classify(Tier::T2, at(100)), Tier::T2);
        // Classifying again changes nothing.
        for tenths in [0, 55, 60, 65, 95, 100, 105, 115, 120, 125, 240] {
            let once = Tier::classify(Tier::T1, at(tenths));
            assert_eq!(
                Tier::classify(once, at(tenths)),
                once,
                "{} GiB",
                tenths as f64 / 10.0
            );
        }
    }

    #[test]
    fn no_figures_fall_back_to_t1_but_nothing_tightens_before_detection() {
        let cfg = Config::default();
        // Before any figure: the tier stays (T3 at the start).
        assert_eq!(
            resolve(cfg, Tier::T3, false, false, 0),
            (Tier::T3, Origin::Auto)
        );
        // A failed detection: the conservative profile.
        assert_eq!(
            resolve(cfg, Tier::T3, false, true, 0),
            (Tier::T1, Origin::Fallback)
        );
        // A figure: the budget, with hysteresis, decides.
        assert_eq!(
            resolve(cfg, Tier::T1, true, false, at(100)),
            (Tier::T1, Origin::Auto)
        );
        assert_eq!(
            resolve(cfg, Tier::T1, true, false, at(105)),
            (Tier::T2, Origin::Auto)
        );
    }

    #[test]
    fn a_pin_wins_over_the_card() {
        let cfg = Config {
            pin: Some(Tier::T0),
            ..Config::default()
        };
        assert_eq!(
            resolve(cfg, Tier::T3, true, false, 24 * GIB),
            (Tier::T0, Origin::Override)
        );
        assert_eq!(
            resolve(cfg, Tier::T3, false, true, 0),
            (Tier::T0, Origin::Override)
        );
    }

    #[test]
    fn margins_follow_the_tier_and_stay_within_a_quarter_of_the_budget() {
        let cfg = Config::default();
        assert_eq!(margin_with(&cfg, Tier::T0, 4 * GIB), 768 * MIB);
        assert_eq!(margin_with(&cfg, Tier::T1, 4 * GIB), 512 * MIB);
        // T2 and T3 keep the thirty-second, at least 160 MiB.
        assert_eq!(margin_with(&cfg, Tier::T2, 16 * GIB), 512 * MIB);
        assert_eq!(margin_with(&cfg, Tier::T3, 32 * GIB), GIB);
        assert_eq!(margin_with(&cfg, Tier::T3, 4 * GIB), 160 * MIB);
        // An override takes the tier's place, clamped to a quarter.
        let cfg = Config {
            margin: Some(256 * MIB),
            ..Config::default()
        };
        assert_eq!(margin_with(&cfg, Tier::T0, 4 * GIB), 256 * MIB);
        let cfg = Config {
            margin: Some(GIB),
            ..Config::default()
        };
        assert_eq!(margin_with(&cfg, Tier::T0, 2 * GIB), GIB / 2);
    }

    const BUDGET: u64 = 8 * GIB;

    fn sample(used: u64) -> Sample {
        Sample {
            budget: BUDGET,
            used,
        }
    }

    #[test]
    fn pressure_rises_after_two_seconds_over_the_budget() {
        let mut m = Machine::NEW;
        let over = sample(BUDGET + MIB);
        assert_eq!(m.step(over, 0), None);
        assert_eq!(m.step(over, RAISE_MS - 1), None, "no state before 2 s");
        assert_eq!(m.step(over, RAISE_MS), Some(Pressure::Pressure));
        assert_eq!(m.level, Pressure::Pressure);
    }

    #[test]
    fn a_large_overshoot_raises_to_critical_and_warns_every_three_minutes() {
        let mut m = Machine::NEW;
        let over = sample(BUDGET + MIB);
        m.step(over, 0);
        assert_eq!(m.step(over, RAISE_MS), Some(Pressure::Pressure));
        let critical = sample(BUDGET + over_limit(BUDGET) + 1);
        assert_eq!(m.step(critical, 2 * RAISE_MS - 1), None);
        assert_eq!(m.step(critical, 2 * RAISE_MS), Some(Pressure::Critical));
        // One warning per three minutes of critical.
        assert!(!m.warn_due(2 * RAISE_MS + CRITICAL_WARN_MS - 1));
        assert!(m.warn_due(2 * RAISE_MS + CRITICAL_WARN_MS));
        assert!(!m.warn_due(2 * RAISE_MS + 2 * CRITICAL_WARN_MS - 1));
        assert!(m.warn_due(2 * RAISE_MS + 2 * CRITICAL_WARN_MS));
    }

    #[test]
    fn pressure_holds_between_the_thresholds() {
        let mut m = Machine::NEW;
        let over = sample(BUDGET + MIB);
        m.step(over, 0);
        m.step(over, RAISE_MS);
        // Under the budget, but not under it by the margin: neither raise nor
        // lower.
        let between = sample(BUDGET - under_limit(BUDGET) / 2);
        let mut now = RAISE_MS;
        for _ in 0..40 {
            now += 500;
            assert_eq!(m.step(between, now), None);
        }
        assert_eq!(m.level, Pressure::Pressure);
    }

    #[test]
    fn pressure_falls_only_after_five_seconds_under_the_budget_less_the_margin() {
        let mut m = Machine::NEW;
        let over = sample(BUDGET + MIB);
        m.step(over, 0);
        m.step(over, RAISE_MS);
        let calm = sample(BUDGET - under_limit(BUDGET));
        assert_eq!(m.step(calm, RAISE_MS), None);
        assert_eq!(m.step(calm, RAISE_MS + LOWER_MS - 1), None);
        assert_eq!(m.step(calm, RAISE_MS + LOWER_MS), Some(Pressure::Normal));
    }

    #[test]
    fn an_oscillating_use_does_not_flap_the_pressure() {
        let mut m = Machine::NEW;
        let over = sample(BUDGET + MIB);
        m.step(over, 0);
        m.step(over, RAISE_MS);
        assert_eq!(m.level, Pressure::Pressure);
        let calm = sample(BUDGET / 2);
        let mut now = RAISE_MS;
        let mut changes = 0;
        for _ in 0..20 {
            // A second over, a second calm: each shorter than its dwell.
            for _ in 0..2 {
                now += 500;
                changes += usize::from(m.step(over, now).is_some());
            }
            for _ in 0..2 {
                now += 500;
                changes += usize::from(m.step(calm, now).is_some());
            }
        }
        assert_eq!(changes, 0);
        assert_eq!(m.level, Pressure::Pressure);
    }
}
