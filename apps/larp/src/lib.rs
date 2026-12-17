//! Shared title-execution hooks, discrete-GPU translation detours, and
//! allocator pressure integration used by both `shader_compiler.exe` (`apps/larp`) and
//! `vodka_core.dll` (`crates/vodka-core`).

pub mod copyback;
pub mod first_person_fov;
pub mod gi_ultra;
pub mod heap_events;
pub mod hooks;
pub mod mips;
pub mod mods;
pub mod pieces;
pub mod rain;
pub mod subrender;
pub mod weather;

use std::path::Path;

use anyhow::Result;

#[cfg(windows)]
const MI_OPTION_PURGE_DELAY: i32 = 15;
#[cfg(windows)]
const MI_OPTION_PAGE_COMMIT_ON_DEMAND: i32 = 40;

#[cfg(windows)]
unsafe extern "C" {
    fn mi_option_set_default(option: i32, value: std::ffi::c_long);
    fn mi_collect(force: bool);
}

/// Applies DarlingLucia / MiniXS mimalloc v3 purge-delay and on-demand page
/// commit defaults (respecting explicit `MIMALLOC_*` environment variables).
#[cfg(windows)]
pub fn tune_allocator() {
    // SAFETY: writes mimalloc's option table for valid v3 option ids only.
    unsafe {
        mi_option_set_default(MI_OPTION_PURGE_DELAY, 200);
        mi_option_set_default(MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1);
    }
}

#[cfg(not(windows))]
pub fn tune_allocator() {}

pub fn collect_allocator(force: bool) {
    #[cfg(windows)]
    // SAFETY: `mi_collect` is thread-safe and exported by the linked mimalloc v3 allocator.
    unsafe {
        mi_collect(force);
    }
    #[cfg(not(windows))]
    let _ = force;
}

/// Minimum interval between forced process-wide mimalloc arena purges while
/// sustained at [`larp_gpu::ram_pressure::RamLevel::Critical`].
const FORCE_COLLECT_COOLDOWN_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectAction {
    None,
    Soft,
    Force,
}

pub fn decide_allocator_collect(
    previous: larp_gpu::ram_pressure::RamLevel,
    current: larp_gpu::ram_pressure::RamLevel,
    last_force_ms: u64,
    now_ms: u64,
) -> (CollectAction, u64) {
    use larp_gpu::ram_pressure::RamLevel;
    match current {
        RamLevel::Normal | RamLevel::Moderate => (CollectAction::None, last_force_ms),
        RamLevel::High => {
            if current > previous {
                (CollectAction::Soft, last_force_ms)
            } else {
                (CollectAction::None, last_force_ms)
            }
        }
        RamLevel::Critical => {
            if current > previous
                || last_force_ms == 0
                || now_ms.saturating_sub(last_force_ms) >= FORCE_COLLECT_COOLDOWN_MS
            {
                (CollectAction::Force, now_ms)
            } else {
                (CollectAction::None, last_force_ms)
            }
        }
    }
}

fn allocator_clock_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    (EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64).saturating_add(1)
}

pub fn on_ram_pressure_trim(level: larp_gpu::ram_pressure::RamLevel) {
    use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
    static LAST_FORCE_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_LEVEL: AtomicU8 =
        AtomicU8::new(larp_gpu::ram_pressure::RamLevel::Normal.as_u8());

    let previous =
        larp_gpu::ram_pressure::RamLevel::from_u8(LAST_LEVEL.swap(level.as_u8(), Relaxed));
    let now_ms = allocator_clock_ms();
    let last_force_ms = LAST_FORCE_MS.load(Relaxed);
    let (action, next_force_ms) = decide_allocator_collect(previous, level, last_force_ms, now_ms);
    if next_force_ms != last_force_ms {
        LAST_FORCE_MS.store(next_force_ms, Relaxed);
    }
    match action {
        CollectAction::None => {}
        CollectAction::Soft => collect_allocator(false),
        CollectAction::Force => collect_allocator(true),
    }
}

