// SPDX-License-Identifier: GPL-3.0-or-later
//! Street traffic gate (0.14.0): during a session the game's own street-traffic spawners get
//! "creation failed" from the vehicle create call, so moving ambient cars are never made.
//!
//! Studied in the 1.0.2.1 exe (fix log section 19):
//! - Every vehicle request goes through `create_vehicle` (`0x7920B0`, 20 call sites). Its
//!   arguments are `(functor*, functor*, params*, functor*)`, it returns a request id, and its
//!   own check of the params fails with `-1` (`0x7922EB`). Every caller handles `-1`.
//! - `params + 0x638` is the population type: the street spawners write 4 or 5.
//! - The sites in [`SITES`] are the population system's own spawners (the per-frame steps
//!   registered by `0x2E1D060`, the `_ENABLE_AMBIENT_POPULATION_TYPE` gated ones and the
//!   density-gated main spawner). Scripts, missions, natives (`CREATE_VEHICLE`) and menu
//!   spawns use other sites and are never touched.
//!
//! Each site's `E8 rel32` is pointed at a stub in process memory next to the game. The stub
//! is plain machine code (it never calls into this DLL, so unloading stays safe even while a
//! game thread is inside it): when the gate is on and the type is 4 or 5 it counts the refusal
//! and returns `-1`, otherwise it jumps to the original function.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// `create_vehicle(functor*, functor*, params*, functor*) -> request id` (1.0.2.1).
pub const CREATE_VEHICLE_RVA: u64 = 0x0079_20B0;
/// Population type in the create params.
pub const PARAMS_POP_OFFSET: u32 = 0x638;

/// One redirected call site: the RVA of its `E8` and what it spawns.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    pub call_rva: u64,
    pub name: &'static str,
}

/// The street-traffic call sites of [`CREATE_VEHICLE_RVA`].
pub const SITES: [Site; 11] = [
    Site { call_rva: 0x0310_BB03, name: "main traffic (density)" },
    Site { call_rva: 0x0311_A762, name: "road node spawner (type 4)" },
    Site { call_rva: 0x0311_BCDC, name: "10 s spawner" },
    Site { call_rva: 0x008A_CD7E, name: "ambient type 1" },
    Site { call_rva: 0x00D5_A9F8, name: "ambient type 2" },
    Site { call_rva: 0x01D0_9F9F, name: "population step 0x2E201D0" },
    Site { call_rva: 0x010F_7C87, name: "population step 0x2E201B0" },
    Site { call_rva: 0x0079_1F01, name: "population steps 0x2E20220/30" },
    Site { call_rva: 0x0057_2883, name: "population steps 0x2E20130/50" },
    Site { call_rva: 0x0128_B391, name: "vehicle population 0x128AED0" },
    Site { call_rva: 0x030F_F904, name: "vehicle population 0x30FF410" },
];

/// The other call sites of [`CREATE_VEHICLE_RVA`]: never refused, only counted by population
/// type, so the log shows which one still makes street cars (0.14.0 study).
pub const COUNT_SITES: [Site; 9] = [
    Site { call_rva: 0x0261_A48E, name: "0x261A1B0" },
    Site { call_rva: 0x02D2_EBAD, name: "0x2D2E830" },
    Site { call_rva: 0x0301_1EFB, name: "menu spawn 0x3011D30" },
    Site { call_rva: 0x03B3_B94B, name: "0x3B3B4B0" },
    Site { call_rva: 0x03BE_DAE5, name: "0x3BED5F0" },
    Site { call_rva: 0x0488_4624, name: "0x48844A0" },
    Site { call_rva: 0x04A6_AF5F, name: "0x4A6A390" },
    Site { call_rva: 0x04AB_8450, name: "0x4AB82C0" },
    Site { call_rva: 0x04AB_E6B7, name: "CREATE_VEHICLE 0x4ABE250" },
];
const COUNT_STUBS_AT: usize = 0x400;
const COUNT_TABLES_AT: usize = 0x800;

const STUB_LEN: usize = 64;
const STUBS_AT: usize = 0x100;
const COUNTERS_AT: usize = 8;

