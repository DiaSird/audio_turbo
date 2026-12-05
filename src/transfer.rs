//! Reliable image transfer on top of UDP.
//!
//! The sender splits the image into [`CHUNK_DATA`]-byte chunks and sends them
//! all, paced. Every chunk carries the transfer header, so the receiver can
//! allocate its buffer from whichever chunk arrives first.
//!
//! * The receiver answers a complete image with [`Packet::ImageAck`]. While
//!   chunks are missing and nothing arrived for [`NACK_INTERVAL`], it sends
//!   [`Packet::ImageNack`] listing them, and the sender retransmits those.
//! * If the sender hears nothing for [`PROBE_INTERVAL`] it resends the first
//!   chunk. This restarts the NACK loop when every chunk was lost, and makes
//!   the receiver repeat a lost ACK (finished transfers are remembered).
//! * After [`MAX_PROBES`] unanswered probes the transfer fails.
//!
//! This module is a pure state machine; [`crate::net`] does the I/O.

use crate::protocol::{CHUNK_DATA, MAX_IMAGE_BYTES, MAX_NACK, Packet};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Receiver: idle time before asking for missing chunks.
pub const NACK_INTERVAL: Duration = Duration::from_millis(300);
/// Sender: idle time before probing the receiver.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(2);
/// Sender: unanswered probes before giving up.
pub const MAX_PROBES: u32 = 8;
/// Receiver: an incomplete transfer is dropped after this much silence.
const INCOMING_TIMEOUT: Duration = Duration::from_secs(30);
/// Receiver: how long finished transfers are remembered (to repeat the ACK).
const DONE_MEMORY: Duration = Duration::from_secs(120);
/// Receiver: concurrent incomplete transfers (bounds memory use).
const MAX_INCOMING: usize = 8;

/// Something the network layer has to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Send a packet.
    Send(Packet, SocketAddr),
    /// An image arrived completely.
    Received {
        /// Sender address.
        from: SocketAddr,
        /// Encoded image bytes.
        data: Vec<u8>,
    },
    /// One of our transfers finished.
    Finished {
        /// Transfer id returned by [`Transfers::start`].
        id: u32,
        /// `true` when the receiver acknowledged it.
        ok: bool,
    },
}

struct Outgoing {
    to: SocketAddr,
    data: Arc<Vec<u8>>,
    last_activity: Instant,
    probes: u32,
}

struct Incoming {
    from: SocketAddr,
    total: usize,
    chunks: Vec<Option<Vec<u8>>>,
    received: usize,
    last_rx: Instant,
    last_nack: Instant,
}

/// State of all transfers in both directions.
#[derive(Default)]
pub struct Transfers {
    next_id: u32,
    outgoing: HashMap<u32, Outgoing>,
    incoming: HashMap<(IpAddr, u32), Incoming>,
    done: HashMap<(IpAddr, u32), Instant>,
}

/// Number of chunks needed for `len` bytes.
pub fn chunk_count(len: usize) -> u32 {
    len.div_ceil(CHUNK_DATA) as u32
}

/// Builds chunk `index` of `data`.
pub fn chunk(id: u32, data: &[u8], index: u32) -> Packet {
    let start = index as usize * CHUNK_DATA;
    let end = (start + CHUNK_DATA).min(data.len());
    Packet::ImageChunk {
        id,
        index,
        count: chunk_count(data.len()),
        total: data.len() as u32,
        data: data[start..end].to_vec(),
    }
}

impl Transfers {
    /// Registers a new outgoing transfer and returns its id. The caller sends
    /// every chunk once (see [`chunk`]).
    pub fn start(
        &mut self,
        to: SocketAddr,
        data: Arc<Vec<u8>>,
        now: Instant,
    ) -> anyhow::Result<u32> {
        if data.is_empty() || data.len() > MAX_IMAGE_BYTES {
            anyhow::bail!(
                "image must be between 1 byte and {} MiB",
                MAX_IMAGE_BYTES / 1024 / 1024
            );
        }
        // Random-ish start so ids from a restarted sender do not collide with
        // transfers the receiver still remembers.
        if self.next_id == 0 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            self.next_id = (nanos ^ std::process::id().rotate_left(16)) | 1;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.outgoing.insert(
            id,
            Outgoing {
                to,
                data,
                last_activity: now,
                probes: 0,
            },
        );
        Ok(id)
    }

    /// Handles a received chunk.
    pub fn on_chunk(&mut self, from: SocketAddr, pkt: Packet, now: Instant) -> Vec<Action> {
        let Packet::ImageChunk {
            id,
            index,
            count,
            total,
            data,
        } = pkt
        else {
            return Vec::new();
        };
        let key = (from.ip(), id);
        if self.done.contains_key(&key) {
            // Our ACK was lost: repeat it.
            return vec![Action::Send(Packet::ImageAck { id }, from)];
        }
        if !self.incoming.contains_key(&key) {
            if self.incoming.len() >= MAX_INCOMING {
                return Vec::new();
            }
            self.incoming.insert(
                key,
                Incoming {
                    from,
                    total: total as usize,
                    chunks: vec![None; count as usize],
                    received: 0,
                    last_rx: now,
                    last_nack: now,
                },
            );
        }
        let inc = self.incoming.get_mut(&key).expect("inserted above");
        let expected = if index + 1 == count {
            inc.total - (count as usize - 1) * CHUNK_DATA
        } else {
            CHUNK_DATA
        };
        if inc.chunks.len() != count as usize
            || inc.total != total as usize
            || data.len() != expected
        {
            return Vec::new(); // inconsistent header
        }
        inc.from = from;
        inc.last_rx = now;
        let slot = &mut inc.chunks[index as usize];
        if slot.is_none() {
            *slot = Some(data);
            inc.received += 1;
        }
        if inc.received < inc.chunks.len() {
            return Vec::new();
        }
        let inc = self.incoming.remove(&key).expect("present");
        let mut image = Vec::with_capacity(inc.total);
        for c in inc.chunks.into_iter().flatten() {
            image.extend_from_slice(&c);
        }
        self.done.insert(key, now);
        vec![
            Action::Send(Packet::ImageAck { id }, from),
            Action::Received { from, data: image },
        ]
    }

