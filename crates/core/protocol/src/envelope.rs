//! Outer framing of every datagram on the wire (protocol version 3).
//!
//! Everything except the handshake is encrypted: a [`Packet`](crate::Packet)
//! is encoded, then sealed into a transport envelope. Only the envelope
//! header below is visible on the network.
//!
//! ```text
//! common header      [magic "AT" 2B][version 1B][kind 1B]
//! kind 1 init        [header][sender index 4B][Noise IK message 1]
//! kind 2 response    [header][sender index 4B][receiver index 4B][Noise IK message 2]
//! kind 3 transport   [header][receiver index 4B][nonce 8B][ciphertext + 16B tag]
//! ```
//!
//! The indices are random numbers each side picks for a session, as in
//! WireGuard: the receiver finds the session by its own index, without
//! trying every key or relying on the sender's address. Integers are little
//! endian.

/// First two bytes of every datagram.
pub const MAGIC: [u8; 2] = *b"AT";
/// 3: every packet is encrypted with the Noise protocol.
pub const VERSION: u8 = 3;
/// Largest datagram sent: the IPv6 minimum MTU (1280) minus the IPv6 and UDP
/// headers, so no packet is fragmented, even on VPN links.
pub const MAX_DATAGRAM: usize = 1232;
/// Authentication tag added by ChaCha20-Poly1305.
pub const TAG_LEN: usize = 16;
/// Bytes before the ciphertext of a transport envelope (common header,
/// receiver index, nonce). They are
/// authenticated together with the ciphertext.
pub const TRANSPORT_HEADER_LEN: usize = 4 + 4 + 8;
/// Bytes a transport envelope adds to the encoded packet.
pub const TRANSPORT_OVERHEAD: usize = TRANSPORT_HEADER_LEN + TAG_LEN;

const KIND_INIT: u8 = 1;
const KIND_RESPONSE: u8 = 2;
const KIND_TRANSPORT: u8 = 3;

/// A parsed datagram. The slices borrow from the received buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Envelope<'a> {
    /// First handshake message, from the side that starts a session.
    Init {
        /// Index the initiator picked for the session.
        sender: u32,
        /// Noise handshake message.
        noise: &'a [u8],
    },
    /// Second handshake message, answering an [`Envelope::Init`].
    Response {
        /// Index the responder picked for the session.
        sender: u32,
        /// The initiator's index, copied from the init.
        receiver: u32,
        /// Noise handshake message.
        noise: &'a [u8],
    },
    /// An encrypted packet.
    Transport {
        /// The receiver's session index.
        receiver: u32,
        /// Message number, never reused within a session.
        nonce: u64,
        /// The first [`TRANSPORT_HEADER_LEN`] bytes of the datagram, authenticated as
        /// additional data.
        header: &'a [u8],
        /// Encrypted packet followed by the tag.
        ciphertext: &'a [u8],
    },
}

impl<'a> Envelope<'a> {
    /// Parses a datagram; `None` for anything that is not ours.
    pub fn parse(d: &'a [u8]) -> Option<Self> {
        if d.len() < 4 || d[..2] != MAGIC || d[2] != VERSION {
            return None;
        }
        let body = &d[4..];
        match d[3] {
            KIND_INIT => Some(Self::Init {
                sender: u32_at(body, 0)?,
                noise: body.get(4..)?,
            }),
            KIND_RESPONSE => Some(Self::Response {
                sender: u32_at(body, 0)?,
                receiver: u32_at(body, 4)?,
                noise: body.get(8..)?,
            }),
            KIND_TRANSPORT => {
                let ciphertext = d.get(TRANSPORT_HEADER_LEN..)?;
                if ciphertext.len() < TAG_LEN {
                    return None;
                }
                Some(Self::Transport {
                    receiver: u32_at(body, 0)?,
                    nonce: u64::from_le_bytes(body.get(4..12)?.try_into().ok()?),
                    header: &d[..TRANSPORT_HEADER_LEN],
                    ciphertext,
                })
            }
            _ => None,
        }
    }
}

/// Builds an [`Envelope::Init`] datagram.
pub fn init(sender: u32, noise: &[u8]) -> Vec<u8> {
    let mut d = header(KIND_INIT, 8 + noise.len());
    d.extend_from_slice(&sender.to_le_bytes());
    d.extend_from_slice(noise);
    d
}

/// Builds an [`Envelope::Response`] datagram.
pub fn response(sender: u32, receiver: u32, noise: &[u8]) -> Vec<u8> {
    let mut d = header(KIND_RESPONSE, 12 + noise.len());
    d.extend_from_slice(&sender.to_le_bytes());
    d.extend_from_slice(&receiver.to_le_bytes());
    d.extend_from_slice(noise);
    d
}

/// The header of a transport datagram; the ciphertext is appended to it.
pub fn transport_header(receiver: u32, nonce: u64) -> Vec<u8> {
    let mut d = header(KIND_TRANSPORT, MAX_DATAGRAM);
    d.extend_from_slice(&receiver.to_le_bytes());
    d.extend_from_slice(&nonce.to_le_bytes());
    d
}

fn header(kind: u8, capacity: usize) -> Vec<u8> {
    let mut d = Vec::with_capacity(4 + capacity);
    d.extend_from_slice(&MAGIC);
    d.push(VERSION);
    d.push(kind);
    d
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        assert_eq!(
            Envelope::parse(&init(7, b"hello")),
            Some(Envelope::Init {
                sender: 7,
                noise: b"hello"
            })
        );
        assert_eq!(
            Envelope::parse(&response(1, 2, b"x")),
            Some(Envelope::Response {
                sender: 1,
                receiver: 2,
                noise: b"x"
            })
        );
        let mut d = transport_header(9, 42);
        assert_eq!(d.len(), TRANSPORT_HEADER_LEN);
        d.extend_from_slice(&[0xAA; TAG_LEN + 3]);
        let Some(Envelope::Transport {
            receiver,
            nonce,
            header,
            ciphertext,
        }) = Envelope::parse(&d)
        else {
            panic!("not a transport envelope")
        };
        assert_eq!((receiver, nonce), (9, 42));
        assert_eq!(header, &d[..TRANSPORT_HEADER_LEN]);
        assert_eq!(ciphertext.len(), TAG_LEN + 3);
    }

    #[test]
    fn rejects_foreign_and_short_datagrams() {
        assert_eq!(Envelope::parse(b""), None);
        assert_eq!(Envelope::parse(b"AT\x02\x01abcd"), None, "old version");
        assert_eq!(Envelope::parse(b"XX\x03\x01abcd"), None);
        assert_eq!(Envelope::parse(b"AT\x03\x09abcd"), None, "unknown kind");
        assert_eq!(Envelope::parse(b"AT\x03\x01ab"), None, "no index");
        let mut d = transport_header(1, 1);
        d.extend_from_slice(&[0; TAG_LEN - 1]);
        assert_eq!(Envelope::parse(&d), None, "shorter than a tag");
    }
}
