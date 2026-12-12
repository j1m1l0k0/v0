//! The host RAM controller: the caches the layer keeps in the PC's memory,
//! registered through one trait, and the band they are trimmed to.
//!
//! A console's memory is one size and the title is built for it; a PC's is
//! not. The layer keeps caches on the host (the kept mip textures, and
//! whatever else registers itself) to save work, and on a machine with little
//! RAM, or with other programs running, they are what pushes the process into
//! the pagefile: frames then take seconds. Dropping everything when memory
//! gets short throws away work that is needed again at once (the caches
//! rebuild, memory fills, they are dropped again: thrashing). So the
//! controller keeps the process in a band: nothing is trimmed while the
//! private bytes are between [`Config::low`] and [`Config::high`], caches are
//! trimmed toward the middle of the band when above it, and trimmed under
//! system pressure even inside it.
//!
//! It runs on a thread of its own, at the lowest priority, never on the
//! render path. What a cache gave up is learned from: a cache that regrows
//! what it was trimmed of is protected more (its minimum grows, its trims
//! slow), and the protection decays after minutes without a regret.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, RwLock};

use crate::host;

/// One cache of the layer's in the PC's memory, registered with
/// [`register`] and trimmed by the controller's thread.
pub(crate) trait Cache: Send + Sync {
    /// The cache's name, as the log and the plan say it; the controller
    /// knows a cache by it from one step to the next, though caches come and
    /// go.
    fn name(&self) -> &'static str;

    /// What it holds now, in bytes.
    fn bytes(&self) -> u64;

    /// The bytes it must keep whatever the pressure: its trims never go
    /// below this.
    fn protected_min(&self) -> u64;

    /// What it costs to fill it again: 0 cheap .. 3 expensive. Cheaper
    /// caches are trimmed first.
    fn rebuild_cost(&self) -> u32;

    /// When it was last used, in milliseconds on a clock of the cache's own
    /// (0: not known); the least recently used of a rebuild cost are trimmed
    /// first.
    fn last_used_ms(&self) -> u64;

    /// Lets go of up to `bytes`, and returns what it actually freed.
    fn trim(&self, bytes: u64) -> u64;
}

/// The caches the controller trims, in the order they registered.
static CACHES: RwLock<Vec<Arc<dyn Cache>>> = RwLock::new(Vec::new());

/// Adds a cache to what the controller trims. Call before [`start`], or
/// after: the controller takes the registry anew at every step.
pub(crate) fn register(cache: Arc<dyn Cache>) {
    let name = cache.name();
    let bytes = cache.bytes();
    let mut caches = CACHES.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    caches.push(cache);
    tracing::debug!(cache = name, bytes, caches = caches.len(), "host RAM: a cache registered");
}

/// Until when the controller must not trim, in ms on the host clock: a
/// critical window (a world load, a shader compile burst, the seconds after a
/// VRAM budget change, [`pause`]).
static PAUSE_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Holds the controller off for `ms`: during a world load, a shader compile
/// burst or the seconds after a VRAM budget change, freed RAM is asked for
/// again at once (and the page faults are the title's). The controller
/// resumes on its own when the window ends; a later call extends it.
pub(crate) fn pause(ms: u64) {
    let until = host::now_ms().saturating_add(ms);
    PAUSE_UNTIL.fetch_max(until, Relaxed);
}

/// Whether a critical window is open at `now`.
fn paused(now: u64) -> bool {
    PAUSE_UNTIL.load(Relaxed) > now
}

/// How many bytes of compiled blobs queued for the writer make a compile
/// burst, during which the RAM controller holds off.
const COMPILE_PAUSE_BYTES: u64 = 16 << 20;

/// The player's AutoTrim choice (`settings.ini` `ram_autotrim`): 0 auto, 1 on,
/// 2 off. Read at every cycle; the environment's value still wins where given.
static ASKED_ENABLED: AtomicU64 = AtomicU64::new(0);
/// The player's dry-run choice (`settings.ini`), read at every cycle.
static ASKED_DRY_RUN: AtomicBool = AtomicBool::new(false);

/// The player's AutoTrim choice: on, off, or the machine's (`None`).
pub fn ask_enabled(on: Option<bool>) {
    ASKED_ENABLED.store(on.map_or(0, |on| if on { 1 } else { 2 }), Relaxed);
    tracing::info!(mode = on.map_or("auto", |on| if on { "on" } else { "off" }), "host RAM: AutoTrim asked for");
}

/// Plans without trimming (`settings.ini`): decisions are logged, nothing is freed.
pub fn ask_dry_run(on: bool) {
    ASKED_DRY_RUN.store(on, Relaxed);
}

/// The player's choice, if any.
fn asked_enabled() -> Option<bool> {
    match ASKED_ENABLED.load(Relaxed) {
        0 => None,
        1 => Some(true),
        _ => Some(false),
    }
}

