//! Third-party mod cores hosted natively inside the runtime instead of being
//! loaded as external proxy DLLs: the Menyoo DX12 trainer + Online Co-Op and
//! ViceLink multiplayer (with its embedded session server) are driven and drawn
//! from the runtime's own Present paths, window procedure, and input pipeline.
//!
//! Each mod keeps its own game hooks; the runtime owns the swap chain, so both
//! mod cores are handed the back buffer at Present time in `RENDER_TARGET` state
//! rather than hooking DXGI themselves.

#![cfg(windows)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandQueue, ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;

/// The embedded Menyoo trainer + Online Co-Op is up (set once by [`start_menyoo`]).
static MENYOO: AtomicBool = AtomicBool::new(false);
/// The embedded ViceLink multiplayer is up (set once by [`start_vicelink`]).
static VICELINK: AtomicBool = AtomicBool::new(false);

/// Mouse buttons whose `WM_*BUTTONDOWN` was swallowed by Menyoo so only their
/// matching `WM_*BUTTONUP` is swallowed (zero stuck mouse buttons).
static SWALLOWED_MOUSE_BTNS: AtomicU32 = AtomicU32::new(0);
/// 256-bit bitmap of virtual keys whose `WM_*KEYDOWN` was swallowed by Menyoo.
static SWALLOWED_VKS: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

fn clear_swallowed_inputs() {
    SWALLOWED_MOUSE_BTNS.store(0, Ordering::Relaxed);
    for word in &SWALLOWED_VKS {
        word.store(0, Ordering::Relaxed);
    }
}

fn mark_swallowed_vk(vk: u32) {
    if vk < 256 {
        let idx = (vk >> 5) as usize;
        let bit = 1u32 << (vk & 31);
        SWALLOWED_VKS[idx].fetch_or(bit, Ordering::Relaxed);
    }
}

fn take_swallowed_vk(vk: u32) -> bool {
    if vk < 256 {
        let idx = (vk >> 5) as usize;
        let bit = 1u32 << (vk & 31);
        (SWALLOWED_VKS[idx].fetch_and(!bit, Ordering::Relaxed) & bit) != 0
    } else {
        false
    }
}

