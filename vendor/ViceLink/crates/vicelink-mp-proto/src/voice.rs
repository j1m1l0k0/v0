// SPDX-License-Identifier: GPL-3.0-or-later
//! Proximity voice (0.5.0): `PacketType::Voice = 20`, gated by [`crate::caps::VOICE`].
//!
//! One packet carries one 20 ms frame of 16 kHz mono speech as 4-bit IMA ADPCM
//! ([`FRAME_SAMPLES`] samples → 4 bytes of state + 160 bytes, about 66 kbit/s while talking and
//! nothing while silent). The server relays it only to players in range and stamps `gain`
//! (distance falloff), so clients never get voices they could not hear.

use crate::wire::{Reader, Writer};
use crate::{DecodeError, EncodeError};

pub const SAMPLE_RATE: u32 = 16_000;
/// 20 ms at [`SAMPLE_RATE`].
pub const FRAME_SAMPLES: usize = 320;
/// Encoded frame: predictor (i16) + step index (u8) + pad + two samples per byte.
pub const FRAME_BYTES: usize = 4 + FRAME_SAMPLES / 2;
pub const CODEC_IMA_ADPCM: u8 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceMsg {
    /// Speaker; the server overwrites what a client puts here.
    pub player_id: u16,
    /// Frame counter, for the receiver's ordering and loss detection.
    pub frame_seq: u16,
    /// Volume 0..=255 the server set from distance (255 = right next to you).
    pub gain: u8,
    pub codec: u8,
    pub data: Vec<u8>,
}

impl VoiceMsg {
    pub(crate) fn write(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.codec != CODEC_IMA_ADPCM || self.data.len() != FRAME_BYTES {
            return Err(EncodeError::InvalidValue("voice frame must be one IMA ADPCM frame"));
        }
        w.u16(self.player_id).u16(self.frame_seq).u8(self.gain).u8(self.codec).bytes(&self.data);
        Ok(())
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let player_id = r.u16()?;
        let frame_seq = r.u16()?;
        let gain = r.u8()?;
        let codec = r.u8()?;
        if codec != CODEC_IMA_ADPCM {
            return Err(DecodeError::Malformed("unknown voice codec"));
        }
        let data = r.slice(FRAME_BYTES)?.to_vec();
        Ok(Self { player_id, frame_seq, gain, codec, data })
    }
}

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107,
    118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894,
    6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];
const INDEX_ADJ: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdpcmState {
    predictor: i32,
    index: i32,
}

fn nibble_step(st: &mut AdpcmState, code: u8) -> i16 {
    let step = STEPS[st.index as usize];
    let mut diff = step >> 3;
    if code & 4 != 0 {
        diff += step;
    }
    if code & 2 != 0 {
        diff += step >> 1;
    }
    if code & 1 != 0 {
        diff += step >> 2;
    }
    st.predictor = if code & 8 != 0 { st.predictor - diff } else { st.predictor + diff }.clamp(-32768, 32767);
    st.index = (st.index + INDEX_ADJ[(code & 7) as usize]).clamp(0, 88);
    st.predictor as i16
}

/// Encodes one frame. Each frame is self-contained (starts from the state in its header), so a
/// lost packet never garbles the next one.
pub fn encode_frame(st: &mut AdpcmState, pcm: &[i16; FRAME_SAMPLES]) -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAME_BYTES);
    out.extend_from_slice(&(st.predictor as i16).to_le_bytes());
    out.push(st.index as u8);
    out.push(0);
    let mut byte = 0u8;
    for (i, &s) in pcm.iter().enumerate() {
        let step = STEPS[st.index as usize];
        let mut diff = i32::from(s) - st.predictor;
        let mut code = 0u8;
        if diff < 0 {
            code = 8;
            diff = -diff;
        }
        let mut tmp = step;
        if diff >= tmp {
            code |= 4;
            diff -= tmp;
        }
        tmp >>= 1;
        if diff >= tmp {
            code |= 2;
            diff -= tmp;
        }
        tmp >>= 1;
        if diff >= tmp {
            code |= 1;
        }
        nibble_step(st, code);
        if i % 2 == 0 {
            byte = code;
        } else {
            out.push(byte | (code << 4));
        }
    }
    out
}

/// Decodes one frame; `None` on a frame of the wrong size or a bad header.
pub fn decode_frame(data: &[u8]) -> Option<[i16; FRAME_SAMPLES]> {
    if data.len() != FRAME_BYTES || data[2] > 88 {
        return None;
    }
    let mut st = AdpcmState { predictor: i32::from(i16::from_le_bytes([data[0], data[1]])), index: i32::from(data[2]) };
    let mut out = [0i16; FRAME_SAMPLES];
    for (i, &b) in data[4..].iter().enumerate() {
        out[2 * i] = nibble_step(&mut st, b & 0xF);
        out[2 * i + 1] = nibble_step(&mut st, b >> 4);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adpcm_tracks_a_tone_and_frames_stand_alone() {
        let mut st = AdpcmState::default();
        let mut frames = Vec::new();
        let mut src = Vec::new();
        for f in 0..5 {
            let mut pcm = [0i16; FRAME_SAMPLES];
            for (i, s) in pcm.iter_mut().enumerate() {
                let t = (f * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                *s = ((t * 440.0 * core::f32::consts::TAU).sin() * 12000.0) as i16;
            }
            src.push(pcm);
            frames.push(encode_frame(&mut st, &pcm));
        }
        assert!(frames.iter().all(|f| f.len() == FRAME_BYTES));
        // Decode frame 3 alone (as if 0..2 were lost): still close to the source.
        let back = decode_frame(&frames[3]).unwrap();
        let err: f64 = back.iter().zip(src[3].iter()).map(|(a, b)| f64::from(*a - *b).powi(2)).sum::<f64>() / FRAME_SAMPLES as f64;
        let sig: f64 = src[3].iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / FRAME_SAMPLES as f64;
        assert!(10.0 * (sig / err).log10() > 20.0, "SNR too low");
        assert!(decode_frame(&frames[0][..10]).is_none());
        let mut bad = frames[0].clone();
        bad[2] = 200;
        assert!(decode_frame(&bad).is_none());
    }
}
