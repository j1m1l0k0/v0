// SPDX-License-Identifier: GPL-3.0-or-later
//! Latest-wins outbound queue for the WebSocket (TCP) transport, used by both the mod and the
//! server.
//!
//! Over TCP a stall holds back every frame queued behind it, so a plain FIFO delivers seconds of
//! stale movement in one burst after the stall. Here each state stream (one player's state, one
//! player's pose keyframes or deltas, one vehicle, one entity batch) keeps only its newest frame:
//! a newer frame removes the queued older one and joins the back, so frames still leave in the
//! order they were queued. Every other frame (reliable events, acks, pings, voice) is FIFO and is
//! never replaced.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::{HEADER_SIZE, MAGIC, PacketType, pose_flag};

/// Most FIFO (non-state) frames waiting at once; a new one past this is refused like a lost
/// datagram (the reliable channel re-sends its events).
pub const MAX_FIFO_FRAMES: usize = 1024;
/// Most state streams waiting at once (one frame each).
pub const MAX_STATE_FRAMES: usize = 1024;

/// The state stream a datagram belongs to, or `None` for a frame that must be sent as is.
pub fn stream_key(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < HEADER_SIZE + 2 || bytes[0..4] != MAGIC {
        return None;
    }
    let ty = bytes[5];
    let b = &bytes[HEADER_SIZE..];
    let id = match PacketType::from_u8(ty)? {
        PacketType::PlayerState => u64::from(u16::from_le_bytes([b[0], b[1]])),
        PacketType::VehicleState if b.len() >= 4 => u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        // Keyframes and deltas are separate streams: a delta must never replace a keyframe.
        PacketType::PlayerPose if b.len() > 20 => {
            u64::from(u16::from_le_bytes([b[0], b[1]])) | (u64::from(b[20] & pose_flag::KEYFRAME) << 32)
        }
        // A batch is keyed by its first entity; a batch it replaces only loses one unreliable update.
        PacketType::EntityState if b.len() >= 5 && b[0] > 0 => u64::from(u32::from_le_bytes([b[1], b[2], b[3], b[4]])),
        _ => return None,
    };
    Some((u64::from(ty) << 56) | id)
}

/// Bounded queue: keyed items are latest-wins per key, unkeyed items are FIFO.
#[derive(Debug)]
pub struct LatestWins<T> {
    items: VecDeque<(Option<u64>, T)>,
    fifo: usize,
}

impl<T> Default for LatestWins<T> {
    fn default() -> Self {
        Self { items: VecDeque::new(), fifo: 0 }
    }
}

impl<T> LatestWins<T> {
    /// Queues `item`; with `key`, any queued item of the same key is dropped first. Returns `false`
    /// when the queue is full and `item` was not queued.
    pub fn push(&mut self, key: Option<u64>, item: T) -> bool {
        match key {
            Some(_) => {
                if let Some(i) = self.items.iter().position(|(k, _)| *k == key) {
                    self.items.remove(i);
                } else if self.items.len() - self.fifo >= MAX_STATE_FRAMES {
                    return false;
                }
            }
            None => {
                if self.fifo >= MAX_FIFO_FRAMES {
                    return false;
                }
                self.fifo += 1;
            }
        }
        self.items.push_back((key, item));
        true
    }

