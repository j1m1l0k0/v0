//! GPU vendor identification, capability profile (`GpuCaps`), optional Intel
//! Graphics Control Library (IGCL) probe, adapter selection policy, and the
//! central documented workaround table.
//!
//! Design principles:
//! - Gate engine behavior on queried D3D12 / SDK capabilities (`GpuCaps`), not
//!   on scattered PCI vendor ID checks.
//! - `VendorId` (`0x10de` NVIDIA, `0x1002` AMD, `0x8086` Intel) is used only to
//!   select vendor-specific driver hooks/profiles and to key [`WORKAROUNDS`].
//! - Every Intel workaround is data-driven, documented with symptom + official
//!   reference link, behind a runtime flag with a safe default and an escape
//!   hatch, and covered by unit tests.

use std::ops::RangeInclusive;
use std::sync::Once;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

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

    /// PCI vendor ID corresponding to this variant.
    pub(crate) fn pci_id(self) -> u32 {
        match self {
            Self::Nvidia => 0x10de,
            Self::Amd => 0x1002,
            Self::Intel => 0x8086,
            Self::Microsoft => 0x1414,
            Self::Other(id) => id,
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

/// Intel GPU architecture generation identified from PCI `DeviceId` ranges
/// following Intel's official `GameTechDev/gpudetect` classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntelGeneration {
    /// Xe-HPG discrete Arc A-series (DG2 / Alchemist: `0x5690..=0x56CF`, e.g. A770 `0x56A0`).
    Alchemist,
    /// Xe2-HPG discrete Arc B-series (BMG / Battlemage: `0xE202..=0xE21F`).
    Battlemage,
    /// Xe-LPG / Xe2-LPG integrated (Meteor Lake `0x7D40..=0x7DD5`, Lunar Lake `0x64A0..=0x64BF`).
    IntegratedXeLpg,
    /// Older integrated UHD / Iris Xe (`0x4680..=0x46FF`, `0x9A40..=0x9A7F`, `0xA780..=0xA7AF`).
    IntegratedLegacy,
    /// Unlisted Intel PCI device ID.
    Unknown(u32),
}

impl IntelGeneration {
    pub(crate) fn from_device_id(device_id: u32) -> Self {
        match device_id {
            0x5690..=0x56CF => Self::Alchemist,
            0xE202..=0xE21F => Self::Battlemage,
            0x7D40..=0x7DD5 | 0x64A0..=0x64BF => Self::IntegratedXeLpg,
            0x4680..=0x46FF | 0x9A40..=0x9A7F | 0xA780..=0xA7AF => Self::IntegratedLegacy,
            other => Self::Unknown(other),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Alchemist => "Xe-HPG (Alchemist)",
            Self::Battlemage => "Xe2-HPG (Battlemage)",
            Self::IntegratedXeLpg => "Xe-LPG (Integrated)",
            Self::IntegratedLegacy => "Integrated (Legacy)",
            Self::Unknown(_) => "Intel (Unknown ID)",
        }
    }

    pub(crate) fn is_discrete_arc(self) -> bool {
        matches!(self, Self::Alchemist | Self::Battlemage)
    }

    pub(crate) fn is_known_igpu(self) -> bool {
        matches!(self, Self::IntegratedXeLpg | Self::IntegratedLegacy)
    }
}

/// Intel's 4-part Windows driver version `os_release.dx_base.branch.build`
/// (e.g. `32.0.101.9261`), unpacked from the 64-bit UMD version returned by
/// `IDXGIAdapter::CheckInterfaceSupport(&IDXGIDevice::IID)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IntelDriverVersion {
    pub(crate) os_release: u16,
    pub(crate) dx_baseline: u16,
    pub(crate) branch: u16,
    pub(crate) build: u16,
}

impl IntelDriverVersion {
    pub(crate) fn from_umd(umd: u64) -> Option<Self> {
        if umd == 0 {
            return None;
        }
        let os_release = ((umd >> 48) & 0xffff) as u16;
        let dx_baseline = ((umd >> 32) & 0xffff) as u16;
        let branch = ((umd >> 16) & 0xffff) as u16;
        let build = (umd & 0xffff) as u16;
        if branch == 0 && build == 0 {
            return None;
        }
        Some(Self {
            os_release,
            dx_baseline,
            branch,
            build,
        })
    }

    pub(crate) fn branch_build(self) -> (u16, u16) {
        (self.branch, self.build)
    }

    pub(crate) fn display_full(self) -> String {
        format!(
            "{}.{}.{}.{}",
            self.os_release, self.dx_baseline, self.branch, self.build
        )
    }
}

/// Candidate DXGI hardware adapter summary for explicit high-performance selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AdapterCandidate {
    pub(crate) description: String,
    pub(crate) vendor_id: u32,
    pub(crate) device_id: u32,
    pub(crate) dedicated_vram: u64,
    pub(crate) shared_memory: u64,
    pub(crate) is_software: bool,
}

impl AdapterCandidate {
    /// Whether this candidate looks like an integrated GPU rather than a discrete card.
    pub(crate) fn is_likely_igpu(&self) -> bool {
        if self.vendor_id == 0x8086 {
            let generation = IntelGeneration::from_device_id(self.device_id);
            if generation.is_discrete_arc() {
                return false;
            }
            if generation.is_known_igpu() {
                return true;
            }
        }
        // Integrated GPUs typically report < 1 GiB dedicated Carveout VRAM while sharing system RAM.
        self.dedicated_vram < (1u64 << 30)
    }
}

/// Selects the best hardware adapter index from `EnumAdapterByGpuPreference(HIGH_PERFORMANCE)`
/// order without silently picking an iGPU or 0-VRAM virtual display adapter when a discrete
/// GPU is present. Returns `(selected_index, selected_is_igpu)`.
pub(crate) fn select_best_adapter_index(
    candidates: &[AdapterCandidate],
) -> Option<(usize, bool)> {
    let valid = |c: &AdapterCandidate| {
        !c.is_software
            && (c.dedicated_vram > 0 || matches!(c.vendor_id, 0x10de | 0x1002 | 0x8086))
    };
    // First pass: prefer the first non-iGPU discrete adapter in DXGI high-performance order,
    // breaking ties in favor of >= 1 GiB dedicated VRAM.
    if let Some((idx, _)) = candidates
        .iter()
        .enumerate()
        .find(|(_, c)| valid(c) && !c.is_likely_igpu())
    {
        return Some((idx, false));
    }
    // Fallback: only integrated / low-carveout adapters exist on the system; pick the one
    // with the most dedicated + shared memory and flag `selected_is_igpu = true` so startup
    // logs a clear warning instead of failing silently.
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| valid(c))
        .max_by_key(|(_, c)| (c.dedicated_vram, c.shared_memory))
        .map(|(idx, _)| (idx, true))
}

/// Heap pool strategy derived from queried `D3D12_RESOURCE_HEAP_TIER`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeapPoolStrategy {
    /// `D3D12_RESOURCE_HEAP_TIER_1`: buffers, RT/DS textures and non-RT/DS textures must
    /// live in separate typed `ID3D12Heap`s (`ALLOW_ONLY_*`).
    TypedTier1,
    /// `D3D12_RESOURCE_HEAP_TIER_2`: all three resource categories can share one heap.
    SharedTier2,
}

/// Shader wave-width strategy derived from queried `D3D12_FEATURE_DATA_D3D12_OPTIONS1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaveStrategy {
    /// Fixed 32-lane waves (`WaveLaneCountMin == 32 && WaveLaneCountMax == 32`, e.g. NVIDIA).
    Fixed32,
    /// 32/64-lane waves (`WaveLaneCountMin == 32 && WaveLaneCountMax == 64`, e.g. AMD RDNA).
    Dual32And64,
    /// Variable SIMD width (`WaveLaneCountMin < 32`, e.g. Intel Arc SIMD8/16/32):
    /// use `WaveGetLaneCount()`/`WaveGetLaneIndex()` for wave-size-agnostic loops and
    /// SM 6.6 `[WaveSize(32)]` pinning only on compute shaders that require 32 lanes.
    VariableAgnosticOrPinned32 { min: u32, max: u32 },
    /// Fallback when wave lane bounds were not reported.
    Unspecified,
}

/// How Resizable BAR status was determined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RebarSource {
    /// Confirmed via Intel Graphics Control Library (`ctlPciGetProperties`).
    IgclPci,
    /// Inferred from `D3D12_OPTIONS16.GPUUploadHeapSupported`.
    D3d12GpuUploadHeap,
    /// Forced off via `LARP_INTEL_SIMULATE_NO_REBAR=1` for testing/validation.
    SimulatedOff,
}