/// Whether the embedded Menyoo trainer + Online Co-Op runs (`LARP_MENYOO=0` turns it off).
pub fn menyoo_wanted() -> bool {
    std::env::var("LARP_MENYOO").map_or(true, |value| {
        !matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

/// Starts the embedded Menyoo trainer + Online Co-Op for the title loaded at
/// `image_base`, with its data under `<game_dir>\menyooStuff`. Runs once.
pub fn start_menyoo(image_base: usize, game_dir: &Path) {
    if MENYOO.load(Ordering::Acquire) || !menyoo_wanted() || image_base == 0 {
        return;
    }
    let stuff_dir = game_dir.join("menyooStuff");
    if !menyoo_dx12::enable_proxy_mode(Some(stuff_dir.clone())) {
        return;
    }
    menyoo_dx12::set_proxy_scan_base(image_base);
    let attach = menyoo_dx12::set_title_image_base_result(image_base);
    if menyoo_dx12::hook::is_installed() {
        tracing::info!(
            base = format_args!("{image_base:#x}"),
            status = %menyoo_dx12::title_attach_status(),
            "menyoo: embedded trainer + online co-op started"
        );
    } else {
        menyoo_dx12::set_title_attach_scanning(true);
        tracing::info!(
            base = format_args!("{image_base:#x}"),
            reason = attach.err().unwrap_or("pending"),
            "menyoo: embedded trainer + online co-op started; retrying main-thread hook in background"
        );
        let _ = std::thread::Builder::new()
            .name("menyoo-attach".into())
            .spawn(move || {
                for attempt in 0u32..120 {
                    if menyoo_dx12::hook::is_installed() {
                        return;
                    }
                    let rvas = menyoo_dx12::trainer::RvaTable::load(&stuff_dir);
                    if !rvas.loaded || rvas.main_tick_callsite == 0 {
                        menyoo_dx12::set_title_attach_scanning(false);
                        return;
                    }
                    let target = menyoo_dx12::auto_detect_title_image_base(&rvas).unwrap_or(image_base);
                    let _ = menyoo_dx12::set_title_image_base_result(target);
                    if menyoo_dx12::hook::is_installed() {
                        tracing::info!(
                            base = format_args!("{target:#x}"),
                            status = %menyoo_dx12::title_attach_status(),
                            "menyoo: main-thread hook attached"
                        );
                        return;
                    }
                    let wait = if attempt < 10 {
                        Duration::from_millis(500)
                    } else if attempt < 35 {
                        Duration::from_secs(2)
                    } else {
                        Duration::from_secs(5)
                    };
                    std::thread::sleep(wait);
                }
            });
    }
    MENYOO.store(true, Ordering::Release);
}

/// Whether the embedded Menyoo trainer + Online Co-Op is up.
pub fn menyoo_running() -> bool {
    MENYOO.load(Ordering::Acquire)
}

/// Active Win32 virtual key configured to open Menyoo (`0` when disabled).
pub fn menyoo_open_vk() -> u32 {
    if menyoo_running() {
        menyoo_dx12::open_key_vk()
    } else {
        0
    }
}

/// The runtime's presentation window: Menyoo's input follows its focus.
pub fn menyoo_window(hwnd: usize, focused: bool) {
    if !menyoo_running() || hwnd == 0 {
        return;
    }
    menyoo_dx12::set_swapchain_hwnd(hwnd);
    if focused {
        menyoo_dx12::set_swapchain_focus_active(true);
    } else {
        clear_swallowed_inputs();
        menyoo_dx12::notify_focus_lost();
    }
}

fn mouse_btn_bit(msg: u32, wparam: usize) -> Option<(u32, bool)> {
    match msg {
        0x0201 => Some((1 << 0, false)), // WM_LBUTTONDOWN
        0x0202 => Some((1 << 0, true)),  // WM_LBUTTONUP
        0x0204 => Some((1 << 1, false)), // WM_RBUTTONDOWN
        0x0205 => Some((1 << 1, true)),  // WM_RBUTTONUP
        0x0207 => Some((1 << 2, false)), // WM_MBUTTONDOWN
        0x0208 => Some((1 << 2, true)),  // WM_MBUTTONUP
        0x020B => {
            let xbtn = ((wparam >> 16) & 0xFFFF) as u32;
            Some((if xbtn == 2 { 1 << 4 } else { 1 << 3 }, false))
        }
        0x020C => {
            let xbtn = ((wparam >> 16) & 0xFFFF) as u32;
            Some((if xbtn == 2 { 1 << 4 } else { 1 << 3 }, true))
        }
        _ => None,
    }
}

/// Processes a Win32 message on the presentation window for Menyoo (open key,
/// mouse wheel, Spooner LMB/RMB, Online Co-Op text prompts, and key blocking).
/// Returns `true` when the message was consumed and must not reach the game.
pub fn menyoo_wndproc(hwnd: usize, msg: u32, wparam: usize, lparam: isize) -> bool {
    const WM_SETFOCUS: u32 = 0x0007;
    const WM_KILLFOCUS: u32 = 0x0008;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    const WM_CHAR: u32 = 0x0102;
    const WM_DEADCHAR: u32 = 0x0103;
    const WM_SYSKEYDOWN: u32 = 0x0104;
    const WM_SYSKEYUP: u32 = 0x0105;
    const WM_SYSCHAR: u32 = 0x0106;
    const WM_SYSDEADCHAR: u32 = 0x0107;
    const WM_UNICHAR: u32 = 0x0109;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_MOUSEHWHEEL: u32 = 0x020E;

    if !menyoo_running() || hwnd == 0 {
        return false;
    }
    menyoo_dx12::set_swapchain_hwnd(hwnd);

    match msg {
        WM_KILLFOCUS => {
            clear_swallowed_inputs();
            menyoo_dx12::notify_focus_lost();
            return false;
        }
        WM_SETFOCUS => {
            menyoo_dx12::set_swapchain_focus_active(true);
            // SAFETY: plain UI-thread key-state query for VK_CAPITAL (0x14).
            menyoo_dx12::note_caps_lock_state((unsafe { GetKeyState(0x14) } & 1) != 0);
            return false;
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16) as i16 as i32;
            if menyoo_dx12::is_open() {
                menyoo_dx12::notify_mouse_wheel(delta);
                return true;
            }
            if menyoo_dx12::spooner_cam_closed_capture_active() {
                menyoo_dx12::notify_spooner_wheel(delta);
                return true;
            }
            if menyoo_dx12::is_spooner_or_detached_cam_active() {
                return true;
            }
            if menyoo_dx12::telekinesis_wheel_capture_active() {
                menyoo_dx12::notify_telekinesis_wheel(delta);
                return true;
            }
        }
        _ => {}
    }

    if let Some((btn_bit, is_up)) = mouse_btn_bit(msg, wparam) {
        if is_up {
            if btn_bit == (1 << 0) && menyoo_dx12::spooner_lmb_held() {
                menyoo_dx12::notify_spooner_lmb(false);
            }
            if (SWALLOWED_MOUSE_BTNS.fetch_and(!btn_bit, Ordering::Relaxed) & btn_bit) != 0 {
                return true;
            }
        } else if menyoo_dx12::spooner_cam_closed_capture_active()
            && (btn_bit == (1 << 0) || btn_bit == (1 << 1))
        {
            SWALLOWED_MOUSE_BTNS.fetch_or(btn_bit, Ordering::Relaxed);
            if btn_bit == (1 << 0) {
                menyoo_dx12::notify_spooner_lmb(true);
            } else {
                menyoo_dx12::notify_spooner_rmb_click();
            }
            return true;
        } else if menyoo_dx12::blocks_game_all_analog_and_mouse()
            || menyoo_dx12::is_spooner_or_detached_cam_active()
        {
            SWALLOWED_MOUSE_BTNS.fetch_or(btn_bit, Ordering::Relaxed);
            return true;
        }
    } else if matches!(msg, WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_MOUSEHWHEEL)
        && (menyoo_dx12::blocks_game_all_analog_and_mouse()
            || menyoo_dx12::is_spooner_or_detached_cam_active())
    {
        return true;
    }

    if matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
        && (wparam & 0xFFFF) == 0x14
    {
        // SAFETY: plain UI-thread key-state query for VK_CAPITAL (0x14).
        menyoo_dx12::note_caps_lock_state((unsafe { GetKeyState(0x14) } & 1) != 0);
    }

    let alt_held = (lparam & (1isize << 29)) != 0 || unsafe { GetKeyState(0x12) } < 0;
    if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let vk = (wparam & 0xFFFF) as u32;
        // Never swallow Windows Alt+F4 (0x73) or Alt+Enter (0x0D).
        if !((vk == 0x73 || vk == 0x0D) && alt_held) {
            let open_vk = menyoo_dx12::open_key_vk();
            if !alt_held && open_vk != 0 && vk == open_vk && (lparam & (1isize << 30)) == 0 {
                let ctrl_held = unsafe { GetKeyState(0x11) } < 0;
                menyoo_dx12::notify_wndproc_open_key(ctrl_held);
            }
            if !(alt_held && open_vk != 0 && vk == open_vk && !menyoo_dx12::is_open())
                && menyoo_dx12::blocks_game_vk(vk)
            {
                mark_swallowed_vk(vk);
                return true;
            }
        }
    } else if matches!(msg, WM_KEYUP | WM_SYSKEYUP) {
        let vk = (wparam & 0xFFFF) as u32;
        let open_vk = menyoo_dx12::open_key_vk();
        if !((vk == 0x73 || vk == 0x0D) && alt_held)
            && (take_swallowed_vk(vk) || (!alt_held && open_vk != 0 && vk == open_vk))
        {
            return true;
        }
    }

    if matches!(
        msg,
        WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR | WM_UNICHAR
    ) && menyoo_dx12::blocks_game_char()
    {
        if msg == WM_CHAR
            && (((lparam as usize) >> 16) & 0xFF) == 0
            && let Some(ch) = char::from_u32((wparam & 0xFFFF) as u32)
        {
            menyoo_dx12::push_synthetic_text_char(ch);
        }
        return true;
    }

    false
}

/// Feeds the host's joined GameInput gamepad button mask into Menyoo (`RB + D-Pad`
/// open combo and menu navigation across XInput, SDL3, and DualSense/DS4).
pub fn menyoo_feed_gamepad(buttons: u32, connected: bool) -> bool {
    menyoo_running() && menyoo_dx12::feed_gamepad_buttons(buttons, connected)
}

/// Whether Menyoo's open menu, Spooner, or Online Co-Op text prompt takes `vk` from the game.
pub fn menyoo_blocks_key(vk: u32) -> bool {
    menyoo_running() && (menyoo_dx12::blocks_game_vk(vk) || menyoo_dx12::blocks_game_char())
}

/// Whether Menyoo is actively capturing full mouse/analog input (open mouse menu or Spooner/FreeCam).
pub fn menyoo_blocks_mouse_or_analog() -> bool {
    menyoo_running()
        && (menyoo_dx12::blocks_game_all_analog_and_mouse()
            || menyoo_dx12::is_spooner_or_detached_cam_active())
}

/// Whether Menyoo is blocking controller D-Pad navigation from reaching the game.
pub fn menyoo_blocks_dpad() -> bool {
    menyoo_running() && menyoo_dx12::blocks_game_dpad()
}

/// Whether Menyoo is blocking controller menu confirm/cancel buttons (`A`/`B`/`X`/`Y`/`LB`/`RB`).
pub fn menyoo_blocks_pad_capture() -> bool {
    menyoo_running() && menyoo_dx12::blocks_game_pad_capture()
}

/// Whether Menyoo is blocking controller analog sticks & triggers.
pub fn menyoo_blocks_pad_analog() -> bool {
    menyoo_running() && menyoo_dx12::blocks_game_controller_analog()
}

/// Draws Menyoo (Post-FX + Trainer/Online Co-Op UI & HUD) over `back`, which
/// the caller leaves in `RENDER_TARGET`: call before transitioning to `PRESENT`.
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

/// Whether the embedded ViceLink multiplayer runs (`LARP_VICELINK=0` turns it off).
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

/// Whether the embedded ViceLink multiplayer is up.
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

/// Dispatches ViceLink's HookHub Present subscribers over `back`,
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
