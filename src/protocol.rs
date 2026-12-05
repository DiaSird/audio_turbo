//! Wire format of the UDP packets.
//!
//! ```text
//! [magic "AT" 2B][version 1B][type 1B][payload ...]
//! ```
//!
//! Every packet is at most ~1.1 kB, so it is not fragmented even on VPN links
//! with an MTU of 1280 bytes. Images are split into [`CHUNK_DATA`]-byte chunks
//! (see [`crate::transfer`]).

use crate::dsp::FRAME_SAMPLES;

const MAGIC: [u8; 2] = *b"AT";
const VERSION: u8 = 1;
/// Maximum length of a chat message in bytes (longer text is truncated).
pub const MAX_TEXT: usize = 1000;
/// Maximum length of a display name in bytes.
pub const MAX_NAME: usize = 64;
/// Payload bytes per image chunk.
pub const CHUNK_DATA: usize = 1024;
/// Largest image accepted by the transfer layer.
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Most chunk indices listed in one [`Packet::ImageNack`].
pub const MAX_NACK: usize = 200;

/// A decoded packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// Chat message with the sender's display name.
    Text {
        /// Sender display name.
        from: String,
        /// Message body.
        text: String,
    },
    /// Voice chat invitation.
    Invite {
        /// Caller display name.
        from: String,
    },
    /// Invitation accepted.
    Accept,
    /// Invitation declined (or callee busy).
    Decline,
    /// Call ended or invitation cancelled.
    Hangup,
    /// Liveness probe during a call.
    Keepalive,
    /// 20 ms of 16 kHz mono PCM.
    Voice {
        /// Frame sequence number (restarts at 0 for each call).
        seq: u32,
        /// Exactly [`FRAME_SAMPLES`] samples.
        samples: Vec<i16>,
    },
    /// One piece of an image. Every chunk repeats the transfer header, so the
    /// receiver can start from whichever chunk arrives first.
    ImageChunk {
        /// Transfer id chosen by the sender.
        id: u32,
        /// Chunk index, `0..count`.
        index: u32,
        /// Number of chunks.
        count: u32,
        /// Total image size in bytes.
        total: u32,
        /// At most [`CHUNK_DATA`] bytes.
        data: Vec<u8>,
    },
    /// The whole image arrived.
    ImageAck {
        /// Transfer id.
        id: u32,
    },
    /// Chunks the receiver is still missing (at most [`MAX_NACK`]).
    ImageNack {
        /// Transfer id.
        id: u32,
        /// Missing chunk indices.
        missing: Vec<u32>,
    },
}

impl Packet {
    fn type_id(&self) -> u8 {
        match self {
            Packet::Text { .. } => 1,
            Packet::Invite { .. } => 2,
            Packet::Accept => 3,
            Packet::Decline => 4,
            Packet::Hangup => 5,
            Packet::Keepalive => 6,
            Packet::Voice { .. } => 7,
            Packet::ImageChunk { .. } => 8,
            Packet::ImageAck { .. } => 9,
            Packet::ImageNack { .. } => 10,
        }
    }

    /// Serializes the packet.
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(16 + FRAME_SAMPLES * 2);
        b.extend_from_slice(&MAGIC);
        b.push(VERSION);
        b.push(self.type_id());
        match self {
            Packet::Text { from, text } => {
                let from = truncate_utf8(from, MAX_NAME);
                b.push(from.len() as u8);
                b.extend_from_slice(from.as_bytes());
                b.extend_from_slice(truncate_utf8(text, MAX_TEXT).as_bytes());
            }
            Packet::Invite { from } => {
                b.extend_from_slice(truncate_utf8(from, MAX_NAME).as_bytes())
            }
            Packet::Accept | Packet::Decline | Packet::Hangup | Packet::Keepalive => {}
            Packet::Voice { seq, samples } => {
                b.extend_from_slice(&seq.to_le_bytes());
                for s in samples {
                    b.extend_from_slice(&s.to_le_bytes());
                }
            }
            Packet::ImageChunk {
                id,
                index,
                count,
                total,
                data,
            } => {
                for v in [id, index, count, total] {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                b.extend_from_slice(&data[..data.len().min(CHUNK_DATA)]);
            }
            Packet::ImageAck { id } => b.extend_from_slice(&id.to_le_bytes()),
            Packet::ImageNack { id, missing } => {
                b.extend_from_slice(&id.to_le_bytes());
                for m in missing.iter().take(MAX_NACK) {
                    b.extend_from_slice(&m.to_le_bytes());
                }
            }
        }
        b
    }