/// Trims since the start that asked something of a cache.
static ACTIONS: AtomicU64 = AtomicU64::new(0);
/// The bytes the caches gave up, and of them the bytes they regrew after
/// (a regret: the trim was undone).
static TRIMMED: AtomicU64 = AtomicU64::new(0);
static REGRETTED: AtomicU64 = AtomicU64::new(0);
/// The band last started with: low and high, in bytes (0: not started).
static BAND: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// What the controller did so far, with its band, in one line.
pub(crate) fn line() -> String {
    let mb = |b: u64| b >> 20;
    let caches = CACHES.read().unwrap_or_else(std::sync::PoisonError::into_inner).len();
    let (low, high) = (BAND[0].load(Relaxed), BAND[1].load(Relaxed));
    let band = if high == 0 {
        "no band (not started)".to_owned()
    } else {
        format!("band {}..{} MB", mb(low), mb(high))
    };
    format!(
        "host RAM: AutoTrim {band} over {caches} caches: {} actions, {} MB trimmed, {} MB regretted",
        ACTIONS.load(Relaxed),
        mb(TRIMMED.load(Relaxed)),
        mb(REGRETTED.load(Relaxed))
    )
}

/// How the machine's RAM sizes the band: a small machine keeps a tighter band
/// and a larger floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RamTier {
    /// 16 GiB or less.
    Strict,
    /// 32 GiB or less.
    Balanced,
    /// More.
    Relaxed,
}

impl RamTier {
    /// The tier of a machine with `total` bytes of RAM.
    pub(crate) fn of(total: u64) -> RamTier {
        if total <= 16 << 30 {
            RamTier::Strict
        } else if total <= 32 << 30 {
            RamTier::Balanced
        } else {
            RamTier::Relaxed
        }
    }

    /// The tier's name in the log.
    pub(crate) fn name(self) -> &'static str {
        match self {
            RamTier::Strict => "strict",
            RamTier::Balanced => "balanced",
            RamTier::Relaxed => "relaxed",
        }
    }
}

/// The controller's figures: the band of private bytes it keeps the process
/// in, the floor of free physical RAM under which the system counts as
/// pressed, and how fast and how often it may act.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Config {
    /// Whether the controller runs at all.
    pub(crate) enabled: bool,
    /// Whether it computes its plans without trimming.
    pub(crate) dry_run: bool,
    /// The machine's tier.
    pub(crate) tier: RamTier,
    /// Free physical RAM under which the system is pressed, in bytes.
    pub(crate) floor: u64,
    /// The band: private bytes under `low` let the caches grow, over `high`
    /// are trimmed toward the middle, between them are left alone.
    pub(crate) low: u64,
    pub(crate) high: u64,
    /// The most trimmed a second.
    pub(crate) rate_per_s: u64,
    /// The least time between two trims, unless the pressure is critical.
    pub(crate) cooldown_ms: u64,
    /// How often the thread samples.
    pub(crate) sample_ms: u64,
}

impl Config {
    /// The figures of a machine with `total_ram` bytes, then the environment's
    /// overrides: `LARP_RAM_AUTOTRIM` (0, 1 or auto: whether it runs),
    /// `LARP_RAM_AUTOTRIM_DRYRUN` (1: plan only), `LARP_HOST_RAM_FLOOR_MB`,
    /// `LARP_RAM_BAND_MB`, `LARP_RAM_BAND_LOW_MB`, `LARP_RAM_BAND_HIGH_MB`,
    /// `LARP_RAM_AUTOTRIM_RATE_MB` (a second) and `LARP_RAM_AUTOTRIM_MS` (the
    /// sample period, 250 to 2000). Each override is logged.
    pub(crate) fn auto(total_ram: u64) -> Config {
        let mut cfg = Self::defaults(total_ram);
        let o = overrides();
        if let Some(enabled) = o.autotrim {
            cfg.enabled = enabled;
        } else if let Some(enabled) = asked_enabled() {
            cfg.enabled = enabled;
        }
        cfg.dry_run |= o.dry_run;
        if let Some(floor) = o.floor {
            cfg.floor = floor;
        }
        let width = o.band.unwrap_or_else(|| share(total_ram));
        cfg.high = o.high.unwrap_or_else(|| {
            total_ram.saturating_sub(cfg.floor).saturating_sub(share(total_ram)).max(1 << 30)
        });
        cfg.low = o.low.unwrap_or_else(|| cfg.high.saturating_sub(width).max(512 << 20));
        if let Some(rate) = o.rate {
            cfg.rate_per_s = rate;
        }
        if let Some(sample) = o.sample_ms {
            cfg.sample_ms = sample;
        }
        cfg
    }

    /// The figures before the environment's overrides (which tests never
    /// read: they construct a `Config` directly).
    fn defaults(total_ram: u64) -> Config {
        let tier = RamTier::of(total_ram);
        let floor = match tier {
            RamTier::Strict => 2 << 30,
            RamTier::Balanced => 1536 << 20,
            RamTier::Relaxed => 1 << 30,
        };
        let high = total_ram.saturating_sub(floor).saturating_sub(share(total_ram)).max(1 << 30);
        let low = high.saturating_sub(share(total_ram)).max(512 << 20);
        let rate_per_s = (total_ram / 64).clamp(32 << 20, 256 << 20);
        Config {
            enabled: true,
            dry_run: false,
            tier,
            floor,
            low,
            high,
            rate_per_s,
            cooldown_ms: 2000,
            sample_ms: 500,
        }
    }
}

/// An eighth of the machine's RAM, between 512 MiB and 4 GiB: the band's
/// width, and the reserve the high mark leaves for the rest of the process.
fn share(total: u64) -> u64 {
    (total / 8).clamp(512 << 20, 4 << 30)
}