/// Machine code of one stub (see the module doc). `flag`, `counter` and `original` are absolute
/// addresses.
pub fn stub_bytes(flag: u64, counter: u64, original: u64) -> [u8; STUB_LEN] {
    let mut c = Vec::with_capacity(STUB_LEN);
    c.extend_from_slice(&[0x48, 0xB8]); // mov rax, flag
    c.extend_from_slice(&flag.to_le_bytes());
    c.extend_from_slice(&[0x80, 0x38, 0x00]); // cmp byte [rax], 0
    c.extend_from_slice(&[0x74, 0x24]); // je pass (51)
    c.extend_from_slice(&[0x41, 0x8B, 0x80]); // mov eax, [r8 + 0x638]
    c.extend_from_slice(&PARAMS_POP_OFFSET.to_le_bytes());
    c.extend_from_slice(&[0x83, 0xF8, 0x04, 0x74, 0x05]); // cmp eax, 4; je refuse (32)
    c.extend_from_slice(&[0x83, 0xF8, 0x05, 0x75, 0x13]); // cmp eax, 5; jne pass (51)
    c.extend_from_slice(&[0x48, 0xB8]); // refuse: mov rax, counter
    c.extend_from_slice(&counter.to_le_bytes());
    c.extend_from_slice(&[0xF0, 0xFF, 0x00]); // lock inc dword [rax]
    c.extend_from_slice(&[0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3]); // mov eax, -1; ret
    debug_assert_eq!(c.len(), 51);
    c.extend_from_slice(&[0x48, 0xB8]); // pass: mov rax, original
    c.extend_from_slice(&original.to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xE0]); // jmp rax
    let mut out = [0xCC; STUB_LEN];
    out[..c.len()].copy_from_slice(&c);
    out
}

/// Machine code of a counting stub: `counts[params->pop & 15] += 1`, then the original.
pub fn count_stub_bytes(counts: u64, original: u64) -> [u8; STUB_LEN] {
    let mut c = Vec::with_capacity(STUB_LEN);
    c.extend_from_slice(&[0x48, 0xB8]); // mov rax, counts
    c.extend_from_slice(&counts.to_le_bytes());
    c.extend_from_slice(&[0x4D, 0x85, 0xC0, 0x74, 0x10]); // test r8, r8; jz pass
    c.extend_from_slice(&[0x45, 0x8B, 0x90]); // mov r10d, [r8 + 0x638]
    c.extend_from_slice(&PARAMS_POP_OFFSET.to_le_bytes());
    c.extend_from_slice(&[0x41, 0x83, 0xE2, 0x0F]); // and r10d, 15
    c.extend_from_slice(&[0xF0, 0x42, 0xFF, 0x04, 0x90]); // lock inc dword [rax + r10*4]
    c.extend_from_slice(&[0x48, 0xB8]); // pass: mov rax, original
    c.extend_from_slice(&original.to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xE0]); // jmp rax
    let mut out = [0xCC; STUB_LEN];
    out[..c.len()].copy_from_slice(&c);
    out
}

/// Target of the `E8 rel32` at `site` (`None`: not an `E8`).
pub fn call_target(site: u64, bytes: [u8; 5]) -> Option<u64> {
    (bytes[0] == 0xE8).then(|| site.wrapping_add(5).wrapping_add_signed(i64::from(i32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]))))
}

/// `rel32` that makes the `E8` at `site` call `target` (`None`: out of reach).
pub fn rel32_for(site: u64, target: u64) -> Option<i32> {
    i32::try_from(target as i64 - (site as i64 + 5)).ok()
}

struct Installed {
    page: u64,
    /// (site address, original rel32) of every redirected site.
    patched: Vec<(u64, i32)>,
}

static STATE: Mutex<Option<Installed>> = Mutex::new(None);
static PAGE: AtomicU64 = AtomicU64::new(0);
/// Refusals already reported per site.
static REPORTED: [AtomicU32; SITES.len()] = [const { AtomicU32::new(0) }; SITES.len()];
static COUNT_REPORTED: Mutex<[[u32; 16]; COUNT_SITES.len()]> = Mutex::new([[0; 16]; COUNT_SITES.len()]);

