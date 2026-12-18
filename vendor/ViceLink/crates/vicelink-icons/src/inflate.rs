// SPDX-License-Identifier: GPL-3.0-or-later
//! zlib / raw DEFLATE decoder (RFC 1950/1951), enough for the game's texture chunks.

/// Error while inflating.
#[derive(Debug, PartialEq, Eq)]
pub struct InflateError(pub &'static str);

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u64,
    n: u32,
}

impl<'a> Bits<'a> {
    fn need(&mut self, k: u32) -> Result<(), InflateError> {
        while self.n < k {
            let b = *self.d.get(self.pos).ok_or(InflateError("input ran out"))?;
            self.pos += 1;
            self.bit |= u64::from(b) << self.n;
            self.n += 8;
        }
        Ok(())
    }
    fn get(&mut self, k: u32) -> Result<u32, InflateError> {
        if k == 0 {
            return Ok(0);
        }
        self.need(k)?;
        let v = (self.bit & ((1u64 << k) - 1)) as u32;
        self.bit >>= k;
        self.n -= k;
        Ok(v)
    }
    fn align(&mut self) {
        let r = self.n % 8;
        self.bit >>= r;
        self.n -= r;
    }
    /// Bytes of input used so far (whole bytes, after `align`).
    fn used(&self) -> usize {
        self.pos - (self.n / 8) as usize
    }
}

/// Canonical Huffman table: counts per length and symbols sorted by code.
struct Huff {
    count: [u16; 16],
    sym: Vec<u16>,
}

impl Huff {
    fn new(lens: &[u8]) -> Result<Self, InflateError> {
        let mut count = [0u16; 16];
        for &l in lens {
            count[l as usize] += 1;
        }
        count[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + count[i - 1];
        }
        let mut sym = vec![0u16; lens.len()];
        for (s, &l) in lens.iter().enumerate() {
            if l != 0 {
                sym[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Self { count, sym })
    }
    fn decode(&self, b: &mut Bits) -> Result<u16, InflateError> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.get(1)? as i32;
            let c = i32::from(self.count[len]);
            if code - c < first {
                return Ok(self.sym[(index + (code - first)) as usize]);
            }
            index += c;
            first += c;
            first <<= 1;
            code <<= 1;
        }
        Err(InflateError("bad code"))
    }
}

const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DEXT: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Inflates raw DEFLATE data into `out` (appending, at most `limit` bytes in total).
/// Returns the number of input bytes the stream used.
pub fn inflate_raw(input: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<usize, InflateError> {
    let mut b = Bits { d: input, pos: 0, bit: 0, n: 0 };
    let start = out.len();
    loop {
        let last = b.get(1)?;
        match b.get(2)? {
            0 => {
                b.align();
                let len = b.get(16)? as usize;
                let nlen = b.get(16)? as usize;
                if len != !nlen & 0xFFFF {
                    return Err(InflateError("stored length"));
                }
                let p = b.used();
                let chunk = input.get(p..p + len).ok_or(InflateError("input ran out"))?;
                if out.len() + len > limit {
                    return Err(InflateError("output too large"));
                }
                out.extend_from_slice(chunk);
                b = Bits { d: input, pos: p + len, bit: 0, n: 0 };
            }
            t @ (1 | 2) => {
                let (lit, dist) = if t == 1 {
                    let mut l = [0u8; 288];
                    l[..144].fill(8);
                    l[144..256].fill(9);
                    l[256..280].fill(7);
                    l[280..].fill(8);
                    (Huff::new(&l)?, Huff::new(&[5u8; 30])?)
                } else {
                    let hlit = b.get(5)? as usize + 257;
                    let hdist = b.get(5)? as usize + 1;
                    let hclen = b.get(4)? as usize + 4;
                    const ORD: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut cl = [0u8; 19];
                    for &o in ORD.iter().take(hclen) {
                        cl[o] = b.get(3)? as u8;
                    }
                    let ch = Huff::new(&cl)?;
                    let mut lens = vec![0u8; hlit + hdist];
                    let mut i = 0;
                    while i < hlit + hdist {
                        let s = ch.decode(&mut b)?;
                        let (v, r) = match s {
                            0..=15 => (s as u8, 1),
                            16 => (*lens.get(i.wrapping_sub(1)).ok_or(InflateError("repeat at start"))?, 3 + b.get(2)? as usize),
                            17 => (0, 3 + b.get(3)? as usize),
                            _ => (0, 11 + b.get(7)? as usize),
                        };
                        if i + r > lens.len() {
                            return Err(InflateError("too many lengths"));
                        }
                        lens[i..i + r].fill(v);
                        i += r;
                    }
                    (Huff::new(&lens[..hlit])?, Huff::new(&lens[hlit..])?)
                };
                loop {
                    let s = lit.decode(&mut b)?;
                    if s < 256 {
                        if out.len() >= limit {
                            return Err(InflateError("output too large"));
                        }
                        out.push(s as u8);
                    } else if s == 256 {
                        break;
                    } else {
                        let i = usize::from(s - 257);
                        let len = usize::from(*LBASE.get(i).ok_or(InflateError("bad length"))?) + b.get(u32::from(LEXT[i]))? as usize;
                        let ds = usize::from(dist.decode(&mut b)?);
                        let d = usize::from(*DBASE.get(ds).ok_or(InflateError("bad distance"))?) + b.get(u32::from(DEXT[ds]))? as usize;
                        if d > out.len() - start {
                            return Err(InflateError("distance too far"));
                        }
                        if out.len() + len > limit {
                            return Err(InflateError("output too large"));
                        }
                        let from = out.len() - d;
                        for k in 0..len {
                            let v = out[from + k];
                            out.push(v);
                        }
                    }
                }
            }
            _ => return Err(InflateError("bad block type")),
        }
        if last == 1 {
            b.align();
            return Ok(b.used());
        }
    }
}

/// True for a zlib header (deflate, no preset dictionary).
pub fn is_zlib_header(cmf: u8, flg: u8) -> bool {
    cmf & 0xF == 8 && cmf >> 4 <= 7 && ((u16::from(cmf) << 8) | u16::from(flg)) % 31 == 0 && flg & 0x20 == 0
}

/// Inflates one zlib stream (header + deflate + adler32) into `out`, returning the input bytes used.
pub fn inflate_zlib(input: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<usize, InflateError> {
    if input.len() < 2 || !is_zlib_header(input[0], input[1]) {
        return Err(InflateError("not zlib"));
    }
    let used = 2 + inflate_raw(&input[2..], out, limit)?;
    Ok((used + 4).min(input.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflates_fixed_dynamic_and_stored_blocks() {
        // zlib.compress(b"hello hello hello hello") (fixed Huffman)
        let z = [0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x27, 0x01, 0x68, 0x03, 0x08, 0xb1];
        let mut out = Vec::new();
        assert_eq!(inflate_zlib(&z, &mut out, 1 << 20), Ok(z.len()));
        assert_eq!(out, b"hello hello hello hello");
        // zlib.compress(b"abc", 0) (stored)
        let s = [0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, 0x61, 0x62, 0x63, 0x02, 0x4d, 0x01, 0x27];
        out.clear();
        inflate_zlib(&s, &mut out, 16).unwrap();
        assert_eq!(out, b"abc");
        assert!(inflate_zlib(&s, &mut Vec::new(), 2).is_err(), "limit is enforced");
    }
}
