// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal RPF9 archive reader: decrypts the table of contents with the keys in the player's
//! own game exe and reads plain (unencrypted) resources (port of SparkIV's `Rpf9Secrets`,
//! `Rpf9Cipher`, `Rpf9Toc` and `Rpf9Resource`, GPL-3).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

/// File offsets of the key material in `game_scarlett_master.exe` 1.0.2.1, with FNV-1a 64 of each region.
const TABLES: (u64, usize, u64) = (100_883_760, 20480, 0x630a_56d8_8a14_b0bd);
const CONTEXTS: (u64, usize, u64) = (107_899_748, 34816, 0xe71a_cb23_c63f_b463);
const HEADER_IV: (u64, usize, u64) = (103_793_264, 16, 0xfa6e_a660_4c78_a26e);

const SLOT: u64 = 13_183_652_059_727_897_321;
const ENTRY: u64 = 3_744_476_986_647_841_161;
const RES: u64 = 13_409_479_964_238_879_563;
const PATH: u64 = 8_339_742_017_348_497_695;
const ENC: u64 = 2_909_378_837_406_517_755;

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub fn fnv1a64(d: &[u8]) -> u64 {
    d.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

pub(crate) fn read_at(f: &mut File, at: u64, n: usize) -> Result<Vec<u8>, String> {
    let mut v = vec![0u8; n];
    f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut v)).map_err(|e| format!("read {n} bytes at {at:#x}: {e}"))?;
    Ok(v)
}

struct Ctx {
    rk: [u32; 56],
    sbox: Vec<u8>,
}

pub struct Cipher {
    bt: Vec<u8>,
    t: Vec<[u32; 256]>,
    ctx: Vec<Ctx>,
    hiv: [u8; 16],
}

impl Cipher {
    /// Reads the key regions from the game exe and checks they are the ones this reader knows.
    pub fn from_exe(exe: &mut File) -> Result<Self, String> {
        let mut region = |(at, n, want): (u64, usize, u64)| -> Result<Vec<u8>, String> {
            let d = read_at(exe, at, n)?;
            if fnv1a64(&d) != want {
                return Err("game exe is not the 1.0.2.1 build this mod knows (key check failed)".into());
            }
            Ok(d)
        };
        let tab = region(TABLES)?;
        let ctxs = region(CONTEXTS)?;
        let hiv = region(HEADER_IV)?;
        let t = (0..16).map(|i| std::array::from_fn(|j| u32_at(&tab, 4096 + i * 1024 + j * 4))).collect();
        let ctx = (0..8)
            .map(|k| {
                let o = k * 4352;
                Ctx { rk: std::array::from_fn(|j| u32_at(&ctxs, o + j * 4)), sbox: ctxs[o + 240..o + 240 + 4096].to_vec() }
            })
            .collect();
        Ok(Self { bt: tab[..4096].to_vec(), t, ctx, hiv: hiv.try_into().unwrap() })
    }

    fn block(&self, ct: &[u8], c: usize) -> [u8; 16] {
        let (rk, sb, bt, t) = (&self.ctx[c].rk, &self.ctx[c].sbox, &self.bt, &self.t);
        let mut st = [0u32; 4];
        for (i, s) in st.iter_mut().enumerate() {
            let b = |k: usize| u32::from(bt[(i * 4 + k) * 256 + usize::from(ct[i * 4 + k])]);
            *s = ((b(0) << 24) ^ (b(1) << 16) ^ (b(2) << 8) ^ b(3)) ^ rk[i];
        }
        let x = |v: u32, s: u32| ((v >> s) & 255) as usize;
        for j in 1..14 {
            let [a, b, c2, d] = st;
            st = [
                t[10][x(c2, 8)] ^ t[13][x(d, 16)] ^ t[0][x(a, 24)] ^ t[7][x(b, 0)] ^ rk[j * 4],
                t[1][x(a, 16)] ^ t[14][x(d, 8)] ^ t[4][x(b, 24)] ^ t[11][x(c2, 0)] ^ rk[j * 4 + 1],
                t[5][x(b, 16)] ^ t[2][x(a, 8)] ^ t[8][x(c2, 24)] ^ t[15][x(d, 0)] ^ rk[j * 4 + 2],
                t[9][x(c2, 16)] ^ t[6][x(b, 8)] ^ t[12][x(d, 24)] ^ t[3][x(a, 0)] ^ rk[j * 4 + 3],
            ];
        }
        let [a, b, c2, d] = st;
        let idx = [
            x(a, 24), x(d, 16), x(c2, 8), x(b, 0), x(b, 24), x(a, 16), x(d, 8), x(c2, 0),
            x(c2, 24), x(b, 16), x(a, 8), x(d, 0), x(d, 24), x(c2, 16), x(b, 8), x(a, 0),
        ];
        std::array::from_fn(|k| sb[k * 256 + idx[k]])
    }

