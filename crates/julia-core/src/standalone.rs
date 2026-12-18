//! Standalone Xbox Scarlett title bootstrap when `game_scarlett_master.exe`
//! is launched directly by Windows without `shader_compiler.exe`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use larp_hle::{HleResolver, HostPolicy};
use larp_loader::LoadedImage;

use crate::configuration::{ModulePaths, JuliaIni, resolve_core_dirs};

/// Console-only DLL names provided by our native on-disk shims. Their IAT
/// slots in `game_scarlett_master.exe` and companion DLLs must remain bound
/// to the real shim DLLs so calls flow through the shim C-ABI trampolines.
const CONSOLE_SHIM_DLLS: &[&str] = &[
    "d3d12_xs.dll",
    "xg_xs.dll",
    "xapu.dll",
    "acphal.dll",
    "chad.dll",
    "xmem.dll",
    "gameinput.dll",
    "xcrdapi.dll",
    "xgameruntime.dll",
    "julia_core.dll",
];

fn is_console_shim_dll(dll: &str) -> bool {
    CONSOLE_SHIM_DLLS
        .iter()
        .any(|shim| shim.eq_ignore_ascii_case(dll))
}

/// Inspects the main process executable; if it is an Xbox Scarlett title
/// (imports any console shim DLL or ships beside `MicrosoftGame.config`),
/// performs the full standalone runtime & hook bootstrap.
#[cfg(windows)]
pub fn bootstrap_if_title(paths: &ModulePaths, ini: &JuliaIni) -> Result<()> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

    let manifest_path = paths.exe_dir.join("MicrosoftGame.config");
    let exe_bytes = match std::fs::read(&paths.exe_path) {
        Ok(b) => b,
        Err(_) => return Ok(()),
    };
    let Ok(exe_info) = larp_pe::ImageInfo::parse(&exe_bytes) else {
        return Ok(());
    };
    let imports_console_dll = exe_info
        .imports
        .iter()
        .any(|m| is_console_shim_dll(&m.dll));
    if !imports_console_dll && !manifest_path.is_file() {
        tracing::debug!(
            exe = %paths.exe_path.display(),
            "julia_core: host executable is not an Xbox Scarlett title; basic HLE runtime active"
        );
        return Ok(());
    }

    // SAFETY: `NULL` retrieves the base `HMODULE` of the current process's `.exe`.
    let main_module = unsafe { GetModuleHandleW(std::ptr::null()) };
    if main_module.is_null() {
        return Ok(());
    }

    larp_hle::modules::lifecycle::wait_for_previous();
    larp_hle::runtime::set_native_shims_dir(paths.exe_dir.clone());

    let cfg = resolve_core_dirs(&paths.exe_dir)?;
    let hash = blake3::hash(&exe_bytes).to_hex();
    match larp_game::identify(&hash) {
        Some(build) => tracing::info!(
            label = build.label,
            hash = %hash,
            base = format_args!("{:#x}", main_module as usize),
            "julia_core: standalone Scarlett title identified"
        ),
        None => tracing::info!(
            hash = %hash,
            base = format_args!("{:#x}", main_module as usize),
            "julia_core: standalone Scarlett title (unknown build hash)"
        ),
    }

    // Optional Ultrawide and ASI/DLL mods, matching `shader_compiler.exe run --execute`.
    larp::mods::start_ultrawide(Some(&paths.exe_dir));
    larp::mods::load_mods();
    // The embedded Menyoo trainer, hosted natively by this runtime instead of
    // an external dxgi proxy: its core is handed the title's image base here
    // and the back buffer at each Present ([`larp_gpu::host`]).
    larp_mods::start_menyoo(main_module as usize, &paths.exe_dir);
    // The embedded ViceLink multiplayer (its in-process server included),
    // driven from the same Present path through its HookHub.
    larp_mods::start_vicelink(main_module as usize);

    larp_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    larp_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    larp_hle::modules::dstorage::use_cache(cfg.cache_subdir("dstorage")?);

    // SAFETY: `main_module` is the live `HMODULE` of `paths.exe_path`, during
    // early single-threaded `_initterm` before title worker threads exist.
    let main_image = unsafe {
        LoadedImage::from_mapped_module(main_module, &paths.exe_path, &exe_bytes)
    }?;
    larp::repair_mapped_gi_ultra(&main_image, &hash);

    let raw_hash = blake3::hash(&exe_bytes);
    if let Some(heartbeat) = larp_loader::watchdog_heartbeat(main_image.base(), &raw_hash) {
        larp_hle::modules::d3d12x::feed_watchdog_at(heartbeat);
    }
    drop(exe_bytes);
    larp::collect_allocator(true);

    larp_hle::runtime::set_main_image(main_image.base());
    larp_hle::runtime::set_image_path(main_image.base(), &paths.exe_path);
    if !ini.title_args.is_empty() {
        larp_hle::modules::kernel::set_title_args(&paths.exe_path, &ini.title_args);
    }

    let manifest_text = std::fs::read_to_string(&manifest_path).unwrap_or_default();
    let title = larp_hle::runtime::Title::from_manifest(&manifest_text);
    let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id))?;
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    larp_hle::modules::files::mount_at('G', &paths.exe_dir);
    larp_hle::modules::files::mount_at('T', &temp);
    larp_hle::runtime::set_title(larp_hle::runtime::Title { storage, ..title });

    if let Some(console) = ini.console {
        larp_hle::console::set(console);
    }
    larp_hle::cardmem::ask(ini.card_budget_mb.map(|mb| mb << 20));

    // Reserve `< 4 GiB` VA cushion before host D3D12/upscalers allocate low VA space.
    larp_hle::modules::xmem::reserve_low4g_cushion();
    inhibit_display_sleep();

    let resolver = HleResolver::new(HostPolicy::default());
    let patched_main = main_image.patch_hle_imports(&resolver, &is_console_shim_dll)?;
    tracing::info!(
        patched_iat_slots = patched_main,
        "julia_core: installed HLE host-override IAT hooks on main executable"
    );

    // Patch any companion title DLLs already mapped by `ntdll` from `<exe_dir>`
    // (such as `XboxBvhBuilder.dll`, `Bink2Scarlett.dll`, `libHttpClient.GDK.dll`,
    // `amd_fidelityfx_loader_xbox.dll`, `XCurl.dll`).
    let mut patched_bases = HashSet::new();
    patched_bases.insert(main_image.base());
    patch_loaded_companion_dlls(
        &paths.exe_dir,
        crate::core_hmodule(),
        &resolver,
        &mut patched_bases,
    );

    // Install all shared discrete-GPU, subrender, BVH, pager, mips, MnK, and audio hooks.
    larp::install_title_execution_hooks(&main_image, &hash, &temp, ini.stream_budget_mb)?;

    // Register late-loaded title DLL handler (e.g. `amd_fidelityfx_upscaler_xbox.dll`)
    // so dynamic `LoadLibrary*` loads the native PE module and post-patches its
    // `clzero` loops and HLE host-override IAT slots.
    let title_dir = paths.exe_dir.clone();
    let seen = Mutex::new(patched_bases);
    larp_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        load_and_patch_late_title_dll(&title_dir, file, &seen)
    }));

    Ok(())
}