/// Applies the Ultra GI reflection range fix directly to an already-mapped
/// standalone title image in memory under `VirtualProtect`.
#[cfg(windows)]
pub fn repair_mapped_gi_ultra(image: &larp_loader::LoadedImage, hash: &str) {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    if hash != gi_ultra::BUILD {
        return;
    }
    let end = (gi_ultra::TABLE as usize).saturating_add(gi_ultra::SIZE);
    if end > image.info().size_of_image as usize {
        return;
    }
    let ptr = (image.base() + gi_ultra::TABLE as usize) as *mut u8;
    let mut old = 0u32;
    // SAFETY: range lies within `image.info().size_of_image` before title rendering starts.
    if unsafe { VirtualProtect(ptr.cast(), gi_ultra::SIZE, PAGE_READWRITE, &mut old) } == 0 {
        tracing::warn!("reflections: VirtualProtect on GI table failed, leaving ranges unchanged");
        return;
    }
    // SAFETY: `ptr..ptr + SIZE` is now readable and writable on this single init thread.
    let repaired = unsafe { gi_ultra::repair(std::slice::from_raw_parts_mut(ptr, gi_ultra::SIZE)) };
    let mut ignored = 0u32;
    // SAFETY: restoring previous page protection.
    unsafe { VirtualProtect(ptr.cast(), gi_ultra::SIZE, old, &mut ignored) };
    if repaired {
        tracing::info!("reflections: restored finite Ultra GI ranges in the mapped image");
    } else {
        tracing::warn!("reflections: unrecognized GI table, leaving ranges unchanged");
    }
}

/// Installs all pre-execution runtime hooks, VEHs, settings, upscaler bindings,
/// and discrete-GPU translation detours onto `image`.
pub fn install_title_execution_hooks(
    image: &larp_loader::LoadedImage,
    hash: &str,
    temp_dir: &Path,
    stream_budget_mb: Option<u64>,
) -> Result<()> {
    install_prompt_hooks(image, hash);
    larp_hle::modules::gameinput::install_dualsense_triggers();
    larp_hle::modules::placement::start();
    larp_hle::modules::dstorage::register_ram_pressure();
    larp_gpu::ram_pressure::on_trim(on_ram_pressure_trim);
    larp_hle::settings::load(larp_hle::runtime::title().settings_file());
    larp_loader::report_crashes();
    if std::env::var_os("LARP_PARACHUTE_GUARD").is_some_and(|value| value == "1") {
        if larp_loader::enable_parachute_guard(hash, image.base()) {
            tracing::info!("parachute mission guard enabled");
        } else {
            tracing::warn!("parachute mission guard unavailable for this title image");
        }
    }
    larp_loader::log_crashes_to(temp_dir.with_file_name("crashes.log"));
    larp_hle::modules::kernel::report_host_aborts();
    larp_hle::modules::kernel::save_pipelines_on_console_close();
    larp_hle::runtime::use_console_timers();
    larp_hle::modules::d3d12x::stacks_at_stall(larp_loader::dump_stacks);
    #[cfg(feature = "diagnostics")]
    diagnostics();

    // Must run before other detours: relocates per-worker arrays and updates RIP-relative loads.
    subrender::recording_threads(hash, image.base());
    bvh_builder(image, hash)?;
    hooks::constant_uploads(hash, image.base());
    hooks::fence_wait(hash, image.base());
    hooks::spatial_audio_init(hash, image.base());
    // SAFETY: image matches `hash` and title rendering threads have not started.
    unsafe { hooks::audio_mix_unlock(hash, image.base()) };
    hooks::capacities(hash, image.base());
    // SAFETY: mapped image for `hash`, before title worker threads run.
    unsafe { hooks::range_allocator(hash, image.base()) };
    pieces::install(hash, image.base()).map_err(anyhow::Error::msg)?;
    hooks::stream_pager(hash, image.base(), stream_budget_mb.map(|mb| mb << 20))
        .map_err(anyhow::Error::msg)?;
    mips::install(hash, image.base()).map_err(anyhow::Error::msg)?;
    hooks::streamed_final(hash, image.base());
    larp_hle::mouselook::install_for(hash, image.base());
    larp_hle::vehicle::install_for(hash, image.base());
    larp_hle::native_actions::install_for(hash, image.base());
    hooks::render_phases(hash, image.base());
    hooks::render_phases_create(hash, image.base());
    hooks::reflex(hash, image.base());
    hooks::global_tables(hash, image.base());
    hooks::descriptor_tables(hash, image.base());
    hooks::wcheap_final(hash, image.base());
    let rr_at_start = dlss(hash, image)?;
    larp_gpu::require_gameplay_device().map_err(anyhow::Error::msg)?;
    apply_denoiser_patches(hash, image.base(), rr_at_start);
    hooks::view_pool_free(hash, image.base());
    hooks::stream_band_choice(hash, image.base());
    hooks::settings(hash, image.base());
    hooks::first_person(hash, image.base());
    hooks::turn_limit(hash, image.base());
    hooks::population(hash, image.base());
    hooks::aim_vignette(hash, image.base());
    hooks::rain_height_range(hash, image.base());
    weather::install(hash, image.base());
    rain::install(
        hash,
        image.base(),
        image.info().size_of_image as usize,
        weather::installed(),
    );
    copyback::install(hash, image.base()).map_err(anyhow::Error::msg)?;
    hooks::mip_counts(hash, image.base());
    #[cfg(feature = "diagnostics")]
    hooks::speech(hash, image.base());
    hooks::video_planes(hash, image.base());
    heap_events::heap_events(hash, image.base());
    Ok(())
}

