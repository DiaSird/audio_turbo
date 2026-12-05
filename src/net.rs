//! Text messaging and voice chat over UDP.
//!
//! Traffic is **not encrypted**. When talking across the internet, connect the
//! peers through a VPN (Tailscale, WireGuard, ZeroTier, ...) and use the VPN
//! addresses. Packets from IP addresses that are not in the friend list are
//! silently dropped.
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

use crate::audio::Shared;
use crate::protocol::Packet;
use crate::transfer::{self, Action, Transfers};
use crossbeam_channel::{Receiver, Sender};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Interval between keepalive packets during a call.
const KEEPALIVE: Duration = Duration::from_secs(1);
/// A call is dropped when nothing was received from the peer for this long.
const PEER_TIMEOUT: Duration = Duration::from_secs(10);
/// An unanswered invite expires after this long.
const RING_TIMEOUT: Duration = Duration::from_secs(30);
/// Image chunks sent back to back before a short pause.
const PACE_BURST: usize = 16;
/// Pause between bursts (16 KiB / 2 ms ≈ 8 MB/s at most).
const PACE_SLEEP: Duration = Duration::from_millis(2);

/// Whether two addresses belong to the same peer (same IP, any port).
fn same_peer(a: SocketAddr, b: SocketAddr) -> bool {
    a.ip() == b.ip()
}

/// State of the (single) voice call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallState {
    /// No call.
    Idle,
    /// We invited the peer and are waiting for an answer.
    Outgoing(SocketAddr),
    /// The peer (with the given display name) invited us.
    Incoming(SocketAddr, String),
    /// Voice is flowing.
    Active(SocketAddr),
}

impl CallState {
    /// The remote peer, if any.
    pub fn peer(&self) -> Option<SocketAddr> {
        match self {
            CallState::Idle => None,
            CallState::Outgoing(p) | CallState::Incoming(p, _) | CallState::Active(p) => Some(*p),
        }
    }
}

/// Why a call ended. Kept as an enum so that front ends can localize it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// We hung up, cancelled or declined.
    LocalHangup,
    /// The peer hung up.
    RemoteHangup,
    /// The peer declined our invite (or was busy).
    Declined,
    /// The peer did not answer our invite in time.
    NoAnswer,
    /// We did not answer an incoming invite in time.
    Missed,
    /// Nothing was received from the peer for too long.
    TimedOut,
}

impl EndReason {
    /// Stable identifier, suitable as a translation key suffix.
    pub fn key(self) -> &'static str {
        match self {
            EndReason::LocalHangup => "local_hangup",
            EndReason::RemoteHangup => "remote_hangup",
            EndReason::Declined => "declined",
            EndReason::NoAnswer => "no_answer",
            EndReason::Missed => "missed",
            EndReason::TimedOut => "timed_out",
        }
    }
}

/// Events reported to the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetEvent {
    /// A chat message arrived.
    Message {
        /// Sender address.
        from: SocketAddr,
        /// Sender's display name.
        name: String,
        /// Message body.
        text: String,
    },
    /// A friend invited us to a voice chat.
    Invite {
        /// Caller address.
        from: SocketAddr,
        /// Caller's display name.
        name: String,
    },
    /// A call became active.
    CallStarted(SocketAddr),
    /// A call ended, was declined or timed out.
    CallEnded {
        /// Remote peer.
        peer: SocketAddr,
        /// Reason.
        reason: EndReason,
    },
    /// A friend sent an image.
    Image {
        /// Sender address.
        from: SocketAddr,
        /// Encoded image (PNG, JPEG, GIF, WebP, ...), as sent.
        data: Vec<u8>,
    },
    /// An image we sent was delivered (`ok`) or gave up after retries.
    ImageSent {
        /// Id returned by [`Net::send_image`].
        id: u32,
        /// Whether the receiver acknowledged it.
        ok: bool,
    },
}

struct Inner {
    socket: UdpSocket,
    shared: Arc<Shared>,
    /// Call state and the time of the last activity from the peer.
    call: Mutex<(CallState, Instant)>,
    allowed: Mutex<HashSet<IpAddr>>,
    events: Sender<NetEvent>,
    stop: Arc<AtomicBool>,
    display_name: Mutex<String>,
    /// Incremented for every call that becomes active; restarts voice `seq`.
    call_gen: AtomicU32,
    transfers: Mutex<Transfers>,
}

