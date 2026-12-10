//! Text messaging and voice chat over UDP.
//!
//! Every packet is **encrypted and authenticated** with the Noise protocol
//! (`Noise_IK_25519_ChaChaPoly_BLAKE2s`, the construction WireGuard uses; see
//! [`secure`](crate::secure) for the session rules). Each installation has an
//! [`Identity`] key pair; friends exchange their [`PublicKey`] codes once.
//! Packets from anyone else, or that fail authentication, are dropped.
//!
//! Peers are matched by **IP address only**, and the call follows the source
//! port the peer actually uses. Some VPNs and NATs rewrite the UDP source
//! port; matching the exact `ip:port` would then accept the signalling but
//! drop every voice packet.
//!
//! Call flow (similar to Steam voice chat):
//!
//! ```text
//! caller                         callee
//!   | --- Invite ------------------> |   CallState::Incoming
//!   |  CallState::Outgoing           |
//!   | <-- Accept / Decline --------- |
//!   | <== Voice / Keepalive ======> |   CallState::Active
//!   | --- Hangup ------------------> |
//! ```
mod crypto;
mod events;
mod punch;
pub mod secure;
mod session;
mod signalling;
#[cfg(test)]
mod tests;
mod workers;

pub use crypto::{Identity, PublicKey};
pub use events::{CallState, EndReason, NetEvent};

use audio_turbo_audio::Shared;
use audio_turbo_protocol::Packet;
use audio_turbo_protocol::transfer::{self, Transfers};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use secure::Secure;
use session::Inner;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use workers::{recv_loop, voice_loop};

/// Default UDP port.
pub const DEFAULT_PORT: u16 = 47015;

/// Handle to the network threads. Cheap to clone.
#[derive(Clone)]
pub struct Net {
    inner: Arc<Inner>,
}

/// Resolves `"ip"`, `"ip:port"`, `"[v6]:port"` or `"host:port"`.
///
/// A bare IP address uses [`DEFAULT_PORT`].
pub fn resolve(addr: &str) -> anyhow::Result<SocketAddr> {
    let addr = addr.trim();
    if let Ok(ip) = addr.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT));
    }
    addr.to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("cannot resolve address: {addr}"))
}
impl Net {
    /// Binds `0.0.0.0:port` and spawns the receive and voice-send threads.
    ///
    /// `port` 0 picks a free port (see [`Net::local_port`]).
    pub fn start(
        port: u16,
        identity: Identity,
        shared: Arc<Shared>,
        voice_rx: Receiver<Vec<i16>>,
        events: Sender<NetEvent>,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        let inner = Arc::new(Inner {
            socket,
            shared,
            call: Mutex::new((CallState::Idle, Instant::now())),
            secure: Mutex::new(Secure::new(identity)?),
            events,
            stop,
            display_name: Mutex::new(String::new()),
            call_gen: AtomicU32::new(0),
            transfers: Mutex::new(Transfers::default()),
            last_ended: Mutex::new(None),
            punch_targets: Mutex::new(Vec::new()),
            punch_now: AtomicBool::new(true),
            stun_transaction: Mutex::new(None),
        });
        let rx = Arc::clone(&inner);
        std::thread::Builder::new()
            .name("net-recv".into())
            .spawn(move || recv_loop(rx))?;
        let tx = Arc::clone(&inner);
        std::thread::Builder::new()
            .name("net-voice".into())
            .spawn(move || voice_loop(tx, voice_rx))?;
        Ok(Self { inner })
    }

    /// The UDP port actually bound.
    pub fn local_port(&self) -> Option<u16> {
        self.inner.socket.local_addr().ok().map(|a| a.port())
    }

    /// Sets the name sent along with messages and invites.
    pub fn set_display_name(&self, name: &str) {
        *self.inner.display_name.lock() = name.to_string();
    }

    /// This installation's public key, which friends need.
    pub fn public_key(&self) -> PublicKey {
        self.inner.secure.lock().public_key()
    }

    /// Whether the friend with `key` is online: it answered recently (every
    /// friend is pinged every few seconds).
    pub fn is_online(&self, key: &PublicKey) -> bool {
        self.inner.secure.lock().is_online(key, Instant::now())
    }