fn install_prompt_hooks(image: &larp_loader::LoadedImage, hash: &str) {
    use larp_game::prompts::Style;
    use larp_hle::modules::gameinput::mnk::{self, PromptMode};

    let env_style = std::env::var("LARP_PROMPTS")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase());
    enum SelectedPrompts {
        Auto,
        Fixed(Style),
        Off,
    }
    let selected = match env_style.as_deref() {
        Some("0" | "off" | "xbox" | "none") => SelectedPrompts::Off,
        Some("playstation" | "ps" | "dualsense") => SelectedPrompts::Fixed(Style::PlayStation),
        Some("keys" | "keycaps" | "keyboard" | "kb") => SelectedPrompts::Fixed(Style::KeyCaps),
        Some("auto") => SelectedPrompts::Auto,
        _ => match mnk::prompt_mode() {
            PromptMode::Auto => SelectedPrompts::Auto,
            PromptMode::Keys => SelectedPrompts::Fixed(Style::KeyCaps),
            PromptMode::PlayStation => SelectedPrompts::Fixed(Style::PlayStation),
            PromptMode::Xbox => SelectedPrompts::Off,
        },
    };
    if mnk::enabled() {
        larp_game::prompts::use_bound_keys(mnk::bound_keys());
    }
    if let Some(b) = larp_game::identify(hash) {
        match selected {
            SelectedPrompts::Auto => {
                let at_start = if larp_hle::modules::gameinput::playstation::connected() {
                    Some(Style::PlayStation)
                } else if larp_hle::modules::gameinput::xinput_connected() {
                    None
                } else if mnk::enabled() {
                    Some(Style::KeyCaps)
                } else {
                    None
                };
                let pick: larp_game::prompts::hook::Pick = Box::new(move || {
                    use larp_hle::modules::gameinput::LastInput;
                    match larp_hle::modules::gameinput::last_input() {
                        None => at_start,
                        Some(LastInput::KeyboardMouse) => Some(Style::KeyCaps),
                        Some(LastInput::PlayStationPad) => Some(Style::PlayStation),
                        Some(LastInput::Pad) => None,
                    }
                });
                // SAFETY: image is mapped and no title threads run yet.
                match unsafe {
                    larp_game::prompts::hook::install(
                        image,
                        b.key_prompts,
                        vec![Style::KeyCaps, Style::PlayStation],
                        pick,
                    )
                } {
                    Ok(()) => {
                        println!("prompts        live auto (KBM / PlayStation / Xbox): hook placed")
                    }
                    Err(refused) => println!("prompts        live auto: {refused}"),
                }
            }
            SelectedPrompts::Fixed(style) => {
                let label = match style {
                    Style::PlayStation => "PlayStation symbols",
                    Style::KeyCaps => "Keyboard key caps",
                };
                let pick: larp_game::prompts::hook::Pick = Box::new(move || Some(style));
                // SAFETY: image is mapped and no title threads run yet.
                match unsafe {
                    larp_game::prompts::hook::install(image, b.key_prompts, vec![style], pick)
                } {
                    Ok(()) => println!("prompts        {label}: hook placed"),
                    Err(refused) => println!("prompts        {label}: {refused}"),
                }
            }
            SelectedPrompts::Off => {}
        }
    }
}

fn bvh_builder(image: &larp_loader::LoadedImage, hash: &str) -> Result<()> {
    use larp_hle::bvh;
    const DLL: &str = "xboxbvhbuilder";
    const PREBUILD: &str = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@";
    let imports = [
        (PREBUILD, bvh::prebuild as *const () as usize),
        (
            "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@",
            bvh::build as *const () as usize,
        ),
        (
            "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@",
            bvh::rehydrate as *const () as usize,
        ),
        (
            "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@",
            bvh::copy as *const () as usize,
        ),
    ];
    let bound = |symbol: &str| image.bound_import(DLL, symbol).is_some_and(|(_, at)| at != 0);
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| !bound(symbol)) {
        tracing::warn!(
            "hook: none for the ray-tracing structure builder: no bound import {missing}"
        );
        return Ok(());
    }
    if !hooks::bvh_memory(hash, image.base()) {
        tracing::warn!(
            "hook: none for the ray-tracing structure builder: its structure memory's functions are not detoured"
        );
        return Ok(());
    }
    let mut console_prebuild = 0;
    for (symbol, entry) in imports {
        let original = image.hook_import(DLL, symbol, entry)?;
        if symbol == PREBUILD {
            console_prebuild = original.unwrap_or(0);
        }
        tracing::debug!("hook: {symbol} (host ray tracing)");
    }
    bvh::now_hooked(console_prebuild);
    Ok(())
}