/// What [`install`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub patched: usize,
    /// Other create calls that only count (never refuse).
    pub counting: usize,
    /// Sites whose bytes were not the expected call (left alone).
    pub skipped: Vec<&'static str>,
    pub failed: Option<&'static str>,
}

#[cfg(windows)]
fn alloc_near(title_base: u64) -> Option<u64> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};
    const STEP: u64 = 0x10_0000;
    // Start from the middle of the sites (all between +0x57_0000 and +0x311_C000).
    let aligned = (title_base + 0x0180_0000) & !0xFFFF;
    let mut dist = STEP;
    while dist <= 0x7000_0000 {
        for cand in [aligned.saturating_sub(dist), aligned.saturating_add(dist)] {
            if cand < 0x10000 {
                continue;
            }
            // SAFETY: plain allocation request at a hint address.
            let p = unsafe { VirtualAlloc(cand as *const _, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as u64;
            if p != 0 {
                if SITES.iter().chain(&COUNT_SITES).all(|s| rel32_for(title_base + s.call_rva, p).is_some() && rel32_for(title_base + s.call_rva, p + 0x1000).is_some()) {
                    return Some(p);
                }
                // SAFETY: freeing our own allocation.
                unsafe { VirtualFree(p as *mut _, 0, MEM_RELEASE) };
            }
        }
        dist += STEP;
    }
    None
}

/// Writes `rel32` at `site + 1` (one atomic store when the 4 bytes sit in one aligned qword).
#[cfg(windows)]
unsafe fn write_rel32(site: u64, rel: i32) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let at = site + 1;
    let mut old = 0u32;
    // SAFETY: the caller checked `site` is a mapped call instruction of the game image.
    if unsafe { VirtualProtect(at as *const _, 4, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return false;
    }
    let q = at & !7;
    if at + 4 <= q + 8 {
        // SAFETY: aligned qword inside the same executable page range just made writable.
        let cell = unsafe { &*(q as *const AtomicU64) };
        let shift = (at - q) * 8;
        let mask = 0xFFFF_FFFFu64 << shift;
        let mut v = cell.load(Ordering::Acquire);
        while let Err(now) = cell.compare_exchange(v, (v & !mask) | (u64::from(rel as u32) << shift), Ordering::AcqRel, Ordering::Acquire) {
            v = now;
        }
    } else {
        // SAFETY: as above; the 4 bytes straddle two qwords, so a plain write.
        unsafe { (at as *mut i32).write_unaligned(rel) };
    }
    let mut tmp = 0u32;
    // SAFETY: restoring the protection we changed, then flushing the patched bytes.
    unsafe {
        VirtualProtect(at as *const _, 4, old, &mut tmp);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, 4);
    }
    true
}