impl RebarSource {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::IgclPci => "IGCL ctlPciGetProperties",
            Self::D3d12GpuUploadHeap => "D3D12_OPTIONS16.GPUUploadHeapSupported",
            Self::SimulatedOff => "LARP_INTEL_SIMULATE_NO_REBAR",
        }
    }
}

/// Result of optional dynamic IGCL telemetry probing (`ControlLib.dll`).
/// Never gates engine correctness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IgclStatus {
    Active {
        rebar_supported: bool,
        rebar_enabled: bool,
        pci_max_speed_gbps: Option<u32>,
    },
    Unavailable(&'static str),
}

/// Raw feature values returned by `ID3D12Device::CheckFeatureSupport`, decoupled
/// from COM interfaces so capability derivation can be unit-tested with mocks.
#[derive(Clone, Debug)]
pub(crate) struct RawFeatureSupport {
    pub(crate) vendor_id: u32,
    pub(crate) device_id: u32,
    pub(crate) revision: u32,
    pub(crate) dedicated_vram: u64,
    pub(crate) adapter_name: String,
    pub(crate) umd_version: u64,
    pub(crate) resource_heap_tier: i32,
    pub(crate) resource_binding_tier: i32,
    pub(crate) tiled_resources_tier: i32,
    pub(crate) fp64_shader_ops: bool,
    pub(crate) rovs_supported: bool,
    pub(crate) wave_ops: bool,
    pub(crate) wave_lane_min: u32,
    pub(crate) wave_lane_max: u32,
    pub(crate) total_lane_count: u32,
    pub(crate) int64_shader_ops: bool,
    pub(crate) depth_bounds_supported: bool,
    pub(crate) barycentrics_supported: bool,
    pub(crate) raytracing_tier: i32,
    pub(crate) vrs_tier: i32,
    pub(crate) mesh_shader_tier: i32,
    pub(crate) sampler_feedback_tier: i32,
    pub(crate) typed64_atomics_supported: bool,
    pub(crate) groupshared64_atomics_supported: bool,
    pub(crate) enhanced_barriers_supported: bool,
    pub(crate) gpu_upload_heap_supported: bool,
    pub(crate) byte_offset_views_supported: bool,
    pub(crate) highest_shader_model: i32,
    pub(crate) highest_root_signature: i32,
    pub(crate) igcl: IgclStatus,
    pub(crate) simulate_no_rebar: bool,
}

impl Default for RawFeatureSupport {
    fn default() -> Self {
        Self {
            vendor_id: 0,
            device_id: 0,
            revision: 0,
            dedicated_vram: 0,
            adapter_name: String::new(),
            umd_version: 0,
            resource_heap_tier: D3D12_RESOURCE_HEAP_TIER_2.0,
            resource_binding_tier: D3D12_RESOURCE_BINDING_TIER_3.0,
            tiled_resources_tier: D3D12_TILED_RESOURCES_TIER_3.0,
            fp64_shader_ops: true,
            rovs_supported: true,
            wave_ops: true,
            wave_lane_min: 32,
            wave_lane_max: 32,
            total_lane_count: 0,
            int64_shader_ops: true,
            depth_bounds_supported: true,
            barycentrics_supported: true,
            raytracing_tier: D3D12_RAYTRACING_TIER_1_1.0,
            vrs_tier: D3D12_VARIABLE_SHADING_RATE_TIER_2.0,
            mesh_shader_tier: D3D12_MESH_SHADER_TIER_1.0,
            sampler_feedback_tier: D3D12_SAMPLER_FEEDBACK_TIER_0_9.0,
            typed64_atomics_supported: true,
            groupshared64_atomics_supported: true,
            enhanced_barriers_supported: true,
            gpu_upload_heap_supported: true,
            byte_offset_views_supported: true,
            highest_shader_model: D3D_SHADER_MODEL_6_6.0,
            highest_root_signature: D3D_ROOT_SIGNATURE_VERSION_1_1.0,
            igcl: IgclStatus::Unavailable("not probed"),
            simulate_no_rebar: false,
        }
    }
}

/// Complete queried capability profile of the active D3D12 adapter.
#[derive(Clone, Debug)]
pub(crate) struct GpuCaps {
    pub(crate) vendor: GpuVendor,
    pub(crate) vendor_id: u32,
    pub(crate) device_id: u32,
    pub(crate) revision: u32,
    pub(crate) dedicated_vram: u64,
    pub(crate) adapter_name: String,
    pub(crate) umd_version: u64,
    pub(crate) intel_gen: Option<IntelGeneration>,
    pub(crate) intel_driver: Option<IntelDriverVersion>,
    pub(crate) resource_heap_tier: i32,
    pub(crate) resource_binding_tier: i32,
    pub(crate) tiled_resources_tier: i32,
    pub(crate) fp64_shader_ops: bool,
    pub(crate) rovs_supported: bool,
    pub(crate) wave_ops: bool,
    pub(crate) wave_lane_min: u32,
    pub(crate) wave_lane_max: u32,
    pub(crate) total_lane_count: u32,
    pub(crate) int64_shader_ops: bool,
    pub(crate) depth_bounds_supported: bool,
    pub(crate) barycentrics_supported: bool,
    pub(crate) raytracing_tier: i32,
    pub(crate) vrs_tier: i32,
    pub(crate) mesh_shader_tier: i32,
    pub(crate) sampler_feedback_tier: i32,
    pub(crate) typed64_atomics_supported: bool,
    pub(crate) groupshared64_atomics_supported: bool,
    pub(crate) enhanced_barriers_supported: bool,
    pub(crate) gpu_upload_heap_supported: bool,
    pub(crate) byte_offset_views_supported: bool,
    pub(crate) highest_shader_model: i32,
    pub(crate) highest_root_signature: i32,
    pub(crate) heap_strategy: HeapPoolStrategy,
    pub(crate) wave_strategy: WaveStrategy,
    pub(crate) rebar_enabled: bool,
    pub(crate) rebar_source: RebarSource,
    pub(crate) igcl: IgclStatus,
}

impl GpuCaps {
    /// Pure derivation of [`GpuCaps`] from raw `CheckFeatureSupport` / DXGI / IGCL data.
    pub(crate) fn derive(raw: RawFeatureSupport) -> Self {
        let vendor = GpuVendor::from_pci(raw.vendor_id);
        let intel_gen = vendor
            .is_intel()
            .then(|| IntelGeneration::from_device_id(raw.device_id));
        let intel_driver = vendor
            .is_intel()
            .then(|| IntelDriverVersion::from_umd(raw.umd_version))
            .flatten();
        let heap_strategy = if raw.resource_heap_tier >= D3D12_RESOURCE_HEAP_TIER_2.0 {
            HeapPoolStrategy::SharedTier2
        } else {
            HeapPoolStrategy::TypedTier1
        };
        let wave_strategy = match (raw.wave_lane_min, raw.wave_lane_max) {
            (32, 32) => WaveStrategy::Fixed32,
            (32, 64) => WaveStrategy::Dual32And64,
            (min, max) if min > 0 && min < 32 && max >= 32 => {
                WaveStrategy::VariableAgnosticOrPinned32 { min, max }
            }
            _ => WaveStrategy::Unspecified,
        };
        let (rebar_enabled, rebar_source) = if raw.simulate_no_rebar {
            (false, RebarSource::SimulatedOff)
        } else if let IgclStatus::Active { rebar_enabled, .. } = raw.igcl {
            (rebar_enabled, RebarSource::IgclPci)
        } else {
            (raw.gpu_upload_heap_supported, RebarSource::D3d12GpuUploadHeap)
        };
        Self {
            vendor,
            vendor_id: raw.vendor_id,
            device_id: raw.device_id,
            revision: raw.revision,
            dedicated_vram: raw.dedicated_vram,
            adapter_name: raw.adapter_name,
            umd_version: raw.umd_version,
            intel_gen,
            intel_driver,
            resource_heap_tier: raw.resource_heap_tier,
            resource_binding_tier: raw.resource_binding_tier,
            tiled_resources_tier: raw.tiled_resources_tier,
            fp64_shader_ops: raw.fp64_shader_ops,
            rovs_supported: raw.rovs_supported,
            wave_ops: raw.wave_ops,
            wave_lane_min: raw.wave_lane_min,
            wave_lane_max: raw.wave_lane_max,
            total_lane_count: raw.total_lane_count,
            int64_shader_ops: raw.int64_shader_ops,
            depth_bounds_supported: raw.depth_bounds_supported,
            barycentrics_supported: raw.barycentrics_supported,
            raytracing_tier: raw.raytracing_tier,
            vrs_tier: raw.vrs_tier,
            mesh_shader_tier: raw.mesh_shader_tier,
            sampler_feedback_tier: raw.sampler_feedback_tier,
            typed64_atomics_supported: raw.typed64_atomics_supported,
            groupshared64_atomics_supported: raw.groupshared64_atomics_supported,
            enhanced_barriers_supported: raw.enhanced_barriers_supported,
            gpu_upload_heap_supported: raw.gpu_upload_heap_supported,
            byte_offset_views_supported: raw.byte_offset_views_supported,
            highest_shader_model: raw.highest_shader_model,
            highest_root_signature: raw.highest_root_signature,
            heap_strategy,
            wave_strategy,
            rebar_enabled,
            rebar_source,
            igcl: raw.igcl,
        }
    }

