use std::sync::OnceLock;

use serde::Serialize;

pub(crate) use crate::platform::detect;
pub(crate) use detect as for_diagnostics;

/// True when the primary adapter is Intel's. NVIDIA-only features (DLSS,
/// Streamline, MFG-Unlocker, Neural Rendering, the driver shader profile) are
/// unavailable there, so the launcher must neither offer nor honour them,
/// whatever a saved config or runtime folder says. Detected once per process:
/// the adapter a game runs on cannot change while the launcher runs.
pub(crate) fn intel() -> bool {
    static INTEL: OnceLock<bool> = OnceLock::new();
    *INTEL.get_or_init(|| detect().vendor_id == Some(0x8086))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub gpu: Option<String>,
    pub vendor_id: Option<u32>,
    pub vram_bytes: Option<usize>,
    pub ram_bytes: Option<usize>,
    pub logical_cores: usize,
    pub os: String,
    pub driver: Option<String>,
}

/// The CPU, memory and GPU facts the diagnostics report prints beyond the
/// one-line [`Hardware`] summary the UI shows. Gathered on demand: a report
/// is rare, so the probes (registry reads, DXGI enumeration) may run then.
#[derive(Clone, Debug, Default)]
pub(crate) struct Resources {
    pub cpu: Option<String>,
    pub physical_cores: Option<usize>,
    pub arch: Option<String>,
    pub ram_total: Option<u64>,
    pub ram_available: Option<u64>,
    pub commit_limit: Option<u64>,
    pub commit_available: Option<u64>,
    pub memory_load: Option<u32>,
    /// The configured pagefile entries as the registry stores them.
    pub pagefile: Option<String>,
    pub gpu_device_id: Option<u32>,
    pub gpu_shared_bytes: Option<u64>,
}

pub(crate) use crate::platform::system_resources;

/// What `hardware_info` returns: the facts, flat as before, plus the
/// conservative profile they justify ([`crate::profile`]).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareInfo {
    #[serde(flatten)]
    pub hardware: Hardware,
    pub recommended: crate::profile::Profile,
}

pub(crate) fn info() -> HardwareInfo {
    let hardware = detect();
    let recommended = crate::profile::recommend(
        hardware.vram_bytes,
        hardware.ram_bytes,
        hardware.logical_cores,
        hardware.vendor_id,
    );
    HardwareInfo { hardware, recommended }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neural_rendering_receives_the_adapter_name_and_pci_vendor_even_without_a_driver_version() {
        for (name, vendor) in [
            (Some("NVIDIA GeForce RTX 2060"), Some(0x10de)),
            (Some("NVIDIA GeForce RTX 3070 Laptop GPU"), Some(0x10de)),
            (Some("NVIDIA GeForce RTX 4090 D"), Some(0x10de)),
            (Some("NVIDIA GeForce RTX 5070 Ti"), Some(0x10de)),
            (Some("NVIDIA GeForce GTX 1660"), Some(0x10de)),
            (Some("AMD Radeon RX 7900 XTX"), Some(0x1002)),
            (None, None),
        ] {
            let hardware = Hardware {
                gpu: name.map(str::to_owned),
                vendor_id: vendor,
                vram_bytes: None,
                ram_bytes: None,
                logical_cores: 8,
                os: "Windows".into(),
                driver: None,
            };
            let json = serde_json::to_value(hardware).unwrap();
            assert_eq!(json["gpu"].as_str(), name);
            assert_eq!(json["vendorId"].as_u64(), vendor.map(u64::from));
        }
    }

    #[test]
    fn the_flat_payload_carries_the_recommended_profile() {
        let hardware = Hardware {
            gpu: Some("NVIDIA GeForce RTX 4090".into()),
            vendor_id: Some(0x10de),
            vram_bytes: Some(24 << 30),
            ram_bytes: Some(64 << 30),
            logical_cores: 32,
            os: "Windows".into(),
            driver: None,
        };
        let recommended = crate::profile::recommend(
            hardware.vram_bytes,
            hardware.ram_bytes,
            hardware.logical_cores,
            hardware.vendor_id,
        );
        let json = serde_json::to_value(HardwareInfo { hardware, recommended }).unwrap();
        assert_eq!(json["vendorId"].as_u64(), Some(0x10de));
        assert_eq!(json["recommended"]["upscaler"].as_str(), Some("dlss"));
        assert_eq!(json["recommended"]["console"].as_str(), Some("series-x"));
    }
}
