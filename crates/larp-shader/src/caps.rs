//! Centralized GPU hardware identity, execution wave capabilities, and
//! deterministic optimization capability policy.
//!
//! Hardware identity (`GpuIdentity`: PCI vendor and device IDs) and backend
//! runtime environment (`GraphicsRuntime`, `WaveCapabilities`) are kept
//! strictly separate from derived shader and runtime capabilities
//! (`GpuCapabilities`). Vendor and generation checks live here rather than
//! scattered across lowering or runtime modules.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::sync::RwLock;

/// PCI Vendor ID for Intel Corporation.
pub const VENDOR_INTEL: u32 = 0x8086;
/// PCI Vendor ID for NVIDIA Corporation.
pub const VENDOR_NVIDIA: u32 = 0x10de;
/// PCI Vendor ID for Advanced Micro Devices, Inc.
pub const VENDOR_AMD: u32 = 0x1002;

/// PCI Device ID for Intel Arc A770 (Alchemist / Xe-HPG / DG2-512, 16 GB).
pub const DEVICE_INTEL_ARC_A770: u32 = 0x56a0;

/// Intel discrete/integrated GPU microarchitecture classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntelGeneration {
    /// Xe-HPG / Alchemist (DG2: Arc A-series, including Arc A770 `0x56A0`).
    Alchemist,
    /// Xe2-HPG / Battlemage (BMG-G21: Arc B570/B580 and verified Xe2 IDs).
    Battlemage,
    /// Other or unverified Intel GPU families (never inferred as Battlemage).
    Other,
}

/// DG2 die variant of an Alchemist PCI ID, as the i915 driver's subplatform
/// bits classify it (`drivers/gpu/drm/i915/intel_device_info.c`).
///
/// The full ACM-G10 is the 512-EU (32 DSS x 16 EU/DSS) part that the Arc
/// A770 `0x56A0` belongs to; G11 and G12 are the smaller dies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntelDg2Variant {
    /// ACM-G10 (and the ATS-M150 workstation parts).
    G10,
    /// ACM-G11 (and the ATS-M75 workstation parts).
    G11,
    /// ACM-G12.
    G12,
}

/// Hardware PCI identity of the selected graphics adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GpuIdentity {
    pub vendor_id: u32,
    pub device_id: u32,
}

impl GpuIdentity {
    #[inline]
    pub const fn new(vendor_id: u32, device_id: u32) -> Self {
        Self {
            vendor_id,
            device_id,
        }
    }

    #[inline]
    pub const fn is_intel(self) -> bool {
        self.vendor_id == VENDOR_INTEL
    }

    #[inline]
    pub const fn is_nvidia(self) -> bool {
        self.vendor_id == VENDOR_NVIDIA
    }

    #[inline]
    pub const fn is_amd(self) -> bool {
        self.vendor_id == VENDOR_AMD
    }

    /// True specifically for Intel Arc A770 (`0x8086:0x56A0`).
    #[inline]
    pub const fn is_arc_a770(self) -> bool {
        self.vendor_id == VENDOR_INTEL && self.device_id == DEVICE_INTEL_ARC_A770
    }

    /// Classifies Intel device IDs without inferring generation from vendor ID alone.
    #[inline]
    pub const fn intel_generation(self) -> Option<IntelGeneration> {
        if self.vendor_id != VENDOR_INTEL {
            return None;
        }
        // Alchemist / Xe-HPG (DG2): the exact DG2 and ATS-M PCI IDs of the
        // i915 driver (`include/drm/intel/pciids.h`, INTEL_DG2_IDS and
        // INTEL_ATS_M_IDS): G10 0x5690-0x5692, 0x56A0-0x56A2, 0x56BE, 0x56BF;
        // G11 0x5693-0x5695, 0x56A5, 0x56A6, 0x56B0, 0x56B1, 0x56BA-0x56BD;
        // G12 0x5696, 0x5697, 0x56A3, 0x56A4, 0x56B2, 0x56B3; ATS-M (Arc Pro)
        // 0x56C0-0x56C2. 0x5698 is not a DG2 ID and stays unclassified.
        if matches!(
            self.device_id,
            0x5690..=0x5697
                | 0x56a0..=0x56a6
                | 0x56b0..=0x56b3
                | 0x56ba..=0x56bf
                | 0x56c0..=0x56c2
        ) {
            return Some(IntelGeneration::Alchemist);
        }
        // Battlemage / Xe2-HPG (BMG-G21): the kernel's INTEL_BMG_IDS list
        // (`include/drm/intel/pciids.h`) is the authority, not a range: it
        // does not contain 0xE215, so that ID must not enable Battlemage-only
        // optimizations.
        if matches!(
            self.device_id,
            0xe202
                | 0xe209
                | 0xe20b..=0xe20d
                | 0xe210..=0xe212
                | 0xe216
                | 0xe220..=0xe223
        ) {
            return Some(IntelGeneration::Battlemage);
        }
        Some(IntelGeneration::Other)
    }

