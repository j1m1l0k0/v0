//! Dynamic host RAM and Windows commit-charge pressure controller.
//!
//! Coordinates memory-pressure detection and graduated cache/pool reclamation
//! across `larp-gpu`, `larp-hle` (`dstorage`), and `apps/larp` (`mimalloc`).
//!
//! **Unified metric.** Both physical RAM (`ullAvailPhys`) and Windows commit
//! headroom (`ullAvailPageFile`) are sampled together and cached atomically.
//! Checking physical RAM alone misses `ERROR_COMMITMENT_LIMIT` crashes when
//! standing reservations exhaust the pagefile; checking commit alone misses
//! severe pagefile thrashing when physical RAM collapses under an auto-growing
//! pagefile. The controller therefore tracks `min(avail_phys, avail_commit)`
//! (less an optional user floor, `LARP_RAM_FLOOR_MB`).
//!
//! **Hysteresis and bounce backoff.** Modeled after [`crate::cardmem::Pressure`]:
//! - `Critical` (`< 1 GiB`) escalates on a single sample to preempt OOM.
//! - `Moderate` (`< 4 GiB`) and `High` (`< 2 GiB`) require [`RAISE_TICKS`]
//!   consecutive hot samples so single-frame spikes do not churn heaps.
//! - Recovery requires [`CALM_TICKS`] consecutive samples at or above the
//!   level's `+1 GiB` recovery band (`2 GiB`, `3 GiB`, `5 GiB`), doubling up to
//!   [`MOST_BOUNCES`] times whenever pressure re-escalates within
//!   [`BOUNCE_TICKS`] of a step-down.
//! - Failed OS queries (`None`) preserve the active level rather than relaxing
//!   limits under uncertainty.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Minimum interval between on-demand `GlobalMemoryStatusEx` refreshes.
const SAMPLE_TTL_MS: u64 = 250;
/// Minimum interval between state-machine ticks across `Present` and `Submit`.
const TICK_INTERVAL_MS: u64 = 500;
/// Cadence of periodic `on_trim` sweeps while pressure remains elevated.
const TRIM_INTERVAL_MS: u64 = 1_000;
/// Upper bound on `LARP_RAM_FLOOR_MB` (64 TiB in MiB) to prevent overflow.
const MAX_FLOOR_MB: u64 = 1 << 26;

/// Entry and recovery thresholds for [`Controller`] (in bytes of effective headroom).
pub const MODERATE_ENTER_BYTES: u64 = 4 * GIB;
pub const MODERATE_EXIT_BYTES: u64 = 5 * GIB;
pub const HIGH_ENTER_BYTES: u64 = 2 * GIB;
pub const HIGH_EXIT_BYTES: u64 = 3 * GIB;
pub const CRITICAL_ENTER_BYTES: u64 = GIB;
pub const CRITICAL_EXIT_BYTES: u64 = 2 * GIB;

/// Consecutive hot samples required to escalate to `Moderate` or `High`.
pub const RAISE_TICKS: u32 = 2;
/// Base consecutive calm samples required to step down one level.
pub const CALM_TICKS: u32 = 6;
/// Ticks after a step-down during which re-escalation counts as a bounce.
pub const BOUNCE_TICKS: u32 = 10;
/// Maximum exponential backoff shift (`CALM_TICKS << bounces`).
pub const MOST_BOUNCES: u32 = 3;

/// Host RAM and commit pressure tier, ordered by severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum RamLevel {
    /// Healthy physical RAM and commit headroom (`>= 4 GiB`).
    #[default]
    Normal = 0,
    /// Early pressure (`< 4 GiB` enter, `>= 5 GiB` exit): halve elastic caches
    /// and begin gentle idle trimming.
    Moderate = 1,
    /// High pressure (`< 2 GiB` enter, `>= 3 GiB` exit): matches the legacy
    /// `LOW_RAM` contract; shrink warm pools to 25%, halt elastic arena growth,
    /// trim empty PC D3D12 heaps, and avoid optional VRAM-to-PC spills.
    High = 2,
    /// Critical OOM guard (`< 1 GiB` enter, `>= 2 GiB` exit): drop all
    /// disposable host caches to zero, reclaim warm arena pages aggressively,
    /// and trigger forced allocator purge.
    Critical = 3,
}