#[cfg(windows)]
fn inhibit_display_sleep() {
    unsafe extern "system" {
        fn SetThreadExecutionState(es_flags: u32) -> u32;
    }
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    // SAFETY: documented Win32 kernel32 thread execution state flags.
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
}

#[cfg(windows)]
fn patch_loaded_companion_dlls(
    title_dir: &Path,
    core_base: usize,
    resolver: &HleResolver,
    patched_bases: &mut HashSet<usize>,
) {
    for (base, dll_path) in enumerate_process_modules() {
        if base == 0 || base == core_base || patched_bases.contains(&base) {
            continue;
        }
        let Some(parent) = dll_path.parent() else {
            continue;
        };
        if !same_dir(parent, title_dir) {
            continue;
        }
        let Some(file_name) = dll_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_console_shim_dll(file_name) {
            continue;
        }
        if let Err(error) = patch_single_companion_dll(base, &dll_path, resolver) {
            tracing::warn!(
                dll = file_name,
                %error,
                "julia_core: skipped HLE IAT patching on companion DLL"
            );
        } else {
            patched_bases.insert(base);
        }
    }
}

#[cfg(windows)]
fn patch_single_companion_dll(
    base: usize,
    dll_path: &Path,
    resolver: &HleResolver,
) -> Result<()> {
    let bytes =
        std::fs::read(dll_path).with_context(|| format!("reading {}", dll_path.display()))?;
    // SAFETY: `base` is an already-mapped companion module inside this process.
    let loaded = unsafe { LoadedImage::from_mapped_module(base as *mut _, dll_path, &bytes) }?;
    let count = loaded.patch_hle_imports(resolver, &is_console_shim_dll)?;
    larp_hle::runtime::set_image_path(base, dll_path);
    tracing::debug!(
        dll = %dll_path.display(),
        base = format_args!("{base:#x}"),
        patched_iat_slots = count,
        "julia_core: patched companion title DLL"
    );
    Ok(())
}