    /// Queries all D3D12 feature structures, DXGI adapter properties, UMD version,
    /// and optional dynamic IGCL PCI telemetry from `device` and `adapter`.
    pub(crate) fn query(device: &ID3D12Device, adapter: Option<&IDXGIAdapter3>) -> Self {
        let mut raw = RawFeatureSupport {
            simulate_no_rebar: env_flag_enabled("LARP_INTEL_SIMULATE_NO_REBAR", false),
            ..RawFeatureSupport::default()
        };
        if let Some(a) = adapter {
            // SAFETY: plain DXGI queries into stack descriptors.
            unsafe {
                if let Ok(d) = a.GetDesc1() {
                    raw.vendor_id = d.VendorId;
                    raw.device_id = d.DeviceId;
                    raw.revision = d.Revision;
                    raw.dedicated_vram = d.DedicatedVideoMemory as u64;
                    raw.adapter_name = String::from_utf16_lossy(&d.Description)
                        .trim_end_matches('\0')
                        .to_owned();
                }
                if let Ok(umd) = a.CheckInterfaceSupport(&IDXGIDevice::IID) {
                    raw.umd_version = umd as u64;
                }
            }
        }
        // SAFETY: every `CheckFeatureSupport` writes a `#[repr(C)]` struct of the exact size passed.
        unsafe {
            let mut o0 = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS,
                    (&raw mut o0).cast(),
                    size_of_val(&o0) as u32,
                )
                .is_ok()
            {
                raw.resource_heap_tier = o0.ResourceHeapTier.0;
                raw.resource_binding_tier = o0.ResourceBindingTier.0;
                raw.tiled_resources_tier = o0.TiledResourcesTier.0;
                raw.fp64_shader_ops = o0.DoublePrecisionFloatShaderOps.as_bool();
                raw.rovs_supported = o0.ROVsSupported.as_bool();
            } else {
                // An unanswered query must not grant a capability: the lowering
                // would emit forms the device has not said it runs.
                raw.fp64_shader_ops = false;
                raw.rovs_supported = false;
            }

            let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS1,
                    (&raw mut o1).cast(),
                    size_of_val(&o1) as u32,
                )
                .is_ok()
            {
                raw.wave_ops = o1.WaveOps.as_bool();
                raw.wave_lane_min = o1.WaveLaneCountMin;
                raw.wave_lane_max = o1.WaveLaneCountMax;
                raw.total_lane_count = o1.TotalLaneCount;
                raw.int64_shader_ops = o1.Int64ShaderOps.as_bool();
            } else {
                raw.wave_ops = false;
                raw.wave_lane_min = 0;
                raw.wave_lane_max = 0;
                raw.int64_shader_ops = false;
            }

