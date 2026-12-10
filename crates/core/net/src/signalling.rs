//! Call signalling: reacting to packets and to timeouts.

use crate::session::{Inner, same_peer};
use crate::{CallState, EndReason, NetEvent};
use audio_turbo_protocol::Packet;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Interval between keepalive packets during a call.
const KEEPALIVE: Duration = Duration::from_secs(1);
/// A call is dropped when nothing was received from the peer for this long.
const PEER_TIMEOUT: Duration = Duration::from_secs(10);
/// An unanswered invite expires after this long.
const RING_TIMEOUT: Duration = Duration::from_secs(30);

impl Inner {
    pub(crate) fn handle(&self, pkt: Packet, from: SocketAddr) {
        let state = self.call.lock().0.clone();
        let is_peer = state.peer().is_some_and(|p| same_peer(p, from));
        match pkt {
            Packet::Text { from: name, text } => {
                let _ = self.events.send(NetEvent::Message { from, name, text });
            }
            Packet::Invite { from: name } => match state {
                // A repeated invite of the call we just declined (or that
                // was cancelled): our Decline was lost or crossed it.
                CallState::Idle if self.just_ended(from) => {
                    let _ = self.send(&Packet::Decline, from);
                }
                CallState::Idle => {
                    *self.call.lock() = (CallState::Incoming(from, name.clone()), Instant::now());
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
                    self.shared.jitter.lock().push(seq, samples);
                }
            }
            p @ Packet::ImageChunk { .. } => {
                let actions = self.transfers.lock().on_chunk(from, p, Instant::now());
                self.run_actions(actions);
            }
            Packet::ImageAck { id } => {
                let action = self.transfers.lock().on_ack(from, id);
                self.run_actions(action.into_iter().collect());
            }
            Packet::ImageNack { id, missing } => {
                let actions = self
                    .transfers
                    .lock()
                    .on_nack(from, id, &missing, Instant::now());
                self.run_actions(actions);
            }
        }
    }

    /// Timeouts and keepalives.
    pub(crate) fn tick(&self, last_keepalive: &mut Instant) {
        let (state, since) = self.call.lock().clone();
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
            // Repeat the invite while ringing: if the invite or the peer's
            // Accept was lost, the peer answers a repeated invite with
            // Accept (or ignores it while still ringing).
            CallState::Outgoing(p) if last_keepalive.elapsed() >= KEEPALIVE => {
                *last_keepalive = Instant::now();
                let from = self.display_name.lock().clone();
                let _ = self.send(&Packet::Invite { from }, p);
            }
            CallState::Incoming(p, _) if since.elapsed() > RING_TIMEOUT => {
                self.end_call(p, EndReason::Missed);
            }
            _ => {}
        }
    }
}