/// Redirects every site in [`SITES`] whose bytes are the expected call (once; later calls do
/// nothing). The gate starts off: until [`set_active`] the stubs just pass through.
#[cfg(windows)]
pub fn install(title_base: u64) -> Option<InstallReport> {
    let mut st = STATE.lock().ok()?;
    if st.is_some() || title_base == 0 {
        return None;
    }
    let mut rep = InstallReport::default();
    let original = title_base + CREATE_VEHICLE_RVA;
    let Some(page) = alloc_near(title_base) else {
        rep.failed = Some("no memory near the game for the stubs");
        return Some(rep);
    };
    let mut patched = Vec::new();
    for (i, s) in SITES.iter().enumerate() {
        let site = title_base + s.call_rva;
        let bytes = crate::mem::veh_read::<[u8; 5]>(site as usize);
        let stub = page + (STUBS_AT + i * STUB_LEN) as u64;
        let (Some(bytes), Some(rel)) = (bytes, rel32_for(site, stub)) else {
            rep.skipped.push(s.name);
            continue;
        };
        if call_target(site, bytes) != Some(original) {
            rep.skipped.push(s.name);
            continue;
        }
        let code = stub_bytes(page, page + (COUNTERS_AT + 4 * i) as u64, original);
        // SAFETY: `stub` is inside our own RWX page.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB_LEN) };
        let orig_rel = i32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
        // SAFETY: `site` holds the verified `E8` to `create_vehicle`.
        if unsafe { write_rel32(site, rel) } {
            patched.push((site, orig_rel));
        } else {
            rep.skipped.push(s.name);
        }
    }
    for (j, s) in COUNT_SITES.iter().enumerate() {
        let site = title_base + s.call_rva;
        let stub = page + (COUNT_STUBS_AT + j * STUB_LEN) as u64;
        let bytes = crate::mem::veh_read::<[u8; 5]>(site as usize);
        let (Some(bytes), Some(rel)) = (bytes, rel32_for(site, stub)) else {
            rep.skipped.push(s.name);
            continue;
        };
        if call_target(site, bytes) != Some(original) {
            rep.skipped.push(s.name);
            continue;
        }
        let code = count_stub_bytes(page + (COUNT_TABLES_AT + j * 64) as u64, original);
        // SAFETY: `stub` is inside our own RWX page.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB_LEN) };
        let orig_rel = i32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
        // SAFETY: `site` holds the verified `E8` to `create_vehicle`.
        if unsafe { write_rel32(site, rel) } {
            patched.push((site, orig_rel));
            rep.counting += 1;
        } else {
            rep.skipped.push(s.name);
        }
    }
    rep.patched = patched.len() - rep.counting;
    PAGE.store(page, Ordering::Release);
    *st = Some(Installed { page, patched });
    Some(rep)
}

#[cfg(not(windows))]
pub fn install(_title_base: u64) -> Option<InstallReport> {
    None
}

/// Turns the gate on (session with an empty world) or off (story world).
pub fn set_active(on: bool) {
    let page = PAGE.load(Ordering::Acquire);
    if page != 0 {
        // SAFETY: the flag byte at the start of our page.
        unsafe { (*(page as *const std::sync::atomic::AtomicU8)).store(u8::from(on), Ordering::Release) };
    }
}

/// Refusals per site since the last call (`None`: not installed), for the 30 s summary.
pub fn take_refusals() -> Option<String> {
    let page = PAGE.load(Ordering::Acquire);
    if page == 0 {
        return None;
    }
    let mut parts = Vec::new();
    for (i, s) in SITES.iter().enumerate() {
        // SAFETY: counter `i` of our page.
        let now = unsafe { (*((page + (COUNTERS_AT + 4 * i) as u64) as *const AtomicU32)).load(Ordering::Acquire) };
        let new = now.wrapping_sub(REPORTED[i].swap(now, Ordering::AcqRel));
        if new != 0 {
            parts.push(format!("{} {new}", s.name));
        }
    }
    Some(if parts.is_empty() { "none".into() } else { parts.join(", ") })
}

/// Cars the other create calls asked for since the last call, by population type
/// (`None`: not installed), for the 30 s summary.
pub fn take_type_counts() -> Option<String> {
    let page = PAGE.load(Ordering::Acquire);
    if page == 0 {
        return None;
    }
    let mut last = COUNT_REPORTED.lock().ok()?;
    let mut parts = Vec::new();
    for (j, (s, seen)) in COUNT_SITES.iter().zip(last.iter_mut()).enumerate() {
        let mut types = Vec::new();
        for (t, seen) in seen.iter_mut().enumerate() {
            // SAFETY: counter `t` of table `j` in our page.
            let now = unsafe { (*((page + (COUNT_TABLES_AT + j * 64 + t * 4) as u64) as *const AtomicU32)).load(Ordering::Acquire) };
            let new = now.wrapping_sub(*seen);
            *seen = now;
            if new != 0 {
                types.push(format!("{t}:{new}"));
            }
        }
        if !types.is_empty() {
            parts.push(format!("{} [{}]", s.name, types.join(" ")));
        }
    }
    Some(if parts.is_empty() { "none".into() } else { parts.join(", ") })
}