    /// Handles an ACK for one of our transfers.
    pub fn on_ack(&mut self, from: SocketAddr, id: u32) -> Option<Action> {
        let out = self.outgoing.get(&id)?;
        if out.to.ip() != from.ip() {
            return None;
        }
        self.outgoing.remove(&id);
        Some(Action::Finished { id, ok: true })
    }

    /// Handles a NACK; returns the chunks to resend.
    pub fn on_nack(
        &mut self,
        from: SocketAddr,
        id: u32,
        missing: &[u32],
        now: Instant,
    ) -> Vec<Action> {
        let Some(out) = self.outgoing.get_mut(&id) else {
            return Vec::new();
        };
        if out.to.ip() != from.ip() {
            return Vec::new();
        }
        out.to = from; // follow NAT rebinding
        out.last_activity = now;
        out.probes = 0;
        let count = chunk_count(out.data.len());
        missing
            .iter()
            .filter(|&&i| i < count)
            .map(|&i| Action::Send(chunk(id, &out.data, i), from))
            .collect()
    }

    /// Timers: NACKs, probes, failures and cleanup. Call every ~50-100 ms.
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        self.outgoing.retain(|&id, out| {
            if now.duration_since(out.last_activity) < PROBE_INTERVAL {
                return true;
            }
            out.probes += 1;
            if out.probes > MAX_PROBES {
                actions.push(Action::Finished { id, ok: false });
                return false;
            }
            out.last_activity = now;
            actions.push(Action::Send(chunk(id, &out.data, 0), out.to));
            true
        });
        self.incoming.retain(|&(_, id), inc| {
            if now.duration_since(inc.last_rx) > INCOMING_TIMEOUT {
                return false;
            }
            if now.duration_since(inc.last_rx) >= NACK_INTERVAL
                && now.duration_since(inc.last_nack) >= NACK_INTERVAL
            {
                inc.last_nack = now;
                let missing = inc
                    .chunks
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.is_none())
                    .map(|(i, _)| i as u32)
                    .take(MAX_NACK)
                    .collect();
                actions.push(Action::Send(Packet::ImageNack { id, missing }, inc.from));
            }
            true
        });
        self.done
            .retain(|_, t| now.duration_since(*t) < DONE_MEMORY);
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([100, 64, 0, 2], port))
    }

    fn sends(actions: &[Action]) -> Vec<Packet> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(p, _) => Some(p.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lossy_transfer_completes_via_nack() {
        let t0 = Instant::now();
        let data: Arc<Vec<u8>> = Arc::new((0..5000u32).map(|i| i as u8).collect());
        let mut tx = Transfers::default();
        let mut rx = Transfers::default();
        let id = tx.start(addr(1), data.clone(), t0).unwrap();
        let count = chunk_count(data.len());
        assert_eq!(count, 5);

        // Chunks 1 and 3 are lost.
        for i in [0, 2, 4] {
            assert!(rx.on_chunk(addr(2), chunk(id, &data, i), t0).is_empty());
        }
        let t1 = t0 + NACK_INTERVAL;
        let nack = sends(&rx.tick(t1));
        assert_eq!(
            nack,
            vec![Packet::ImageNack {
                id,
                missing: vec![1, 3]
            }]
        );

        let resend = tx.on_nack(addr(2), id, &[1, 3], t1);
        let mut result = Vec::new();
        for a in resend {
            let Action::Send(p, _) = a else { panic!() };
            result.extend(rx.on_chunk(addr(2), p, t1));
        }
        assert!(result.contains(&Action::Received {
            from: addr(2),
            data: data.to_vec()
        }));
        assert_eq!(
            tx.on_ack(addr(2), id),
            Some(Action::Finished { id, ok: true })
        );
        // A late duplicate is acknowledged again.
        assert_eq!(
            sends(&rx.on_chunk(addr(2), chunk(id, &data, 0), t1)),
            vec![Packet::ImageAck { id }]
        );
    }

    #[test]
    fn sender_probes_then_fails() {
        let t0 = Instant::now();
        let mut tx = Transfers::default();
        let id = tx.start(addr(1), Arc::new(vec![1; 10]), t0).unwrap();
        let mut t = t0;
        for _ in 0..MAX_PROBES {
            t += PROBE_INTERVAL;
            assert!(matches!(
                sends(&tx.tick(t))[..],
                [Packet::ImageChunk { index: 0, .. }]
            ));
        }
        t += PROBE_INTERVAL;
        assert_eq!(tx.tick(t), vec![Action::Finished { id, ok: false }]);
    }

    #[test]
    fn rejects_oversized_and_inconsistent() {
        let mut tx = Transfers::default();
        assert!(
            tx.start(
                addr(1),
                Arc::new(vec![0; MAX_IMAGE_BYTES + 1]),
                Instant::now()
            )
            .is_err()
        );
        let mut rx = Transfers::default();
        let bad = Packet::ImageChunk {
            id: 1,
            index: 0,
            count: 2,
            total: 2000,
            data: vec![0; 10], // should be CHUNK_DATA bytes
        };
        assert!(rx.on_chunk(addr(2), bad, Instant::now()).is_empty());
    }
}
