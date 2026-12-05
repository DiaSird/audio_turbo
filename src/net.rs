//! Text messaging and voice chat over UDP.
//!
//! Traffic is **not encrypted**. When talking across the internet, connect the
//! peers through a VPN (Tailscale, WireGuard, ZeroTier, ...) and use the VPN
//! addresses. Packets from IP addresses that are not in the friend list are
//! silently dropped.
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
use crossbeam_channel::{Receiver, Sender};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Interval between keepalive packets during a call.
const KEEPALIVE: Duration = Duration::from_secs(1);
/// A call is dropped when nothing was received from the peer for this long.
const PEER_TIMEOUT: Duration = Duration::from_secs(10);
/// An unanswered invite expires after this long.
const RING_TIMEOUT: Duration = Duration::from_secs(30);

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
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let inner = Arc::new(Inner {
            socket,
            shared,
            call: Mutex::new((CallState::Idle, Instant::now())),
            allowed: Mutex::new(HashSet::new()),
            events,
            stop,
            display_name: Mutex::new(String::new()),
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
        self.set_active(true);
        let _ = self.events.send(NetEvent::CallStarted(peer));
    }

    fn handle(&self, pkt: Packet, from: SocketAddr) {
        let state = self.call.lock().unwrap().0.clone();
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
                CallState::Outgoing(p) if p == from => {
                    let _ = self.send(&Packet::Accept, from);
                    self.activate(from);
                }
                // Our Accept was lost; resend it.
                CallState::Active(p) if p == from => {
                    let _ = self.send(&Packet::Accept, from);
                }
                // Busy with someone else.
                _ => {
                    let _ = self.send(&Packet::Decline, from);
                }
            },
            Packet::Accept => {
                if state == CallState::Outgoing(from) {
                    self.activate(from);
                }
            }
            Packet::Decline => {
                if state == CallState::Outgoing(from) {
                    self.end_call(from, EndReason::Declined);
                }
            }
            Packet::Hangup => match state {
                CallState::Active(p) | CallState::Outgoing(p) | CallState::Incoming(p, _)
                    if p == from =>
                {
                    self.end_call(from, EndReason::RemoteHangup);
                }
                _ => {}
            },
            Packet::Keepalive => {
                if state == CallState::Active(from) {
                    self.call.lock().unwrap().1 = Instant::now();
                }
            }
            Packet::Voice { seq, samples } => {
                if state == CallState::Active(from) {
                    self.call.lock().unwrap().1 = Instant::now();
                    self.shared.jitter.lock().unwrap().push(seq, samples);
                }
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
    }
}

fn voice_loop(inner: Arc<Inner>, voice_rx: Receiver<Vec<i16>>) {
    let mut seq: u32 = 0;
    let mut current_peer = None;
    while !inner.stop.load(Ordering::Relaxed) {
        let Ok(samples) = voice_rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let peer = match inner.call.lock().unwrap().0 {
            CallState::Active(p) => p,
            _ => continue,
        };
        if current_peer != Some(peer) {
            current_peer = Some(peer);
            seq = 0;
        }
        let _ = inner.send(&Packet::Voice { seq, samples }, peer);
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
}
