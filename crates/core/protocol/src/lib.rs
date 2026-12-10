//! Everything that defines what goes over the wire, without doing any I/O:
//!
//! * [`packet`]: the UDP datagram format.
//! * [`transfer`]: reliable image transfer on top of datagrams.
//! * [`jitter`]: reordering and pacing of received voice frames.

pub mod jitter;
pub mod packet;
pub mod transfer;

pub use jitter::{JitterBuffer, Pop};
pub use packet::Packet;