fn dlss(hash: &str, image: &larp_loader::LoadedImage) -> Result<bool> {
    use larp_hle::dlss;
    let mode = larp_game::hooks::hooks(hash).and_then(|h| h.upscaler_mode);
    if !dlss::wanted() {
        if let Some(mode) = mode {
            hooks::upscaler_fallback(image.base(), &mode);
        }
        return Ok(false);
    }
    let not_used = |why: &str| {
        println!("dlss           not used: {why}");
        dlss::not_used(why);
    };
    const DLL: &str = "amd_fidelityfx_loader_xbox";
    let Some(mode) = mode else {
        not_used("no hooks for this build (the upscaler's pick)");
        return Ok(false);
    };
    let imports = [
        ("ffxCreateContext", dlss::create_context as *const () as usize),
        ("ffxDestroyContext", dlss::destroy_context as *const () as usize),
        ("ffxDispatch", dlss::dispatch as *const () as usize),
        ("ffxQuery", dlss::query as *const () as usize),
    ];
    if let Some((missing, _)) = imports
        .iter()
        .find(|(symbol, _)| image.bound_import(DLL, symbol).is_none())
    {
        not_used(&format!("no import {missing}"));
        return Ok(false);
    }
    let mut ready = false;
    for (upscaler, name, prepared) in [
        (dlss::DLSS, "DLSS", dlss::prepare()),
        (dlss::FSR, "FSR", larp_hle::fsr::prepare()),
        (dlss::XESS, "XeSS", larp_hle::xess::prepare()),
    ] {
        match prepared {
            Ok(line) => {
                println!("dlss           {name}: {line}");
                ready = true;
            }
            Err(why) => {
                println!("dlss           {name} not there: {why}");
                dlss::missing(upscaler, &why);
            }
        }
    }
    if !ready {
        hooks::upscaler_fallback(image.base(), &mode);
        not_used("none of DLSS, FSR and XeSS is there");
        return Ok(false);
    }
    for (symbol, entry) in imports {
        image.hook_import(DLL, symbol, entry)?;
        tracing::debug!("hook: {symbol} (LARP_UPSCALER)");
    }
    let hooked = hooks::upscaler_mode(image.base(), &mode);
    if hooked {
        hooks::camera_source(hash, image.base());
        for line in larp_hle::dlssfg::prepare() {
            println!("dlss           {line}");
        }
    }
    Ok(hooked && dlss::rr_at_start() && larp_hle::rr::asked())
}

fn apply_denoiser_patches(hash: &str, base: usize, _rr_active: bool) {
    let Some(build) = larp_game::identify(hash) else {
        return;
    };
    let setting = std::env::var("LARP_TITLE_DENOISERS").unwrap_or_default();
    let setting = setting.trim();
    let (why, lists): (&str, &[&[larp_game::CodePatch]]) = if setting == "0" {
        (
            "LARP_TITLE_DENOISERS=0",
            &[build.denoiser_filters, build.denoiser_histories],
        )
    } else if setting.eq_ignore_ascii_case("reflections") {
        ("LARP_TITLE_DENOISERS=reflections", &[build.denoiser_filters])
    } else {
        ("", &[])
    };
    let mut patched = 0usize;
    for list in lists {
        for p in *list {
            // SAFETY: checked `expect` bytes inside the mapped title image before title threads start.
            match unsafe { larp_loader::patch(base + p.rva, p.expect, p.write) } {
                Ok(()) => patched += 1,
                Err(e) => tracing::warn!(
                    patch = p.name,
                    rva = format_args!("{:#x}", p.rva),
                    "{why}: denoiser patch skipped: {e}"
                ),
            }
        }
    }
    if patched > 0 {
        println!("dlss           {why}: patched {patched} title denoiser site(s)");
    }
}

#[cfg(feature = "diagnostics")]
fn diagnostics() {
    larp_loader::dump_stacks_on_schedule();
    larp_hle::modules::audio::timing_probe();
}
