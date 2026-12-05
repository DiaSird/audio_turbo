//! UDP パケット形式。
//!
//! `[magic "AT" 2B][version 1B][type 1B][payload...]`
//! 1 パケットは最大 ~700B（VPN の MTU 1280 でも断片化しない）。

use crate::dsp::FRAME_SAMPLES;

const MAGIC: [u8; 2] = *b"AT";
const VERSION: u8 = 1;
/// テキストメッセージの最大バイト数
pub const MAX_TEXT: usize = 1000;
pub const MAX_NAME: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum Packet {
    /// チャットメッセージ（送信者名付き）
    Text { from: String, text: String },
    /// ボイスチャット招待
    Invite { from: String },
    Accept,
    Decline,
    Hangup,
    /// 通話中の生存確認
    Keepalive,
    /// 16kHz モノラル i16 の 20ms フレーム
    Voice { seq: u32, samples: Vec<i16> },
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
        }
    }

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
            Packet::Invite { from } => b.extend_from_slice(truncate_utf8(from, MAX_NAME).as_bytes()),
            Packet::Accept | Packet::Decline | Packet::Hangup | Packet::Keepalive => {}
            Packet::Voice { seq, samples } => {
                b.extend_from_slice(&seq.to_le_bytes());
                for s in samples {
                    b.extend_from_slice(&s.to_le_bytes());
                }
            }
        }
        b
    }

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
            2 if p.len() <= MAX_NAME => Packet::Invite { from: String::from_utf8(p.to_vec()).ok()? },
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
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]))
                    .collect();
                Packet::Voice { seq, samples }
            }
            _ => return None,
        })
    }
}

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
            Packet::Text { from: "太郎".into(), text: "こんにちは".into() },
            Packet::Invite { from: "bob".into() },
            Packet::Accept,
            Packet::Decline,
            Packet::Hangup,
            Packet::Keepalive,
            Packet::Voice { seq: 42, samples: (0..FRAME_SAMPLES as i16).collect() },
        ];
        for p in pkts {
            assert_eq!(Packet::decode(&p.encode()), Some(p));
        }
    }

    #[test]
    fn voice_packet_fits_vpn_mtu() {
        let p = Packet::Voice { seq: 0, samples: vec![0; FRAME_SAMPLES] };
        assert!(p.encode().len() + 28 < 1200);
    }

    #[test]
    fn rejects_garbage_and_truncates_long_text() {
        assert_eq!(Packet::decode(b"XX\x01\x01abc"), None);
        assert_eq!(Packet::decode(b"AT\x01\x07short"), None);
        let long = "あ".repeat(1000);
        let Some(Packet::Text { text, .. }) =
            Packet::decode(&Packet::Text { from: "a".into(), text: long }.encode())
        else {
            panic!()
        };
        assert!(text.len() <= MAX_TEXT);
    }
}