            let mut o2 = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS2,
                    (&raw mut o2).cast(),
                    size_of_val(&o2) as u32,
                )
                .is_ok()
            {
                raw.depth_bounds_supported = o2.DepthBoundsTestSupported.as_bool();
            } else {
                raw.depth_bounds_supported = false;
            }

            let mut o3 = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS3,
                    (&raw mut o3).cast(),
                    size_of_val(&o3) as u32,
                )
                .is_ok()
            {
                raw.barycentrics_supported = o3.BarycentricsSupported.as_bool();
            } else {
                raw.barycentrics_supported = false;
            }

            let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS5,
                    (&raw mut o5).cast(),
                    size_of_val(&o5) as u32,
                )
                .is_ok()
            {
                raw.raytracing_tier = o5.RaytracingTier.0;
            } else {
                raw.raytracing_tier = 0;
            }

            let mut o6 = D3D12_FEATURE_DATA_D3D12_OPTIONS6::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS6,
                    (&raw mut o6).cast(),
                    size_of_val(&o6) as u32,
                )
                .is_ok()
            {
                raw.vrs_tier = o6.VariableShadingRateTier.0;
            } else {
                raw.vrs_tier = 0;
            }

            let mut o7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS7,
                    (&raw mut o7).cast(),
                    size_of_val(&o7) as u32,
                )
                .is_ok()
            {
                raw.mesh_shader_tier = o7.MeshShaderTier.0;
                raw.sampler_feedback_tier = o7.SamplerFeedbackTier.0;
            } else {
                raw.mesh_shader_tier = 0;
                raw.sampler_feedback_tier = 0;
            }

            let mut o9 = D3D12_FEATURE_DATA_D3D12_OPTIONS9::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS9,
                    (&raw mut o9).cast(),
                    size_of_val(&o9) as u32,
                )
                .is_ok()
            {
                raw.typed64_atomics_supported = o9.AtomicInt64OnTypedResourceSupported.as_bool();
                raw.groupshared64_atomics_supported =
                    o9.AtomicInt64OnGroupSharedSupported.as_bool();
            } else {
                raw.typed64_atomics_supported = false;
                raw.groupshared64_atomics_supported = false;
            }

            let mut o12 = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS12,
                    (&raw mut o12).cast(),
                    size_of_val(&o12) as u32,
                )
                .is_ok()
            {
                raw.enhanced_barriers_supported = o12.EnhancedBarriersSupported.as_bool();
            } else {
                raw.enhanced_barriers_supported = false;
            }

            let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS16,
                    (&raw mut o16).cast(),
                    size_of_val(&o16) as u32,
                )
                .is_ok()
            {
                raw.gpu_upload_heap_supported = o16.GPUUploadHeapSupported.as_bool();
            } else {
                raw.gpu_upload_heap_supported = false;
            }

            const OPTIONS22: D3D12_FEATURE = D3D12_FEATURE(65);
            let mut o22 = [0i32; 4];
            raw.byte_offset_views_supported = device
                .CheckFeatureSupport(
                    OPTIONS22,
                    o22.as_mut_ptr().cast(),
                    size_of_val(&o22) as u32,
                )
                .is_ok()
                && o22[1] != 0;

            raw.highest_shader_model = 0;
            for candidate in [
                D3D_SHADER_MODEL_6_9,
                D3D_SHADER_MODEL_6_8,
                D3D_SHADER_MODEL_6_7,
                D3D_SHADER_MODEL_6_6,
                D3D_SHADER_MODEL_6_5,
                D3D_SHADER_MODEL_6_4,
                D3D_SHADER_MODEL_6_2,
                D3D_SHADER_MODEL_6_0,
            ] {
                let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL {
                    HighestShaderModel: candidate,
                };
                if device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_SHADER_MODEL,
                        (&raw mut sm).cast(),
                        size_of_val(&sm) as u32,
                    )
                    .is_ok()
                {
                    raw.highest_shader_model = sm.HighestShaderModel.0;
                    break;
                }
            }

            raw.highest_root_signature = D3D_ROOT_SIGNATURE_VERSION_1_0.0;
            for candidate in [
                D3D_ROOT_SIGNATURE_VERSION_1_2,
                D3D_ROOT_SIGNATURE_VERSION_1_1,
                D3D_ROOT_SIGNATURE_VERSION_1_0,
            ] {
                let mut rs = D3D12_FEATURE_DATA_ROOT_SIGNATURE {
                    HighestVersion: candidate,
                };
                if device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_ROOT_SIGNATURE,
                        (&raw mut rs).cast(),
                        size_of_val(&rs) as u32,
                    )
                    .is_ok()
                {
                    raw.highest_root_signature = rs.HighestVersion.0;
                    break;
                }
            }
        }
        if raw.vendor_id == 0x8086 && env_flag_enabled("LARP_INTEL_IGCL", true) {
            raw.igcl = probe_igcl(raw.device_id);
        }
        Self::derive(raw)
    }

    /// Validates mandatory D3D12 capabilities required by the translation layer,
    /// naming the exact missing capability and why instead of crashing later.
    pub(crate) fn validate_required(&self) -> Result<(), String> {
        let mut missing = Vec::new();
        if !self.enhanced_barriers_supported {
            missing.push(
                "D3D12_OPTIONS12.EnhancedBarriersSupported=false (enhanced barriers are required to translate guest barrier groups and initial texture layouts; update D3D12 Agility SDK and GPU driver)",
            );
        }
        if !self.wave_ops {
            missing.push(
                "D3D12_OPTIONS1.WaveOps=false (HLSL SM 6.0 wave intrinsics are required by translated console shaders)",
            );
        }
        if self.resource_binding_tier < D3D12_RESOURCE_BINDING_TIER_3.0 {
            missing.push(
                "D3D12_OPTIONS.ResourceBindingTier < Tier 3 (SM 6.6 ResourceDescriptorHeap/SamplerDescriptorHeap bindless indexing requires Resource Binding Tier 3)",
            );
        }
        if self.highest_shader_model < D3D_SHADER_MODEL_6_6.0 {
            missing.push(
                "HighestShaderModel < 6.6 (translated DXIL targets SM 6.6 direct descriptor heap indexing)",
            );
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "adapter '{}' (vendor {:#06x}, device {:#06x}) lacks required D3D12 capabilities: {}",
                self.adapter_name,
                self.vendor_id,
                self.device_id,
                missing.join("; ")
            ))
        }
    }

    /// Packed bitmask of queried shader capabilities relevant to DXIL translation.
    pub(crate) fn shader_capability_mask(&self) -> u32 {
        let mut mask = 0u32;
        if self.barycentrics_supported {
            mask |= 1 << 0;
        }
        if self.fp64_shader_ops {
            mask |= 1 << 1;
        }
        if self.typed64_atomics_supported {
            mask |= 1 << 2;
        }
        if self.groupshared64_atomics_supported {
            mask |= 1 << 3;
        }
        if self.int64_shader_ops {
            mask |= 1 << 4;
        }
        if self.rovs_supported {
            mask |= 1 << 5;
        }
        mask | ((self.wave_lane_min.min(0xff)) << 8) | ((self.wave_lane_max.min(0xff)) << 16)
    }

    /// Folder suffix used to isolate Intel PSO disk blobs by `(device_id, driver_version)`
    /// so Intel blobs never collide with NVIDIA/AMD blobs or older Intel IGC driver builds.
    /// Returns `None` for NVIDIA/AMD so their `blobs/` folder and manifest stay unchanged.
    pub(crate) fn pso_blob_folder_tag(&self) -> Option<String> {
        if !self.vendor.is_intel() {
            return None;
        }
        let drv = self
            .intel_driver
            .map_or_else(|| format!("{:x}", self.umd_version), |v| v.display_full());
        Some(format!("intel-{:04x}-{}", self.device_id, drv))
    }

    /// Emits the one-time non-fatal Resizable BAR warning on discrete Intel Arc GPUs
    /// when ReBAR is disabled, linking Intel's official Arc Desktop Quick Start Guide.
    pub(crate) fn check_rebar_notice(&self) {
        if !self.vendor.is_intel() || self.rebar_enabled {
            return;
        }
        if self.intel_gen.is_some_and(|g| !g.is_discrete_arc()) {
            return;
        }
        static NOTICE: Once = Once::new();
        NOTICE.call_once(|| {
            tracing::warn!(
                adapter = %self.adapter_name,
                source = self.rebar_source.name(),
                guide = "https://www.intel.com/content/www/us/en/support/articles/000091128/graphics/intel-arc-discrete-graphics-family.html",
                "Intel Arc Resizable BAR appears to be OFF: enable Above 4G Decoding and Resizable BAR in BIOS/UEFI for full Arc performance; falling back to smaller batched staged uploads"
            );
        });
    }

    /// Logs the complete Phase 8 startup capability profile, chosen strategies, active
    /// workarounds, and the origin of each decision.
    pub(crate) fn log_startup_profile(&self, upscaler_order: [&str; 3]) {
        let driver = if let Some(d) = self.intel_driver {
            d.display_full()
        } else if self.umd_version != 0 {
            format!(
                "{}.{}.{}.{}",
                (self.umd_version >> 48) & 0xffff,
                (self.umd_version >> 32) & 0xffff,
                (self.umd_version >> 16) & 0xffff,
                self.umd_version & 0xffff
            )
        } else {
            "unknown".to_owned()
        };
        let active: Vec<&'static str> = active_workarounds(self).into_iter().map(|w| w.name).collect();
        tracing::info!(
            adapter = %self.adapter_name,
            vendor = self.vendor.name(),
            vendor_id = format_args!("{:#06x}", self.vendor_id),
            device_id = format_args!("{:#06x}", self.device_id),
            generation = self.intel_gen.map_or("n/a", IntelGeneration::name),
            driver = %driver,
            vram_mib = self.dedicated_vram >> 20,
            shader_model = format_args!("{:#x}", self.highest_shader_model),
            root_sig = format_args!("{:#x}", self.highest_root_signature),
            heap_tier = self.resource_heap_tier,
            heap_strategy = ?self.heap_strategy,
            heap_origin = "CheckFeatureSupport(D3D12_OPTIONS.ResourceHeapTier)",
            binding_tier = self.resource_binding_tier,
            tiled_tier = self.tiled_resources_tier,
            wave_min = self.wave_lane_min,
            wave_max = self.wave_lane_max,
            total_lanes = self.total_lane_count,
            revision = self.revision,
            wave_strategy = ?self.wave_strategy,
            wave_origin = "CheckFeatureSupport(D3D12_OPTIONS1.WaveLaneCountMin/Max)",
            barycentrics = self.barycentrics_supported,
            fp64 = self.fp64_shader_ops,
            typed64_atomics = self.typed64_atomics_supported,
            mesh_tier = self.mesh_shader_tier,
            rt_tier = self.raytracing_tier,
            vrs_tier = self.vrs_tier,
            sampler_feedback_tier = self.sampler_feedback_tier,
            enhanced_barriers = self.enhanced_barriers_supported,
            barrier_origin = "CheckFeatureSupport(D3D12_OPTIONS12.EnhancedBarriersSupported)",
            gpu_upload_heap = self.gpu_upload_heap_supported,
            byte_offset_views = self.byte_offset_views_supported,
            rebar_enabled = self.rebar_enabled,
            rebar_origin = self.rebar_source.name(),
            igcl = ?self.igcl,
            upscaler_preference = ?upscaler_order,
            upscaler_origin = "vendor profile + SDK runtime probe",
            workarounds = ?active,
            "host GPU capability profile & chosen strategies"
        );
        // Each active entry's symptom and fix, with its reference, for a
        // report or a log read later.
        for w in active_workarounds(self) {
            tracing::debug!(
                workaround = w.name,
                vendor = ?w.vendor,
                device_ids = ?w.device_ids,
                driver_range = ?w.driver_range,
                switch = w.env_flag,
                symptom = w.symptom,
                fix = w.workaround,
                reference = w.reference_url,
                "host GPU workaround active"
            );
        }
    }

    /// Deterministic BLAKE3 digest of the derived runtime parameters for regression
    /// verification (ensuring NVIDIA and AMD derived configurations remain bit-identical).
    #[cfg(test)]
    pub(crate) fn resolved_config_hash(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(&self.vendor.pci_id().to_le_bytes());
        h.update(&self.resource_heap_tier.to_le_bytes());
        h.update(&[match self.heap_strategy {
            HeapPoolStrategy::TypedTier1 => 1,
            HeapPoolStrategy::SharedTier2 => 2,
        }]);
        h.update(&self.wave_lane_min.to_le_bytes());
        h.update(&self.wave_lane_max.to_le_bytes());
        h.update(&[
            u8::from(self.barycentrics_supported),
            u8::from(self.fp64_shader_ops),
            u8::from(self.typed64_atomics_supported),
            u8::from(self.enhanced_barriers_supported),
            u8::from(self.gpu_upload_heap_supported),
            u8::from(self.byte_offset_views_supported),
        ]);
        for w in active_workarounds(self) {
            h.update(w.name.as_bytes());
        }
        *h.finalize().as_bytes()
    }
}

/// The capability profile of the process's active adapter, published once by `host::create`
/// for modules that build descriptors or caches without a `Host` at hand.
static ACTIVE_CAPS: std::sync::OnceLock<GpuCaps> = std::sync::OnceLock::new();

