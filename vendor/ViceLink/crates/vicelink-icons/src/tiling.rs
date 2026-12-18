// SPDX-License-Identifier: GPL-3.0-or-later
//! Xbox texture tiling: mip layout and de-tiling of mip 0 (port of SparkIV's
//! `TtpfPool.SurfaceLayout` / `Rpf9TextureDictionary.ComputeLayout` + `TiledOffset`, GPL-3).

const PAT64K: [[i8; 16]; 5] = [
    [1, 2, 3, -2, -1, -3, 4, -4, -5, 5, -6, 6, -7, 7, -8, 8],
    [0, 1, 2, 3, -1, -2, -3, 4, -4, 5, -5, 6, -6, 7, -7, 8],
    [0, 0, 1, 2, -1, -2, 3, -3, -4, 4, -5, 5, -6, 6, -7, 7],
    [0, 0, 0, 1, -1, 2, 3, -2, -3, 4, -4, 5, -5, 6, -6, 7],
    [0, 0, 0, 0, 1, -1, 2, -2, -3, 3, -4, 4, -5, 5, -6, 6],
];
const PAT4K: [[i8; 12]; 5] = [
    [1, 2, 3, 4, -1, -2, -3, -4, -5, 5, -6, 6],
    [0, 1, 2, 3, -1, -2, -3, 4, -4, 5, -5, 6],
    [0, 0, 1, 2, -1, -2, -3, 3, -4, 4, -5, 5],
    [0, 0, 0, 1, -1, -2, 2, 3, -3, 4, -4, 5],
    [0, 0, 0, 0, -1, -2, 1, 2, -3, 3, -4, 4],
];

/// Bytes of one element (pixel, or 4x4 block for BC formats) of a DXGI format we may meet.
pub fn element_bytes(fmt: u32) -> Option<usize> {
    Some(match fmt {
        61 | 65 => 1,
        49 | 54 | 56 => 2,
        24 | 28 | 29 | 34 | 41 | 87 | 88 | 91 | 93 => 4,
        10 | 11 | 71 | 72 | 80 | 81 => 8,
        74 | 75 | 77 | 78 | 83 | 84 | 95 | 96 | 98 | 99 => 16,
        _ => return None,
    })
}

pub fn is_bc(fmt: u32) -> bool {
    (70..=84).contains(&fmt) || (94..=99).contains(&fmt)
}

/// Where mip 0 lives inside a texture's tiled allocation.
#[derive(Debug, Clone, Copy)]
pub struct Mip0 {
    /// Elements across / down.
    pub w: usize,
    pub h: usize,
    /// Padded width in elements.
    pw: usize,
    /// Byte offset of mip 0 in the allocation, and its region size.
    pub off: usize,
    pub region: usize,
    tx: usize,
    ty: usize,
    bw: usize,
    bh: usize,
    eb: usize,
    tile: usize,
    /// Size of the whole allocation (all mips).
    pub total: usize,
}

/// Mip-0 layout of a `w x h` texture of `fmt` with `mips` levels and tiles of `tile` (65536 or 4096) bytes.
pub fn mip0(w: usize, h: usize, fmt: u32, mips: usize, tile: usize) -> Option<Mip0> {
    let eb = element_bytes(fmt)?;
    let lg = eb.trailing_zeros() as usize;
    let px = if is_bc(fmt) { 4 } else { 1 };
    let (a, b) = if tile == 4096 { (6, 8) } else { (8, 12) };
    let bw = 1usize << (a - lg / 2);
    let bh = 1usize << (a - lg.div_ceil(2));
    let (tw, th) = match lg {
        0 => (16, 16),
        1 => (16, 8),
        2 => (8, 8),
        3 => (8, 4),
        _ => (4, 4),
    };
    if mips == 0 || mips > 16 {
        return None;
    }
    let (ew, eh) = (w.div_ceil(px), h.div_ceil(px));
    let mut first = mips;
    let mut sizes = Vec::new();
    for i in 0..mips {
        let mw = ((ew + (1 << i) - 1) >> i).max(1);
        let mh = ((eh + (1 << i) - 1) >> i).max(1);
        if mips > 1 && mw <= bw / 2 && mh <= bh && mips - i <= b {
            first = i;
            break;
        }
        sizes.push(mw.div_ceil(bw) * bw * mh.div_ceil(bh) * bh * eb);
    }
    let mut acc = if first < mips { tile } else { 0 };
    let mut off0 = 0;
    for i in (0..first).rev() {
        if i == 0 {
            off0 = acc;
        }
        acc += sizes[i];
    }
    let mw = |i: usize, p: usize| ((p >> i).max(1)).div_ceil(px);
    if first == 0 {
        // Mip 0 itself sits in the packed tail.
        let n20 = b - 1;
        let n21: usize = if n20 > 6 { 16 << n20 } else { n20 << 8 };
        let (mut tx, mut ty) = (0, 0);
        for k in 0..6 {
            tx |= ((n21 >> (9 + 2 * k)) & 1) << k;
            ty |= ((n21 >> (8 + 2 * k)) & 1) << k;
        }
        return Some(Mip0 { w: mw(0, w), h: mw(0, h), pw: bw, off: 0, region: tile, tx: tx * tw, ty: ty * th, bw, bh, eb, tile, total: acc });
    }
    let pw = ew.div_ceil(bw) * bw;
    Some(Mip0 { w: mw(0, w), h: mw(0, h), pw, off: off0, region: sizes[0], tx: 0, ty: 0, bw, bh, eb, tile, total: acc })
}

impl Mip0 {
    fn tiled_offset(&self, x: usize, y: usize) -> usize {
        let mut o = 0usize;
        let (x2, y2) = (x + self.tx, y + self.ty);
        let lg = self.eb.trailing_zeros() as usize;
        let pat: &[i8] = if self.tile == 4096 { &PAT4K[lg] } else { &PAT64K[lg] };
        for (i, &p) in pat.iter().enumerate() {
            if p > 0 {
                o |= ((x2 >> (p - 1)) & 1) << i;
            } else if p < 0 {
                o |= ((y2 >> (-p - 1)) & 1) << i;
            }
        }
        ((y / self.bh) * (self.pw / self.bw) + x / self.bw) * self.tile + o
    }

    /// Linear elements of mip 0 from its tiled `region` (starting at `self.off`).
    pub fn detile(&self, region: &[u8]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; self.w * self.h * self.eb];
        for y in 0..self.h {
            for x in 0..self.w {
                let o = self.tiled_offset(x, y);
                out[(y * self.w + x) * self.eb..][..self.eb].copy_from_slice(region.get(o..o + self.eb)?);
            }
        }
        Some(out)
    }
}
