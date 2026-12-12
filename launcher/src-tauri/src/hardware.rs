use serde::Serialize;

/// Intel GPU architecture generation, from its PCI device id. The ranges
/// follow Intel's `GameTechDev/gpudetect` classification (the same ones
/// `crates/larp-gpu`'s `IntelGeneration` uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum IntelGeneration {
    /// Xe-HPG discrete Arc A-series (DG2 / Alchemist: `0x5690..=0x56CF`, e.g. A770 `0x56A0`).
    Alchemist,
    /// Xe2-HPG discrete Arc B-series (BMG / Battlemage: `0xE202..=0xE21F`).
    Battlemage,
    /// Xe-LPG / Xe2-LPG integrated (Meteor Lake `0x7D40..=0x7DD5`, Lunar Lake `0x64A0..=0x64BF`).
    IntegratedXeLpg,
    /// Older integrated UHD / Iris Xe (`0x4680..=0x46FF`, `0x9A40..=0x9A7F`, `0xA780..=0xA7AF`).
    IntegratedLegacy,
    /// Unlisted Intel PCI device id.
    Unknown,
}

impl IntelGeneration {
    pub fn from_device_id(device_id: u32) -> Self {
        match device_id {
            0x5690..=0x56CF => Self::Alchemist,
            0xE202..=0xE21F => Self::Battlemage,
            0x7D40..=0x7DD5 | 0x64A0..=0x64BF => Self::IntegratedXeLpg,
            0x4680..=0x46FF | 0x9A40..=0x9A7F | 0xA780..=0xA7AF => Self::IntegratedLegacy,
            _ => Self::Unknown,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Alchemist => "Xe-HPG (Alchemist)",
            Self::Battlemage => "Xe2-HPG (Battlemage)",
            Self::IntegratedXeLpg => "Xe-LPG",
            Self::IntegratedLegacy => "Iris Xe / UHD",
            Self::Unknown => "Unknown ID",
        }
    }

    pub fn is_discrete_arc(self) -> bool {
        matches!(self, Self::Alchemist | Self::Battlemage)
    }

    pub fn is_known_igpu(self) -> bool {
        matches!(self, Self::IntegratedXeLpg | Self::IntegratedLegacy)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub gpu: Option<String>,
    vram_bytes: Option<usize>,
    /// The adapter's PCI vendor id (0x10de NVIDIA, 0x1002 AMD, 0x8086 Intel).
    pub vendor: Option<u32>,
    /// The adapter's PCI device id.
    pub device_id: Option<u32>,
    /// For an Intel adapter, the generation its device id names.
    pub intel_generation: Option<IntelGeneration>,
    logical_cores: usize,
    os: String,
}

impl Hardware {
    /// Whether the adapter is NVIDIA's: its PCI vendor id when known, else its name.
    pub fn is_nvidia(&self) -> bool {
        self.vendor.map_or_else(
            || self.gpu_name_matches(&["nvidia"]),
            |vendor| vendor == 0x10de,
        )
    }

    /// Whether the adapter is Intel's: its PCI vendor id when known, else its name.
    pub fn is_intel(&self) -> bool {
        self.vendor.map_or_else(
            || self.gpu_name_matches(&["intel", "arc"]),
            |vendor| vendor == 0x8086,
        )
    }