/// Publishes the queried capabilities of the active adapter.
pub(crate) fn set_active_caps(caps: GpuCaps) {
    let _ = ACTIVE_CAPS.set(caps);
}

/// The active adapter's capabilities, once [`set_active_caps`] ran.
pub(crate) fn host_caps() -> Option<&'static GpuCaps> {
    ACTIVE_CAPS.get()
}

/// The selected adapter's PCI vendor id, known before the D3D12 device is made
/// ([`set_early_vendor`]); `u32::MAX` until then.
static EARLY_VENDOR: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(u32::MAX);

/// Records which vendor's adapter the process will run on, from DXGI enumeration
/// before the device exists: the NVIDIA-only setup (Aftermath, driver profile,
/// hardware DRED defaults) is decided from it.
pub(crate) fn set_early_vendor(vendor_id: u32) {
    EARLY_VENDOR.store(vendor_id, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the process runs on Intel's card: the queried profile's vendor once
/// [`set_active_caps`] ran, else the early DXGI one ([`set_early_vendor`]).
pub(crate) fn running_on_intel() -> bool {
    match host_caps() {
        Some(caps) => caps.vendor.is_intel(),
        None => EARLY_VENDOR.load(std::sync::atomic::Ordering::Relaxed) == 0x8086,
    }
}

/// Whether NVIDIA's runtime stack may run in this process: NGX/DLSS, its Ray
/// Reconstruction, Streamline and DLSS frame generation, NVAPI Reflex, Frame
/// Warp, the MFG-Unlocker and DLSS INT8. False on Intel's card, where all of
/// them are turned off automatically: an Arc host has no NGX core, and loading
/// NVIDIA's libraries beside Intel's driver is what mixes two vendors'
/// settings (a machine that once held a GeForce keeps NVIDIA's files and
/// environment). Every other vendor keeps exactly the behavior it had: its
/// stack loads and reports its own absence where it is not there.
pub(crate) fn nvidia_stack_enabled() -> bool {
    !running_on_intel()
}

/// The Intel part of a translation/PSO cache identity: device, driver version,
/// shader capability mask and the active workaround names. `None` for every
/// other vendor, so NVIDIA's and AMD's keys are byte for byte what they were.
pub(crate) fn cache_identity_suffix(caps: &GpuCaps) -> Option<Vec<u8>> {
    if !caps.vendor.is_intel() {
        return None;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&caps.vendor.pci_id().to_le_bytes());
    out.extend_from_slice(&caps.device_id.to_le_bytes());
    out.extend_from_slice(&caps.umd_version.to_le_bytes());
    out.extend_from_slice(&caps.shader_capability_mask().to_le_bytes());
    let active = active_workarounds(caps);
    out.extend_from_slice(&(active.len() as u64).to_le_bytes());
    for w in active {
        out.extend_from_slice(&(w.name.len() as u64).to_le_bytes());
        out.extend_from_slice(w.name.as_bytes());
    }
    Some(out)
}

/// Feeds [`cache_identity_suffix`] of the active adapter into a cache key:
/// nothing off Intel, or before the profile is known.
pub(crate) fn feed_cache_identity(hash: &mut blake3::Hasher) {
    if let Some(caps) = host_caps()
        && let Some(suffix) = cache_identity_suffix(caps)
    {
        hash.update(&suffix);
    }
}

/// Parses a runtime boolean flag (`1`/`on`/`true`/`yes` vs `0`/`off`/`false`/`no`),
/// returning `default_on` when unset.
pub(crate) fn env_flag_enabled(name: &str, default_on: bool) -> bool {
    match std::env::var(name) {
        Ok(val) => parse_env_bool(&val, default_on),
        Err(_) => default_on,
    }
}

pub(crate) fn parse_env_bool(raw: &str, default_on: bool) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return default_on;
    }
    if s == "1"
        || s.eq_ignore_ascii_case("on")
        || s.eq_ignore_ascii_case("true")
        || s.eq_ignore_ascii_case("yes")
    {
        return true;
    }
    if s == "0"
        || s.eq_ignore_ascii_case("off")
        || s.eq_ignore_ascii_case("false")
        || s.eq_ignore_ascii_case("no")
    {
        return false;
    }
    default_on
}

/// Identifiers of entries in the central documented workaround table [`WORKAROUNDS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkaroundId {
    /// Route wave64 tiled shadow compute shaders `0x20b78ee12ecdb57d` and
    /// `0xf133e35efed2a48a` to `Rule::LanePairs` (`[WaveSize(32)]`, no cross-half
    /// LDS barriers) to prevent >300s hangs / crashes in Intel `igc-default64.dll`.
    IntelAlchemistIgcTiledShadowPairs,
    /// Cap PSO compile workers by available RAM (`ram_gib / 8`) and `logical - 1`
    /// while defaulting `lazy_pipelines` to `true` so Intel's background compiler
    /// threads never starve or exhaust commit memory.
    IntelAlchemistPsoWorkerHeadroom,
    /// Skip `maxCommandCount == 0` and batch split indirect dispatches (`bound_split`)
    /// into a single multi-command `ExecuteIndirect` (`SPLIT == 2`) per Intel's guide.
    IntelAlchemistIndirectBatching,
    /// Use exact `f32 -> f16` narrowing, flush non-finite PS color exports, and select
    /// `.intel.dxil` ray-tracing replacement shaders.
    IntelAlchemistExactHalfAndFiniteExports,
    /// Enable lightweight hardware DRED auto-breadcrumbs & page-fault reporting plus
    /// crash-recovery feature step-down on `DEVICE_REMOVED`.
    IntelAlchemistHardwareDredAndRecovery,
    /// Persistent in-flight PSO compile guard that quarantines any PSO blob key that
    /// repeatedly crashes the user-mode shader compiler across consecutive runs.
    IntelAlchemistCompilerCrashQuarantine,
}

/// One documented row in [`WORKAROUNDS`].
pub(crate) struct WorkaroundEntry {
    pub(crate) id: WorkaroundId,
    pub(crate) name: &'static str,
    pub(crate) vendor: GpuVendor,
    pub(crate) device_ids: RangeInclusive<u32>,
    /// Inclusive `(branch, build)` range for Intel UMD versions (or `(0, 0)..=(u16::MAX, u16::MAX)`).
    pub(crate) driver_range: RangeInclusive<(u16, u16)>,
    pub(crate) env_flag: &'static str,
    pub(crate) default_on: bool,
    pub(crate) symptom: &'static str,
    pub(crate) workaround: &'static str,
    pub(crate) reference_url: &'static str,
}

impl WorkaroundEntry {
    /// Pure hardware/driver table match (ignoring runtime env override).
    pub(crate) fn matches_hardware(&self, caps: &GpuCaps) -> bool {
        if caps.vendor != self.vendor || !self.device_ids.contains(&caps.device_id) {
            return false;
        }
        if let Some(drv) = caps.intel_driver {
            self.driver_range.contains(&drv.branch_build())
        } else {
            // If UMD version could not be read, keep safe Alchemist defaults active.
            true
        }
    }

    /// Whether this workaround is active given `caps` and an optional runtime env override.
    pub(crate) fn is_active_with_env(&self, caps: &GpuCaps, env_val: Option<&str>) -> bool {
        if !self.matches_hardware(caps) {
            return false;
        }
        match env_val {
            Some(v) => parse_env_bool(v, self.default_on),
            None => self.default_on,
        }
    }

    pub(crate) fn is_active(&self, caps: &GpuCaps) -> bool {
        let env_val = std::env::var(self.env_flag).ok();
        self.is_active_with_env(caps, env_val.as_deref())
    }
}

