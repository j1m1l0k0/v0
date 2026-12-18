//! The conservative profile a machine's hardware gets on first use: one
//! source of truth for the automatic application and the launcher's
//! suggestion. Tiers are deliberately conservative - the title's own
//! defaults are the floor, and every raise needs headroom in two resources
//! at once, because the expensive choices (native resolution, full texture
//! detail, long draw distance) fail by exhausting memory, not by being a few
//! percent slower.
//!
//! The 7 and 11 GiB texture boundaries are the ones the Setup check already
//! recommends: under 7 the full texture set does not fit beside the desktop,
//! under 11 it fits without headroom for the title's targets and streaming.
//! They are reviewed when the measured VRAM row of the overlay says they are
//! wrong.

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    /// `series-s` or `series-x`: the console memory profile the title runs as.
    pub console: &'static str,
    /// `dlss`, `fsr` (or the title's own when the value is not written).
    pub upscaler: &'static str,
    /// `performance`, `balanced`, `quality` (the upscaler's render scale).
    pub upscaler_mode: &'static str,
    /// `full`, `1 level down`, `2 levels down`.
    pub texture_detail: &'static str,
    /// `80%`, `90%`, `100%`.
    pub draw_scale: &'static str,
    pub crowd_density: &'static str,
    pub traffic_density: &'static str,
    /// Turns the runtime's dynamic render scale on (`LARP_DYN_PERF`).
    pub dynamic_scale: bool,
    // What the profile was read from, so the UI can say why.
    pub vram_gib: u32,
    pub ram_gib: u32,
    pub logical_cores: u32,
    pub vendor: &'static str,
}

const GIB: u64 = 1 << 30;