#[cfg(windows)]
fn load_and_patch_late_title_dll(
    title_dir: &Path,
    file: &str,
    seen: &Mutex<HashSet<usize>>,
) -> std::result::Result<Option<usize>, String> {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;

    if is_console_shim_dll(file) || HostPolicy::default().allows(file) {
        return Ok(None);
    }
    let candidate = title_dir.join(file);
    if !candidate.is_file() {
        return Ok(None);
    }
    if let Some(existing) = larp_hle::runtime::image_named(file) {
        return Ok(Some(existing));
    }

    let wide: Vec<u16> = candidate.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a valid NUL-terminated path to a title-local DLL.
    let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if handle.is_null() {
        return Err(format!(
            "LoadLibraryExW({}) failed: {}",
            candidate.display(),
            std::io::Error::last_os_error()
        ));
    }
    let base = handle as usize;
    let mut guard = seen.lock().unwrap_or_else(|e| e.into_inner());
    if guard.insert(base) {
        let resolver = HleResolver::new(HostPolicy::default());
        if let Err(error) = patch_single_companion_dll(base, &candidate, &resolver) {
            tracing::warn!(
                dll = file,
                %error,
                "julia_core: late-loaded title DLL post-patch warning"
            );
        }
    }
    Ok(Some(base))
}

#[cfg(windows)]
fn enumerate_process_modules() -> Vec<(usize, PathBuf)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW,
        TH32CS_SNAPMODULE,
    };

    let mut out = Vec::new();
    // SAFETY: `0` snapshots the current process's loaded modules.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0) };
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return out;
    }
    let mut entry = MODULEENTRY32W {
        dwSize: core::mem::size_of::<MODULEENTRY32W>() as u32,
        ..unsafe { core::mem::zeroed() }
    };
    // SAFETY: valid snapshot handle and sized `MODULEENTRY32W`.
    if unsafe { Module32FirstW(snap, &mut entry) } != 0 {
        loop {
            let end = entry
                .szExePath
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExePath.len());
            if end > 0 {
                let path = PathBuf::from(OsString::from_wide(&entry.szExePath[..end]));
                out.push((entry.modBaseAddr as usize, path));
            }
            // SAFETY: advancing within the same valid snapshot.
            if unsafe { Module32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    // SAFETY: closing snapshot handle created above.
    unsafe {
        CloseHandle(snap);
    }
    out
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}