/// Handle to the network threads. Cheap to clone.
#[derive(Clone)]
pub struct Net {
    inner: Arc<Inner>,
}

/// Resolves `"ip"`, `"ip:port"`, `"[v6]:port"` or `"host:port"`.
///
/// A bare IP address uses [`DEFAULT_PORT`](crate::settings::DEFAULT_PORT).
pub fn resolve(addr: &str) -> anyhow::Result<SocketAddr> {
    let addr = addr.trim();
    if let Ok(ip) = addr.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, crate::settings::DEFAULT_PORT));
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
            allowed: Mutex::new(HashSet::new()),
            events,
            stop,
            display_name: Mutex::new(String::new()),
            call_gen: AtomicU32::new(0),
            transfers: Mutex::new(Transfers::default()),
        });
        let rx = inner.clone();
        std::thread::Builder::new()
            .name("net-recv".into())
            .spawn(move || recv_loop(rx))?;
        let tx = inner.clone();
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
        *self.inner.display_name.lock().unwrap() = name.to_string();
    }

    /// Replaces the set of IP addresses we accept packets from.
    pub fn set_allowed(&self, addrs: impl IntoIterator<Item = SocketAddr>) {
        *self.inner.allowed.lock().unwrap() = addrs.into_iter().map(|a| a.ip()).collect();
    }

    /// Current call state.
    pub fn call_state(&self) -> CallState {
        self.inner.call.lock().unwrap().0.clone()
    }

    /// Sends a chat message (delivery is best effort, like any UDP datagram).
    pub fn send_message(&self, to: SocketAddr, text: &str) -> anyhow::Result<()> {
        let from = self.inner.display_name.lock().unwrap().clone();
        self.inner.send(
            &Packet::Text {
                from,
                text: text.to_string(),
            },
            to,
        )
    }

    /// Sends an encoded image (at most
    /// [`MAX_IMAGE_BYTES`](crate::protocol::MAX_IMAGE_BYTES)).
    ///
    /// Returns a transfer id; [`NetEvent::ImageSent`] reports the outcome.
    pub fn send_image(&self, to: SocketAddr, data: Vec<u8>) -> anyhow::Result<u32> {
        let data = Arc::new(data);
        let id = self
            .inner
            .transfers
            .lock()
            .unwrap()
            .start(to, data.clone(), Instant::now())?;
        let inner = self.inner.clone();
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
    pub fn start_call(&self, to: SocketAddr) -> anyhow::Result<()> {
        let mut c = self.inner.call.lock().unwrap();
        if c.0 != CallState::Idle {
            anyhow::bail!("a call is already in progress");
        }
        let from = self.inner.display_name.lock().unwrap().clone();
        self.inner.send(&Packet::Invite { from }, to)?;
        *c = (CallState::Outgoing(to), Instant::now());
        Ok(())
    }

    /// Accepts the pending incoming invite.
    pub fn accept_call(&self) -> anyhow::Result<()> {
        let mut c = self.inner.call.lock().unwrap();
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
        let mut c = self.inner.call.lock().unwrap();
        let pkt_peer = match &c.0 {
            CallState::Idle => None,
            CallState::Incoming(p, _) => Some((Packet::Decline, *p)),
            CallState::Outgoing(p) | CallState::Active(p) => Some((Packet::Hangup, *p)),
        };
        *c = (CallState::Idle, Instant::now());
        drop(c);
        self.inner.set_active(false);
        if let Some((pkt, peer)) = pkt_peer {
            let _ = self.inner.send(&pkt, peer);
            let _ = self.inner.events.send(NetEvent::CallEnded {
                peer,
                reason: EndReason::LocalHangup,
            });
        }
    }
}

impl Inner {
    fn send(&self, p: &Packet, to: SocketAddr) -> anyhow::Result<()> {
        self.socket.send_to(&p.encode(), to)?;
        Ok(())
    }

    /// Sends many packets without flooding the link.
    fn send_paced(&self, packets: impl IntoIterator<Item = Packet>, to: SocketAddr) {
        for (i, p) in packets.into_iter().enumerate() {
            if i > 0 && i % PACE_BURST == 0 {
                std::thread::sleep(PACE_SLEEP);
            }
            let _ = self.send(&p, to);
        }
    }

