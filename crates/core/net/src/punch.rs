//! Direct connections through home routers (NAT) without a VPN or relay.
//!
//! * **Hole punching.** A router only lets a UDP packet in from an address
//!   that a packet was recently sent to. Every peer therefore sends a small
//!   `Keepalive` to every friend now and then (and right after the friend
//!   list changes). It also tells friends we are online. Once both sides have done so, both routers have an open
//!   mapping and packets flow directly. Works with the common "cone" NATs;
//!   not with symmetric NATs or carrier-grade NAT, where a VPN is needed.
//! * **Public address lookup (STUN).** On request, one STUN binding request
//!   asks a public STUN server which address and port our packets come from,
//!   so the user can give that address to a friend. Only this lookup contacts
//!   the server; calls and messages never pass through it.

use super::session::Inner;
use audio_turbo_protocol::Packet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often every friend is sent a hole-punching packet. Routers usually
/// forget an idle UDP mapping after 30 s or more. The packet doubles as the
/// presence ping: a friend that keeps receiving it shows us as online.
pub(crate) const PUNCH_INTERVAL: Duration = Duration::from_secs(10);
/// Public STUN server used by [`Inner::lookup_public_address`].
pub(crate) const STUN_SERVER: &str = "stun.l.google.com:19302";

const STUN_MAGIC: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

impl Inner {
    /// Sends a hole-punching packet to every friend when it is time.
    pub(crate) fn punch(&self, last: &mut Option<Instant>) {
        if last.is_some_and(|t| t.elapsed() < PUNCH_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        // Ignored by the receiver unless it is in a call with us.
        let targets = self.punch_targets.lock().clone();
        for to in targets {
            let _ = self.send(&Packet::Keepalive, to);
        }
    }

    /// Sends a STUN binding request; the answer arrives as
    /// [`NetEvent::PublicAddress`](crate::NetEvent::PublicAddress).
    pub(crate) fn lookup_public_address(&self) -> anyhow::Result<()> {
        let server = STUN_SERVER
            .to_socket_addrs()?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| anyhow::anyhow!("cannot resolve {STUN_SERVER}"))?;
        let id = transaction_id();
        *self.stun_transaction.lock() = Some(id);
        self.socket.send_to(&binding_request(id), server)?;
        Ok(())
    }

    /// Handles a datagram if it is the answer to our STUN request. Runs
    /// before the friend filter, since the server is not a friend.
    pub(crate) fn handle_stun(&self, buf: &[u8]) -> Option<SocketAddr> {
        let id = (*self.stun_transaction.lock())?;
        let addr = parse_binding_response(buf, id)?;
        *self.stun_transaction.lock() = None;
        Some(addr)
    }
}

/// Twelve bytes that are unlikely to repeat (no cryptographic need: they
/// only match a response to our request).
fn transaction_id() -> [u8; 12] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut x = (nanos as u64) ^ 0x9E37_79B9_7F4A_7C15;
    let mut id = [0_u8; 12];
    for chunk in id.chunks_mut(4) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        chunk.copy_from_slice(&x.to_le_bytes()[..4]);
    }
    id
}

/// A STUN binding request (RFC 5389) without attributes.
fn binding_request(id: [u8; 12]) -> [u8; 20] {
    let mut b = [0_u8; 20];
    b[0..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    // Attribute length 0.
    b[4..8].copy_from_slice(&STUN_MAGIC.to_be_bytes());
    b[8..20].copy_from_slice(&id);
    b
}

/// The mapped address in a binding success response for transaction `id`.
fn parse_binding_response(buf: &[u8], id: [u8; 12]) -> Option<SocketAddr> {
    let header = buf.get(..20)?;
    if u16::from_be_bytes([header[0], header[1]]) != BINDING_SUCCESS
        || header[4..8] != STUN_MAGIC.to_be_bytes()
        || header[8..20] != id
    {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([header[2], header[3]]));
    let mut attrs = buf.get(20..20 + len)?;
    let mut plain = None;
    while attrs.len() >= 4 {
        let kind = u16::from_be_bytes([attrs[0], attrs[1]]);
        let n = usize::from(u16::from_be_bytes([attrs[2], attrs[3]]));
        let value = attrs.get(4..4 + n)?;
        match kind {
            ATTR_XOR_MAPPED_ADDRESS => return address(value, Some(&id)),
            ATTR_MAPPED_ADDRESS => plain = address(value, None),
            _ => {}
        }
        // Attributes are padded to four bytes.
        attrs = attrs.get((4 + n).next_multiple_of(4)..).unwrap_or(&[]);
    }
    plain
}

/// Decodes a (XOR-)MAPPED-ADDRESS value; `xor_id` is set for the XOR form.
fn address(v: &[u8], xor_id: Option<&[u8; 12]>) -> Option<SocketAddr> {
    let magic = STUN_MAGIC.to_be_bytes();
    let mut port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]);
    if xor_id.is_some() {
        port ^= u16::from_be_bytes([magic[0], magic[1]]);
    }
    let ip = match v.get(1)? {
        1 => {
            let mut o: [u8; 4] = v.get(4..8)?.try_into().ok()?;
            if xor_id.is_some() {
                for (b, m) in o.iter_mut().zip(magic) {
                    *b ^= m;
                }
            }
            IpAddr::V4(Ipv4Addr::from(o))
        }
        2 => {
            let mut o: [u8; 16] = v.get(4..20)?.try_into().ok()?;
            if let Some(id) = xor_id {
                let key = magic.iter().chain(id.iter());
                for (b, k) in o.iter_mut().zip(key) {
                    *b ^= k;
                }
            }
            IpAddr::V6(Ipv6Addr::from(o))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xor_mapped_address() {
        let id = [7_u8; 12];
        let addr: SocketAddr = "203.0.113.9:47015".parse().unwrap();
        let magic = STUN_MAGIC.to_be_bytes();
        let IpAddr::V4(ip) = addr.ip() else {
            unreachable!()
        };
        let mut value = vec![0, 1];
        value.extend_from_slice(&(addr.port() ^ 0x2112).to_be_bytes());
        value.extend(ip.octets().iter().zip(magic).map(|(o, m)| o ^ m));

        let mut msg = Vec::new();
        msg.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
        msg.extend_from_slice(&(4 + value.len() as u16 + 8).to_be_bytes());
        msg.extend_from_slice(&magic);
        msg.extend_from_slice(&id);
        // An unknown attribute first, to exercise the padding.
        msg.extend_from_slice(&[0x80, 0x22, 0, 3, b'a', b'b', b'c', 0]);
        msg.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        msg.extend_from_slice(&(value.len() as u16).to_be_bytes());
        msg.extend_from_slice(&value);

        assert_eq!(parse_binding_response(&msg, id), Some(addr));
        // Someone else's transaction is ignored.
        assert_eq!(parse_binding_response(&msg, [8; 12]), None);
    }

    #[test]
    fn request_has_the_stun_header() {
        let r = binding_request([1; 12]);
        assert_eq!(&r[0..4], &[0, 1, 0, 0]);
        assert_eq!(&r[4..8], &STUN_MAGIC.to_be_bytes());
    }
}