    #[inline]
    pub const fn is_intel_alchemist(self) -> bool {
        matches!(self.intel_generation(), Some(IntelGeneration::Alchemist))
    }

    #[inline]
    pub const fn is_intel_battlemage(self) -> bool {
        matches!(self.intel_generation(), Some(IntelGeneration::Battlemage))
    }

    /// DG2 die variant for an Alchemist PCI ID, using the i915 driver's
    /// subplatform mapping (`intel_device_info.c`): G10 (with ATS-M150),
    /// G11 (with ATS-M75) or G12.
    pub const fn dg2_variant(self) -> Option<IntelDg2Variant> {
        if self.vendor_id != VENDOR_INTEL {
            return None;
        }
        match self.device_id {
            // G10: 0x5690-0x5692, 0x56A0-0x56A2, 0x56BE, 0x56BF, ATS-M150 0x56C0/0x56C2.
            0x5690..=0x5692 | 0x56a0..=0x56a2 | 0x56be | 0x56bf | 0x56c0 | 0x56c2 => {
                Some(IntelDg2Variant::G10)
            }
            // G11: 0x5693-0x5695, 0x56A5, 0x56A6, 0x56B0, 0x56B1, 0x56BA-0x56BD, ATS-M75 0x56C1.
            0x5693..=0x5695 | 0x56a5 | 0x56a6 | 0x56b0 | 0x56b1 | 0x56ba..=0x56bd | 0x56c1 => {
                Some(IntelDg2Variant::G11)
            }
            // G12: 0x5696, 0x5697, 0x56A3, 0x56A4, 0x56B2, 0x56B3.
            0x5696 | 0x5697 | 0x56a3 | 0x56a4 | 0x56b2 | 0x56b3 => Some(IntelDg2Variant::G12),
            _ => None,
        }
    }

    /// Human-readable architecture label for diagnostics and startup logs.
    pub const fn architecture_name(self) -> &'static str {
        match self.intel_generation() {
            Some(IntelGeneration::Alchemist) => match self.dg2_variant() {
                Some(IntelDg2Variant::G10) => "Intel Alchemist / Xe-HPG (DG2-G10)",
                Some(IntelDg2Variant::G11) => "Intel Alchemist / Xe-HPG (DG2-G11)",
                Some(IntelDg2Variant::G12) => "Intel Alchemist / Xe-HPG (DG2-G12)",
                None => "Intel Alchemist / Xe-HPG (DG2)",
            },
            Some(IntelGeneration::Battlemage) => "Intel Battlemage / Xe2-HPG",
            Some(IntelGeneration::Other) => "Intel Graphics (unclassified generation)",
            None if self.is_nvidia() => "NVIDIA Direct3D 12",
            None if self.is_amd() => "AMD Radeon Direct3D 12",
            None => "Generic Direct3D 12",
        }
    }
}

/// Active Direct3D 12 execution environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GraphicsRuntime {
    /// Native Windows Direct3D 12 runtime (e.g. Microsoft Agility SDK + WDDM driver).
    #[default]
    NativeWindowsD3d12,
    /// D3D12 translated over Wine / vkd3d-proton.
    WineVkd3dD3d12,
}

impl GraphicsRuntime {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NativeWindowsD3d12 => "windows-d3d12",
            Self::WineVkd3dD3d12 => "wine-vkd3d-d3d12",
        }
    }
}

/// Physical and selected wave/SIMD lane widths reported by `D3D12_FEATURE_D3D12_OPTIONS1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct WaveCapabilities {
    pub min_lanes: u32,
    pub max_lanes: u32,
    pub selected_lanes: u32,
}