    fn gpu_name_matches(&self, needles: &[&str]) -> bool {
        self.gpu.as_deref().is_some_and(|gpu| {
            let gpu = gpu.to_ascii_lowercase();
            needles.iter().any(|needle| gpu.contains(needle))
        })
    }
}

#[cfg(windows)]
pub fn detect() -> Hardware {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
                DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6,
            },
            System::SystemInformation::OSVERSIONINFOW,
        },
        core::Interface,
    };

    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // DXGI fills the adapter descriptor and ntdll fills the sized version structure.
    let adapter = unsafe {
        CreateDXGIFactory1::<IDXGIFactory1>()
            .ok()
            .and_then(|factory| {
                let preferred = factory.cast::<IDXGIFactory6>().ok();
                (0..)
                    .map_while(|index| {
                        preferred
                            .as_ref()
                            .map_or_else(
                                || factory.EnumAdapters1(index),
                                |factory| {
                                    factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                                        index,
                                        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                    )
                                },
                            )
                            .ok()
                    })
                    .filter_map(|adapter| adapter.GetDesc1().ok())
                    .find(|desc| desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            })
    };
    let os = if unsafe { RtlGetVersion(&mut version) }.is_ok() {
        let name = if version.dwBuildNumber >= 22000 {
            "Windows 11"
        } else {
            "Windows"
        };
        format!(
            "{name} · {}.{}.{}",
            version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
        )
    } else {
        "Windows".into()
    };
    let vendor = adapter.as_ref().map(|desc| desc.VendorId);
    let device_id = adapter.as_ref().map(|desc| desc.DeviceId);
    Hardware {
        gpu: adapter.as_ref().map(|desc| {
            String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_owned()
        }),
        vram_bytes: adapter.as_ref().map(|desc| desc.DedicatedVideoMemory),
        vendor,
        device_id,
        intel_generation: match (vendor, device_id) {
            (Some(0x8086), Some(id)) => Some(IntelGeneration::from_device_id(id)),
            _ => None,
        },
        logical_cores: std::thread::available_parallelism().map_or(1, usize::from),
        os,
    }
}

#[cfg(not(windows))]
pub fn detect() -> Hardware {
    Hardware {
        gpu: None,
        vram_bytes: None,
        vendor: None,
        device_id: None,
        intel_generation: None,
        logical_cores: std::thread::available_parallelism().map_or(1, usize::from),
        os: std::env::consts::OS.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_generations_follow_device_ids() {
        // Arc A770, and the edges of the DG2 range.
        assert_eq!(IntelGeneration::from_device_id(0x56A0), IntelGeneration::Alchemist);
        assert_eq!(IntelGeneration::from_device_id(0x5690), IntelGeneration::Alchemist);
        assert_eq!(IntelGeneration::from_device_id(0x56CF), IntelGeneration::Alchemist);
        // Arc B-series (Battlemage), Meteor Lake and 11th-gen Iris Xe.
        assert_eq!(IntelGeneration::from_device_id(0xE20B), IntelGeneration::Battlemage);
        assert_eq!(IntelGeneration::from_device_id(0x7D55), IntelGeneration::IntegratedXeLpg);
        assert_eq!(IntelGeneration::from_device_id(0x9A49), IntelGeneration::IntegratedLegacy);
        assert_eq!(IntelGeneration::from_device_id(0x1234), IntelGeneration::Unknown);
        assert!(IntelGeneration::Alchemist.is_discrete_arc());
        assert!(IntelGeneration::Battlemage.is_discrete_arc());
        assert!(!IntelGeneration::IntegratedLegacy.is_discrete_arc());
        assert!(IntelGeneration::IntegratedLegacy.is_known_igpu());
    }

    #[test]
    fn vendor_id_wins_over_the_adapter_name() {
        let named_nvidia_but_intel = Hardware {
            gpu: Some("NVIDIA GeForce RTX 4070".into()),
            vram_bytes: Some(16 << 30),
            vendor: Some(0x8086),
            device_id: Some(0x56A0),
            intel_generation: Some(IntelGeneration::Alchemist),
            logical_cores: 8,
            os: "Windows".into(),
        };
        assert!(named_nvidia_but_intel.is_intel());
        assert!(!named_nvidia_but_intel.is_nvidia());

        // Without a vendor id the name is the fallback.
        let unknown_vendor = Hardware { vendor: None, ..named_nvidia_but_intel };
        assert!(unknown_vendor.is_nvidia());
        assert!(!unknown_vendor.is_intel());
    }
}
