//! Native Windows HID reader for PlayStation controllers (DualShock 4,
//! DualSense, DualSense Edge, and Sony DS4 Wireless Adapter) over both USB
//! and Bluetooth — zero `SDL3.dll` required.
//!
//! Dynamically loads `hid.dll` and `setupapi.dll` so no extra import libraries
//! or external DLLs are needed. Runs a lightweight background scanner that
//! opens Sony HID gamepads and keeps their latest [`PadState`] snapshot.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

unsafe extern "system" {
    fn ReadFile(
        hfile: HANDLE,
        lpbuffer: *mut u8,
        nnumberofbytestoread: u32,
        lpnumberofbytesread: *mut u32,
        lpoverlapped: *mut c_void,
    ) -> i32;
}
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

const SONY_VID: u16 = 0x054C;
const DS4_V1_PID: u16 = 0x05C4;
const DS4_V2_PID: u16 = 0x09CC;
const DS4_DONGLE_PID: u16 = 0x0BA0;
const DUALSENSE_PID: u16 = 0x0CE6;
const DUALSENSE_EDGE_PID: u16 = 0x0DF2;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const DIGCF_PRESENT: u32 = 0x02;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;
const SCAN_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SonyKind {
    DualShock4,
    DualSense,
}

fn classify(vid: u16, pid: u16) -> Option<SonyKind> {
    if vid != SONY_VID {
        return None;
    }
    match pid {
        DS4_V1_PID | DS4_V2_PID | DS4_DONGLE_PID => Some(SonyKind::DualShock4),
        DUALSENSE_PID | DUALSENSE_EDGE_PID => Some(SonyKind::DualSense),
        _ => None,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: Guid,
    flags: u32,
    reserved: usize,
}

#[repr(C)]
struct HiddAttributes {
    size: u32,
    vendor_id: u16,
    product_id: u16,
    version_number: u16,
}

struct HidApi {
    get_hid_guid: unsafe extern "system" fn(*mut Guid),
    get_attributes: unsafe extern "system" fn(HANDLE, *mut HiddAttributes) -> u8,
    setup_get_class_devs:
        unsafe extern "system" fn(*const Guid, *const u16, *mut c_void, u32) -> *mut c_void,
    setup_enum_interfaces: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const Guid,
        u32,
        *mut SpDeviceInterfaceData,
    ) -> i32,
    setup_get_interface_detail: unsafe extern "system" fn(
        *mut c_void,
        *mut SpDeviceInterfaceData,
        *mut c_void,
        u32,
        *mut u32,
        *mut c_void,
    ) -> i32,
    setup_destroy_info_list: unsafe extern "system" fn(*mut c_void) -> i32,
}

unsafe impl Send for HidApi {}
unsafe impl Sync for HidApi {}

impl HidApi {
    fn load() -> Option<Self> {
        unsafe fn load_dll(name: &str) -> Option<*mut c_void> {
            let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let h = unsafe { LoadLibraryW(wide.as_ptr()) };
            (!h.is_null()).then_some(h)
        }
        unsafe fn sym<T>(dll: *mut c_void, name: &CStr) -> Option<T> {
            let p = unsafe { GetProcAddress(dll, name.as_ptr().cast()) }?;
            Some(unsafe { std::mem::transmute_copy(&p) })
        }
        // SAFETY: standard Windows system DLLs.
        unsafe {
            let hid = load_dll("hid.dll")?;
            let setup = load_dll("setupapi.dll")?;
            Some(Self {
                get_hid_guid: sym(hid, c"HidD_GetHidGuid")?,
                get_attributes: sym(hid, c"HidD_GetAttributes")?,
                setup_get_class_devs: sym(setup, c"SetupDiGetClassDevsW")?,
                setup_enum_interfaces: sym(setup, c"SetupDiEnumDeviceInterfaces")?,
                setup_get_interface_detail: sym(setup, c"SetupDiGetDeviceInterfaceDetailW")?,
                setup_destroy_info_list: sym(setup, c"SetupDiDestroyDeviceInfoList")?,
            })
        }
    }
}