impl WaveCapabilities {
    /// Selects the translation wave width while preserving physical min/max lane limits.
    pub const fn configure(min_lanes: u32, max_lanes: u32, requested: Option<u32>) -> Self {
        let selected_lanes = match requested {
            Some(n) if n >= min_lanes && n <= max_lanes && n.is_power_of_two() => n,
            _ if min_lanes != 0 && min_lanes <= 32 && max_lanes >= 32 => 32,
            _ => max_lanes,
        };
        Self {
            min_lanes,
            max_lanes,
            selected_lanes,
        }
    }

    /// True when the D3D12 device natively supports `[WaveSize(16)]` (Intel SIMD16).
    #[inline]
    pub const fn supports_wave16(self) -> bool {
        self.min_lanes != 0 && self.min_lanes <= 16 && self.max_lanes >= 16
    }

    /// True when the D3D12 device supports 32-lane waves (Intel SIMD32, NVIDIA, AMD).
    #[inline]
    pub const fn supports_wave32(self) -> bool {
        self.min_lanes != 0 && self.min_lanes <= 32 && self.max_lanes >= 32
    }

    /// True when pixel/vertex shaders can never execute with lanes 32..63.
    #[inline]
    pub const fn limited_to_wave32(self) -> bool {
        self.max_lanes == 32
    }
}

/// Centralized GPU optimization and shader-translation capability policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GpuCapabilities {
    pub intel: bool,
    pub heap_first_lane: bool,
    pub table_words: bool,
    pub masked_operands: bool,
    pub point_loads: bool,
    pub precise_fma: bool,
    pub native_f16_trunc: bool,
    pub offset_guard_base: bool,
    pub rcp_one_step: bool,
    pub native_max_min: bool,
    pub geometry_float_cuts: bool,
    pub mesh_alloc: bool,
    /// True when the GPU lacks hardware IEEE-754 FP64 (`f64`) shader operations
    /// (such as Intel Arc Alchemist / Xe-HPG `0x56A0`, where `ISA_TYPE_DF` is absent).
    pub no_double_precision: bool,
    /// True when the GPU lacks `AtomicInt64OnTypedResourceSupported` (`D3D12_OPTIONS9`,
    /// unsupported on Intel Arc Alchemist / Xe-HPG `0x56A0`).
    pub no_typed64_atomics: bool,
}

impl GpuCapabilities {
    /// Deterministically derives hardware optimization policy from `identity` and `runtime`.
    ///
    /// Rules for Intel Arc A770 (`0x8086:0x56A0`, Alchemist / Xe-HPG):
    /// - General verified Intel optimizations are enabled:
    ///   `heap_first_lane`, `table_words`, `masked_operands`, `point_loads`,
    ///   `precise_fma`, `native_f16_trunc`, `offset_guard_base`.
    /// - Battlemage-only optimizations are NEVER enabled on `0x56A0`:
    ///   `rcp_one_step`, `native_max_min`, `geometry_float_cuts`, `mesh_alloc`.
    /// - Alchemist silicon lacks hardware FP64 (`no_double_precision = true`) and
    ///   64-bit typed UAV atomics (`no_typed64_atomics = true`), preventing illegal
    ///   DXIL from entering `igc64.dll`.
    /// - Battlemage optimizations are enabled ONLY on verified Battlemage PCI IDs,
    ///   never inferred from `vendor_id == 0x8086` alone.
    pub const fn select(identity: GpuIdentity, runtime: GraphicsRuntime) -> Self {
        let intel = identity.is_intel();
        if intel {
            let battlemage = identity.is_intel_battlemage();
            return Self {
                intel: true,
                heap_first_lane: true,
                table_words: true,
                masked_operands: true,
                point_loads: true,
                precise_fma: true,
                native_f16_trunc: true,
                offset_guard_base: true,
                rcp_one_step: battlemage,
                native_max_min: battlemage,
                geometry_float_cuts: battlemage,
                mesh_alloc: battlemage,
                no_double_precision: !battlemage,
                no_typed64_atomics: !battlemage,
            };
        }

        let wine_vkd3d = matches!(runtime, GraphicsRuntime::WineVkd3dD3d12);
        Self {
            intel: false,
            heap_first_lane: identity.is_amd() && !wine_vkd3d,
            table_words: false,
            masked_operands: false,
            point_loads: wine_vkd3d && identity.is_nvidia(),
            precise_fma: false,
            native_f16_trunc: false,
            offset_guard_base: false,
            rcp_one_step: false,
            native_max_min: false,
            geometry_float_cuts: false,
            mesh_alloc: !identity.is_intel(),
            no_double_precision: false,
            no_typed64_atomics: false,
        }
    }