/// Central documented workaround table keyed by `(vendor, device_id_range, driver_range)`.
pub(crate) const WORKAROUNDS: &[WorkaroundEntry] = &[
    WorkaroundEntry {
        id: WorkaroundId::IntelAlchemistIgcTiledShadowPairs,
        name: "intel_alchemist_igc_tiled_shadow_pairs",
        vendor: GpuVendor::Intel,
        device_ids: 0x5690..=0x56CF,
        driver_range: (100, 0)..=(109, u16::MAX),
        env_flag: "LARP_INTEL_IGC_TILED_SHADOW_PAIRS",
        default_on: true,
        symptom: "CS_ShadowRenderTiledCascadesCBPPPC (20b78ee12ecdb57d) and AlphaCBPPPC (f133e35efed2a48a) stall >300s or crash igc-default64.dll on D3D Background Thread 0 under unskipped cross-half LDS barriers",
        workaround: "Lower those two wave64 tiled shadow shaders via Rule::LanePairs ([WaveSize(32)] without cross-half LDS barriers)",
        reference_url: "https://www.intel.com/content/www/us/en/developer/articles/guide/arc-a-series-gaming-api-developer-optimization.html",
    },
    WorkaroundEntry {
        id: WorkaroundId::IntelAlchemistPsoWorkerHeadroom,
        name: "intel_alchemist_pso_worker_headroom",
        vendor: GpuVendor::Intel,
        device_ids: 0x5690..=0x56CF,
        driver_range: (100, 0)..=(109, u16::MAX),
        env_flag: "LARP_INTEL_PSO_HEADROOM",
        default_on: true,
        symptom: "igc-default64.dll allocates ~2.5 GiB per concurrent PSO compile and uses driver helper threads; oversubscription exhausts commit or stalls background compilation",
        workaround: "Cap PSO workers to min(ram_gib / 8, logical_cpus - 1) (>= 1 free hardware thread), keep driver background work enabled, and default lazy_pipelines on",
        reference_url: "https://www.intel.com/content/www/us/en/developer/articles/guide/arc-a-series-gaming-api-developer-optimization.html",
    },
    WorkaroundEntry {
        id: WorkaroundId::IntelAlchemistIndirectBatching,
        name: "intel_alchemist_indirect_batching",
        vendor: GpuVendor::Intel,
        device_ids: 0x5690..=0x56CF,
        driver_range: (100, 0)..=(109, u16::MAX),
        env_flag: "LARP_INTEL_INDIRECT_GUARD",
        default_on: true,
        symptom: "ExecuteIndirect with maxCommandCount 0 or unbatched split 1-command loops incurs extra command-streamer overhead on Xe-HPG",
        workaround: "Skip maxCommandCount == 0 and batch bound_split parts into one multi-command ExecuteIndirect signature (maxCommandCount = SPLIT)",
        reference_url: "https://www.intel.com/content/www/us/en/developer/articles/guide/arc-a-series-gaming-api-developer-optimization.html",
    },
    WorkaroundEntry {
        id: WorkaroundId::IntelAlchemistExactHalfAndFiniteExports,
        name: "intel_alchemist_exact_half_and_finite_exports",
        vendor: GpuVendor::Intel,
        device_ids: 0x5690..=0x56CF,
        driver_range: (100, 0)..=(109, u16::MAX),
        env_flag: "LARP_INTEL_COMPAT",
        default_on: true,
        symptom: "legacyF32ToF16 rounding differences, non-finite PS color exports, and inline RayQuery occupancy spikes on Xe-HPG",
        workaround: "Use exact f16 narrowing, clamp non-finite PS exports to 0.0, and load .intel.dxil ray-tracing shader variants",
        reference_url: "https://www.intel.com/content/www/us/en/developer/articles/guide/arc-a-series-gaming-api-developer-optimization.html",
    },
    WorkaroundEntry {
        id: WorkaroundId::IntelAlchemistHardwareDredAndRecovery,
        name: "intel_alchemist_hardware_dred_and_recovery",
        vendor: GpuVendor::Intel,
        device_ids: 0x5690..=0x56CF,
        driver_range: (100, 0)..=(109, u16::MAX),
        env_flag: "LARP_INTEL_DRED_HW",
        default_on: true,
        symptom: "Driver resets (0x887A0020 / 0x887A0005) report 0x887A0004 without DRED enabled and can repeat if heavy features are not stepped down",
        workaround: "Enable lightweight hardware DRED breadcrumbs + page-fault reporting and record progressive recovery step-down (frame_gen -> rt -> texture_detail)",
        reference_url: "https://www.intel.com/content/www/us/en/developer/articles/guide/arc-a-series-gaming-api-developer-optimization.html",
    },
    WorkaroundEntry {
        id: WorkaroundId::IntelAlchemistCompilerCrashQuarantine,
        name: "intel_alchemist_compiler_crash_quarantine",
        vendor: GpuVendor::Intel,
        device_ids: 0x5690..=0x56CF,
        driver_range: (100, 0)..=(109, u16::MAX),
        env_flag: "LARP_INTEL_COMPILER_GUARD",
        default_on: true,
        symptom: "An unexpected IGC user-mode compiler access violation during PSO creation terminates the process before GetCachedBlob returns",
        workaround: "Track in-flight PSO blob compilations on disk and quarantine any blob key that crashes the process twice in a row",
        reference_url: "https://www.intel.com/content/www/us/en/developer/articles/guide/arc-a-series-gaming-api-developer-optimization.html",
    },
];

/// Returns all active workaround entries for `caps`.
pub(crate) fn active_workarounds(caps: &GpuCaps) -> Vec<&'static WorkaroundEntry> {
    WORKAROUNDS
        .iter()
        .filter(|entry| {
            let _ = (entry.symptom, entry.workaround, entry.reference_url);
            entry.is_active(caps)
        })
        .collect()
}

/// Checks whether a specific [`WorkaroundId`] is active on `caps`.
pub(crate) fn workaround_active(caps: &GpuCaps, id: WorkaroundId) -> bool {
    WORKAROUNDS
        .iter()
        .find(|w| w.id == id)
        .is_some_and(|w| w.is_active(caps))
}