/// The environment's overrides of [`Config`], read once.
#[derive(Default)]
struct Overrides {
    autotrim: Option<bool>,
    dry_run: bool,
    floor: Option<u64>,
    band: Option<u64>,
    low: Option<u64>,
    high: Option<u64>,
    rate: Option<u64>,
    sample_ms: Option<u64>,
    /// Whether any of them was given: the startup line's origin.
    any: bool,
}

/// [`Overrides`], read from the environment the first time and then kept.
fn overrides() -> &'static Overrides {
    static OVERRIDES: OnceLock<Overrides> = OnceLock::new();
    OVERRIDES.get_or_init(|| {
        let mut o = Overrides::default();
        if let Some(v) = env("LARP_RAM_AUTOTRIM") {
            o.autotrim = Some(v != "0");
            o.any = true;
            tracing::info!(value = %v, "host RAM: AutoTrim set by LARP_RAM_AUTOTRIM");
        }
        if env("LARP_RAM_AUTOTRIM_DRYRUN").is_some_and(|v| v == "1") {
            o.dry_run = true;
            o.any = true;
            tracing::info!("host RAM: AutoTrim in dry run (LARP_RAM_AUTOTRIM_DRYRUN=1): it plans but trims nothing");
        }
        o.floor = env_mb(&mut o, "LARP_HOST_RAM_FLOOR_MB").or(o.floor);
        o.band = env_mb(&mut o, "LARP_RAM_BAND_MB").or(o.band);
        o.low = env_mb(&mut o, "LARP_RAM_BAND_LOW_MB").or(o.low);
        o.high = env_mb(&mut o, "LARP_RAM_BAND_HIGH_MB").or(o.high);
        o.rate = env_mb(&mut o, "LARP_RAM_AUTOTRIM_RATE_MB").or(o.rate);
        if let Some(v) = env("LARP_RAM_AUTOTRIM_MS") {
            match v.parse::<u64>() {
                Ok(ms) => {
                    o.sample_ms = Some(ms.clamp(250, 2000));
                    o.any = true;
                    tracing::info!(ms = o.sample_ms, "host RAM: AutoTrim sample period set by LARP_RAM_AUTOTRIM_MS");
                }
                Err(_) => tracing::warn!(value = %v, "host RAM: LARP_RAM_AUTOTRIM_MS is not a number; left as it was"),
            }
        }
        o
    })
}

/// An environment variable's value, trimmed.
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned())
}

/// An environment variable's value in MiB, as bytes; logs what it set.
fn env_mb(o: &mut Overrides, name: &str) -> Option<u64> {
    let v = env(name)?;
    match v.parse::<u64>().ok().and_then(|mb| mb.checked_shl(20)) {
        Some(bytes) => {
            o.any = true;
            tracing::info!(variable = name, mb = bytes >> 20, "host RAM: AutoTrim figure overridden");
            Some(bytes)
        }
        None => {
            tracing::warn!(variable = name, value = %v, "host RAM: an AutoTrim override is not a number of MB; left as it was");
            None
        }
    }
}

/// One look at the machine and the process, at `now_ms`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Reading {
    /// The clock the controller goes by, in milliseconds.
    pub(crate) now_ms: u64,
    /// The machine's physical RAM.
    pub(crate) total_ram: u64,
    /// Physical RAM free.
    pub(crate) avail_phys: u64,
    /// The commit limit (RAM plus the pagefile), and what is committed of it.
    pub(crate) commit_limit: u64,
    pub(crate) commit_used: u64,
    /// The process's working set.
    pub(crate) working_set: u64,
    /// The process's private bytes (committed, in the pagefile's charge).
    pub(crate) private: u64,
    /// The process's page faults so far.
    pub(crate) page_faults: u64,
    /// A critical window is open ([`pause`]): nothing is trimmed this step.
    pub(crate) paused: bool,
}

/// The system's memory figures, from `GlobalMemoryStatusEx`.
fn memory_status() -> Option<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
    ok.then_some(m)
}

/// The process's memory counters, from `K32GetProcessMemoryInfo`.
fn process_counters() -> Option<windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0;
    ok.then_some(c)
}

/// The machine and the process as they are at `now_ms`; `None` if the system
/// does not report them.
fn read(now_ms: u64) -> Option<Reading> {
    let m = memory_status()?;
    let c = process_counters()?;
    Some(Reading {
        now_ms,
        total_ram: m.ullTotalPhys,
        avail_phys: m.ullAvailPhys,
        commit_limit: m.ullTotalPageFile,
        commit_used: m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile),
        working_set: c.WorkingSetSize as u64,
        private: c.PagefileUsage as u64,
        page_faults: u64::from(c.PageFaultCount),
        paused: paused(now_ms) || crate::pipeline::compile_queue_bytes() > COMPILE_PAUSE_BYTES,
    })
}

/// What the controller decided for one step: done, or why not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Action {
    /// Below the band: the caches may grow, nothing is trimmed.
    #[default]
    Idle,
    /// Inside the band, or held back: nothing is trimmed.
    Hold,
    /// Above the band: trimmed toward its middle.
    Trim,
    /// The system is pressed: the caches' excess is trimmed, in the band or not.
    Pressure,
}

