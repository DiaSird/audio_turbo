//! Voice signal processing at the wire rate: resampling, echo cancellation,
//! clean-up, automatic volume, limiting, gating, chimes and metering.
//!
//! Everything here is plain computation on sample buffers: no threads, no
//! devices, no allocation in the per-frame paths.

mod chime;
mod dynamics;
mod echo;
mod enhance;
mod filter;
mod gate;
mod plc;
mod resample;
mod residual;
#[cfg(test)]
mod test_util;

pub use chime::{Chime, ChimeKind};
pub use dynamics::{Agc, Limiter};
pub use echo::{EchoActivity, EchoCanceller};
pub use enhance::VoiceEnhancer;
pub use gate::{Beep, Gate};
pub use plc::Concealer;
pub use resample::Resampler;

/// Sample rate used on the wire (48 kHz mono, full band).
pub const WIRE_RATE: u32 = 48_000;
/// Duration of one network frame in milliseconds. 10 ms keeps a 48 kHz
/// frame (960 bytes of PCM) below the 1280-byte MTU of VPN links.
pub const FRAME_MS: u32 = 10;
/// Samples per network frame.
pub const FRAME_SAMPLES: usize = (WIRE_RATE * FRAME_MS / 1000) as usize;

/// RMS level in dBFS (silence clamps to -100).
pub fn rms_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -100.0;
    }
    let ms = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    if ms <= 1e-10 {
        -100.0
    } else {
        (10.0 * ms.log10()).max(-100.0)
    }
}

/// Converts dB to a linear amplitude factor.
#[inline]
pub(crate) fn db_to_lin(db: f32) -> f32 {
    10_f32.powf(db / 20.0)
}

/// Multiplies `buf` by a gain that moves linearly from `from` to `to`, so
/// gain changes never click.
pub(crate) fn apply_ramp(buf: &mut [f32], from: f32, to: f32) {
    let n = buf.len().max(1) as f32;
    for (i, s) in buf.iter_mut().enumerate() {
        *s *= from + (to - from) * (i + 1) as f32 / n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::sine;

    #[test]
    fn rms_db_of_full_scale_sine() {
        let db = rms_db(&sine(16_000, 1000.0, 16_000));
        assert!((db + 3.01).abs() < 0.1, "{db}");
    }
}
