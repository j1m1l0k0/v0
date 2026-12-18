// SPDX-License-Identifier: GPL-3.0-or-later
//! BC1 / BC3 / BC7 block decoders (to straight-alpha RGBA8).
//! BC7 tables are the ones of the D3D11 spec (checked byte for byte against Pillow's).

const P2: [u16; 64] = [
    0xCCCC, 0x8888, 0xEEEE, 0xECC8, 0xC880, 0xFEEC, 0xFEC8, 0xEC80,
    0xC800, 0xFFEC, 0xFE80, 0xE800, 0xFFE8, 0xFF00, 0xFFF0, 0xF000,
    0xF710, 0x008E, 0x7100, 0x08CE, 0x008C, 0x7310, 0x3100, 0x8CCE,
    0x088C, 0x3110, 0x6666, 0x366C, 0x17E8, 0x0FF0, 0x718E, 0x399C,
    0xAAAA, 0xF0F0, 0x5A5A, 0x33CC, 0x3C3C, 0x55AA, 0x9696, 0xA55A,
    0x73CE, 0x13C8, 0x324C, 0x3BDC, 0x6996, 0xC33C, 0x9966, 0x0660,
    0x0272, 0x04E4, 0x4E40, 0x2720, 0xC936, 0x936C, 0x39C6, 0x639C,
    0x9336, 0x9CC6, 0x817E, 0xE718, 0xCCF0, 0x0FCC, 0x7744, 0xEE22,
];
const P3: [u32; 64] = [
    0xAA685050, 0x6A5A5040, 0x5A5A4200, 0x5450A0A8, 0xA5A50000, 0xA0A05050, 0x5555A0A0, 0x5A5A5050,
    0xAA550000, 0xAA555500, 0xAAAA5500, 0x90909090, 0x94949494, 0xA4A4A4A4, 0xA9A59450, 0x2A0A4250,
    0xA5945040, 0x0A425054, 0xA5A5A500, 0x55A0A0A0, 0xA8A85454, 0x6A6A4040, 0xA4A45000, 0x1A1A0500,
    0x0050A4A4, 0xAAA59090, 0x14696914, 0x69691400, 0xA08585A0, 0xAA821414, 0x50A4A450, 0x6A5A0200,
    0xA9A58000, 0x5090A0A8, 0xA8A09050, 0x24242424, 0x00AA5500, 0x24924924, 0x24499224, 0x50A50A50,
    0x500AA550, 0xAAAA4444, 0x66660000, 0xA5A0A5A0, 0x50A050A0, 0x69286928, 0x44AAAA44, 0x66666600,
    0xAA444444, 0x54A854A8, 0x95809580, 0x96969600, 0xA85454A8, 0x80959580, 0xAA141414, 0x96960000,
    0xAAAA1414, 0xA05050A0, 0xA0A5A5A0, 0x96000000, 0x40804080, 0xA9A8A9A8, 0xAAAAAA44, 0x2A4A5254,
];
const A2: [u8; 64] = [15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15];
const A3A: [u8; 64] = [3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5, 15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5, 10, 8, 13, 15, 12, 3, 3];
const A3B: [u8; 64] = [15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6, 10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8];