impl RamLevel {
    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            0 => Self::Normal,
            1 => Self::Moderate,
            2 => Self::High,
            _ => Self::Critical,
        }
    }

    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Moderate => "moderate",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// `Moderate`, `High`, or `Critical`.
    #[inline]
    pub const fn is_elevated(self) -> bool {
        (self as u8) >= (Self::Moderate as u8)
    }

    /// `High` or `Critical` (`< 2 GiB` enter, `>= 3 GiB` recover).
    #[inline]
    pub const fn is_low(self) -> bool {
        (self as u8) >= (Self::High as u8)
    }

    /// `Critical` (`< 1 GiB` enter, `>= 2 GiB` recover).
    #[inline]
    pub const fn is_critical(self) -> bool {
        matches!(self, Self::Critical)
    }

    /// Scales a full-capacity byte budget by the current pressure tier:
    /// `100%` (`Normal`), `50%` (`Moderate`), `25%` (`High`), `0` (`Critical`).
    #[inline]
    pub const fn scale_bytes(self, full: u64) -> u64 {
        match self {
            Self::Normal => full,
            Self::Moderate => full / 2,
            Self::High => full / 4,
            Self::Critical => 0,
        }
    }

    /// `usize` counterpart of [`Self::scale_bytes`].
    #[inline]
    pub const fn scale_usize(self, full: usize) -> usize {
        match self {
            Self::Normal => full,
            Self::Moderate => full / 2,
            Self::High => full / 4,
            Self::Critical => 0,
        }
    }

    const fn demand_for(effective_free: u64) -> Self {
        if effective_free < CRITICAL_ENTER_BYTES {
            Self::Critical
        } else if effective_free < HIGH_ENTER_BYTES {
            Self::High
        } else if effective_free < MODERATE_ENTER_BYTES {
            Self::Moderate
        } else {
            Self::Normal
        }
    }

    const fn exit_bytes(self) -> u64 {
        match self {
            Self::Normal => 0,
            Self::Moderate => MODERATE_EXIT_BYTES,
            Self::High => HIGH_EXIT_BYTES,
            Self::Critical => CRITICAL_EXIT_BYTES,
        }
    }
}

/// Cached host and process memory telemetry snapshot (in bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RamSnapshot {
    pub total_phys: u64,
    pub avail_phys: u64,
    pub total_commit: u64,
    pub avail_commit: u64,
    /// `min(avail_phys, avail_commit)` saturatingly reduced by [`floor_bytes`].
    pub effective_free: u64,
    pub process_ws: Option<u64>,
    pub process_commit: Option<u64>,
    pub level: RamLevel,
}

/// Pure deterministic state machine for host RAM/commit pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Controller {
    level: RamLevel,
    hot: u32,
    hot_floor: RamLevel,
    calm: u32,
    bounces: u32,
    since_lower: u32,
}

impl Default for Controller {
    fn default() -> Self {
        Self::NEW
    }
}

impl Controller {
    pub const NEW: Self = Self {
        level: RamLevel::Normal,
        hot: 0,
        hot_floor: RamLevel::Normal,
        calm: 0,
        bounces: 0,
        since_lower: u32::MAX,
    };

    #[inline]
    pub const fn level(&self) -> RamLevel {
        self.level
    }

    #[inline]
    pub const fn bounces(&self) -> u32 {
        self.bounces
    }