/// One step's plan: what the controller did, and what it asked of which
/// cache.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) action: Action,
    /// The bytes asked of the caches (in a dry run, what would have been).
    pub(crate) requested: u64,
    /// The bytes the caches actually gave up (0 in a dry run).
    pub(crate) freed: u64,
    /// Per cache, its name and the bytes freed (a dry run: requested).
    pub(crate) trimmed: Vec<(&'static str, u64)>,
}

/// How long after a trim a cache's regrowth counts as a regret.
const REGRET_WINDOW_MS: u64 = 10_000;
/// How long a cache must be clean for its protection to decay.
const CLEAN_MS: u64 = 300_000;
/// The most a cache's trims are slowed by regrets (then it is skipped).
const MOST_SLOWED: u32 = 3;
/// How often the thread says its trend line.
const TREND_MS: u64 = 600_000;

/// What is learned of one cache between steps.
struct Entry {
    /// The cache's name, which its steps are matched by.
    name: &'static str,
    /// The bytes learned on top of the cache's own protected minimum: what
    /// it regrew after a trim.
    protected_extra: u64,
    /// Regrets so far.
    regret: u64,
    /// How far its trims are slowed, by regret, up to [`MOST_SLOWED`].
    slowed: u32,
    /// Since when it has been clean, for the decay of [`Entry::slowed`] and
    /// [`Entry::protected_extra`].
    clean_since_ms: u64,
    /// The last trim, while it is judged: when, what the cache held after
    /// it, what it gave up, and the fault rate then.
    trimmed_at_ms: Option<u64>,
    bytes_after: u64,
    freed: u64,
    fault_baseline: f64,
}

/// The band's controller: the figures, what was learned of each cache, and
/// the clocks the rate and the cooldown go by. Stepped by the thread of
/// [`start`] with each reading, or by a test with a simulated clock.
pub(crate) struct Controller {
    cfg: Config,
    /// One for each cache seen, by name.
    entries: Vec<Entry>,
    /// The last reading's time, for the step's length.
    last_sample_ms: Option<u64>,
    /// The last trim's time, for the cooldown.
    last_action_ms: Option<u64>,
    /// The slow trend of private bytes (EMA, an eighth), for leak and creep
    /// detection.
    private_trend: Option<u64>,
    /// Page faults a second (EMA, an eighth).
    fault_rate: f64,
    /// The page fault count at the last reading.
    last_faults: Option<u64>,
    /// The cache trimmed last: a fault-rate spike after a trim is its regret.
    last_trimmed: Option<&'static str>,
}

impl Controller {
    /// A controller with `cfg`'s band, remembering nothing of any cache.
    pub(crate) fn new(cfg: Config) -> Controller {
        Controller {
            cfg,
            entries: Vec::new(),
            last_sample_ms: None,
            last_action_ms: None,
            private_trend: None,
            fault_rate: 0.0,
            last_faults: None,
            last_trimmed: None,
        }
    }

    /// Sets whether the next steps only plan (`settings.ini` dry run).
    pub(crate) fn set_dry_run(&mut self, on: bool) {
        self.cfg.dry_run = on;
    }