    fn run_actions(&self, actions: Vec<Action>) {
        let mut resend = Vec::new();
        for a in actions {
            match a {
                Action::Send(p @ Packet::ImageChunk { .. }, to) => resend.push((p, to)),
                Action::Send(p, to) => {
                    let _ = self.send(&p, to);
                }
                Action::Received { from, data } => {
                    let _ = self.events.send(NetEvent::Image { from, data });
                }
                Action::Finished { id, ok } => {
                    let _ = self.events.send(NetEvent::ImageSent { id, ok });
                }
            }
        }
        if let Some(&(_, to)) = resend.first() {
            self.send_paced(resend.into_iter().map(|(p, _)| p), to);
        }
    }

    /// Updates the call peer to the address the peer actually sends from.
    fn follow_peer(&self, from: SocketAddr) {
        let mut c = self.call.lock().unwrap();
        c.1 = Instant::now();
        if let CallState::Active(p) = &mut c.0 {
            *p = from;
        }
    }

    fn set_active(&self, on: bool) {
        self.shared.jitter.lock().unwrap().reset();
        self.shared.in_call.store(on, Ordering::Relaxed);
    }

    fn end_call(&self, peer: SocketAddr, reason: EndReason) {
        *self.call.lock().unwrap() = (CallState::Idle, Instant::now());
        self.set_active(false);
        let _ = self.events.send(NetEvent::CallEnded { peer, reason });
    }

    fn activate(&self, peer: SocketAddr) {
        *self.call.lock().unwrap() = (CallState::Active(peer), Instant::now());
        self.call_gen.fetch_add(1, Ordering::Relaxed);
        self.set_active(true);
        let _ = self.events.send(NetEvent::CallStarted(peer));
    }

    fn handle(&self, pkt: Packet, from: SocketAddr) {
        let state = self.call.lock().unwrap().0.clone();
        let is_peer = state.peer().is_some_and(|p| same_peer(p, from));
        match pkt {
            Packet::Text { from: name, text } => {
                let _ = self.events.send(NetEvent::Message { from, name, text });
            }
            Packet::Invite { from: name } => match state {
                CallState::Idle => {
                    *self.call.lock().unwrap() =
                        (CallState::Incoming(from, name.clone()), Instant::now());
                    let _ = self.events.send(NetEvent::Invite { from, name });
                }
                // Both sides invited each other at the same time: connect.
                CallState::Outgoing(_) if is_peer => {
                    let _ = self.send(&Packet::Accept, from);
                    self.activate(from);
                }
                // Our Accept was lost; resend it.
                CallState::Active(_) if is_peer => {
                    let _ = self.send(&Packet::Accept, from);
                    self.follow_peer(from);
                }
                // A repeated invite while ringing.
                CallState::Incoming(..) if is_peer => {}
                // Busy with someone else.
                _ => {
                    let _ = self.send(&Packet::Decline, from);
                }
            },
            Packet::Accept => match state {
                CallState::Outgoing(_) if is_peer => self.activate(from),
                CallState::Active(_) if is_peer => self.follow_peer(from),
                _ => {}
            },
            Packet::Decline => {
                if matches!(state, CallState::Outgoing(_)) && is_peer {
                    self.end_call(from, EndReason::Declined);
                }
            }
            Packet::Hangup => {
                if is_peer {
                    self.end_call(from, EndReason::RemoteHangup);
                }
            }
            Packet::Keepalive => {
                if matches!(state, CallState::Active(_)) && is_peer {
                    self.follow_peer(from);
                }
            }
            Packet::Voice { seq, samples } => {
                if matches!(state, CallState::Active(_)) && is_peer {
                    self.follow_peer(from);
                    self.shared.frames_received.fetch_add(1, Ordering::Relaxed);
                    self.shared.jitter.lock().unwrap().push(seq, samples);
                }
            }
            p @ Packet::ImageChunk { .. } => {
                let actions = self
                    .transfers
                    .lock()
                    .unwrap()
                    .on_chunk(from, p, Instant::now());
                self.run_actions(actions);
            }
            Packet::ImageAck { id } => {
                let action = self.transfers.lock().unwrap().on_ack(from, id);
                self.run_actions(action.into_iter().collect());
            }
            Packet::ImageNack { id, missing } => {
                let actions =
                    self.transfers
                        .lock()
                        .unwrap()
                        .on_nack(from, id, &missing, Instant::now());
                self.run_actions(actions);
            }
        }
    }

