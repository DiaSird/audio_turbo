//! Test harness: real engines on virtual sound cards, talking over loopback UDP.
//!
//! Each [`Peer`] is a complete [`Engine`] (audio thread, network threads,
//! jitter buffer, settings) whose microphone and speaker are replaced by a
//! [`VirtualMic`] / [`VirtualSpeaker`] driven by a clock thread that behaves
//! like a sound card: it delivers and consumes 10 ms periods paced by the
//! wall clock, independent of what the engine does.

#![allow(dead_code)]

use parking_lot::{Mutex, MutexGuard};

mod peer;
mod relay;
mod signal;

#[allow(unused_imports)] // Not every test binary uses every helper.
pub use peer::*;
#[allow(unused_imports)]
pub use relay::*;
#[allow(unused_imports)]
pub use signal::*;

/// Real-time tests must not compete for the CPU, or timing artifacts would
/// look like dropouts. Every test holds this lock.
pub fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock()
}

/// Deterministic xorshift64* generator (no `rand` dependency needed).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1_u64 << 24) as f32
    }
}

/// Uniform white noise with peak `amp`.
pub fn white_noise(seed: u64, len: usize, amp: f32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    (0..len)
        .map(|_| r.unit().mul_add(2.0, -1.0) * amp)
        .collect()
}