    /// Advances the controller by one observation of `effective_free` bytes.
    /// Returns `Some(new_level)` only when the level changes.
    pub fn step(&mut self, effective_free: Option<u64>) -> Option<RamLevel> {
        let free = effective_free?;
        self.since_lower = self.since_lower.saturating_add(1);
        let demand = RamLevel::demand_for(free);

        if demand > self.level {
            self.calm = 0;
            if demand == RamLevel::Critical {
                self.hot = 0;
                self.hot_floor = RamLevel::Normal;
                if self.since_lower <= BOUNCE_TICKS {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level = RamLevel::Critical;
                return Some(self.level);
            }
            self.hot_floor = if self.hot == 0 {
                demand
            } else {
                self.hot_floor.min(demand)
            };
            self.hot += 1;
            if self.hot >= RAISE_TICKS {
                let target = self.hot_floor;
                self.hot = 0;
                self.hot_floor = RamLevel::Normal;
                if self.since_lower <= BOUNCE_TICKS {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level = target;
                return Some(self.level);
            }
            return None;
        }

        self.hot = 0;
        self.hot_floor = RamLevel::Normal;
        if self.level == RamLevel::Normal || free < self.level.exit_bytes() {
            self.calm = 0;
            return None;
        }

        self.calm += 1;
        if self.calm >= CALM_TICKS << self.bounces {
            self.calm = 0;
            self.level = RamLevel::from_u8(self.level.as_u8() - 1);
            self.since_lower = 0;
            if self.level == RamLevel::Normal {
                self.bounces = self.bounces.saturating_sub(1);
            }
            return Some(self.level);
        }
        None
    }
}

#[derive(Clone, Copy)]
struct RawSystemMemory {
    total_phys: u64,
    avail_phys: u64,
    total_commit: u64,
    avail_commit: u64,
}

#[cfg(windows)]
fn query_system_memory() -> Option<RawSystemMemory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` matches the writable `MEMORYSTATUSEX` stack allocation.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
    ok.then_some(RawSystemMemory {
        total_phys: status.ullTotalPhys,
        avail_phys: status.ullAvailPhys,
        total_commit: status.ullTotalPageFile,
        avail_commit: status.ullAvailPageFile,
    })
}

#[cfg(not(windows))]
fn query_system_memory() -> Option<RawSystemMemory> {
    None
}

#[cfg(windows)]
fn query_process_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: current process pseudo-handle and sized writable output struct.
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb)
    } != 0;
    ok.then_some((counters.WorkingSetSize as u64, counters.PagefileUsage as u64))
}

#[cfg(not(windows))]
fn query_process_memory() -> Option<(u64, u64)> {
    None
}

fn clock_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    // Offset by 1 so 0 strictly means "never sampled".
    (EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64).saturating_add(1)
}

fn parse_floor_mb(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .min(MAX_FLOOR_MB)
}

/// Whether dynamic pressure actuation is enabled (`LARP_RAM_PRESSURE`, default on).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::enabled_by_default("LARP_RAM_PRESSURE"))
}

/// Optional headroom floor (`LARP_RAM_FLOOR_MB`, fallback `LARP_HOST_RAM_FLOOR_MB`)
/// subtracted from `min(avail_phys, avail_commit)` before evaluating [`Controller`].
pub fn floor_bytes() -> u64 {
    static FLOOR: OnceLock<u64> = OnceLock::new();
    *FLOOR.get_or_init(|| {
        let configured = std::env::var("LARP_RAM_FLOOR_MB")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| std::env::var("LARP_HOST_RAM_FLOOR_MB").ok());
        let mb = parse_floor_mb(configured.as_deref());
        if mb > 0 {
            tracing::info!(floor_mb = mb, "ram pressure: configured host headroom floor");
        }
        mb * MIB
    })
}

const UNSET_METRIC: u64 = u64::MAX;

static SAMPLE_AT_MS: AtomicU64 = AtomicU64::new(0);
static QUERY_OK: AtomicBool = AtomicBool::new(false);
static TOTAL_PHYS: AtomicU64 = AtomicU64::new(0);
static AVAIL_PHYS: AtomicU64 = AtomicU64::new(0);
static TOTAL_COMMIT: AtomicU64 = AtomicU64::new(0);
static AVAIL_COMMIT: AtomicU64 = AtomicU64::new(0);
static PROC_WS: AtomicU64 = AtomicU64::new(UNSET_METRIC);
static PROC_COMMIT: AtomicU64 = AtomicU64::new(UNSET_METRIC);
static LEVEL: AtomicU8 = AtomicU8::new(RamLevel::Normal as u8);
static SAMPLE_LOCK: Mutex<()> = Mutex::new(());

struct RuntimeState {
    controller: Controller,
    last_tick_ms: u64,
    last_trim_ms: u64,
}

static STATE: Mutex<RuntimeState> = Mutex::new(RuntimeState {
    controller: Controller::NEW,
    last_tick_ms: 0,
    last_trim_ms: 0,
});

static TRIM_HOOKS: Mutex<Vec<fn(RamLevel)>> = Mutex::new(Vec::new());

fn store_system_sample(now: u64, sample: Option<RawSystemMemory>) {
    if let Some(s) = sample {
        TOTAL_PHYS.store(s.total_phys, Relaxed);
        AVAIL_PHYS.store(s.avail_phys, Relaxed);
        TOTAL_COMMIT.store(s.total_commit, Relaxed);
        AVAIL_COMMIT.store(s.avail_commit, Relaxed);
        QUERY_OK.store(true, Relaxed);
    } else if SAMPLE_AT_MS.load(Relaxed) == 0 {
        QUERY_OK.store(false, Relaxed);
    }
    SAMPLE_AT_MS.store(now, Relaxed);
}

fn store_process_sample(proc_mem: Option<(u64, u64)>) {
    if let Some((ws, commit)) = proc_mem {
        PROC_WS.store(ws, Relaxed);
        PROC_COMMIT.store(commit, Relaxed);
    }
}

fn ensure_system_sample(force: bool) -> u64 {
    let now = clock_ms();
    let last = SAMPLE_AT_MS.load(Relaxed);
    if !force && last != 0 && now.saturating_sub(last) < SAMPLE_TTL_MS {
        return now;
    }
    if last == 0 {
        let _guard = SAMPLE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if SAMPLE_AT_MS.load(Relaxed) == 0 {
            store_system_sample(now, query_system_memory());
        }
    } else if let Ok(_guard) = SAMPLE_LOCK.try_lock() {
        let again = SAMPLE_AT_MS.load(Relaxed);
        if force || now.saturating_sub(again) >= SAMPLE_TTL_MS {
            store_system_sample(now, query_system_memory());
        }
    }
    now
}

/// Current pressure level (`Normal` when `LARP_RAM_PRESSURE=0|off`).
/// Lock-free (`AtomicU8` load).
#[inline]
pub fn level() -> RamLevel {
    if !enabled() {
        return RamLevel::Normal;
    }
    RamLevel::from_u8(LEVEL.load(Relaxed))
}

/// True when pressure is `High` or `Critical` (`< 2 GiB` enter, `>= 3 GiB` exit).
#[inline]
pub fn is_low() -> bool {
    level().is_low()
}

/// True when pressure is `Critical` (`< 1 GiB` enter, `>= 2 GiB` exit).
#[inline]
pub fn is_critical() -> bool {
    level().is_critical()
}

/// Cached `(avail_commit, avail_phys)` in bytes, refreshed at most every 250 ms.
pub fn headroom() -> Option<(u64, u64)> {
    ensure_system_sample(false);
    QUERY_OK
        .load(Relaxed)
        .then(|| (AVAIL_COMMIT.load(Relaxed), AVAIL_PHYS.load(Relaxed)))
}

/// Cached `min(avail_commit, avail_phys)` in bytes.
#[inline]
pub fn effective_headroom() -> Option<u64> {
    headroom().map(|(commit, phys)| commit.min(phys))
}

/// Cached available physical RAM (`ullAvailPhys`) in bytes.
#[inline]
pub fn avail_physical_ram() -> Option<u64> {
    headroom().map(|(_, phys)| phys)
}

/// Cached available Windows commit headroom (`ullAvailPageFile`) in bytes.
#[inline]
pub fn avail_commit_headroom() -> Option<u64> {
    headroom().map(|(commit, _)| commit)
}

/// Idle timeout (in ms) for loose system-RAM caches, smoothed by [`level`].
#[inline]
pub(crate) fn idle_timeout_ms() -> u64 {
    match level() {
        RamLevel::Normal => 10_000,
        RamLevel::Moderate => 5_000,
        RamLevel::High => 2_000,
        RamLevel::Critical => 500,
    }
}

/// Full cached telemetry snapshot (refreshes process memory if stale or unset).
pub fn snapshot() -> Option<RamSnapshot> {
    ensure_system_sample(false);
    if !QUERY_OK.load(Relaxed) {
        return None;
    }
    if PROC_WS.load(Relaxed) == UNSET_METRIC {
        store_process_sample(query_process_memory());
    }
    let avail_phys = AVAIL_PHYS.load(Relaxed);
    let avail_commit = AVAIL_COMMIT.load(Relaxed);
    let ws = PROC_WS.load(Relaxed);
    let commit = PROC_COMMIT.load(Relaxed);
    Some(RamSnapshot {
        total_phys: TOTAL_PHYS.load(Relaxed),
        avail_phys,
        total_commit: TOTAL_COMMIT.load(Relaxed),
        avail_commit,
        effective_free: avail_phys.min(avail_commit).saturating_sub(floor_bytes()),
        process_ws: (ws != UNSET_METRIC).then_some(ws),
        process_commit: (commit != UNSET_METRIC).then_some(commit),
        level: level(),
    })
}

/// Registers a deduplicated callback invoked outside locks when pressure
/// escalates, once per second while elevated, and once upon returning to `Normal`.
pub fn on_trim(hook: fn(RamLevel)) {
    let mut hooks = TRIM_HOOKS.lock().unwrap_or_else(|e| e.into_inner());
    if !hooks.contains(&hook) {
        hooks.push(hook);
    }
}

fn run_trim_hooks(current: RamLevel) {
    let hooks = TRIM_HOOKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for hook in hooks {
        hook(current);
    }
}

/// Samples OS memory and steps the controller at most once every [`TICK_INTERVAL_MS`].
/// Safe to call from both `Host::submit` sweeps and `Present` maintenance so
/// loading screens without presentation still detect and relieve RAM pressure.
pub fn tick() -> RamLevel {
    let now = clock_ms();
    let Ok(mut st) = STATE.try_lock() else {
        return level();
    };
    if st.last_tick_ms != 0 && now.saturating_sub(st.last_tick_ms) < TICK_INTERVAL_MS {
        return level();
    }
    st.last_tick_ms = now;

    let sys = query_system_memory();
    store_system_sample(now, sys);
    let proc_mem = query_process_memory();
    store_process_sample(proc_mem);

    if !enabled() {
        LEVEL.store(RamLevel::Normal as u8, Relaxed);
        return RamLevel::Normal;
    }

    let floor = floor_bytes();
    let effective = sys.map(|s| s.avail_phys.min(s.avail_commit).saturating_sub(floor));
    let previous = st.controller.level();
    let changed = st.controller.step(effective);
    let current = st.controller.level();
    let bounces = st.controller.bounces();
    LEVEL.store(current as u8, Relaxed);

    let should_trim = changed.is_some()
        || (current.is_elevated() && now.saturating_sub(st.last_trim_ms) >= TRIM_INTERVAL_MS);
    if should_trim {
        st.last_trim_ms = now;
    }
    drop(st);

    if changed.is_some() {
        let avail_phys_mb = sys.map(|s| s.avail_phys >> 20);
        let avail_commit_mb = sys.map(|s| s.avail_commit >> 20);
        let effective_mb = effective.map(|b| b >> 20);
        let process_ws_mb = proc_mem.map(|(ws, _)| ws >> 20);
        let process_commit_mb = proc_mem.map(|(_, c)| c >> 20);
        tracing::info!(
            previous = previous.as_str(),
            level = current.as_str(),
            avail_phys_mb,
            avail_commit_mb,
            effective_mb,
            process_ws_mb,
            process_commit_mb,
            bounces,
            "ram pressure: dynamic controller level changed"
        );
    }

    if should_trim {
        run_trim_hooks(current);
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn gib(n: u64) -> Option<u64> {
        Some(n * GIB)
    }

    const fn mib(n: u64) -> Option<u64> {
        Some(n * MIB)
    }

    #[test]
    fn critical_escalates_on_first_sample_while_moderate_and_high_debounce() {
        let mut c = Controller::NEW;
        // Single transient dip to 3.5 GiB does not trip Moderate.
        assert_eq!(c.step(mib(3500)), None);
        assert_eq!(c.level(), RamLevel::Normal);
        assert_eq!(c.step(gib(6)), None);

        // Two consecutive samples < 4 GiB enter Moderate.
        assert_eq!(c.step(mib(3900)), None);
        assert_eq!(c.step(mib(3800)), Some(RamLevel::Moderate));
        assert_eq!(c.level(), RamLevel::Moderate);

        // Two consecutive samples < 2 GiB enter High.
        assert_eq!(c.step(mib(1800)), None);
        assert_eq!(c.step(mib(1800)), Some(RamLevel::High));
        assert!(c.level().is_low());

        // Critical (< 1 GiB) escalates immediately on 1 sample.
        let mut fast = Controller::NEW;
        assert_eq!(fast.step(mib(900)), Some(RamLevel::Critical));
        assert!(fast.level().is_critical());
        assert!(fast.level().is_low());
    }

    #[test]
    fn mixed_hot_samples_raise_to_sustained_floor_before_higher_tier() {
        let mut c = Controller::NEW;
        // Sample 1 is Moderate (3.5 GiB), Sample 2 dips to High (1.5 GiB):
        // only Moderate was sustained across RAISE_TICKS, preventing a 1-tick jump to High.
        assert_eq!(c.step(mib(3500)), None);
        assert_eq!(c.step(mib(1500)), Some(RamLevel::Moderate));
        // Sustained High then escalates after RAISE_TICKS.
        assert_eq!(c.step(mib(1500)), None);
        assert_eq!(c.step(mib(1500)), Some(RamLevel::High));
    }

    #[test]
    fn deadband_holds_level_and_failed_queries_never_relax_restrictions() {
        let mut c = Controller::NEW;
        assert_eq!(c.step(mib(800)), Some(RamLevel::Critical));

        // 1.5 GiB is above CRITICAL_ENTER (1 GiB) but below CRITICAL_EXIT (2 GiB): must hold.
        for _ in 0..32 {
            assert_eq!(c.step(mib(1500)), None);
            assert_eq!(c.level(), RamLevel::Critical);
        }

        // Failed OS query (`None`) preserves level and does not advance calm ticks.
        for _ in 0..CALM_TICKS - 1 {
            assert_eq!(c.step(gib(3)), None);
        }
        assert_eq!(c.step(None), None);
        assert_eq!(c.level(), RamLevel::Critical);
        assert_eq!(c.step(gib(3)), Some(RamLevel::High));

        // 2.5 GiB holds High (requires >= 3 GiB to step down to Moderate).
        for _ in 0..32 {
            assert_eq!(c.step(mib(2500)), None);
            assert_eq!(c.level(), RamLevel::High);
        }
    }

    #[test]
    fn bounce_backoff_lengthens_recovery_and_decays_at_normal() {
        let mut c = Controller::NEW;
        assert_eq!(c.step(mib(3500)), None);
        assert_eq!(c.step(mib(3500)), Some(RamLevel::Moderate));
        assert_eq!(c.bounces(), 0);

        // Step down after CALM_TICKS (6) at >= 5 GiB.
        for _ in 0..CALM_TICKS - 1 {
            assert_eq!(c.step(gib(6)), None);
        }
        assert_eq!(c.step(gib(6)), Some(RamLevel::Normal));

        // Immediate re-escalation within BOUNCE_TICKS increments bounces to 1.
        assert_eq!(c.step(mib(3500)), None);
        assert_eq!(c.step(mib(3500)), Some(RamLevel::Moderate));
        assert_eq!(c.bounces(), 1);

        // Recovery now requires CALM_TICKS << 1 (12) samples, and reaching Normal decays bounces.
        for _ in 0..(CALM_TICKS << 1) - 1 {
            assert_eq!(c.step(gib(6)), None);
        }
        assert_eq!(c.step(gib(6)), Some(RamLevel::Normal));
        assert_eq!(c.bounces(), 0);
    }

    #[test]
    fn budget_scaling_and_floor_parsing_are_monotonic_and_bounded() {
        assert_eq!(RamLevel::Normal.scale_bytes(768 * MIB), 768 * MIB);
        assert_eq!(RamLevel::Moderate.scale_bytes(768 * MIB), 384 * MIB);
        assert_eq!(RamLevel::High.scale_bytes(768 * MIB), 192 * MIB);
        assert_eq!(RamLevel::Critical.scale_bytes(768 * MIB), 0);

        assert_eq!(RamLevel::Normal.scale_usize(800), 800);
        assert_eq!(RamLevel::Moderate.scale_usize(800), 400);
        assert_eq!(RamLevel::High.scale_usize(800), 200);
        assert_eq!(RamLevel::Critical.scale_usize(800), 0);

        for bad in [None, Some(""), Some("abc"), Some("-5"), Some(" 0 ")] {
            assert_eq!(parse_floor_mb(bad), 0);
        }
        assert_eq!(parse_floor_mb(Some(" 1024 ")), 1024);
        assert_eq!(parse_floor_mb(Some("999999999999")), MAX_FLOOR_MB);
    }
}