    /// Timeouts and keepalives.
    fn tick(&self, last_keepalive: &mut Instant) {
        let (state, since) = self.call.lock().unwrap().clone();
        match state {
            CallState::Active(p) => {
                if since.elapsed() > PEER_TIMEOUT {
                    let _ = self.send(&Packet::Hangup, p);
                    self.end_call(p, EndReason::TimedOut);
                } else if last_keepalive.elapsed() >= KEEPALIVE {
                    *last_keepalive = Instant::now();
                    let _ = self.send(&Packet::Keepalive, p);
                }
            }
            CallState::Outgoing(p) if since.elapsed() > RING_TIMEOUT => {
                let _ = self.send(&Packet::Hangup, p);
                self.end_call(p, EndReason::NoAnswer);
            }
            CallState::Incoming(p, _) if since.elapsed() > RING_TIMEOUT => {
                self.end_call(p, EndReason::Missed);
            }
            _ => {}
        }
    }
}

fn recv_loop(inner: Arc<Inner>) {
    let mut buf = [0u8; 2048];
    let mut last_keepalive = Instant::now();
    while !inner.stop.load(Ordering::Relaxed) {
        // Errors are read timeouts or, on Windows, ICMP port-unreachable
        // reports (WSAECONNRESET); both are harmless and ignored.
        if let Ok((n, from)) = inner.socket.recv_from(&mut buf)
            && inner.allowed.lock().unwrap().contains(&from.ip())
            && let Some(pkt) = Packet::decode(&buf[..n])
        {
            inner.handle(pkt, from);
        }
        inner.tick(&mut last_keepalive);
        let actions = inner.transfers.lock().unwrap().tick(Instant::now());
        inner.run_actions(actions);
    }
}