/// Puts every site back (clean unload). The stub page stays allocated: a game thread may
/// still be inside a stub, and the stubs only use the page and the game.
pub fn uninstall() {
    set_active(false);
    let Ok(mut st) = STATE.lock() else { return };
    let Some(inst) = st.take() else { return };
    for &(site, orig) in &inst.patched {
        #[cfg(windows)]
        // SAFETY: restoring the bytes we replaced at a site we verified.
        unsafe {
            write_rel32(site, orig);
        }
        #[cfg(not(windows))]
        let _ = (site, orig);
    }
    let _ = inst.page;
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    extern "system" fn original(_a: u64, _b: u64, _params: *const u8, _d: u64) -> i32 {
        77
    }

    #[test]
    fn stub_refuses_only_types_4_and_5_while_on_and_counts() {
        // SAFETY: test-owned RWX page.
        let page = unsafe { VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as u64;
        assert_ne!(page, 0);
        let code = stub_bytes(page, page + 8, original as extern "system" fn(u64, u64, *const u8, u64) -> i32 as usize as u64);
        let stub = page + 0x100;
        // SAFETY: inside the page.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len()) };
        // SAFETY: the stub has the shape of `original`.
        let f: extern "system" fn(u64, u64, *const u8, u64) -> i32 = unsafe { std::mem::transmute(stub as usize) };
        let mut params = vec![0u8; 0x700];
        let call = |params: &mut Vec<u8>, pop: u32| {
            params[0x638..0x63C].copy_from_slice(&pop.to_le_bytes());
            f(1, 2, params.as_ptr(), 3)
        };
        let flag = page as *mut u8;
        let count = || unsafe { *((page + 8) as *const u32) };
        assert_eq!(call(&mut params, 5), 77, "gate off: everything passes");
        // SAFETY: flag byte of the page.
        unsafe { *flag = 1 };
        assert_eq!(call(&mut params, 4), -1);
        assert_eq!(call(&mut params, 5), -1);
        assert_eq!(count(), 2);
        for pop in [0, 1, 2, 3, 6, 7, 8] {
            assert_eq!(call(&mut params, pop), 77, "type {pop} passes");
        }
        assert_eq!(count(), 2);
    }

    #[test]
    fn count_stub_counts_by_type_and_passes_everything() {
        // SAFETY: test-owned RWX page.
        let page = unsafe { VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as u64;
        assert_ne!(page, 0);
        let code = count_stub_bytes(page + 0x800, original as extern "system" fn(u64, u64, *const u8, u64) -> i32 as usize as u64);
        // SAFETY: inside the page.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (page + 0x100) as *mut u8, code.len()) };
        // SAFETY: the stub has the shape of `original`.
        let f: extern "system" fn(u64, u64, *const u8, u64) -> i32 = unsafe { std::mem::transmute((page + 0x100) as usize) };
        let mut params = vec![0u8; 0x700];
        for pop in [5u32, 5, 7, 0x14] {
            params[0x638..0x63C].copy_from_slice(&pop.to_le_bytes());
            assert_eq!(f(1, 2, params.as_ptr(), 3), 77);
        }
        assert_eq!(f(1, 2, std::ptr::null(), 3), 77, "no params: passes, counts nothing");
        let count = |t: u64| unsafe { *((page + 0x800 + t * 4) as *const u32) };
        assert_eq!((count(5), count(7), count(4)), (2, 1, 1), "0x14 & 15 = 4");
    }

    #[test]
    fn call_target_and_rel32_round_trip() {
        let site = 0x1_4311_BCDCu64;
        let target = 0x1_4079_20B0u64;
        let rel = rel32_for(site, target).unwrap();
        let mut b = [0xE8, 0, 0, 0, 0];
        b[1..].copy_from_slice(&rel.to_le_bytes());
        assert_eq!(call_target(site, b), Some(target));
        assert_eq!(call_target(site, [0x90; 5]), None);
        assert_eq!(rel32_for(0x1000, 0x1_0000_1000), None);
    }
}