    /// CBC decryption in place (whole 16-byte blocks; a tail is left as is).
    fn cbc(&self, buf: &mut [u8], c: usize, iv: &[u8]) {
        let mut prev: [u8; 16] = iv[..16].try_into().unwrap();
        for blk in buf.chunks_exact_mut(16) {
            let ct: [u8; 16] = (*blk).try_into().unwrap();
            let p = self.block(&ct, c);
            for k in 0..16 {
                blk[k] = p[k] ^ prev[k];
            }
            prev = ct;
        }
    }

    fn decode_toc(&self, h64: &[u8], toc: &mut [u8]) {
        let n = toc.len().min(352);
        self.cbc(&mut toc[..n], 6, &self.hiv);
        if toc.len() <= 352 {
            return;
        }
        let mut iv_at = find_data_iv(&toc[..n]);
        if iv_at + 16 > n {
            iv_at = 38;
        }
        let iv: [u8; 16] = toc[iv_at..iv_at + 16].try_into().unwrap();
        let n3 = (u32_at(h64, 8) as usize).wrapping_sub(64);
        let ci = self.select_dir(toc, n).unwrap_or_else(|| self.select_data(toc, &iv));
        if n3 > 352 && n3 < toc.len() {
            self.cbc(&mut toc[352..n3], ci, &iv);
            self.cbc(&mut toc[n3..], ci, &iv);
        } else {
            self.cbc(&mut toc[352..], ci, &iv);
        }
    }

    fn select_dir(&self, toc: &[u8], n: usize) -> Option<usize> {
        let tg: Vec<usize> = sections(&toc[..n]).into_iter().map(|(_, t)| t).filter(|&t| t > 352 && t < toc.len()).collect();
        let hi = tg.iter().copied().max().unwrap_or(368);
        let a = 368.max(hi.saturating_sub(64) & !15);
        let e = toc.len().min((hi + 8192 + 15) & !15) & !15;
        if e < a + 48 {
            return None;
        }
        let mut found = None;
        for i in 0..8 {
            let mut d = toc[a..e].to_vec();
            self.cbc(&mut d, i, &toc[a - 16..a]);
            if find_slot_desc(&d, 0, d.len()).is_some() {
                if found.is_some() {
                    return None;
                }
                found = Some(i);
            }
        }
        found
    }

    fn select_data(&self, toc: &[u8], iv: &[u8; 16]) -> usize {
        let n = (toc.len() - 352).min(512) & !15;
        if n == 0 {
            return 6;
        }
        let (mut best, mut res) = (None, 6);
        for i in 0..8 {
            let mut d = toc[352..352 + n].to_vec();
            self.cbc(&mut d, i, iv);
            let z = d.iter().filter(|&&b| b == 0).count();
            if best.is_none_or(|b| z > b) {
                best = Some(z);
                res = i;
            }
        }
        res
    }
}

fn sections(d: &[u8]) -> Vec<(u32, usize)> {
    let mut out = Vec::new();
    let mut i = 8;
    while i + 8 <= d.len() && i < 256 {
        let n = u32_at(d, i);
        if n >> 24 == 16 || n == 0 {
            break;
        }
        if n & 0xFFFF_0000 == 0x10000 {
            out.push((n, i + 24 + u32_at(d, i + 4) as usize));
        }
        i += 8;
    }
    out
}

fn looks_desc(d: &[u8], at: usize) -> bool {
    at + 24 <= d.len() && u64_at(d, at) != 0 && u32_at(d, at + 8) <= 4_000_000 && (1..=1024).contains(&u16_at(d, at + 16)) && u16_at(d, at + 18) <= 1 && u32_at(d, at + 20) == 0
}

fn find_slot_desc(d: &[u8], a: usize, b: usize) -> Option<usize> {
    let b = b.min(d.len());
    let mut i = (a + 7) & !7;
    while i + 24 <= b {
        if u64_at(d, i) == SLOT && looks_desc(d, i) {
            return Some(i);
        }
        i += 8;
    }
    None
}