struct Shared {
    state: Mutex<Option<PadState>>,
    present: AtomicBool,
    open_paths: Mutex<Vec<Vec<u16>>>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn shared() -> &'static Arc<Shared> {
    SHARED.get_or_init(|| {
        let shared = Arc::new(Shared {
            state: Mutex::new(None),
            present: AtomicBool::new(false),
            open_paths: Mutex::new(Vec::new()),
        });
        if std::env::var("LARP_DUALSENSE").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false")) {
            tracing::info!("PlayStation HID: disabled (LARP_DUALSENSE=0)");
            return shared;
        }
        let cloned = shared.clone();
        let _ = std::thread::Builder::new()
            .name("gameinput: ps-hid".into())
            .spawn(move || scan_loop(cloned));
        shared
    })
}

/// Starts the background PlayStation HID scanner (idempotent).
pub(super) fn init() {
    let _ = shared();
}

/// Whether at least one Sony PlayStation controller is connected via native HID.
pub fn present() -> bool {
    shared().present.load(Ordering::Relaxed)
}

/// Latest merged native HID PlayStation pad state, if any PlayStation pad is connected.
/// Returns `true` if a native HID PlayStation controller is currently connected.
pub fn connected() -> bool {
    pad().is_some()
}

pub(super) fn pad() -> Option<PadState> {
    let s = shared();
    if !s.present.load(Ordering::Relaxed) {
        return None;
    }
    *s.state.lock().unwrap_or_else(|e| e.into_inner())
}

fn scan_loop(shared: Arc<Shared>) {
    let Some(api) = HidApi::load() else {
        tracing::debug!("PlayStation HID: hid.dll/setupapi.dll unavailable");
        return;
    };
    let mut guid = Guid::default();
    // SAFETY: plain output struct.
    unsafe { (api.get_hid_guid)(&mut guid) };

    loop {
        scan_once(&api, &guid, &shared);
        std::thread::sleep(SCAN_INTERVAL);
    }
}