    /// Refines `no_double_precision` and `no_typed64_atomics` from live D3D12
    /// `CheckFeatureSupport` queries (`D3D12_OPTIONS` and `D3D12_OPTIONS9`).
    pub const fn with_d3d12_features(
        mut self,
        double_precision: Option<bool>,
        typed64_atomics: Option<bool>,
    ) -> Self {
        if let Some(dp) = double_precision {
            self.no_double_precision = !dp;
        }
        if let Some(t64) = typed64_atomics {
            self.no_typed64_atomics = !t64;
        }
        self
    }

    /// Names of enabled capability flags for structured startup observability.
    pub fn enabled_names(self) -> Vec<&'static str> {
        self.all_flags()
            .into_iter()
            .filter_map(|(name, on)| on.then_some(name))
            .collect()
    }

    /// Names of disabled capability flags for structured startup observability.
    pub fn disabled_names(self) -> Vec<&'static str> {
        self.all_flags()
            .into_iter()
            .filter_map(|(name, on)| (!on).then_some(name))
            .collect()
    }

    /// Canonical fixed-width byte encoding for shader and manifest cache keys.
    pub const fn to_cache_bytes(self) -> [u8; 14] {
        [
            self.intel as u8,
            self.heap_first_lane as u8,
            self.table_words as u8,
            self.masked_operands as u8,
            self.point_loads as u8,
            self.precise_fma as u8,
            self.native_f16_trunc as u8,
            self.offset_guard_base as u8,
            self.rcp_one_step as u8,
            self.native_max_min as u8,
            self.geometry_float_cuts as u8,
            self.mesh_alloc as u8,
            self.no_double_precision as u8,
            self.no_typed64_atomics as u8,
        ]
    }

    const fn all_flags(self) -> [(&'static str, bool); 13] {
        [
            ("heap_first_lane", self.heap_first_lane),
            ("table_words", self.table_words),
            ("masked_operands", self.masked_operands),
            ("point_loads", self.point_loads),
            ("precise_fma", self.precise_fma),
            ("native_f16_trunc", self.native_f16_trunc),
            ("offset_guard_base", self.offset_guard_base),
            ("rcp_one_step", self.rcp_one_step),
            ("native_max_min", self.native_max_min),
            ("geometry_float_cuts", self.geometry_float_cuts),
            ("mesh_alloc", self.mesh_alloc),
            ("no_double_precision", self.no_double_precision),
            ("no_typed64_atomics", self.no_typed64_atomics),
        ]
    }
}

/// Complete active host profile installed once when the D3D12 host device is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HostGpuProfile {
    pub identity: GpuIdentity,
    pub runtime: GraphicsRuntime,
    pub waves: WaveCapabilities,
    pub capabilities: GpuCapabilities,
}

static HOST_PROFILE: RwLock<Option<HostGpuProfile>> = RwLock::new(None);

thread_local! {
    static TEST_PROFILE: Cell<Option<HostGpuProfile>> = const { Cell::new(None) };
}

/// Installs the selected host GPU profile once before worker threads or cache keys run.
pub fn set_host_profile(profile: HostGpuProfile) {
    *HOST_PROFILE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(profile);
}