fn find_data_iv(d: &[u8]) -> usize {
    let mut i = 24;
    while i + 22 <= d.len() && i < 128 {
        if d[i + 3] == 16 && d[i + 2] == 0 && d[i + 1] == 0 && u16_at(d, i + 4) == 16 {
            return i + 6;
        }
        i += 8;
    }
    38
}

fn looks_dir(d: &[u8], at: usize) -> bool {
    for i in 0..32 {
        if !looks_desc(d, at + i * 24) {
            break;
        }
        if u64_at(d, at + i * 24) == SLOT {
            return true;
        }
    }
    false
}

fn locate_dir(d: &[u8]) -> usize {
    let n = sections(d).into_iter().find(|&(k, _)| k == 65545).map_or(368, |(_, t)| if t > 0 && t < 2_147_483_631 { (t + 15) & !15 } else { 368 });
    if looks_dir(d, n) {
        return n;
    }
    if looks_dir(d, 368) {
        return 368;
    }
    let Some(mut p) = find_slot_desc(d, 0, d.len()) else { return n };
    while p >= 24 && looks_desc(d, p - 24) {
        p -= 24;
    }
    p
}

/// One file inside an archive.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: u64,
    pub off: u64,
    pub stored: u64,
    pub res: bool,
    pub encrypted: bool,
    pub ss: usize,
    pub gs: usize,
}

struct Table {
    hash: u64,
    count: usize,
    off: usize,
    rs: usize,
    fl: u16,
    at: usize,
}

fn parse_toc(d: &[u8], member_base: u64, size: u64) -> Vec<Entry> {
    let at = locate_dir(d);
    let mut tabs = Vec::new();
    for i in 0..32 {
        let o = at + i * 24;
        if o + 24 > d.len() {
            break;
        }
        let t = Table { hash: u64_at(d, o), count: u32_at(d, o + 8) as usize, off: u32_at(d, o + 12) as usize, rs: usize::from(u16_at(d, o + 16)), fl: u16_at(d, o + 18), at: 0 };
        if t.hash == 0 || t.count > 4_000_000 || t.off > d.len() || !(1..=1024).contains(&t.rs) || t.fl > 1 || u32_at(d, o + 20) != 0 {
            break;
        }
        tabs.push(t);
    }
    let slot_i = tabs.iter().position(|t| t.hash == SLOT).or_else(|| tabs.iter().rposition(|t| t.fl == 1));
    let Some(slot_i) = slot_i else { return Vec::new() };
    let slots = tabs[slot_i].count;
    let tb = at + tabs.len() * 24;
    let mut cols: Vec<Table> = tabs.into_iter().filter(|t| t.fl == 0).collect();
    if cols.is_empty() {
        return Vec::new();
    }
    let nc = cols.len();
    let slot_index = |slot: usize, col: usize, w: usize| -> Option<usize> {
        let o = tb + (slot * nc + col) * w;
        let v = if w == 1 { usize::from(*d.get(o)?) } else { usize::from(u16_at(d.get(..o + 2)?, o)) };
        (v != if w == 1 { 255 } else { 65535 }).then_some(v)
    };
    let fits = |w: usize| {
        let area = tb + ((slots * nc * w + 7) & !7);
        if cols.iter().any(|c| area + c.off + c.count * c.rs > d.len()) {
            return false;
        }
        (0..slots.min(512)).all(|i| (0..nc).all(|j| slot_index(i, j, w).is_none_or(|v| v < cols[j].count)))
    };
    let mut w = if cols.iter().map(|t| t.count).max().unwrap_or(0) <= 255 { 1 } else { 2 };
    if !fits(w) && fits(3 - w) {
        w = 3 - w;
    }
    let area = tb + ((slots * nc * w + 7) & !7);
    for c in &mut cols {
        c.at = area + c.off;
    }
    let find = |h: u64, min_rs: usize| cols.iter().position(|c| c.hash == h && c.rs >= min_rs);
    let (ie, ir, ip, ienc) = (find(ENTRY, 24), find(RES, 20), find(PATH, 8), find(ENC, 0));
    let row = |ci: Option<usize>, s: usize| -> Option<usize> {
        let ci = ci?;
        let k = slot_index(s, ci, w)?;
        (k < cols[ci].count && cols[ci].at + (k + 1) * cols[ci].rs <= d.len()).then(|| cols[ci].at + k * cols[ci].rs)
    };
    let mut out = Vec::new();
    for s in 0..slots {
        let (off, stored, res, ss, gs);
        if let Some(o) = row(ie, s) {
            let (a, b) = (u64_at(d, o), u64_at(d, o + 8));
            off = (a & 0xFF_FFFF_FFFF) << 4;
            stored = (b & 0xFF_FFFF_FFFF) << 4;
            (res, ss, gs) = (false, 0, 0);
        } else if let Some(o) = row(ir, s) {
            ss = (u32_at(d, o) & 0x7FFF_FFF0) as usize;
            gs = (u32_at(d, o + 4) & 0xFFFF_FFF0) as usize;
            stored = u64::from(u32_at(d, o + 8)) << 4;
            off = u64::from(u32_at(d, o + 12)) << 4;
            res = true;
        } else {
            continue;
        }
        if off < member_base.max(64) || off >= size {
            continue;
        }
        let name = row(ip, s).map_or(0, |o| u64_at(d, o));
        let encrypted = ienc.is_some_and(|ci| cols[ci].rs >= 64 && row(Some(ci), s).is_some());
        out.push(Entry { name, off, stored: stored.min(size - off), res, encrypted, ss, gs });
    }
    out
}