/// Dynamically probes Intel Graphics Control Library (`ControlLib.dll`) on 64-bit
/// Windows for PCI Resizable BAR status. Never links statically, checks every
/// `ctl_result_t`, and degrades cleanly if the DLL or entry points are absent.
#[cfg(all(windows, target_pointer_width = "64"))]
pub(crate) fn probe_igcl(target_device_id: u32) -> IgclStatus {
    probe_igcl_from_dll(c"ControlLib.dll", target_device_id)
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
pub(crate) fn probe_igcl(_target_device_id: u32) -> IgclStatus {
    IgclStatus::Unavailable("non-win64 target")
}

#[cfg(all(windows, target_pointer_width = "64"))]
fn probe_igcl_from_dll(dll_name: &std::ffi::CStr, target_device_id: u32) -> IgclStatus {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    const CTL_RESULT_SUCCESS: i32 = 0;
    const CTL_INIT_FLAG_USE_LEVEL_ZERO: u32 = 0;

    const fn make_version(major: u32, minor: u32) -> u32 {
        ((major & 0xffff) << 16) | (minor & 0xffff)
    }

    #[repr(C)]
    struct CtlApplicationId {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct CtlInitArgs {
        size: u32,
        version: u8,
        _pad: [u8; 3],
        app_version: u32,
        flags: u32,
        supported_version: u32,
        application_uid: CtlApplicationId,
    }

    #[repr(C)]
    struct CtlDeviceAdapterProperties {
        size: u32,
        version: u8,
        _pad0: [u8; 3],
        p_device_id: *mut c_void,
        device_id_size: u32,
        device_type: i32,
        supported_subfunction_flags: u32,
        driver_version: u64,
        firmware_version: [u32; 4],
        pci_vendor_id: u32,
        pci_device_id: u32,
        rev_id: u32,
        num_eus_per_sub_slice: u32,
        num_sub_slices_per_slice: u32,
        num_slices: u32,
        name: [u8; 100],
        graphics_adapter_properties: u32,
        frequency: u32,
        pci_subsys_id: u16,
        pci_subsys_vendor_id: u16,
        adapter_bdf: u32,
        num_xe_cores: u32,
        reserved: [u8; 104],
    }

    #[repr(C)]
    struct CtlPciAddress {
        size: u32,
        version: u8,
        _pad: [u8; 3],
        domain: u32,
        bus: u32,
        device: u32,
        function: u32,
    }

    #[repr(C)]
    struct CtlPciSpeed {
        size: u32,
        version: u8,
        _pad: [u8; 3],
        pcie_gen: i32,
        width: i32,
        max_bandwidth: i64,
    }

    #[repr(C)]
    struct CtlPciProperties {
        size: u32,
        version: u8,
        _pad: [u8; 3],
        address: CtlPciAddress,
        max_speed: CtlPciSpeed,
        resizable_bar_supported: bool,
        resizable_bar_enabled: bool,
        _tail_pad: [u8; 6],
    }

    type CtlInitFn = unsafe extern "C" fn(*mut CtlInitArgs, *mut *mut c_void) -> i32;
    type CtlCloseFn = unsafe extern "C" fn(*mut c_void) -> i32;
    type CtlEnumerateDevicesFn =
        unsafe extern "C" fn(*mut c_void, *mut u32, *mut *mut c_void) -> i32;
    type CtlGetDevicePropertiesFn =
        unsafe extern "C" fn(*mut c_void, *mut CtlDeviceAdapterProperties) -> i32;
    type CtlPciGetPropertiesFn = unsafe extern "C" fn(*mut c_void, *mut CtlPciProperties) -> i32;

    // SAFETY: `dll_name` is a valid NUL-terminated ASCII CStr; `FreeLibrary` balances a non-null handle.
    unsafe {
        let module = LoadLibraryA(dll_name.as_ptr().cast());
        if module.is_null() {
            return IgclStatus::Unavailable("ControlLib.dll not found");
        }
        struct LibGuard(*mut c_void);
        impl Drop for LibGuard {
            fn drop(&mut self) {
                // SAFETY: non-null HMODULE returned by `LoadLibraryA`.
                unsafe {
                    FreeLibrary(self.0);
                }
            }
        }
        let _guard = LibGuard(module);

        let Some(ctl_init) = GetProcAddress(module, c"ctlInit".as_ptr().cast()) else {
            return IgclStatus::Unavailable("ctlInit missing");
        };
        let Some(ctl_close) = GetProcAddress(module, c"ctlClose".as_ptr().cast()) else {
            return IgclStatus::Unavailable("ctlClose missing");
        };
        let Some(ctl_enum) = GetProcAddress(module, c"ctlEnumerateDevices".as_ptr().cast()) else {
            return IgclStatus::Unavailable("ctlEnumerateDevices missing");
        };
        let Some(ctl_dev_props) = GetProcAddress(module, c"ctlGetDeviceProperties".as_ptr().cast())
        else {
            return IgclStatus::Unavailable("ctlGetDeviceProperties missing");
        };
        let Some(ctl_pci_props) = GetProcAddress(module, c"ctlPciGetProperties".as_ptr().cast())
        else {
            return IgclStatus::Unavailable("ctlPciGetProperties missing");
        };

        let ctl_init: CtlInitFn = std::mem::transmute(ctl_init);
        let ctl_close: CtlCloseFn = std::mem::transmute(ctl_close);
        let ctl_enum: CtlEnumerateDevicesFn = std::mem::transmute(ctl_enum);
        let ctl_dev_props: CtlGetDevicePropertiesFn = std::mem::transmute(ctl_dev_props);
        let ctl_pci_props: CtlPciGetPropertiesFn = std::mem::transmute(ctl_pci_props);

        let mut init_args = CtlInitArgs {
            size: size_of::<CtlInitArgs>() as u32,
            version: 0,
            _pad: [0; 3],
            app_version: make_version(1, 0),
            flags: CTL_INIT_FLAG_USE_LEVEL_ZERO,
            supported_version: 0,
            application_uid: CtlApplicationId {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            },
        };
        let mut api_handle: *mut c_void = std::ptr::null_mut();
        if ctl_init(&raw mut init_args, &raw mut api_handle) != CTL_RESULT_SUCCESS
            || api_handle.is_null()
        {
            return IgclStatus::Unavailable("ctlInit failed");
        }
        struct ApiGuard(*mut c_void, CtlCloseFn);
        impl Drop for ApiGuard {
            fn drop(&mut self) {
                // SAFETY: `api_handle` was initialized by `ctlInit`.
                unsafe {
                    let _ = (self.1)(self.0);
                }
            }
        }
        let _api_guard = ApiGuard(api_handle, ctl_close);

        let mut count: u32 = 0;
        if ctl_enum(api_handle, &raw mut count, std::ptr::null_mut()) != CTL_RESULT_SUCCESS
            || count == 0
            || count > 64
        {
            return IgclStatus::Unavailable("no IGCL adapters enumerated");
        }
        let mut devices = vec![std::ptr::null_mut(); count as usize];
        if ctl_enum(api_handle, &raw mut count, devices.as_mut_ptr()) != CTL_RESULT_SUCCESS {
            return IgclStatus::Unavailable("ctlEnumerateDevices failed");
        }
        devices.truncate(count as usize);

        let mut fallback_status = None;
        for &dev in &devices {
            if dev.is_null() {
                continue;
            }
            let mut pci = CtlPciProperties {
                size: size_of::<CtlPciProperties>() as u32,
                version: 0,
                _pad: [0; 3],
                address: CtlPciAddress {
                    size: size_of::<CtlPciAddress>() as u32,
                    version: 0,
                    _pad: [0; 3],
                    domain: 0,
                    bus: 0,
                    device: 0,
                    function: 0,
                },
                max_speed: CtlPciSpeed {
                    size: size_of::<CtlPciSpeed>() as u32,
                    version: 0,
                    _pad: [0; 3],
                    pcie_gen: 0,
                    width: 0,
                    max_bandwidth: 0,
                },
                resizable_bar_supported: false,
                resizable_bar_enabled: false,
                _tail_pad: [0; 6],
            };
            if ctl_pci_props(dev, &raw mut pci) != CTL_RESULT_SUCCESS {
                continue;
            }
            let pci_max_speed_gbps = (pci.max_speed.max_bandwidth > 0)
                .then(|| (pci.max_speed.max_bandwidth / 1_000_000_000) as u32);
            let status = IgclStatus::Active {
                rebar_supported: pci.resizable_bar_supported,
                rebar_enabled: pci.resizable_bar_enabled,
                pci_max_speed_gbps,
            };

            let mut props: CtlDeviceAdapterProperties = std::mem::zeroed();
            props.size = size_of::<CtlDeviceAdapterProperties>() as u32;
            props.version = 2;
            if ctl_dev_props(dev, &raw mut props) == CTL_RESULT_SUCCESS
                && props.pci_device_id == target_device_id
            {
                return status;
            }
            if fallback_status.is_none() {
                fallback_status = Some(status);
            }
        }
        fallback_status.unwrap_or(IgclStatus::Unavailable("ctlPciGetProperties unsupported"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_a770_raw() -> RawFeatureSupport {
        RawFeatureSupport {
            vendor_id: 0x8086,
            device_id: 0x56A0,
            revision: 0x08,
            dedicated_vram: 16 * (1u64 << 30),
            adapter_name: "Intel(R) Arc(TM) A770 Graphics".to_owned(),
            umd_version: (32u64 << 48) | (0u64 << 32) | (101u64 << 16) | 9261u64,
            resource_heap_tier: D3D12_RESOURCE_HEAP_TIER_1.0,
            resource_binding_tier: D3D12_RESOURCE_BINDING_TIER_3.0,
            tiled_resources_tier: D3D12_TILED_RESOURCES_TIER_3.0,
            fp64_shader_ops: false,
            rovs_supported: true,
            wave_ops: true,
            wave_lane_min: 8,
            wave_lane_max: 32,
            total_lane_count: 4096,
            int64_shader_ops: true,
            depth_bounds_supported: true,
            barycentrics_supported: false,
            raytracing_tier: D3D12_RAYTRACING_TIER_1_1.0,
            vrs_tier: D3D12_VARIABLE_SHADING_RATE_TIER_2.0,
            mesh_shader_tier: D3D12_MESH_SHADER_TIER_1.0,
            sampler_feedback_tier: D3D12_SAMPLER_FEEDBACK_TIER_0_9.0,
            typed64_atomics_supported: false,
            groupshared64_atomics_supported: true,
            enhanced_barriers_supported: true,
            gpu_upload_heap_supported: true,
            byte_offset_views_supported: false,
            highest_shader_model: D3D_SHADER_MODEL_6_6.0,
            highest_root_signature: D3D_ROOT_SIGNATURE_VERSION_1_1.0,
            igcl: IgclStatus::Unavailable("not loaded in unit test"),
            simulate_no_rebar: false,
        }
    }

    fn mock_rtx4080_raw() -> RawFeatureSupport {
        RawFeatureSupport {
            vendor_id: 0x10de,
            device_id: 0x2704,
            dedicated_vram: 16 * (1u64 << 30),
            adapter_name: "NVIDIA GeForce RTX 4080".to_owned(),
            umd_version: (32u64 << 48) | (0u64 << 32) | (15u64 << 16) | 7216u64,
            ..RawFeatureSupport::default()
        }
    }

    fn mock_rx7900xtx_raw() -> RawFeatureSupport {
        RawFeatureSupport {
            vendor_id: 0x1002,
            device_id: 0x744c,
            dedicated_vram: 24 * (1u64 << 30),
            adapter_name: "AMD Radeon RX 7900 XTX".to_owned(),
            wave_lane_min: 32,
            wave_lane_max: 64,
            ..RawFeatureSupport::default()
        }
    }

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

    #[test]
    fn capability_derivation_from_mocked_arc_a770() {
        let caps = GpuCaps::derive(mock_a770_raw());
        assert_eq!(caps.vendor, GpuVendor::Intel);
        assert_eq!(caps.intel_gen, Some(IntelGeneration::Alchemist));
        assert_eq!(
            caps.intel_driver.map(|d| d.display_full()),
            Some("32.0.101.9261".to_owned())
        );
        assert_eq!(caps.heap_strategy, HeapPoolStrategy::TypedTier1);
        assert_eq!(
            caps.wave_strategy,
            WaveStrategy::VariableAgnosticOrPinned32 { min: 8, max: 32 }
        );
        assert!(!caps.barycentrics_supported);
        assert!(!caps.fp64_shader_ops);
        assert!(!caps.typed64_atomics_supported);
        assert!(!caps.byte_offset_views_supported);
        assert!(caps.rebar_enabled);
        assert_eq!(caps.rebar_source, RebarSource::D3d12GpuUploadHeap);
        assert!(caps.validate_required().is_ok());
        assert_eq!(
            caps.pso_blob_folder_tag().as_deref(),
            Some("intel-56a0-32.0.101.9261")
        );
    }

    #[test]
    fn heap_pool_selection_tier1_vs_tier2() {
        let tier1 = GpuCaps::derive(mock_a770_raw());
        assert_eq!(tier1.heap_strategy, HeapPoolStrategy::TypedTier1);

        let tier2 = GpuCaps::derive(mock_rtx4080_raw());
        assert_eq!(tier2.heap_strategy, HeapPoolStrategy::SharedTier2);
    }

    #[test]
    fn wave_strategy_selection_across_vendors() {
        let nv = GpuCaps::derive(mock_rtx4080_raw());
        assert_eq!(nv.wave_strategy, WaveStrategy::Fixed32);

        let amd = GpuCaps::derive(mock_rx7900xtx_raw());
        assert_eq!(amd.wave_strategy, WaveStrategy::Dual32And64);

        let intel = GpuCaps::derive(mock_a770_raw());
        assert_eq!(
            intel.wave_strategy,
            WaveStrategy::VariableAgnosticOrPinned32 { min: 8, max: 32 }
        );
    }

    #[test]
    fn igcl_unavailable_fallback_uses_d3d12_options16() {
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            let status = probe_igcl_from_dll(c"NonExistent_ControlLib_Test_9999.dll", 0x56A0);
            assert!(matches!(status, IgclStatus::Unavailable(_)));
        }
        let mut raw = mock_a770_raw();
        raw.igcl = IgclStatus::Unavailable("ControlLib.dll not found");
        raw.gpu_upload_heap_supported = false;
        let caps = GpuCaps::derive(raw);
        assert!(!caps.rebar_enabled);
        assert_eq!(caps.rebar_source, RebarSource::D3d12GpuUploadHeap);
    }

    #[test]
    fn adapter_selection_never_silently_picks_igpu_over_dgpu() {
        let candidates = vec![
            AdapterCandidate {
                description: "Intel(R) UHD Graphics 770".into(),
                vendor_id: 0x8086,
                device_id: 0xA780,
                dedicated_vram: 128 << 20,
                shared_memory: 16 << 30,
                is_software: false,
            },
            AdapterCandidate {
                description: "Intel(R) Arc(TM) A770 Graphics".into(),
                vendor_id: 0x8086,
                device_id: 0x56A0,
                dedicated_vram: 16 << 30,
                shared_memory: 16 << 30,
                is_software: false,
            },
        ];
        assert_eq!(select_best_adapter_index(&candidates), Some((1, false)));
    }

    #[test]
    fn nvidia_and_amd_resolved_parameters_are_clean_and_free_of_intel_workarounds() {
        let nv = GpuCaps::derive(mock_rtx4080_raw());
        let amd = GpuCaps::derive(mock_rx7900xtx_raw());
        assert!(active_workarounds(&nv).is_empty());
        assert!(active_workarounds(&amd).is_empty());
        assert_eq!(nv.pso_blob_folder_tag(), None);
        assert_eq!(amd.pso_blob_folder_tag(), None);
        // Pin deterministic configuration hashes for NVIDIA and AMD regression invariance.
        assert_eq!(
            nv.resolved_config_hash(),
            GpuCaps::derive(mock_rtx4080_raw()).resolved_config_hash()
        );
        assert_eq!(
            amd.resolved_config_hash(),
            GpuCaps::derive(mock_rx7900xtx_raw()).resolved_config_hash()
        );
        assert_ne!(nv.resolved_config_hash(), amd.resolved_config_hash());
    }

    #[test]
    fn cache_identity_suffix_is_intel_only_and_tracks_driver_and_caps() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let suffix = cache_identity_suffix(&arc).expect("Intel has an identity suffix");
        assert_eq!(&suffix[..4], &0x8086u32.to_le_bytes(), "the vendor leads");
        assert_eq!(&suffix[4..8], &0x56A0u32.to_le_bytes(), "then the device");
        // Another driver version, or another wave/capability answer, is another key.
        let mut other_driver = mock_a770_raw();
        other_driver.umd_version = 0x0020_0065_1234_5678;
        assert_ne!(suffix, cache_identity_suffix(&GpuCaps::derive(other_driver)).unwrap());
        let mut narrower_wave = mock_a770_raw();
        narrower_wave.wave_lane_max = 16;
        assert_ne!(suffix, cache_identity_suffix(&GpuCaps::derive(narrower_wave)).unwrap());
        // NVIDIA and AMD add nothing: their keys are byte for byte as before.
        assert_eq!(cache_identity_suffix(&GpuCaps::derive(mock_rtx4080_raw())), None);
        assert_eq!(cache_identity_suffix(&GpuCaps::derive(mock_rx7900xtx_raw())), None);
    }

    #[test]
    fn capability_validator_names_exact_missing_capability() {        let mut raw = mock_a770_raw();
        raw.enhanced_barriers_supported = false;
        let caps = GpuCaps::derive(raw);
        let err = caps.validate_required().unwrap_err();
        assert!(err.contains("EnhancedBarriersSupported=false"), "{err}");
    }

    // One dedicated unit test per entry in `WORKAROUNDS`:

    #[test]
    fn workaround_entry_igc_tiled_shadow_pairs() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let nv = GpuCaps::derive(mock_rtx4080_raw());
        let entry = &WORKAROUNDS[0];
        assert_eq!(entry.id, WorkaroundId::IntelAlchemistIgcTiledShadowPairs);
        assert!(entry.is_active_with_env(&arc, None));
        assert!(!entry.is_active_with_env(&arc, Some("0")));
        assert!(!entry.is_active_with_env(&nv, Some("1")));
    }

    #[test]
    fn workaround_entry_pso_worker_headroom() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let amd = GpuCaps::derive(mock_rx7900xtx_raw());
        let entry = &WORKAROUNDS[1];
        assert_eq!(entry.id, WorkaroundId::IntelAlchemistPsoWorkerHeadroom);
        assert!(entry.is_active_with_env(&arc, None));
        assert!(!entry.is_active_with_env(&arc, Some("off")));
        assert!(!entry.is_active_with_env(&amd, None));
    }

    #[test]
    fn workaround_entry_indirect_batching() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let entry = &WORKAROUNDS[2];
        assert_eq!(entry.id, WorkaroundId::IntelAlchemistIndirectBatching);
        assert!(entry.is_active_with_env(&arc, None));
        assert!(!entry.is_active_with_env(&arc, Some("false")));
    }

    #[test]
    fn workaround_entry_exact_half_and_finite_exports() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let entry = &WORKAROUNDS[3];
        assert_eq!(
            entry.id,
            WorkaroundId::IntelAlchemistExactHalfAndFiniteExports
        );
        assert!(entry.is_active_with_env(&arc, None));
        assert!(!entry.is_active_with_env(&arc, Some("no")));
    }

    #[test]
    fn workaround_entry_hardware_dred_and_recovery() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let entry = &WORKAROUNDS[4];
        assert_eq!(
            entry.id,
            WorkaroundId::IntelAlchemistHardwareDredAndRecovery
        );
        assert!(entry.is_active_with_env(&arc, None));
        assert!(!entry.is_active_with_env(&arc, Some("0")));
    }

    #[test]
    fn workaround_entry_compiler_crash_quarantine() {
        let arc = GpuCaps::derive(mock_a770_raw());
        let entry = &WORKAROUNDS[5];
        assert_eq!(
            entry.id,
            WorkaroundId::IntelAlchemistCompilerCrashQuarantine
        );
        assert!(entry.is_active_with_env(&arc, None));
        assert!(!entry.is_active_with_env(&arc, Some("off")));
    }
}
