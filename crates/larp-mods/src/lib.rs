//! Third-party mod cores hosted natively inside the runtime instead of being
//! loaded as external proxy DLLs: the Menyoo DX12 trainer is driven and drawn
//! from the runtime's own Present path and window procedure.
//!
//! The mod keeps its own game hooks; the runtime owns the swap chain, so the
//! mod core is handed the back buffer at Present time through its documented
//! host-embedding API rather than hooking DXGI itself.

#![cfg(windows)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandQueue, ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;

/// The embedded trainer is up (set once by [`start_menyoo`]).
static MENYOO: AtomicBool = AtomicBool::new(false);
/// The embedded multiplayer is up (set once by [`start_vicelink`]).
static VICELINK: AtomicBool = AtomicBool::new(false);

/// Whether the embedded trainer runs (`LARP_MENYOO=0` turns it off).
pub fn menyoo_wanted() -> bool {
    std::env::var("LARP_MENYOO").map_or(true, |value| {
        !matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

/// Starts the embedded Menyoo trainer for the title loaded at `image_base`,
/// with its data under `<game_dir>\menyooStuff`. Runs once.
pub fn start_menyoo(image_base: usize, game_dir: &Path) {
    if MENYOO.load(Ordering::Acquire) || !menyoo_wanted() || image_base == 0 {
        return;
    }
    // Menyoo's opt-in gate is read once; the runtime is its host, not a proxy.
    // SAFETY: called from the runtime's startup bootstrap, before the title's
    // threads read the environment.
    unsafe { std::env::set_var("MENYOO_DX12", "1") };
    menyoo_dx12::config::set_default_stuff_dir(game_dir.join("menyooStuff"));
    menyoo_dx12::set_title_image_base(image_base);
    menyoo_dx12::set_title_attach_scanning(true);
    MENYOO.store(true, Ordering::Release);
    tracing::info!(base = format_args!("{image_base:#x}"), "menyoo: embedded trainer started");
}

/// Whether the embedded trainer is up.
pub fn menyoo_running() -> bool {
    MENYOO.load(Ordering::Acquire)
}

/// The runtime's presentation window: Menyoo's input follows its focus.
pub fn menyoo_window(hwnd: usize, focused: bool) {
    if !menyoo_running() || hwnd == 0 {
        return;
    }
    menyoo_dx12::set_swapchain_hwnd(hwnd);
    menyoo_dx12::set_swapchain_focus_active(focused);
}

/// A key went down or up on the presentation window.
pub fn menyoo_key(vk: u32, down: bool) {
    if !menyoo_running() {
        return;
    }
    if down && vk != 0 && vk == menyoo_dx12::open_key_vk() {
        menyoo_dx12::notify_wndproc_open_key(false);
    }
}

/// Whether the trainer's open menu takes this key from the title.
pub fn menyoo_blocks_key(vk: u32) -> bool {
    menyoo_running() && menyoo_dx12::blocks_game_vk(vk)
}

/// Draws the trainer over `back`, which the caller leaves in
/// `RENDER_TARGET`: call before the present's transition to `PRESENT`.
pub fn menyoo_present(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    format: DXGI_FORMAT,
    size: (u32, u32),
) {
    if !menyoo_running() {
        return;
    }
    menyoo_dx12::note_present_frame();
    let _ = menyoo_dx12::record_present_postfx(device, list, back, format);
    if menyoo_dx12::has_overlay_to_draw() {
        let _ = menyoo_dx12::record_present_overlay(device, list, back, format, size);
    }
}

/// Whether the embedded multiplayer runs (`LARP_VICELINK=0` turns it off).
pub fn vicelink_wanted() -> bool {
    std::env::var("LARP_VICELINK").map_or(true, |value| {
        !matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

/// Starts the embedded ViceLink multiplayer (its in-process server included)
/// from the runtime's own module. Runs once.
pub fn start_vicelink(hmodule: usize) {
    if VICELINK.load(Ordering::Acquire) || !vicelink_wanted() || hmodule == 0 {
        return;
    }
    // The runtime owns Present (not a DXGI proxy): claim the host role in the
    // shared hub before the mod's own runtime attaches to it.
    if let Ok(hub) = vicelink_hookhub::HookHub::attach_or_create()
        && hub.claim_present_host(false)
    {
        tracing::info!("vicelink: the runtime is the Present host");
    }
    ViceLink::host_start(hmodule);
    VICELINK.store(true, Ordering::Release);
    tracing::info!("vicelink: embedded multiplayer started");
}

/// Whether the embedded multiplayer is up.
pub fn vicelink_running() -> bool {
    VICELINK.load(Ordering::Acquire)
}

/// Whether either embedded mod is up.
pub fn any_running() -> bool {
    menyoo_running() || vicelink_running()
}

/// Draws every embedded mod over `back`, which the caller leaves in
/// `RENDER_TARGET` on an open `list`.
#[allow(clippy::too_many_arguments)]
pub fn present_all(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    swap_chain: &IDXGISwapChain3,
    hwnd: usize,
    format: DXGI_FORMAT,
    size: (u32, u32),
    backbuffer_index: u32,
) {
    menyoo_present(device, list, back, format, size);
    vicelink_present(
        device,
        queue,
        list,
        back,
        swap_chain,
        hwnd,
        format,
        size,
        backbuffer_index,
    );
}

/// Dispatches the multiplayer's HookHub Present subscribers over `back`,
/// which the caller leaves in `RENDER_TARGET` on an open `list`.
#[allow(clippy::too_many_arguments)]
pub fn vicelink_present(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    swap_chain: &IDXGISwapChain3,
    hwnd: usize,
    format: DXGI_FORMAT,
    size: (u32, u32),
    backbuffer_index: u32,
) {
    if !vicelink_running() {
        return;
    }
    let Ok(hub) = vicelink_hookhub::HookHub::attach_or_create() else {
        return;
    };
    // The input subclass and resize callbacks find the host's swap chain and
    // window through the hub when the Present host is the embedding runtime.
    hub.set_active_swapchain(
        swap_chain.as_raw() as *mut core::ffi::c_void,
        hwnd as *mut core::ffi::c_void,
    );
    hub.notify_present_frame();
    if !hub.any_present_wants_draw() {
        return;
    }
    let ctx = vicelink_hookhub::PresentFrameCtx {
        struct_size: std::mem::size_of::<vicelink_hookhub::PresentFrameCtx>() as u32,
        width: size.0,
        height: size.1,
        dxgi_format: format.0 as u32,
        backbuffer_index,
        _pad: 0,
        device: device.as_raw() as *mut core::ffi::c_void,
        queue: queue.as_raw() as *mut core::ffi::c_void,
        cmd_list: list.as_raw() as *mut core::ffi::c_void,
        backbuffer: back.as_raw() as *mut core::ffi::c_void,
        swapchain: swap_chain.as_raw() as *mut core::ffi::c_void,
        hwnd: hwnd as *mut core::ffi::c_void,
    };
    // SAFETY: the COM pointers above are live borrows of the caller's objects
    // for this call, `back` is in RENDER_TARGET and `list` is open.
    unsafe {
        hub.dispatch_present(&ctx);
    }
}