fn scan_once(api: &HidApi, guid: &Guid, shared: &Arc<Shared>) {
    // SAFETY: standard SetupDi HID interface enumeration.
    let info = unsafe {
        (api.setup_get_class_devs)(
            guid,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if info.is_null() || info == INVALID_HANDLE_VALUE {
        return;
    }
    let mut index = 0u32;
    loop {
        let mut iface = SpDeviceInterfaceData {
            cb_size: size_of::<SpDeviceInterfaceData>() as u32,
            interface_class_guid: Guid::default(),
            flags: 0,
            reserved: 0,
        };
        // SAFETY: valid info set and interface struct.
        let ok = unsafe {
            (api.setup_enum_interfaces)(info, std::ptr::null_mut(), guid, index, &mut iface)
        };
        if ok == 0 {
            break;
        }
        index += 1;

        let mut needed = 0u32;
        // SAFETY: query required buffer size.
        unsafe {
            (api.setup_get_interface_detail)(
                info,
                &mut iface,
                std::ptr::null_mut(),
                0,
                &mut needed,
                std::ptr::null_mut(),
            );
        }
        if needed < 8 || needed > 4096 {
            continue;
        }
        let mut buf = vec![0u8; needed as usize];
        // On 64-bit Windows, SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize is 8.
        let cb_size: u32 = if size_of::<usize>() == 8 { 8 } else { 6 };
        buf[..4].copy_from_slice(&cb_size.to_ne_bytes());
        // SAFETY: buffer has `needed` bytes and valid cbSize header.
        let got = unsafe {
            (api.setup_get_interface_detail)(
                info,
                &mut iface,
                buf.as_mut_ptr().cast(),
                needed,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if got == 0 {
            continue;
        }
        let path_bytes = &buf[4..];
        let mut path_u16: Vec<u16> = path_bytes
            .chunks_exact(2)
            .map(|c| u16::from_ne_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        path_u16.push(0);

        {
            let open = shared.open_paths.lock().unwrap_or_else(|e| e.into_inner());
            if open.iter().any(|p| *p == path_u16) {
                continue;
            }
        }

        // Open for read+write first (fallback to read-only if another app holds write).
        // SAFETY: NUL-terminated UTF-16 device path.
        let mut handle = unsafe {
            CreateFileW(
                path_u16.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            handle = unsafe {
                CreateFileW(
                    path_u16.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
        }
        if handle == INVALID_HANDLE_VALUE {
            continue;
        }

        let mut attrs = HiddAttributes {
            size: size_of::<HiddAttributes>() as u32,
            vendor_id: 0,
            product_id: 0,
            version_number: 0,
        };
        // SAFETY: live HID handle.
        let attr_ok = unsafe { (api.get_attributes)(handle, &mut attrs) } != 0;
        let Some(kind) = attr_ok.then(|| classify(attrs.vendor_id, attrs.product_id)).flatten() else {
            unsafe { CloseHandle(handle) };
            continue;
        };

        {
            let mut open = shared.open_paths.lock().unwrap_or_else(|e| e.into_inner());
            if open.iter().any(|p| *p == path_u16) {
                unsafe { CloseHandle(handle) };
                continue;
            }
            open.push(path_u16.clone());
        }
        shared.present.store(true, Ordering::Relaxed);
        tracing::info!(
            ?kind,
            vid = format_args!("{:#06x}", attrs.vendor_id),
            pid = format_args!("{:#06x}", attrs.product_id),
            "PlayStation HID: connected natively (no SDL3 required)"
        );

        let shared_reader = shared.clone();
        let raw_handle = handle as usize;
        let _ = std::thread::Builder::new()
            .name("gameinput: ps-read".into())
            .spawn(move || reader_thread(raw_handle as HANDLE, kind, path_u16, shared_reader));
    }
    // SAFETY: info list returned by SetupDiGetClassDevsW.
    unsafe { (api.setup_destroy_info_list)(info) };
}

fn reader_thread(handle: HANDLE, kind: SonyKind, path_u16: Vec<u16>, shared: Arc<Shared>) {
    let mut buf = [0u8; 128];
    loop {
        let mut read = 0u32;
        // SAFETY: live handle and 128-byte buffer.
        let ok = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            break;
        }
        if let Some(pad) = parse_report(kind, &buf[..read as usize]) {
            *shared.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(pad);
        }
    }
    unsafe { CloseHandle(handle) };
    let mut open = shared.open_paths.lock().unwrap_or_else(|e| e.into_inner());
    open.retain(|p| *p != path_u16);
    if open.is_empty() {
        shared.present.store(false, Ordering::Relaxed);
        *shared.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    tracing::info!(?kind, "PlayStation HID: disconnected");
}

fn axis(raw: u8) -> f32 {
    let v = (f32::from(raw) - 127.5) / 127.5;
    if v.abs() < 0.08 { 0.0 } else { v.clamp(-1.0, 1.0) }
}

fn dpad_bits(hat: u8) -> u32 {
    match hat & 0x0F {
        0 => UP,
        1 => UP | RIGHT,
        2 => RIGHT,
        3 => DOWN | RIGHT,
        4 => DOWN,
        5 => DOWN | LEFT,
        6 => LEFT,
        7 => UP | LEFT,
        _ => 0,
    }
}

/// Decodes Sony DualSense / DualShock 4 USB and Bluetooth HID input reports into [`PadState`].
fn parse_report(kind: SonyKind, data: &[u8]) -> Option<PadState> {
    if data.is_empty() {
        return None;
    }
    match kind {
        SonyKind::DualSense => {
            // USB report 0x01: sticks at 1..5, triggers at 5..7, buttons at 8..11
            // BT full report 0x31: payload shifted by +1 (sticks at 2..6, triggers at 6..8, buttons at 9..12)
            // BT short report 0x01 (10 bytes): sticks at 1..5, buttons at 5..8, triggers at 8..10
            let (lx, ly, rx, ry, lt, rt, b0, b1, b2) = if data[0] == 0x31 && data.len() >= 12 {
                (data[2], data[3], data[4], data[5], data[6], data[7], data[9], data[10], data[11])
            } else if data[0] == 0x01 && data.len() >= 11 && data.len() > 12 {
                (data[1], data[2], data[3], data[4], data[5], data[6], data[8], data[9], data[10])
            } else if data[0] == 0x01 && data.len() >= 10 {
                (data[1], data[2], data[3], data[4], data[8], data[9], data[5], data[6], data[7])
            } else {
                return None;
            };
            Some(decode_buttons(lx, ly, rx, ry, lt, rt, b0, b1, b2))
        }
        SonyKind::DualShock4 => {
            // USB report 0x01: sticks at 1..5, buttons at 5..8, triggers at 8..10
            // BT report 0x11: shifted by +2 (sticks at 3..7, buttons at 7..10, triggers at 10..12)
            let (lx, ly, rx, ry, lt, rt, b0, b1, b2) = if data[0] == 0x11 && data.len() >= 12 {
                (data[3], data[4], data[5], data[6], data[10], data[11], data[7], data[8], data[9])
            } else if data[0] == 0x01 && data.len() >= 10 {
                (data[1], data[2], data[3], data[4], data[8], data[9], data[5], data[6], data[7])
            } else {
                return None;
            };
            Some(decode_buttons(lx, ly, rx, ry, lt, rt, b0, b1, b2))
        }
    }
}

fn decode_buttons(lx: u8, ly: u8, rx: u8, ry: u8, lt: u8, rt: u8, b0: u8, b1: u8, b2: u8) -> PadState {
    let mut buttons = dpad_bits(b0);
    if b0 & 0x10 != 0 { buttons |= X; }       // Square -> X
    if b0 & 0x20 != 0 { buttons |= A; }       // Cross -> A
    if b0 & 0x40 != 0 { buttons |= B; }       // Circle -> B
    if b0 & 0x80 != 0 { buttons |= Y; }       // Triangle -> Y
    if b1 & 0x01 != 0 { buttons |= LEFT_SHOULDER; }
    if b1 & 0x02 != 0 { buttons |= RIGHT_SHOULDER; }
    if b1 & 0x10 != 0 { buttons |= VIEW; }    // Share / Create -> View
    if b1 & 0x20 != 0 { buttons |= MENU; }    // Options -> Menu
    if b1 & 0x40 != 0 { buttons |= LEFT_STICK; }
    if b1 & 0x80 != 0 { buttons |= RIGHT_STICK; }
    if b2 & 0x02 != 0 { buttons |= VIEW; }    // Touchpad click -> View (map/camera)
    PadState {
        buttons,
        left_trigger: f32::from(lt) / 255.0,
        right_trigger: f32::from(rt) / 255.0,
        left_x: axis(lx),
        left_y: -axis(ly),
        right_x: axis(rx),
        right_y: -axis(ry),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dualsense_usb_and_bt_reports() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[1] = 128; usb[2] = 128; usb[3] = 128; usb[4] = 128;
        usb[5] = 255; // L2
        usb[8] = 0x28; // Cross (0x20) + hat neutral (0x08)
        usb[9] = 0x20; // Options
        let p = parse_report(SonyKind::DualSense, &usb).unwrap();
        assert_eq!(p.buttons & (A | MENU), A | MENU);
        assert!((p.left_trigger - 1.0).abs() < 1e-4);

        let mut bt = [0u8; 78];
        bt[0] = 0x31;
        bt[2] = 128; bt[3] = 128; bt[4] = 128; bt[5] = 128;
        bt[7] = 255; // R2
        bt[9] = 0x48; // Circle (0x40) + hat neutral
        let p2 = parse_report(SonyKind::DualSense, &bt).unwrap();
        assert_eq!(p2.buttons & B, B);
        assert!((p2.right_trigger - 1.0).abs() < 1e-4);
    }

    #[test]
    fn parses_ds4_usb_and_bt_reports() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[1] = 128; usb[2] = 128; usb[3] = 128; usb[4] = 128;
        usb[5] = 0x80; // Triangle + hat up (0)
        let p = parse_report(SonyKind::DualShock4, &usb).unwrap();
        assert_eq!(p.buttons & (Y | UP), Y | UP);
    }
}