fn voice_loop(inner: Arc<Inner>, voice_rx: Receiver<Vec<i16>>) {
    let mut seq: u32 = 0;
    let mut current_call = None;
    while !inner.stop.load(Ordering::Relaxed) {
        let Ok(samples) = voice_rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let peer = match inner.call.lock().unwrap().0 {
            CallState::Active(p) => p,
            _ => continue,
        };
        // Restart the sequence per call, not per address: the peer address
        // may change during a call (NAT rebinding), and a reset `seq` would
        // make the receiver drop every frame as "late".
        let call = inner.call_gen.load(Ordering::Relaxed);
        if current_call != Some(call) {
            current_call = Some(call);
            seq = 0;
        }
        if inner.send(&Packet::Voice { seq, samples }, peer).is_ok() {
            inner.shared.frames_sent.fetch_add(1, Ordering::Relaxed);
        }
        seq = seq.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::HotkeyState;

    fn node(name: &str) -> (Net, Receiver<NetEvent>, Arc<Shared>, Sender<Vec<i16>>) {
        let shared = Arc::new(Shared::new(Arc::new(HotkeyState::default())));
        let (vtx, vrx) = crossbeam_channel::unbounded();
        let (etx, erx) = crossbeam_channel::unbounded();
        let net = Net::start(
            0,
            shared.clone(),
            vrx,
            etx,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        net.set_display_name(name);
        (net, erx, shared, vtx)
    }

    fn addr(n: &Net) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], n.local_port().unwrap()))
    }

    #[test]
    fn message_invite_accept_voice_hangup() {
        let t = Duration::from_secs(2);
        let (a, a_ev, _a_sh, a_voice) = node("alice");
        let (b, b_ev, b_sh, _b_voice) = node("bob");
        a.set_allowed([addr(&b)]);
        b.set_allowed([addr(&a)]);

        a.send_message(addr(&b), "hello").unwrap();
        let NetEvent::Message { name, text, .. } = b_ev.recv_timeout(t).unwrap() else {
            panic!()
        };
        assert_eq!((name.as_str(), text.as_str()), ("alice", "hello"));

        a.start_call(addr(&b)).unwrap();
        assert!(matches!(
            b_ev.recv_timeout(t).unwrap(),
            NetEvent::Invite { .. }
        ));
        b.accept_call().unwrap();
        assert_eq!(
            b_ev.recv_timeout(t).unwrap(),
            NetEvent::CallStarted(addr(&a))
        );
        assert_eq!(
            a_ev.recv_timeout(t).unwrap(),
            NetEvent::CallStarted(addr(&b))
        );

        a_voice.send(vec![7; crate::dsp::FRAME_SAMPLES]).unwrap();
        let deadline = Instant::now() + t;
        while b_sh.jitter.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "voice frame not received");
            std::thread::sleep(Duration::from_millis(10));
        }

        b.hangup();
        assert_eq!(
            a_ev.recv_timeout(t).unwrap(),
            NetEvent::CallEnded {
                peer: addr(&b),
                reason: EndReason::RemoteHangup
            }
        );
        assert_eq!(a.call_state(), CallState::Idle);
    }

    #[test]
    fn ignores_strangers() {
        let (a, _a_ev, _, _) = node("alice");
        let (b, b_ev, _, _) = node("bob");
        // `b` does not list `a` as a friend.
        a.send_message(addr(&b), "spam").unwrap();
        assert!(b_ev.recv_timeout(Duration::from_millis(400)).is_err());
    }

    /// Forwards datagrams arriving at the returned address to `target`,
    /// sending them from a different port: what a port-rewriting NAT or VPN
    /// does to the path `b -> a`.
    fn port_rewriting_relay(target: SocketAddr) -> SocketAddr {
        let inbound = UdpSocket::bind("127.0.0.1:0").unwrap();
        let outbound = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = inbound.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok((n, _)) = inbound.recv_from(&mut buf) {
                let _ = outbound.send_to(&buf[..n], target);
            }
        });
        addr
    }

    #[test]
    fn voice_survives_port_rewriting() {
        let t = Duration::from_secs(2);
        let (a, a_ev, a_sh, _a_voice) = node("alice");
        let (b, b_ev, _b_sh, b_voice) = node("bob");
        // `b` reaches `a` only through the relay, so `a` sees `b` from a port
        // that differs from the one `a` dials.
        let relay = port_rewriting_relay(addr(&a));
        a.set_allowed([addr(&b)]);
        b.set_allowed([relay]);

        a.start_call(addr(&b)).unwrap();
        let NetEvent::Invite { .. } = b_ev.recv_timeout(t).unwrap() else {
            panic!()
        };
        // `b` answers to where the invite came from (a's real port), but its
        // replies to `a` go through the relay.
        b.accept_call().unwrap();
        assert!(matches!(
            b_ev.recv_timeout(t).unwrap(),
            NetEvent::CallStarted(_)
        ));
        assert!(matches!(
            a_ev.recv_timeout(t).unwrap(),
            NetEvent::CallStarted(_)
        ));

        let CallState::Active(peer_b) = b.call_state() else {
            panic!()
        };
        assert_eq!(peer_b, addr(&a));
        // Re-point b's peer at the relay, as if a's packets arrived via NAT.
        b.inner.follow_peer(relay);

        for _ in 0..3 {
            b_voice.send(vec![7; crate::dsp::FRAME_SAMPLES]).unwrap();
        }
        let deadline = Instant::now() + t;
        while a_sh.frames_received.load(Ordering::Relaxed) == 0 {
            assert!(
                Instant::now() < deadline,
                "voice dropped after port rewrite"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(a.call_state(), CallState::Active(_)));
    }

    #[test]
    fn image_roundtrip() {
        let t = Duration::from_secs(5);
        let (a, a_ev, _, _) = node("alice");
        let (b, b_ev, _, _) = node("bob");
        a.set_allowed([addr(&b)]);
        b.set_allowed([addr(&a)]);
        let image: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        let id = a.send_image(addr(&b), image.clone()).unwrap();
        let NetEvent::Image { data, .. } = b_ev.recv_timeout(t).unwrap() else {
            panic!()
        };
        assert_eq!(data, image);
        assert_eq!(
            a_ev.recv_timeout(t).unwrap(),
            NetEvent::ImageSent { id, ok: true }
        );
    }
}
