//! Call state and the events reported to the application.

use std::net::SocketAddr;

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
            Self::Idle => None,
            Self::Outgoing(p) | Self::Incoming(p, _) | Self::Active(p) => Some(*p),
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
            Self::LocalHangup => "local_hangup",
            Self::RemoteHangup => "remote_hangup",
            Self::Declined => "declined",
            Self::NoAnswer => "no_answer",
            Self::Missed => "missed",
            Self::TimedOut => "timed_out",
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
    /// Answer to [`Net::lookup_public_address`](crate::Net::lookup_public_address):
    /// the address friends on the internet can reach us at.
    PublicAddress(SocketAddr),
    /// An image we sent was delivered (`ok`) or gave up after retries.
    ImageSent {
        /// Id returned by [`Net::send_image`].
        id: u32,
        /// Whether the receiver acknowledged it.
        ok: bool,
    },
}
