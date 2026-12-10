//! Everything that defines what goes over the wire, without doing any I/O:
//!
//! * [`envelope`]: the outer framing of every datagram (handshake and
//!   encrypted transport).
//! * [`packet`]: the packets peers exchange, before encryption.
//! * [`transfer`]: reliable image transfer on top of datagrams.
//! * [`jitter`]: reordering and pacing of received voice frames.

pub mod envelope;
pub mod jitter;
pub mod packet;
pub mod transfer;

pub use envelope::Envelope;
pub use jitter::{JitterBuffer, Pop};
pub use packet::Packet;