    /// Steps by one reading, trimming the caches as the band and what was
    /// learned of them allow.
    pub(crate) fn step(&mut self, r: Reading, caches: &[Arc<dyn Cache>]) -> Plan {
        let now = r.now_ms;
        let dt = self.last_sample_ms.map_or(self.cfg.sample_ms.max(1), |last| {
            now.saturating_sub(last).clamp(1, self.cfg.sample_ms.saturating_mul(2).max(1))
        });
        // The fault rate, from the faults since the last reading.
        if let Some(last) = self.last_faults {
            let faults = r.page_faults.saturating_sub(last);
            let rate = faults as f64 * 1000.0 / dt as f64;
            self.fault_rate += (rate - self.fault_rate) / 8.0;
        }
        self.last_faults = Some(r.page_faults);
        // The private bytes' slow trend.
        self.private_trend = Some(match self.private_trend {
            Some(trend) => (i128::from(trend) + (i128::from(r.private) - i128::from(trend)) / 8).max(0) as u64,
            None => r.private,
        });
        self.last_sample_ms = Some(now);
        self.sync(caches, now);
        self.regret(now, caches);

        let mut plan = Plan::default();
        if !self.cfg.enabled {
            plan.action = Action::Hold;
            return plan;
        }
        // A critical window (a load, a compile burst, a budget change just
        // seen) is waited out: what it would free is needed again at once.
        if r.paused {
            plan.action = Action::Hold;
            return plan;
        }
        let middle = self.cfg.low + self.cfg.high.saturating_sub(self.cfg.low) / 2;
        let over = r.private > self.cfg.high;
        let avail_pressed = r.avail_phys > 0 && r.avail_phys < self.cfg.floor;
        let commit_pressed =
            r.commit_limit > 0 && u128::from(r.commit_used) * 100 > u128::from(r.commit_limit) * 90;
        let pressed = avail_pressed || commit_pressed;
        let critical = (r.avail_phys > 0 && r.avail_phys < self.cfg.floor / 2)
            || (r.commit_limit > 0 && u128::from(r.commit_used) * 100 > u128::from(r.commit_limit) * 95);

        // What each cache may give up: its bytes over its effective minimum
        // (its own, and what was learned of it), the cheapest to rebuild and
        // least used first.
        let mut victims: Vec<(usize, u32, u64, u64)> = caches
            .iter()
            .enumerate()
            .filter_map(|(i, cache)| {
                let extra = self.entry(cache.name()).map_or(0, |e| e.protected_extra);
                let excess = cache.bytes().saturating_sub(cache.protected_min().saturating_add(extra));
                (excess > 0).then_some((i, cache.rebuild_cost(), cache.last_used_ms(), excess))
            })
            .collect();
        victims.sort_by_key(|&(_, cost, used, _)| (cost, used));
        let excess: u64 = victims.iter().map(|v| v.3).sum();

        let (action, want) = if over {
            let want = r.private.saturating_sub(middle);
            (Action::Trim, want.max(if pressed { excess } else { 0 }).min(excess))
        } else if pressed {
            (Action::Pressure, excess)
        } else if r.private < self.cfg.low {
            (Action::Idle, 0)
        } else {
            (Action::Hold, 0)
        };
        plan.action = action;
        if want == 0 {
            return plan;
        }
        if !critical && self.last_action_ms.is_some_and(|last| now.saturating_sub(last) < self.cfg.cooldown_ms) {
            plan.action = Action::Hold;
            return plan;
        }
        let allowance = (u128::from(self.cfg.rate_per_s) * u128::from(dt) / 1000) as u64;
        let mut remaining = want.min(allowance);
        if remaining == 0 {
            return plan;
        }
        let fault_rate = self.fault_rate;
        for (index, _, _, cache_excess) in victims {
            if remaining == 0 {
                break;
            }
            let cache = &caches[index];
            let slowed = self.entry(cache.name()).map_or(0, |e| e.slowed);
            if slowed >= MOST_SLOWED {
                continue;
            }
            let share = cache_excess.min(remaining) >> slowed;
            if share == 0 {
                continue;
            }
            remaining -= share;
            plan.requested += share;
            if self.cfg.dry_run {
                plan.trimmed.push((cache.name(), share));
                continue;
            }
            let freed = cache.trim(share);
            plan.freed += freed;
            if freed > 0 {
                plan.trimmed.push((cache.name(), freed));
                if let Some(entry) = self.entry_mut(cache.name()) {
                    entry.trimmed_at_ms = Some(now);
                    entry.bytes_after = cache.bytes();
                    entry.freed = freed;
                    entry.fault_baseline = fault_rate;
                }
                self.last_trimmed = Some(cache.name());
            }
        }
        if !self.cfg.dry_run && plan.requested > 0 {
            self.last_action_ms = Some(now);
            ACTIONS.fetch_add(1, Relaxed);
            TRIMMED.fetch_add(plan.freed, Relaxed);
        }
        plan
    }

    /// One cache's record, by name.
    fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// One cache's record, by name, to change.
    fn entry_mut(&mut self, name: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.name == name)
    }

    /// Matches the records to the caches of this step: a cache gone is
    /// forgotten, a new one starts clean.
    fn sync(&mut self, caches: &[Arc<dyn Cache>], now: u64) {
        self.entries.retain(|e| caches.iter().any(|c| c.name() == e.name));
        for cache in caches {
            if self.entries.iter().any(|e| e.name == cache.name()) {
                continue;
            }
            self.entries.push(Entry {
                name: cache.name(),
                protected_extra: 0,
                regret: 0,
                slowed: 0,
                clean_since_ms: now,
                trimmed_at_ms: None,
                bytes_after: 0,
                freed: 0,
                fault_baseline: 0.0,
            });
        }
    }

    /// Judges the last trims: a cache that regrew half of what it gave up
    /// within [`REGRET_WINDOW_MS`], or whose trimming raised the fault rate
    /// past twice the baseline plus 100 a second, is protected more and
    /// slowed; a clean cache's protection decays after [`CLEAN_MS`].
    fn regret(&mut self, now: u64, caches: &[Arc<dyn Cache>]) {
        let fault_rate = self.fault_rate;
        let last_trimmed = self.last_trimmed;
        for entry in &mut self.entries {
            let Some(cache) = caches.iter().find(|c| c.name() == entry.name) else { continue };
            if let Some(at) = entry.trimmed_at_ms {
                if now.saturating_sub(at) <= REGRET_WINDOW_MS {
                    let regrew = entry.freed > 0
                        && cache.bytes() >= entry.bytes_after.saturating_add(entry.freed / 2);
                    let spiked = entry.freed > 0
                        && last_trimmed == Some(entry.name)
                        && fault_rate > 2.0 * entry.fault_baseline + 100.0;
                    if regrew || spiked {
                        entry.regret += 1;
                        entry.slowed = (entry.slowed + 1).min(MOST_SLOWED);
                        entry.protected_extra = entry.protected_extra.max(entry.freed);
                        entry.clean_since_ms = now;
                        entry.trimmed_at_ms = None;
                        REGRETTED.fetch_add(entry.freed, Relaxed);
                    }
                } else {
                    entry.trimmed_at_ms = None;
                    entry.clean_since_ms = now;
                }
            } else if (entry.slowed > 0 || entry.protected_extra > 0)
                && now.saturating_sub(entry.clean_since_ms) >= CLEAN_MS
            {
                entry.slowed = entry.slowed.saturating_sub(1);
                entry.protected_extra /= 2;
                entry.clean_since_ms = now;
            }
        }
    }

    /// The line said every [`TREND_MS`]: where the process is, what the band
    /// did, and the fault rate.
    fn trend(&self, r: &Reading) -> String {
        let mb = |b: u64| b >> 20;
        let width = self.cfg.high.saturating_sub(self.cfg.low);
        let position = if width == 0 {
            0
        } else {
            ((u128::from(r.private.saturating_sub(self.cfg.low)) * 100) / u128::from(width)) as u64
        };
        format!(
            "host RAM trend: private {} MB (trend {} MB) of {} MB, working set {} MB, available {} MB, band {}..{} MB at \
             {position}%, {} actions, {} MB trimmed, {} MB regretted, page faults {:.0}/s",
            mb(r.private),
            mb(self.private_trend.unwrap_or(r.private)),
            mb(r.total_ram),
            mb(r.working_set),
            mb(r.avail_phys),
            mb(self.cfg.low),
            mb(self.cfg.high),
            ACTIONS.load(Relaxed),
            mb(TRIMMED.load(Relaxed)),
            mb(REGRETTED.load(Relaxed)),
            self.fault_rate
        )
    }
}