/// Returns the active host GPU profile if a device or test override is configured.
pub fn host_profile() -> Option<HostGpuProfile> {
    if let Some(override_profile) = TEST_PROFILE.with(Cell::get) {
        return Some(override_profile);
    }
    *HOST_PROFILE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Returns the active `GpuCapabilities`, or `Default` when no host device is active yet.
pub fn host_capabilities() -> GpuCapabilities {
    host_profile().map_or_else(GpuCapabilities::default, |p| p.capabilities)
}

/// Returns the active `GpuIdentity`, if configured.
pub fn host_identity() -> Option<GpuIdentity> {
    host_profile().map(|p| p.identity)
}

/// Returns the active `WaveCapabilities`, or `Default` when unknown.
pub fn host_wave_capabilities() -> WaveCapabilities {
    host_profile().map_or_else(WaveCapabilities::default, |p| p.waves)
}

/// Runs `f` with a thread-local `HostGpuProfile` override (unwind-safe for parallel tests).
pub fn with_host_profile<R>(profile: HostGpuProfile, f: impl FnOnce() -> R) -> R {
    crate::with_translation_setting(&TEST_PROFILE, Some(profile), f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_a770_is_identified_as_alchemist_and_excludes_battlemage() {
        let a770 = GpuIdentity::new(VENDOR_INTEL, DEVICE_INTEL_ARC_A770);
        assert!(a770.is_intel());
        assert!(a770.is_arc_a770());
        assert!(a770.is_intel_alchemist());
        assert!(!a770.is_intel_battlemage());
        assert_eq!(a770.intel_generation(), Some(IntelGeneration::Alchemist));
        assert!(!a770.is_nvidia());
        assert!(!a770.is_amd());

        for runtime in [
            GraphicsRuntime::NativeWindowsD3d12,
            GraphicsRuntime::WineVkd3dD3d12,
        ] {
            let caps = GpuCapabilities::select(a770, runtime);
            assert!(caps.intel);
            // Verified general Intel optimizations must be enabled on A770:
            assert!(caps.heap_first_lane);
            assert!(caps.table_words);
            assert!(caps.masked_operands);
            assert!(caps.point_loads);
            assert!(caps.precise_fma);
            assert!(caps.native_f16_trunc);
            assert!(caps.offset_guard_base);
            // Battlemage-only optimizations must NEVER be enabled on 0x56A0:
            assert!(!caps.rcp_one_step);
            assert!(!caps.native_max_min);
            assert!(!caps.geometry_float_cuts);
            assert!(!caps.mesh_alloc);
            assert!(caps.no_double_precision);
            assert!(caps.no_typed64_atomics);
        }
    }

    #[test]
    fn battlemage_capabilities_never_inferred_from_vendor_id_alone() {
        // Unknown / Lunar Lake / non-Battlemage Intel device IDs:
        for dev in [0x0000, 0x46a6, 0x64a0, 0x7d55, 0x9999] {
            let id = GpuIdentity::new(VENDOR_INTEL, dev);
            assert!(
                !id.is_intel_battlemage(),
                "device {dev:#x} must not be Battlemage"
            );
            let caps = GpuCapabilities::select(id, GraphicsRuntime::NativeWindowsD3d12);
            assert!(caps.intel);
            assert!(!caps.rcp_one_step);
            assert!(!caps.native_max_min);
            assert!(!caps.geometry_float_cuts);
            assert!(!caps.mesh_alloc);
        }

        // Verified Battlemage IDs (e.g. Arc B570 0xe20c, B580 0xe20b):
        for dev in [0xe20b, 0xe20c, 0xe223] {
            let id = GpuIdentity::new(VENDOR_INTEL, dev);
            assert!(id.is_intel_battlemage());
            assert!(!id.is_intel_alchemist());
            let caps = GpuCapabilities::select(id, GraphicsRuntime::NativeWindowsD3d12);
            assert!(caps.rcp_one_step);
            assert!(caps.native_max_min);
            assert!(caps.geometry_float_cuts);
            assert!(caps.mesh_alloc);
        }
    }

    #[test]
    fn non_intel_vendors_preserve_baseline_capabilities() {
        let nv = GpuIdentity::new(VENDOR_NVIDIA, 0x2484);
        let nv_win = GpuCapabilities::select(nv, GraphicsRuntime::NativeWindowsD3d12);
        assert!(!nv_win.intel);
        assert!(!nv_win.heap_first_lane);
        assert!(!nv_win.point_loads);
        assert!(!nv_win.masked_operands);
        assert!(nv_win.mesh_alloc);

        let amd = GpuIdentity::new(VENDOR_AMD, 0x744c);
        let amd_win = GpuCapabilities::select(amd, GraphicsRuntime::NativeWindowsD3d12);
        assert!(!amd_win.intel);
        assert!(amd_win.heap_first_lane);
        assert!(!amd_win.masked_operands);
        assert!(amd_win.mesh_alloc);
    }

    #[test]
    fn wave_capabilities_distinguish_intel_simd16_simd32_from_fixed_wave32_and_wave64() {
        // Intel Arc A770 supports SIMD16 and SIMD32 (typically 16..=32 or 8..=32).
        let a770_waves = WaveCapabilities::configure(16, 32, None);
        assert_eq!(a770_waves.selected_lanes, 32);
        assert!(a770_waves.supports_wave16());
        assert!(a770_waves.supports_wave32());
        assert!(a770_waves.limited_to_wave32());

        // NVIDIA fixed Wave32: does NOT support Wave16.
        let nv_waves = WaveCapabilities::configure(32, 32, None);
        assert!(!nv_waves.supports_wave16());
        assert!(nv_waves.supports_wave32());
        assert!(nv_waves.limited_to_wave32());

        // AMD RDNA Wave32..Wave64: does NOT support Wave16, not limited to Wave32.
        let amd_waves = WaveCapabilities::configure(32, 64, None);
        assert!(!amd_waves.supports_wave16());
        assert!(amd_waves.supports_wave32());
        assert!(!amd_waves.limited_to_wave32());
    }

    #[test]
    fn cache_encoding_changes_with_every_capability_bit() {
        let a770 = GpuCapabilities::select(
            GpuIdentity::new(VENDOR_INTEL, DEVICE_INTEL_ARC_A770),
            GraphicsRuntime::NativeWindowsD3d12,
        );
        let b570 = GpuCapabilities::select(
            GpuIdentity::new(VENDOR_INTEL, 0xe20c),
            GraphicsRuntime::NativeWindowsD3d12,
        );
        let nv = GpuCapabilities::select(
            GpuIdentity::new(VENDOR_NVIDIA, 0x2484),
            GraphicsRuntime::NativeWindowsD3d12,
        );
        assert_ne!(a770.to_cache_bytes(), b570.to_cache_bytes());
        assert_ne!(a770.to_cache_bytes(), nv.to_cache_bytes());
    }

    /// The DG2 and ATS-M PCI IDs of the i915 driver
    /// (`include/drm/intel/pciids.h`) must classify as Alchemist with the
    /// die variant the kernel's subplatform bits assign them.
    #[test]
    fn alchemist_pci_ids_follow_the_i915_dg2_and_ats_m_lists() {
        let g10 = [
            0x5690u32, 0x5691, 0x5692, 0x56a0, 0x56a1, 0x56a2, 0x56be, 0x56bf, 0x56c0, 0x56c2,
        ];
        let g11 = [
            0x5693u32, 0x5694, 0x5695, 0x56a5, 0x56a6, 0x56b0, 0x56b1, 0x56ba, 0x56bb, 0x56bc,
            0x56bd, 0x56c1,
        ];
        let g12 = [0x5696u32, 0x5697, 0x56a3, 0x56a4, 0x56b2, 0x56b3];
        for (variant, ids) in [
            (IntelDg2Variant::G10, &g10[..]),
            (IntelDg2Variant::G11, &g11[..]),
            (IntelDg2Variant::G12, &g12[..]),
        ] {
            for &id in ids {
                let gpu = GpuIdentity::new(VENDOR_INTEL, id);
                assert!(gpu.is_intel_alchemist(), "{id:#x} must be Alchemist");
                assert_eq!(gpu.dg2_variant(), Some(variant), "{id:#x}");
            }
        }
        let a770 = GpuIdentity::new(VENDOR_INTEL, DEVICE_INTEL_ARC_A770);
        assert_eq!(a770.dg2_variant(), Some(IntelDg2Variant::G10));
        assert_eq!(a770.architecture_name(), "Intel Alchemist / Xe-HPG (DG2-G10)");
        // 0x5698 is not in the kernel's DG2 list.
        let unknown = GpuIdentity::new(VENDOR_INTEL, 0x5698);
        assert!(!unknown.is_intel_alchemist());
        assert_eq!(unknown.dg2_variant(), None);
    }

    /// Battlemage is the kernel's exact `INTEL_BMG_IDS` list; an ID it does
    /// not list must never enable Battlemage-only optimizations.
    #[test]
    fn battlemage_ids_follow_the_kernel_bmg_list() {
        for id in [
            0xe202u32, 0xe209, 0xe20b, 0xe20c, 0xe20d, 0xe210, 0xe211, 0xe212, 0xe216, 0xe220, 0xe221,
            0xe222, 0xe223,
        ] {
            assert!(
                GpuIdentity::new(VENDOR_INTEL, id).is_intel_battlemage(),
                "{id:#x} is in INTEL_BMG_IDS"
            );
        }
        assert!(!GpuIdentity::new(VENDOR_INTEL, 0xe215).is_intel_battlemage());
    }
}
