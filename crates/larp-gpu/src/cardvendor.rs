//! The card's maker, read once from the adapter, for the few decisions that
//! are the driver's or the card's: NVIDIA's static sampler order, the
//! driver's shader cache trim, and which upscaler a run that asked for none
//! tries first (XeSS on Intel, where it runs on the XMX units).

/// A card's maker, from its PCI vendor id (`DXGI_ADAPTER_DESC1.VendorId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    /// Microsoft's adapter (the WARP software device).
    Microsoft,
    /// Any other id, kept as read.
    Other(u32),
}

impl GpuVendor {
    /// The maker of the adapter with `vendor_id`.
    pub(crate) fn from_pci(vendor_id: u32) -> Self {
        match vendor_id {
            0x10de => Self::Nvidia,
            0x1002 => Self::Amd,
            0x8086 => Self::Intel,
            0x1414 => Self::Microsoft,
            other => Self::Other(other),
        }
    }

    /// The maker's name, for log lines.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
            Self::Microsoft => "Microsoft",
            Self::Other(_) => "other",
        }
    }

    /// Whether the card is NVIDIA's.
    pub(crate) fn is_nvidia(self) -> bool {
        self == Self::Nvidia
    }

    /// Whether the card is Intel's.
    pub(crate) fn is_intel(self) -> bool {
        self == Self::Intel
    }

    /// Whether the card is AMD's.
    pub(crate) fn is_amd(self) -> bool {
        self == Self::Amd
    }
}

#[cfg(test)]
mod tests {
    use super::GpuVendor;

    #[test]
    fn makers_come_from_the_pci_ids() {
        assert_eq!(GpuVendor::from_pci(0x10de), GpuVendor::Nvidia);
        assert_eq!(GpuVendor::from_pci(0x1002), GpuVendor::Amd);
        assert_eq!(GpuVendor::from_pci(0x8086), GpuVendor::Intel);
        assert_eq!(GpuVendor::from_pci(0x1414), GpuVendor::Microsoft);
        assert_eq!(GpuVendor::from_pci(0x1234), GpuVendor::Other(0x1234));
    }

    #[test]
    fn each_maker_answers_only_for_itself() {
        let arc = GpuVendor::from_pci(0x8086);
        assert!(arc.is_intel());
        assert!(!arc.is_nvidia());
        assert_eq!(arc.name(), "Intel");
        let rtx = GpuVendor::from_pci(0x10de);
        assert!(rtx.is_nvidia());
        assert!(!rtx.is_intel());
        assert_eq!(rtx.name(), "NVIDIA");
        assert_eq!(GpuVendor::Other(7).name(), "other");
    }
}