/// The kept mip textures as a cache: what `crate::mips` holds for reuse.
struct KeptMips;

impl Cache for KeptMips {
    fn name(&self) -> &'static str {
        "kept mips"
    }

    fn bytes(&self) -> u64 {
        crate::mips::kept_bytes()
    }

    fn protected_min(&self) -> u64 {
        64 << 20
    }

    fn rebuild_cost(&self) -> u32 {
        2
    }

    fn last_used_ms(&self) -> u64 {
        0
    }

    fn trim(&self, bytes: u64) -> u64 {
        crate::mips::trim_kept_to(crate::mips::kept_bytes().saturating_sub(bytes))
    }
}

/// The upload heaps' fully free spares as a cache: host RAM held for an upload
/// burst that may not come. Only empty heaps are released, and on the heap
/// reaper thread, so no recorded work can name them.
struct UploadSpares;

impl Cache for UploadSpares {
    fn name(&self) -> &'static str {
        "upload heap spares"
    }

    fn bytes(&self) -> u64 {
        crate::heaps::upload_spare_bytes()
    }

    fn protected_min(&self) -> u64 {
        8 << 20
    }

    fn rebuild_cost(&self) -> u32 {
        // A heap is made again in one driver call.
        0
    }

    fn last_used_ms(&self) -> u64 {
        0
    }

    fn trim(&self, bytes: u64) -> u64 {
        crate::heaps::trim_upload_spares(bytes)
    }
}

/// The streamed arena's pages kept committed for reuse (`LARP_ARENA_KEEP`,
/// default 256 MB) as a cache: they are free by definition, so giving them
/// back is safe, and the pager commits them again if the title streams more.
struct ArenaKeep;

impl Cache for ArenaKeep {
    fn name(&self) -> &'static str {
        "arena kept pages"
    }

    fn bytes(&self) -> u64 {
        crate::pager::kept_bytes()
    }

    fn protected_min(&self) -> u64 {
        32 << 20
    }

    fn rebuild_cost(&self) -> u32 {
        // A page given back is committed again on the next hand-out.
        0
    }

    fn last_used_ms(&self) -> u64 {
        0
    }

    fn trim(&self, bytes: u64) -> u64 {
        crate::pager::trim_kept(bytes)
    }
}

/// Starts the host RAM controller: reads the machine's RAM once, takes
/// [`Config::auto`], says what it will do, registers the kept mip textures and
/// spawns the low-priority thread that steps it every sample period.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let Some(total) = memory_status().map(|m| m.ullTotalPhys) else {
            tracing::warn!("host RAM: the system reports no figures; AutoTrim does not start");
            return;
        };
        let cfg = Config::auto(total);
        BAND[0].store(cfg.low, Relaxed);
        BAND[1].store(cfg.high, Relaxed);
        let mb = |b: u64| b >> 20;
        tracing::info!(
            total_ram_mb = mb(total),
            tier = cfg.tier.name(),
            floor_mb = mb(cfg.floor),
            band_low_mb = mb(cfg.low),
            band_high_mb = mb(cfg.high),
            rate_mb_s = mb(cfg.rate_per_s),
            sample_ms = cfg.sample_ms,
            cooldown_ms = cfg.cooldown_ms,
            mode = if !cfg.enabled {
                "off"
            } else if cfg.dry_run {
                "dry run"
            } else {
                "on"
            },
            origin = if overrides().any { "override" } else { "auto" },
            "host RAM: AutoTrim keeps the process in a band, trimming the caches above it and under pressure"
        );
        if !cfg.enabled {
            return;
        }
        register(Arc::new(KeptMips));
        register(Arc::new(UploadSpares));
        register(Arc::new(ArenaKeep));
        let spawned = std::thread::Builder::new().name("larp-ram-trim".into()).spawn(move || run(cfg));
        if let Err(error) = spawned {
            tracing::warn!(%error, "host RAM: the AutoTrim thread did not start");
        }
    });
}

