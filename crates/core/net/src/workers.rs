//! The network threads: receiving datagrams and sending voice frames.

use crate::session::Inner;
use crate::{CallState, NetEvent};
use audio_turbo_protocol::Packet;
use crossbeam_channel::Receiver;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(crate) fn recv_loop(inner: Arc<Inner>) {
    let mut buf = [0_u8; 2048];
    let mut last_keepalive = Instant::now();
    let mut last_punch = None;
    while !inner.stop.load(Ordering::Relaxed) {
        // Errors are read timeouts or, on Windows, ICMP port-unreachable
        // reports (WSAECONNRESET); both are harmless and ignored.
        let received = inner.socket.recv_from(&mut buf);
        if let Ok((n, _)) = received
            && let Some(addr) = inner.handle_stun(&buf[..n])
        {
            let _ = inner.events.send(NetEvent::PublicAddress(addr));
        } else if let Ok((n, from)) = received {
            // Strangers, forgeries and replays open to nothing.
            let opened = inner.secure.lock().open(&buf[..n], from, Instant::now());
            inner.transmit(opened.send);
            if let Some(pkt) = opened.packet.as_deref().and_then(Packet::decode) {
                inner.handle(pkt, from);
            }
        }
        let retries = inner.secure.lock().tick(Instant::now());
        inner.transmit(retries);
        inner.tick(&mut last_keepalive);
        if inner.punch_now.swap(false, Ordering::Relaxed) {
            last_punch = None;
        }
        inner.punch(&mut last_punch);
        let actions = inner.transfers.lock().tick(Instant::now());
        inner.run_actions(actions);
    }
}

pub(crate) fn voice_loop(inner: Arc<Inner>, voice_rx: Receiver<Vec<i16>>) {
    let mut seq: u32 = 0;
    let mut current_call = None;
    while !inner.stop.load(Ordering::Relaxed) {
        let Ok(samples) = voice_rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let peer = match inner.call.lock().0 {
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
