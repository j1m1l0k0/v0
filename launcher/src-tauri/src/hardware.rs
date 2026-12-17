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
    pub logical_cores: usize,
    pub os: String,
    pub driver: Option<String>,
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
                logical_cores: 8,
                os: "Windows".into(),
                driver: None,
            };
            let json = serde_json::to_value(hardware).unwrap();
            assert_eq!(json["gpu"].as_str(), name);
            assert_eq!(json["vendorId"].as_u64(), vendor.map(u64::from));
        }
    }
}