/// The AutoTrim thread: the lowest priority, a sample every period, a trend
/// line every ten minutes.
fn run(cfg: Config) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: sets the priority of this maintenance thread, the pseudo handle
    // of the calling thread always being valid; it only lowers its class, so
    // the sample never takes a core from the title or the host's threads.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
    }
    let log_all = env("LARP_RAM_AUTOTRIM_LOG").is_some_and(|v| v == "1");
    let mut controller = Controller::new(cfg);
    let mut last_trend = host::now_ms();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(cfg.sample_ms));
        // The menu may change it while the title runs; the environment wins.
        if !overrides().autotrim.unwrap_or_else(|| asked_enabled().unwrap_or(cfg.enabled)) {
            continue;
        }
        controller.set_dry_run(cfg.dry_run || ASKED_DRY_RUN.load(Relaxed));
        let now = host::now_ms();
        let Some(reading) = read(now) else { continue };
        let caches: Vec<Arc<dyn Cache>> =
            CACHES.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let plan = controller.step(reading, &caches);
        say(&plan, &reading, log_all);
        if now.saturating_sub(last_trend) >= TREND_MS {
            last_trend = now;
            tracing::info!("{}", controller.trend(&reading));
        }
    }
}

/// Says a step: every trim or pressure plan, and with `all` every decision.
fn say(plan: &Plan, r: &Reading, all: bool) {
    let mb = |b: u64| b >> 20;
    match plan.action {
        Action::Trim | Action::Pressure => tracing::info!(
            action = ?plan.action,
            requested_mb = mb(plan.requested),
            freed_mb = mb(plan.freed),
            private_mb = mb(r.private),
            avail_mb = mb(r.avail_phys),
            trimmed = ?plan.trimmed,
            "host RAM: the band trimmed the caches"
        ),
        _ if all => tracing::debug!(
            action = ?plan.action,
            requested_mb = mb(plan.requested),
            private_mb = mb(r.private),
            avail_mb = mb(r.avail_phys),
            "host RAM: the band was looked at"
        ),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    /// A cache that gives up exactly what it is asked, above its minimum.
    struct Fake {
        name: &'static str,
        bytes: AtomicU64,
        min: u64,
        cost: u32,
        used: u64,
        calls: AtomicU64,
    }

    impl Fake {
        fn new(name: &'static str, bytes: u64, min: u64) -> Arc<Fake> {
            Arc::new(Fake {
                name,
                bytes: AtomicU64::new(bytes),
                min,
                cost: 1,
                used: 0,
                calls: AtomicU64::new(0),
            })
        }

        fn held(&self) -> u64 {
            self.bytes.load(Relaxed)
        }

        fn calls(&self) -> u64 {
            self.calls.load(Relaxed)
        }

        fn regrow(&self, bytes: u64) {
            self.bytes.fetch_add(bytes, Relaxed);
        }
    }

    impl Cache for Fake {
        fn name(&self) -> &'static str {
            self.name
        }

        fn bytes(&self) -> u64 {
            self.bytes.load(Relaxed)
        }

        fn protected_min(&self) -> u64 {
            self.min
        }

        fn rebuild_cost(&self) -> u32 {
            self.cost
        }

        fn last_used_ms(&self) -> u64 {
            self.used
        }

        fn trim(&self, bytes: u64) -> u64 {
            self.calls.fetch_add(1, Relaxed);
            let held = self.bytes.load(Relaxed);
            let freed = bytes.min(held.saturating_sub(self.min));
            self.bytes.store(held - freed, Relaxed);
            freed
        }
    }

    fn cache(f: &Arc<Fake>) -> Arc<dyn Cache> {
        f.clone()
    }

    /// A band of 512..1024 MiB and a rate that does not bind, a machine with
    /// 16 GiB free and a commit well under its limit.
    fn config() -> Config {
        Config {
            enabled: true,
            dry_run: false,
            tier: RamTier::Balanced,
            floor: 1024 * MIB,
            low: 512 * MIB,
            high: 1024 * MIB,
            rate_per_s: 4096 * MIB,
            cooldown_ms: 0,
            sample_ms: 500,
        }
    }

    fn reading(now_ms: u64, private: u64) -> Reading {
        Reading {
            now_ms,
            total_ram: 32 << 30,
            avail_phys: 16 << 30,
            commit_limit: 64 << 30,
            commit_used: 8 << 30,
            working_set: private,
            private,
            page_faults: 0,
            paused: false,
        }
    }

    #[test]
    fn inside_the_band_nothing_is_trimmed() {
        let f = Fake::new("inside", 800 * MIB, 100 * MIB);
        let caches = [cache(&f)];
        let mut c = Controller::new(config());
        let plan = c.step(reading(500, 800 * MIB), &caches);
        assert_eq!(plan.action, Action::Hold);
        assert_eq!(plan.requested, 0);
        assert_eq!(f.calls(), 0);
        // Below the band the caches may grow: nothing is trimmed either.
        let plan = c.step(reading(1000, 100 * MIB), &caches);
        assert_eq!(plan.action, Action::Idle);
        assert_eq!(f.calls(), 0);
    }

    #[test]
    fn above_the_band_trims_toward_the_middle_not_the_minimum() {
        let f = Fake::new("above", 1600 * MIB, 100 * MIB);
        let caches = [cache(&f)];
        let mut c = Controller::new(config());
        let plan = c.step(reading(500, 1600 * MIB), &caches);
        assert_eq!(plan.action, Action::Trim);
        // The middle of 512..1024 MiB is 768: 1600 - 768 = 832 MiB asked.
        assert_eq!(plan.requested, 832 * MIB);
        assert_eq!(plan.freed, 832 * MIB);
        assert_eq!(f.held(), 768 * MIB);
        assert!(f.held() > f.min, "not trimmed to the minimum");
    }

    #[test]
    fn the_rate_limits_what_one_step_frees() {
        let f = Fake::new("rate", 4096 * MIB, 0);
        let caches = [cache(&f)];
        let mut cfg = config();
        cfg.rate_per_s = 64 * MIB;
        let mut c = Controller::new(cfg);
        // 500 ms at 64 MiB/s: 32 MiB.
        let plan = c.step(reading(500, 4096 * MIB), &caches);
        assert_eq!(plan.requested, 32 * MIB);
        assert_eq!(plan.freed, 32 * MIB);
        assert_eq!(f.calls(), 1);
    }

    #[test]
    fn the_cooldown_holds_the_next_step() {
        let f = Fake::new("cool", 4096 * MIB, 0);
        let caches = [cache(&f)];
        let mut cfg = config();
        cfg.cooldown_ms = 2000;
        let mut c = Controller::new(cfg);
        assert!(c.step(reading(500, 4096 * MIB), &caches).freed > 0);
        let plan = c.step(reading(1000, 4096 * MIB), &caches);
        assert_eq!(plan.action, Action::Hold);
        assert_eq!(plan.freed, 0);
        assert_eq!(f.calls(), 1);
        // Past the cooldown it trims again.
        assert!(c.step(reading(2500, 4096 * MIB), &caches).freed > 0);
    }

    #[test]
    fn a_cache_is_never_trimmed_below_its_minimum() {
        let f = Fake::new("minimum", 200 * MIB, 150 * MIB);
        let caches = [cache(&f)];
        let mut c = Controller::new(config());
        let plan = c.step(reading(500, 4000 * MIB), &caches);
        assert_eq!(plan.requested, 50 * MIB);
        assert_eq!(f.held(), 150 * MIB);
    }

    #[test]
    fn a_cache_that_regrows_is_protected_and_slows_then_decays() {
        let f = Fake::new("regret", 1600 * MIB, 100 * MIB);
        let caches = [cache(&f)];
        let mut c = Controller::new(config());
        let first = c.step(reading(500, 1600 * MIB), &caches);
        assert_eq!(first.freed, 832 * MIB);
        // It takes back half of what it gave up within the window: a regret.
        f.regrow(first.freed / 2 + MIB);
        let second = c.step(reading(1000, 1600 * MIB), &caches);
        assert_eq!(c.entries[0].regret, 1);
        assert_eq!(c.entries[0].slowed, 1);
        assert_eq!(c.entries[0].protected_extra, first.freed);
        assert!(second.requested < first.requested, "its trims are slowed");
        // A full window without a regret is clean; five minutes more decays it.
        c.step(reading(12_000, 800 * MIB), &caches);
        assert_eq!(c.entries[0].trimmed_at_ms, None);
        c.step(reading(312_000, 800 * MIB), &caches);
        assert_eq!(c.entries[0].slowed, 0);
        assert_eq!(c.entries[0].protected_extra, first.freed / 2);
    }

    #[test]
    fn a_small_machine_has_a_tighter_band_than_a_large_one() {
        assert_eq!(RamTier::of(8 << 30), RamTier::Strict);
        assert_eq!(RamTier::of(16 << 30), RamTier::Strict);
        assert_eq!(RamTier::of(24 << 30), RamTier::Balanced);
        assert_eq!(RamTier::of(64 << 30), RamTier::Relaxed);
        let small = Config::defaults(8 << 30);
        let large = Config::defaults(64 << 30);
        assert!(small.high - small.low < large.high - large.low);
        assert!(small.floor > large.floor);
        assert!(small.rate_per_s < large.rate_per_s);
    }

    #[test]
    fn a_dry_run_plans_but_trims_nothing() {
        let f = Fake::new("dry", 1600 * MIB, 100 * MIB);
        let caches = [cache(&f)];
        let mut cfg = config();
        cfg.dry_run = true;
        let mut c = Controller::new(cfg);
        let plan = c.step(reading(500, 1600 * MIB), &caches);
        assert_eq!(plan.action, Action::Trim);
        assert_eq!(plan.freed, 0);
        assert!(plan.requested > 0);
        assert_eq!(plan.trimmed, vec![("dry", plan.requested)]);
        assert_eq!(f.held(), 1600 * MIB);
        assert_eq!(f.calls(), 0);
    }

    #[test]
    fn a_critical_window_trims_nothing() {
        let f = Fake::new("paused", 4096 * MIB, 0);
        let caches = [cache(&f)];
        let mut c = Controller::new(config());
        let mut r = reading(500, 4096 * MIB);
        r.paused = true;
        let plan = c.step(r, &caches);
        assert_eq!(plan.action, Action::Hold);
        assert_eq!(plan.requested, 0);
        assert_eq!(f.calls(), 0);
    }

    #[test]
    fn system_pressure_trims_inside_the_band() {
        let f = Fake::new("pressed", 600 * MIB, 100 * MIB);
        let caches = [cache(&f)];
        let mut c = Controller::new(config());
        let mut r = reading(500, 800 * MIB);
        assert!(r.avail_phys > c.cfg.floor);
        // Inside the band by private bytes, but little physical RAM free.
        r.avail_phys = 768 * MIB;
        let plan = c.step(r, &caches);
        assert_eq!(plan.action, Action::Pressure);
        assert_eq!(plan.freed, 500 * MIB);
    }
}