    pub fn pop(&mut self) -> Option<T> {
        let (key, item) = self.items.pop_front()?;
        if key.is_none() {
            self.fifo -= 1;
        }
        Some(item)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Why [`SharedOutbox::pop_timeout`] returned nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopError {
    Timeout,
    Closed,
}

/// [`LatestWins`] shared between a producer and one blocking writer thread.
#[derive(Debug)]
pub struct SharedOutbox<T> {
    q: Mutex<(LatestWins<T>, bool)>,
    cv: Condvar,
}

impl<T> Default for SharedOutbox<T> {
    fn default() -> Self {
        Self { q: Mutex::new((LatestWins::default(), false)), cv: Condvar::new() }
    }
}

impl<T> SharedOutbox<T> {
    /// Never blocks. Returns `false` if the outbox is closed or full.
    pub fn push(&self, key: Option<u64>, item: T) -> bool {
        let mut g = self.q.lock().unwrap_or_else(|e| e.into_inner());
        let ok = !g.1 && g.0.push(key, item);
        drop(g);
        if ok {
            self.cv.notify_one();
        }
        ok
    }

    /// Waits up to `timeout` for the next item. A closed outbox returns [`PopError::Closed`] at once.
    pub fn pop_timeout(&self, timeout: Duration) -> Result<T, PopError> {
        let mut g = self.q.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if g.1 {
                return Err(PopError::Closed);
            }
            if let Some(item) = g.0.pop() {
                return Ok(item);
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(PopError::Timeout);
            }
            g = self.cv.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Wakes the writer and refuses further items.
    pub fn close(&self) {
        self.q.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.cv.notify_all();
    }

    pub fn len(&self) -> usize {
        self.q.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EntityStateEntry, EntityStateMsg, Header, Packet, Payload, PlayerPoseMsg, PlayerState,
        PlayerStateMsg, ReliableEvent, ReliableEventsMsg, EventPayload,
    };

    fn state_pkt(seq: u16, player_id: u16) -> Vec<u8> {
        Packet {
            header: Header::new(PacketType::PlayerState, seq, 0, 0, u32::from(seq)),
            payload: Payload::PlayerState(PlayerStateMsg { player_id, state: PlayerState::default() }),
        }
        .encode()
        .unwrap()
    }

    fn seq_of(b: &[u8]) -> u16 {
        u16::from_le_bytes([b[6], b[7]])
    }

    #[test]
    fn keeps_only_the_newest_state_per_stream_and_every_reliable_frame_in_order() {
        let chat = |seq: u16| {
            Packet {
                header: Header::new(PacketType::ReliableEvents, seq, 0, 0, 0),
                payload: Payload::ReliableEvents(ReliableEventsMsg {
                    events: vec![ReliableEvent { event_seq: seq, sender_id: 1, payload: EventPayload::Chat { text: "hi".into() } }],
                }),
            }
            .encode()
            .unwrap()
        };
        assert_eq!(stream_key(&chat(1)), None);
        let mut q = LatestWins::default();
        // A stall: 60 states of player 7, 40 of player 9, with reliable events in between.
        for seq in 0..100u16 {
            let pid = if seq % 5 < 3 { 7 } else { 9 };
            let b = if seq % 10 == 4 { chat(seq) } else { state_pkt(seq, pid) };
            assert!(q.push(stream_key(&b), b));
        }
        let out: Vec<u16> = std::iter::from_fn(|| q.pop()).map(|b| seq_of(&b)).collect();
        // All 10 reliable frames survive, in order; one state per player, the newest.
        assert_eq!(out, vec![4, 14, 24, 34, 44, 54, 64, 74, 84, 94, 97, 99]);
        assert!(out.windows(2).all(|w| w[0] < w[1]), "sent in queue order");
    }

    #[test]
    fn streams_are_told_apart_and_memory_is_bounded() {
        let veh = |net_id: u32| {
            let mut b = state_pkt(1, 0);
            b[5] = PacketType::VehicleState as u8;
            b[HEADER_SIZE..HEADER_SIZE + 4].copy_from_slice(&net_id.to_le_bytes());
            b
        };
        assert_ne!(stream_key(&veh(1)), stream_key(&veh(2)));
        assert_ne!(stream_key(&veh(1)), stream_key(&state_pkt(1, 1)));
        let pose = |flags: u8| {
            Packet {
                header: Header::new(PacketType::PlayerPose, 1, 0, 0, 0),
                payload: Payload::PlayerPose(PlayerPoseMsg { player_id: 3, flags, ..PlayerPoseMsg::default() }),
            }
            .encode()
            .unwrap()
        };
        let (kf, delta) = (stream_key(&pose(pose_flag::KEYFRAME)), stream_key(&pose(pose_flag::DELTA)));
        assert!(kf.is_some() && delta.is_some() && kf != delta, "a delta never replaces a keyframe");
        let ent = Packet {
            header: Header::new(PacketType::EntityState, 1, 0, 0, 0),
            payload: Payload::EntityState(EntityStateMsg { entries: vec![EntityStateEntry { net_id: 42, state: crate::CompactEntityState::Ped(Default::default()) }] }),
        }
        .encode()
        .unwrap();
        assert_eq!(stream_key(&ent), Some(((PacketType::EntityState as u64) << 56) | 42));

        let mut q = LatestWins::default();
        for i in 0..MAX_FIFO_FRAMES + 10 {
            q.push(None, i);
        }
        assert_eq!(q.len(), MAX_FIFO_FRAMES, "FIFO is bounded");
        assert!(q.push(Some(1), 0), "states still fit beside a full FIFO");
    }

    #[test]
    fn shared_outbox_wakes_on_push_and_close() {
        let ob = std::sync::Arc::new(SharedOutbox::default());
        assert_eq!(ob.pop_timeout(Duration::from_millis(5)), Err(PopError::Timeout));
        let ob2 = ob.clone();
        let t = std::thread::spawn(move || ob2.pop_timeout(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(20));
        assert!(ob.push(None, 5u8));
        assert_eq!(t.join().unwrap(), Ok(5));
        ob.close();
        assert!(!ob.push(None, 6));
        assert_eq!(ob.pop_timeout(Duration::from_secs(5)), Err(PopError::Closed));
    }
}
