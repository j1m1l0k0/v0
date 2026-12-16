//! The card's and the processors' temperatures, for the performance panel.
//!
//! The card's comes from Windows itself: [`d3dkmt`] asks the display driver
//! through `D3DKMTQueryAdapterInfo`, the same query the Task Manager makes,
//! so it needs no vendor library and reads alike on NVIDIA, AMD and Intel
//! (what a driver does not report is simply absent). The processors' comes
//! from the ACPI thermal zones through PDH ([`pdh`]).
//!
//! [`start`] runs one sampler thread while the performance overlay is shown
//! (`crate::overlay::perf`), once a second by default (`LARP_THERMAL_MS`),
//! which publishes its last reading for [`fresh`]. Nothing here touches the
//! card's memory, heaps, caches or shaders.

#[cfg(windows)]
mod d3dkmt;
#[cfg(windows)]
mod pdh;
mod provider;
mod publish;

pub use provider::{Reading, Source, ThermalSnapshot};

use std::sync::OnceLock;
use std::time::Duration;

/// Starts the sampler thread, if it is not running already: the performance
/// overlay calls this when it is first shown.
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        if let Err(error) = std::thread::Builder::new().name("larp-thermal".into()).spawn(sample) {
            tracing::warn!(%error, "thermal: no sampler thread");
        }
    });
}

/// The last readings, while they are recent: a reading that stopped coming
/// (the card was lost, the driver refused) is not left standing.
pub fn fresh() -> Option<ThermalSnapshot> {
    publish::snapshot().filter(|s| s.at.elapsed() < Duration::from_secs(10))
}

/// The card's name, as its adapter gives it, read once.
pub fn gpu_name() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        let desc = crate::host::host()?.nr_adapter()?;
        let text = String::from_utf16_lossy(&desc.Description);
        let text = text.trim_end_matches('\0').trim().to_owned();
        Some(text).filter(|text| !text.is_empty())
    })
    .as_deref()
}

/// The processor's name from the registry, read once.
pub fn cpu_name() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        crate::dlss::registry_text(
            "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
            "ProcessorNameString",
        )
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
    })
    .as_deref()
}

/// The card's dedicated memory in bytes, from its adapter, read once: the
/// capacity the driver reports (7956 MiB on an 8 GB RTX 4060 Laptop, which
/// reserves part of the nominal 8 GiB). Not the WDDM budget, which moves
/// with what else runs.
pub fn gpu_memory_bytes() -> Option<u64> {
    static BYTES: OnceLock<Option<u64>> = OnceLock::new();
    *BYTES.get_or_init(|| {
        let bytes = u64::try_from(crate::host::host()?.nr_adapter()?.DedicatedVideoMemory).ok()?;
        (bytes > 0).then_some(bytes)
    })
}

/// The card's dedicated memory in whole GiB, rounded to nearest, from its
/// adapter, read once: the figure a card is named by (16 GB for an A770,
/// 8 GB for an RTX 4060).
pub fn gpu_memory_gib() -> Option<u64> {
    gpu_memory_bytes().map(|bytes| (bytes + (1 << 29)) / (1 << 30))
}

/// How often the sensors are read.
fn interval() -> Duration {
    static INTERVAL: OnceLock<Duration> = OnceLock::new();
    *INTERVAL.get_or_init(|| {
        let ms =
            std::env::var("LARP_THERMAL_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1000u64);
        Duration::from_millis(ms.clamp(250, 5000))
    })
}

#[cfg(windows)]
fn sample() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    // SAFETY: lowers this maintenance thread's priority, so a sensor read
    // never preempts the title's or the card's threads.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let mut gpu = d3dkmt::D3dkmt::new();
    let mut cpu = pdh::Pdh::new();
    loop {
        let gpu_reading = gpu.read();
        let cpu_reading = cpu.read();
        let any = gpu_reading.is_some() || cpu_reading.is_some();
        publish::store(ThermalSnapshot {
            gpu: gpu_reading,
            cpu: cpu_reading,
            gpu_source: gpu_reading.map(|_| Source::D3dkmt),
            cpu_source: cpu_reading.map(|_| Source::Pdh),
            at: std::time::Instant::now(),
        });
        // Nothing to read yet: retry rarely rather than every second.
        std::thread::sleep(if any { interval() } else { Duration::from_secs(5) });
    }
}

#[cfg(not(windows))]
fn sample() {}
