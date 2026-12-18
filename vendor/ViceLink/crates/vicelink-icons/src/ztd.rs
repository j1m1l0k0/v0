// SPDX-License-Identifier: GPL-3.0-or-later
//! Texture dictionary (`.ztd` resource) reader: finds a texture by name and returns mip 0
//! (port of SparkIV's `Rpf9TextureDictionary.Parse`, GPL-3; 2D textures only).

const SYS: u64 = 0x5000_0000;
const GFX: u64 = 0x6000_0000;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
fn ptr(b: &[u8], o: usize) -> Option<usize> {
    let v = u64_at(b, o)?;
    (SYS..SYS + (16 << 20)).contains(&v).then(|| (v - SYS) as usize).filter(|&p| p < b.len())
}

/// `(dxgi format, width, height, linear mip-0 blocks)` of texture `name` in the dictionary
/// whose unpacked resource is `system` (first `ss` bytes) followed by graphics.
pub fn find(res: &[u8], ss: usize, name: &str) -> Option<(u32, usize, usize, Vec<u8>)> {
    let (system, graphics) = res.split_at_checked(ss)?;
    let n = usize::from(u16_at(system, 56)?);
    if n == 0 || n > 4096 || u16_at(system, 40)? as usize != n {
        return None;
    }
    let list = ptr(system, 48)?;
    for i in 0..n {
        let t = ptr(system, list + i * 8)?;
        let np = ptr(system, t + 48)?;
        if u64_at(system, np)? != 0 {
            continue;
        }
        let s = system.get(np + 8..(np + 8 + 1024).min(system.len()))?;
        if &s[..s.iter().position(|&b| b == 0)?] != name.as_bytes() {
            continue;
        }
        let (w, h) = (usize::from(u16_at(system, t + 56)?), usize::from(u16_at(system, t + 58)?));
        let (fmt, dim, mips) = (u32::from(*system.get(t + 63)?), *system.get(t + 62)?, usize::from(*system.get(t + 66)?));
        if dim != 1 || w == 0 || h == 0 {
            return None;
        }
        let g = u64_at(system, t + 24)?.checked_sub(GFX)? as usize;
        let m = crate::tiling::mip0(w, h, fmt, mips, 4096)?;
        let alloc = graphics.get(g..g + m.total)?;
        return Some((fmt, w, h, m.detile(alloc.get(m.off..)?)?));
    }
    None
}