pub fn recommend(
    vram_bytes: Option<usize>,
    ram_bytes: Option<usize>,
    logical_cores: usize,
    vendor_id: Option<u32>,
) -> Profile {
    // Unknown is small: a machine that cannot say what it has gets the
    // lowest tier, never the benefit of the doubt.
    let vram_gib = (vram_bytes.unwrap_or(0) as u64 / GIB) as u32;
    let ram_gib = (ram_bytes.unwrap_or(0) as u64 / GIB) as u32;
    // Logical cores (threads): the launcher has no physical-core or topology
    // query, and threads are what the title's CPU work is spread over, so
    // the tiers are read on that number.
    let cores = logical_cores.max(1) as u32;
    let vendor = match vendor_id {
        Some(0x10de) => "nvidia",
        Some(0x1002) => "amd",
        Some(0x8086) => "intel",
        _ => "unknown",
    };
    // The upscaler the card can actually run: DLSS is NVIDIA-only, FSR works
    // everywhere (XeSS is offered on Arc in the UI, not chosen here).
    let upscaler = if vendor == "nvidia" { "dlss" } else { "fsr" };
    // Textures cost video memory per level (about a quarter of the nearest
    // set for each level down). Under 7 GiB there is no room for the full
    // set - the Setup check says the same - and under 11 the card is also
    // holding the desktop and the title's targets, so one level down.
    let texture_detail = if vram_gib < 7 {
        "2 levels down"
    } else if vram_gib < 11 {
        "1 level down"
    } else {
        "full"
    };
    // The upscaler's render size is the pixel cost: at 1080p, performance
    // draws at half width and height, quality at two thirds. Small cards
    // keep their budget with the cheaper modes; big ones afford the sharper.
    let upscaler_mode = if vram_gib < 8 {
        "performance"
    } else if vram_gib < 14 {
        "balanced"
    } else {
        "quality"
    };
    // Draw distance is CPU and video memory: cut it first where memory is
    // tight, keep it where it is not.
    let draw_scale = if vram_gib < 6 {
        "80%"
    } else if vram_gib < 10 {
        "90%"
    } else {
        "100%"
    };
    // Crowds and traffic are CPU simulation: a low thread count or little
    // system RAM is the reason to thin them, not the GPU.
    let (crowd_density, traffic_density) = if cores <= 6 || ram_gib < 12 {
        ("50%", "50%")
    } else if cores <= 8 || ram_gib < 16 {
        ("65%", "65%")
    } else {
        ("100%", "100%")
    };
    // Series X's memory profile only where the card clearly holds it: the
    // title's Series X budget expects 10 GiB of video memory by itself.
    let console = if vram_gib >= 16 && ram_gib >= 32 && cores >= 12 {
        "series-x"
    } else {
        "series-s"
    };
    Profile {
        console,
        upscaler,
        upscaler_mode,
        texture_detail,
        draw_scale,
        crowd_density,
        traffic_density,
        // The controller only lowers the render scale below the player's
        // choice and restores it, never above, so it is safe to leave on.
        dynamic_scale: true,
        vram_gib,
        ram_gib,
        logical_cores: cores,
        vendor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gib(g: u64) -> Option<usize> {
        Some((g * GIB) as usize)
    }

    #[test]
    fn unknown_hardware_gets_the_lowest_tier() {
        let profile = recommend(None, None, 1, None);
        assert_eq!(profile.texture_detail, "2 levels down");
        assert_eq!(profile.upscaler_mode, "performance");
        assert_eq!(profile.draw_scale, "80%");
        assert_eq!(profile.crowd_density, "50%");
        assert_eq!(profile.traffic_density, "50%");
        assert_eq!(profile.console, "series-s");
        assert_eq!(profile.upscaler, "fsr");
        assert_eq!(profile.vendor, "unknown");
    }

    #[test]
    fn vram_raises_textures_and_upscaler_quality_in_order() {
        let at = |vram| recommend(gib(vram), gib(32), 16, Some(0x10de));
        assert_eq!(at(6).texture_detail, "2 levels down");
        assert_eq!(at(8).texture_detail, "1 level down");
        assert_eq!(at(12).texture_detail, "full");
        assert_eq!(at(6).upscaler_mode, "performance");
        assert_eq!(at(8).upscaler_mode, "balanced");
        assert_eq!(at(16).upscaler_mode, "quality");
        assert_eq!(at(6).draw_scale, "90%");
        assert_eq!(at(4).draw_scale, "80%");
        assert_eq!(at(12).draw_scale, "100%");
    }

    #[test]
    fn cpu_and_ram_thin_the_population_before_the_gpu_does() {
        // Plenty of video memory does not give a 4-thread machine more AI.
        let weak = recommend(gib(16), gib(8), 4, Some(0x10de));
        assert_eq!((weak.crowd_density, weak.traffic_density), ("50%", "50%"));
        let mid = recommend(gib(16), gib(32), 8, Some(0x10de));
        assert_eq!((mid.crowd_density, mid.traffic_density), ("65%", "65%"));
        let strong = recommend(gib(16), gib(32), 16, Some(0x10de));
        assert_eq!((strong.crowd_density, strong.traffic_density), ("100%", "100%"));
    }

    #[test]
    fn series_x_only_with_headroom_in_all_three() {
        assert_eq!(
            recommend(gib(16), gib(32), 12, Some(0x10de)).console,
            "series-x"
        );
        assert_eq!(
            recommend(gib(16), gib(16), 12, Some(0x10de)).console,
            "series-s"
        );
        assert_eq!(
            recommend(gib(8), gib(32), 16, Some(0x10de)).console,
            "series-s"
        );
        assert_eq!(
            recommend(gib(16), gib(32), 8, Some(0x10de)).console,
            "series-s"
        );
    }

    #[test]
    fn nvidia_gets_dlss_and_everyone_else_fsr() {
        assert_eq!(recommend(None, None, 8, Some(0x10de)).upscaler, "dlss");
        for vendor in [Some(0x1002), Some(0x8086), None] {
            assert_eq!(recommend(None, None, 8, vendor).upscaler, "fsr");
        }
    }

    #[test]
    fn dynamic_scale_is_part_of_every_profile() {
        assert!(recommend(None, None, 1, None).dynamic_scale);
        assert!(recommend(gib(24), gib(64), 32, Some(0x10de)).dynamic_scale);
    }
}