    /// Parses a datagram. Returns `None` for foreign or malformed data.
    pub fn decode(buf: &[u8]) -> Option<Packet> {
        if buf.len() < 4 || buf[0..2] != MAGIC || buf[2] != VERSION {
            return None;
        }
        let p = &buf[4..];
        Some(match buf[3] {
            1 => {
                let n = *p.first()? as usize;
                if n > MAX_NAME || p.len() < 1 + n || p.len() - 1 - n > MAX_TEXT {
                    return None;
                }
                Packet::Text {
                    from: String::from_utf8(p[1..1 + n].to_vec()).ok()?,
                    text: String::from_utf8(p[1 + n..].to_vec()).ok()?,
                }
            }
            2 if p.len() <= MAX_NAME => Packet::Invite {
                from: String::from_utf8(p.to_vec()).ok()?,
            },
            3 => Packet::Accept,
            4 => Packet::Decline,
            5 => Packet::Hangup,
            6 => Packet::Keepalive,
            7 => {
                if p.len() != 4 + FRAME_SAMPLES * 2 {
                    return None;
                }
                let seq = u32::from_le_bytes(p[0..4].try_into().ok()?);
                let samples = p[4..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| i16::from_le_bytes(c))
                    .collect();
                Packet::Voice { seq, samples }
            }
            8 => {
                if p.len() < 16 || p.len() > 16 + CHUNK_DATA {
                    return None;
                }
                let w: Vec<u32> = p[..16]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&c| u32::from_le_bytes(c))
                    .collect();
                let (id, index, count, total) = (w[0], w[1], w[2], w[3]);
                if index >= count
                    || total as usize > MAX_IMAGE_BYTES
                    || count as usize != (total as usize).div_ceil(CHUNK_DATA)
                {
                    return None;
                }
                Packet::ImageChunk {
                    id,
                    index,
                    count,
                    total,
                    data: p[16..].to_vec(),
                }
            }
            9 if p.len() == 4 => Packet::ImageAck {
                id: u32::from_le_bytes(p.try_into().ok()?),
            },
            10 => {
                if p.len() < 4 || !(p.len() - 4).is_multiple_of(4) || (p.len() - 4) / 4 > MAX_NACK {
                    return None;
                }
                Packet::ImageNack {
                    id: u32::from_le_bytes(p[..4].try_into().ok()?),
                    missing: p[4..]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&c| u32::from_le_bytes(c))
                        .collect(),
                }
            }
            _ => return None,
        })
    }
}

/// Truncates `s` to at most `max` bytes on a character boundary.
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all() {
        let pkts = [
            Packet::Text {
                from: "太郎".into(),
                text: "こんにちは".into(),
            },
            Packet::Invite { from: "bob".into() },
            Packet::Accept,
            Packet::Decline,
            Packet::Hangup,
            Packet::Keepalive,
            Packet::Voice {
                seq: 42,
                samples: (0..FRAME_SAMPLES as i16).collect(),
            },
            Packet::ImageChunk {
                id: 7,
                index: 1,
                count: 2,
                total: CHUNK_DATA as u32 + 3,
                data: vec![1, 2, 3],
            },
            Packet::ImageAck { id: 7 },
            Packet::ImageNack {
                id: 7,
                missing: vec![0, 5, 9],
            },
        ];
        for p in pkts {
            assert_eq!(Packet::decode(&p.encode()), Some(p));
        }
    }

    #[test]
    fn packets_fit_vpn_mtu() {
        let voice = Packet::Voice {
            seq: 0,
            samples: vec![0; FRAME_SAMPLES],
        };
        let chunk = Packet::ImageChunk {
            id: 0,
            index: 0,
            count: 1,
            total: CHUNK_DATA as u32,
            data: vec![0; CHUNK_DATA],
        };
        let nack = Packet::ImageNack {
            id: 0,
            missing: vec![0; MAX_NACK],
        };
        for p in [voice, chunk, nack] {
            // 28 bytes of IPv4 + UDP headers; 1280 is the IPv6 minimum MTU
            // used by Tailscale and WireGuard.
            assert!(p.encode().len() + 28 <= 1280, "{p:?}");
        }
    }

    #[test]
    fn rejects_garbage_and_truncates_long_text() {
        assert_eq!(Packet::decode(b"XX\x01\x01abc"), None);
        assert_eq!(Packet::decode(b"AT\x01\x07short"), None);
        let long = "あ".repeat(1000);
        let Some(Packet::Text { text, .. }) = Packet::decode(
            &Packet::Text {
                from: "a".into(),
                text: long,
            }
            .encode(),
        ) else {
            panic!()
        };
        assert!(text.len() <= MAX_TEXT);
    }
}
