//! State shared by the network threads and the helpers that change it.

use crate::secure::{Datagrams, Secure};
use crate::{CallState, EndReason, NetEvent};
use audio_turbo_audio::Shared;
use audio_turbo_protocol::Packet;
use audio_turbo_protocol::transfer::{Action, Transfers};
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// After an incoming invite ends without being accepted (declined, cancelled,
/// missed), further invites from that peer are declined for this long. While
/// ringing, the caller repeats its invite keepalive interval; a repeat that
/// crosses our Decline (or follows a lost one) must not ring again. A
/// deliberate redial by that caller within this window is declined too.
pub(crate) const REDIAL_GUARD: Duration = Duration::from_secs(2);
/// Image chunks sent back to back before a short pause.
pub(crate) const PACE_BURST: usize = 16;
/// Pause between bursts (16 KiB / 2 ms ≈ 8 MB/s at most).
pub(crate) const PACE_SLEEP: Duration = Duration::from_millis(2);

/// Whether two addresses belong to the same peer (same IP, any port).
pub(crate) fn same_peer(a: SocketAddr, b: SocketAddr) -> bool {
    a.ip() == b.ip()
}

/// Everything the network threads share.
pub(crate) struct Inner {
    pub(crate) socket: UdpSocket,
    pub(crate) shared: Arc<Shared>,
    /// Call state and the time of the last activity from the peer.
    pub(crate) call: Mutex<(CallState, Instant)>,
    /// Encryption sessions; also decides who is a friend.
    pub(crate) secure: Mutex<Secure>,
    pub(crate) events: Sender<NetEvent>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) display_name: Mutex<String>,
    /// Incremented for every call that becomes active; restarts voice `seq`.
    pub(crate) call_gen: AtomicU32,
    pub(crate) transfers: Mutex<Transfers>,
    /// Peer IP of the last incoming invite that ended unanswered, and when.
    pub(crate) last_ended: Mutex<Option<(IpAddr, Instant)>>,
    /// Friend addresses that receive hole-punching packets.
    pub(crate) punch_targets: Mutex<Vec<SocketAddr>>,
    /// Punch right away (the friend list changed).
    pub(crate) punch_now: AtomicBool,
    /// Transaction id of the pending STUN request.
    pub(crate) stun_transaction: Mutex<Option<[u8; 12]>>,
}

impl Inner {
    /// Encrypts and sends a packet to a friend.
    ///
    /// Voice frames and keepalives are not kept for a session that is still
    /// being set up; everything else is sent once it is.
    pub(crate) fn send(&self, p: &Packet, to: SocketAddr) -> anyhow::Result<()> {
        let queue = !matches!(p, Packet::Voice { .. } | Packet::Keepalive);
        let out = self
            .secure
            .lock()
            .seal(&p.encode(), to, queue, Instant::now())?;
        self.transmit(out);
        Ok(())
    }

    /// Sends datagrams produced by [`Secure`]. Call without holding its lock.
    pub(crate) fn transmit(&self, out: Datagrams) {
        for (d, to) in out {
            let _ = self.socket.send_to(&d, to);
        }
    }

    /// Sends many packets without flooding the link.
    pub(crate) fn send_paced(&self, packets: impl IntoIterator<Item = Packet>, to: SocketAddr) {
        for (i, p) in packets.into_iter().enumerate() {
            if i > 0 && i % PACE_BURST == 0 {
                std::thread::sleep(PACE_SLEEP);
            }
            let _ = self.send(&p, to);
        }
    }

    pub(crate) fn run_actions(&self, actions: Vec<Action>) {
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
    pub(crate) fn follow_peer(&self, from: SocketAddr) {
        let mut c = self.call.lock();
        c.1 = Instant::now();
        if let CallState::Active(p) = &mut c.0 {
            *p = from;
        }
    }

    pub(crate) fn set_active(&self, on: bool) {
        self.shared.jitter.lock().reset();
        self.shared.in_call.store(on, Ordering::Relaxed);
    }

    pub(crate) fn note_ended(&self, peer: SocketAddr) {
        *self.last_ended.lock() = Some((peer.ip(), Instant::now()));
    }

    /// Whether `from` is the peer of a call that ended moments ago.
    pub(crate) fn just_ended(&self, from: SocketAddr) -> bool {
        self.last_ended
            .lock()
            .is_some_and(|(ip, at)| ip == from.ip() && at.elapsed() < REDIAL_GUARD)
    }

    pub(crate) fn end_call(&self, peer: SocketAddr, reason: EndReason) {
        let prev = std::mem::replace(&mut *self.call.lock(), (CallState::Idle, Instant::now()));
        if matches!(prev.0, CallState::Incoming(..)) {
            self.note_ended(peer);
        }
        self.set_active(false);
        let _ = self.events.send(NetEvent::CallEnded { peer, reason });
    }

    pub(crate) fn activate(&self, peer: SocketAddr) {
        *self.call.lock() = (CallState::Active(peer), Instant::now());
        self.call_gen.fetch_add(1, Ordering::Relaxed);
        self.set_active(true);
        let _ = self.events.send(NetEvent::CallStarted(peer));
    }
}