const W2: [u16; 4] = [0, 21, 43, 64];
const W3: [u16; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const W4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

/// DXGI formats this crate decodes.
pub const BC1: u32 = 71;
pub const BC1_SRGB: u32 = 72;
pub const BC3: u32 = 77;
pub const BC3_SRGB: u32 = 78;
pub const BC7: u32 = 98;
pub const BC7_SRGB: u32 = 99;

/// Bytes per 4x4 block, `None` for a format this crate does not decode.
pub fn block_bytes(format: u32) -> Option<usize> {
    match format {
        BC1 | BC1_SRGB => Some(8),
        BC3 | BC3_SRGB | BC7 | BC7_SRGB => Some(16),
        _ => None,
    }
}

fn rgb565(c: u16) -> [u8; 3] {
    let r = (c >> 11) as u8 & 31;
    let g = (c >> 5) as u8 & 63;
    let b = c as u8 & 31;
    [(r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)]
}

/// BC1 colour block; `four` forces the 4-colour mode (BC2/BC3 colour part).
fn color_block(b: &[u8], four: bool, out: &mut [[u8; 4]; 16]) {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    let mut pal = [[p0[0], p0[1], p0[2], 255], [p1[0], p1[1], p1[2], 255], [0; 4], [0; 4]];
    let mix = |a: u8, b: u8, wa: u16, wb: u16, d: u16| ((u16::from(a) * wa + u16::from(b) * wb + d / 2) / d) as u8;
    if four || c0 > c1 {
        for k in 0..3 {
            pal[2][k] = mix(p0[k], p1[k], 2, 1, 3);
            pal[3][k] = mix(p0[k], p1[k], 1, 2, 3);
        }
        pal[2][3] = 255;
        pal[3][3] = 255;
    } else {
        for k in 0..3 {
            pal[2][k] = mix(p0[k], p1[k], 1, 1, 2);
        }
        pal[2][3] = 255;
    }
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    for (i, px) in out.iter_mut().enumerate() {
        *px = pal[((idx >> (2 * i)) & 3) as usize];
    }
}

fn alpha_block(b: &[u8], out: &mut [[u8; 4]; 16]) {
    let (a0, a1) = (u16::from(b[0]), u16::from(b[1]));
    let mut pal = [0u8; 8];
    pal[0] = a0 as u8;
    pal[1] = a1 as u8;
    if a0 > a1 {
        for i in 1..7u16 {
            pal[i as usize + 1] = (((7 - i) * a0 + i * a1 + 3) / 7) as u8;
        }
    } else {
        for i in 1..5u16 {
            pal[i as usize + 1] = (((5 - i) * a0 + i * a1 + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    let mut bits = 0u64;
    for k in 0..6 {
        bits |= u64::from(b[2 + k]) << (8 * k);
    }
    for (i, px) in out.iter_mut().enumerate() {
        px[3] = pal[((bits >> (3 * i)) & 7) as usize];
    }
}

struct Reader {
    lo: u64,
    hi: u64,
    pos: u32,
}

impl Reader {
    fn bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = if self.pos >= 64 {
            self.hi >> (self.pos - 64)
        } else if self.pos + n <= 64 {
            self.lo >> self.pos
        } else {
            (self.lo >> self.pos) | (self.hi << (64 - self.pos))
        };
        self.pos += n;
        (v & ((1u64 << n) - 1)) as u32
    }
}

/// (subsets, partition bits, rotation bits, index-selection bits, colour bits, alpha bits,
/// endpoint p-bits, shared p-bits, index bits, second index bits)
const MODES: [[u32; 10]; 8] = [
    [3, 4, 0, 0, 4, 0, 1, 0, 3, 0],
    [2, 6, 0, 0, 6, 0, 0, 1, 3, 0],
    [3, 6, 0, 0, 5, 0, 0, 0, 2, 0],
    [2, 6, 0, 0, 7, 0, 1, 0, 2, 0],
    [1, 0, 2, 1, 5, 6, 0, 0, 2, 3],
    [1, 0, 2, 0, 7, 8, 0, 0, 2, 2],
    [1, 0, 0, 0, 7, 7, 1, 0, 4, 0],
    [2, 6, 0, 0, 5, 5, 1, 0, 2, 0],
];

fn weights(bits: u32) -> &'static [u16] {
    match bits {
        2 => &W2,
        3 => &W3,
        _ => &W4,
    }
}

fn bc7_block(b: &[u8], out: &mut [[u8; 4]; 16]) {
    let mut r = Reader { lo: u64::from_le_bytes(b[0..8].try_into().unwrap()), hi: u64::from_le_bytes(b[8..16].try_into().unwrap()), pos: 0 };
    let mut mode = 0usize;
    while mode < 8 && r.bits(1) == 0 {
        mode += 1;
    }
    if mode == 8 {
        *out = [[0; 4]; 16];
        return;
    }
    let [ns, pb, rb, isb, cb, ab, epb, spb, ib, ib2] = MODES[mode];
    let ns = ns as usize;
    let part = r.bits(pb) as usize;
    let rot = r.bits(rb);
    let isel = r.bits(isb);
    let mut ep = [[[0u32; 4]; 2]; 3];
    for c in 0..3 {
        for e in ep.iter_mut().take(ns) {
            for v in e.iter_mut() {
                v[c] = r.bits(cb);
            }
        }
    }
    if ab > 0 {
        for e in ep.iter_mut().take(ns) {
            for v in e.iter_mut() {
                v[3] = r.bits(ab);
            }
        }
    }
    let (mut cbits, mut abits) = (cb, ab);
    if epb > 0 {
        for e in ep.iter_mut().take(ns) {
            for v in e.iter_mut() {
                let p = r.bits(1);
                for (k, x) in v.iter_mut().enumerate() {
                    if k < 3 || ab > 0 {
                        *x = (*x << 1) | p;
                    }
                }
            }
        }
        cbits += 1;
        if ab > 0 {
            abits += 1;
        }
    } else if spb > 0 {
        for e in ep.iter_mut().take(ns) {
            let p = r.bits(1);
            for v in e.iter_mut() {
                for x in v.iter_mut().take(3) {
                    *x = (*x << 1) | p;
                }
            }
        }
        cbits += 1;
    }
    for e in ep.iter_mut().take(ns) {
        for v in e.iter_mut() {
            for (k, x) in v.iter_mut().enumerate() {
                let n = if k < 3 { cbits } else { abits };
                *x = if k == 3 && ab == 0 { 255 } else { (*x << (8 - n)) | (*x >> (2 * n - 8)) };
            }
        }
    }
    let subset = |i: usize| -> usize {
        match ns {
            2 => ((P2[part] >> i) & 1) as usize,
            3 => ((P3[part] >> (2 * i)) & 3) as usize,
            _ => 0,
        }
    };
    let mut idx = [0u32; 16];
    for (i, v) in idx.iter_mut().enumerate() {
        *v = r.bits(if anchor_of(ns, part, i) { ib - 1 } else { ib });
    }
    let mut idx2 = [0u32; 16];
    if ib2 > 0 {
        for (i, v) in idx2.iter_mut().enumerate() {
            *v = r.bits(if i == 0 { ib2 - 1 } else { ib2 });
        }
    }
    for i in 0..16 {
        let s = subset(i);
        let (e0, e1) = (ep[s][0], ep[s][1]);
        let (ci, cw, ai, aw) = if ib2 == 0 {
            (idx[i], weights(ib), idx[i], weights(ib))
        } else if isel == 0 {
            (idx[i], weights(ib), idx2[i], weights(ib2))
        } else {
            (idx2[i], weights(ib2), idx[i], weights(ib))
        };
        let lerp = |a: u32, b: u32, w: u16| (((64 - u32::from(w)) * a + u32::from(w) * b + 32) >> 6) as u8;
        let mut px = [
            lerp(e0[0], e1[0], cw[ci as usize]),
            lerp(e0[1], e1[1], cw[ci as usize]),
            lerp(e0[2], e1[2], cw[ci as usize]),
            lerp(e0[3], e1[3], aw[ai as usize]),
        ];
        match rot {
            1 => px.swap(0, 3),
            2 => px.swap(1, 3),
            3 => px.swap(2, 3),
            _ => {}
        }
        out[i] = px;
    }
}

/// True when pixel `i` is an anchor (its index has one bit less) in a BC7 block.
fn anchor_of(ns: usize, part: usize, i: usize) -> bool {
    i == 0
        || match ns {
            2 => i == A2[part] as usize,
            3 => i == A3A[part] as usize || i == A3B[part] as usize,
            _ => false,
        }
}

/// Decodes `blocks_w x blocks_h` linear blocks into a `width x height` RGBA8 image.
pub fn decode(format: u32, data: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let bb = block_bytes(format)?;
    let (bw, bh) = (width.div_ceil(4), height.div_ceil(4));
    if data.len() < bw * bh * bb {
        return None;
    }
    let mut img = vec![0u8; width * height * 4];
    let mut px = [[0u8; 4]; 16];
    for by in 0..bh {
        for bx in 0..bw {
            let b = &data[(by * bw + bx) * bb..][..bb];
            match format {
                BC1 | BC1_SRGB => color_block(b, false, &mut px),
                BC3 | BC3_SRGB => {
                    color_block(&b[8..], true, &mut px);
                    alpha_block(b, &mut px);
                }
                _ => bc7_block(b, &mut px),
            }
            for (i, p) in px.iter().enumerate() {
                let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                if x < width && y < height {
                    img[(y * width + x) * 4..][..4].copy_from_slice(p);
                }
            }
        }
    }
    Some(img)
}