/// Entries of the archive that starts at `base` (`size` bytes) inside `f`; offsets are absolute.
pub fn read_entries(f: &mut File, c: &Cipher, base: u64, size: u64) -> Result<Vec<Entry>, String> {
    let h = read_at(f, base, 64)?;
    if u32_at(&h, 0) != 0x5250_4639 {
        return Err(format!("no RPF9 archive at {base:#x}"));
    }
    let n = u32_at(&h, 4) as u64;
    if !(64..=64 << 20).contains(&n) {
        return Err("bad RPF9 table size".into());
    }
    let mut toc = read_at(f, base + 64, (n - 64) as usize)?;
    c.decode_toc(&h, &mut toc);
    let mut es = parse_toc(&toc, n, size);
    for e in &mut es {
        e.off += base;
    }
    Ok(es)
}

/// Unpacks a resource entry into `system ++ graphics` bytes.
pub fn load_resource(f: &mut File, e: &Entry) -> Result<Vec<u8>, String> {
    if !e.res {
        return Err("not a resource".into());
    }
    // shortcut: payload-encrypted entries are not read; the UI dictionaries we use are plain.
    if e.encrypted {
        return Err(format!("entry {:016x} is encrypted", e.name));
    }
    let st = read_at(f, e.off, e.stored as usize)?;
    unpack_res(&st, e.ss + e.gs).ok_or_else(|| format!("entry {:016x}: resource did not unpack", e.name))
}

fn unpack_res(st: &[u8], n: usize) -> Option<Vec<u8>> {
    use crate::inflate::{inflate_zlib, is_zlib_header as z};
    let zl = |p: usize| p + 2 <= st.len() && z(st[p], st[p + 1]);
    let mut p = if st.len() > 18 && !zl(0) && zl(16) {
        16
    } else if zl(0) {
        0
    } else {
        if st.len() >= 16 + n && st[..16].iter().all(|&b| b == 0) {
            return Some(st[16..16 + n].to_vec());
        }
        return (st.len() >= n).then(|| st[..n].to_vec());
    };
    let mut out = Vec::with_capacity(n);
    while out.len() < n && p + 2 <= st.len() {
        if !zl(p) {
            if out.is_empty() || n - out.len() <= 65536 || p + 65536 > st.len() {
                break;
            }
            out.extend_from_slice(&st[p..p + 65536]);
            p += 65536;
            continue;
        }
        let Ok(used) = inflate_zlib(&st[p..], &mut out, n) else { break };
        let p6 = p + used;
        let p7 = (p6 + 15) & !15;
        let (f1, f2) = (zl(p6), zl(p7));
        if !f2 && !f1 && p7 + 18 <= st.len() && zl(p7 + 16) && n - out.len() >= 16 {
            out.extend_from_slice(&st[p7..p7 + 16]);
            p = p7 + 16;
        } else {
            p = if f2 || !f1 { p7 } else { p6 };
        }
    }
    let rem = n - out.len();
    if rem > 0 && p + rem <= st.len() {
        out.extend_from_slice(&st[p..p + rem]);
    }
    (out.len() == n).then_some(out)
}