    /// Replaces the friends: their addresses and public keys. Only they can
    /// talk to us, and a path to each is kept open through routers (hole
    /// punching, which also sets up the encrypted session early).
    pub fn set_friends(&self, friends: impl IntoIterator<Item = (SocketAddr, PublicKey)>) {
        let friends: Vec<(SocketAddr, PublicKey)> = friends.into_iter().collect();
        self.inner
            .secure
            .lock()
            .set_friends(friends.iter().copied());
        *self.inner.punch_targets.lock() = friends.into_iter().map(|(a, _)| a).collect();
        self.inner.punch_now.store(true, Ordering::Relaxed);
    }

    /// Asks a public STUN server which internet address our packets come
    /// from. The answer arrives as [`NetEvent::PublicAddress`]. This is the
    /// only traffic that goes to a third party, and only when asked.
    ///
    /// # Errors
    ///
    /// Fails when the STUN server name cannot be resolved or the request
    /// cannot be sent.
    pub fn lookup_public_address(&self) -> anyhow::Result<()> {
        self.inner.lookup_public_address()
    }

    /// Current call state.
    pub fn call_state(&self) -> CallState {
        self.inner.call.lock().0.clone()
    }

    /// Sends a chat message (delivery is best effort, like any UDP datagram).
    pub fn send_message(&self, to: SocketAddr, text: &str) -> anyhow::Result<()> {
        let from = self.inner.display_name.lock().clone();
        self.inner.send(
            &Packet::Text {
                from,
                text: text.to_string(),
            },
            to,
        )
    }

    /// Sends an encoded image (at most
    /// [`MAX_IMAGE_BYTES`](audio_turbo_protocol::packet::MAX_IMAGE_BYTES)).
    ///
    /// Returns a transfer id; [`NetEvent::ImageSent`] reports the outcome.
    pub fn send_image(&self, to: SocketAddr, data: Vec<u8>) -> anyhow::Result<u32> {
        let data = Arc::new(data);
        let id = self
            .inner
            .transfers
            .lock()
            .start(to, Arc::clone(&data), Instant::now())?;
        let inner = Arc::clone(&self.inner);
        std::thread::Builder::new()
            .name("net-image".into())
            .spawn(move || {
                let packets =
                    (0..transfer::chunk_count(data.len())).map(|i| transfer::chunk(id, &data, i));
                inner.send_paced(packets, to);
            })?;
        Ok(id)
    }

    /// Starts a voice chat by inviting `to`.
    #[allow(clippy::significant_drop_tightening)] // See the comment on `c`.
    pub fn start_call(&self, to: SocketAddr) -> anyhow::Result<()> {
        let from = self.inner.display_name.lock().clone();
        // Held until the state is set, so two calls cannot start at once.
        let mut c = self.inner.call.lock();
        if c.0 != CallState::Idle {
            anyhow::bail!("a call is already in progress");
        }
        self.inner.send(&Packet::Invite { from }, to)?;
        *c = (CallState::Outgoing(to), Instant::now());
        Ok(())
    }

    /// Accepts the pending incoming invite.
    pub fn accept_call(&self) -> anyhow::Result<()> {
        let mut c = self.inner.call.lock();
        let CallState::Incoming(peer, _) = c.0 else {
            anyhow::bail!("no incoming call");
        };
        self.inner.send(&Packet::Accept, peer)?;
        *c = (CallState::Active(peer), Instant::now());
        drop(c);
        self.inner.set_active(true);
        let _ = self.inner.events.send(NetEvent::CallStarted(peer));
        Ok(())
    }

    /// Cancels an outgoing invite, declines an incoming one or ends the call.
    pub fn hangup(&self) {
        let mut c = self.inner.call.lock();
        let pkt_peer = match &c.0 {
            CallState::Idle => None,
            CallState::Incoming(p, _) => Some((Packet::Decline, *p)),
            CallState::Outgoing(p) | CallState::Active(p) => Some((Packet::Hangup, *p)),
        };
        *c = (CallState::Idle, Instant::now());
        drop(c);
        self.inner.set_active(false);
        if let Some((pkt, peer)) = pkt_peer {
            if matches!(pkt, Packet::Decline) {
                self.inner.note_ended(peer);
            }
            let _ = self.inner.send(&pkt, peer);
            let _ = self.inner.events.send(NetEvent::CallEnded {
                peer,
                reason: EndReason::LocalHangup,
            });
        }
    }
}
