//! Microphone clean-up.

use crate::filter::{BUTTERWORTH4_Q, Biquad};
use crate::{FRAME_SAMPLES, WIRE_RATE};

/// Microphone clean-up for cheap headsets and earphones, at [`WIRE_RATE`].
///
/// 1. 4th-order high-pass at 90 Hz: removes rumble, handling noise and the
///    breath pops small earphone microphones pick up.
/// 2. RNNoise neural noise suppression (fans, hiss, keyboard, street noise).
/// 3. +3 dB presence bell at 3 kHz: cheap capsules sound muffled; this band
///    carries consonants and intelligibility.
pub struct VoiceEnhancer {
    highpass: [Biquad; 2],
    presence: Biquad,
    denoise: Box<nnnoiseless::DenoiseState<'static>>,
    scratch_in: Vec<f32>,
    scratch_out: Vec<f32>,
}

impl Default for VoiceEnhancer {
    fn default() -> Self {
        let r = WIRE_RATE as f32;
        Self {
            highpass: BUTTERWORTH4_Q.map(|q| Biquad::highpass(r, 90.0, q)),
            presence: Biquad::peaking(r, 3000.0, 0.9, 3.0),
            denoise: nnnoiseless::DenoiseState::new(),
            scratch_in: vec![0.0; FRAME_SAMPLES],
            scratch_out: vec![0.0; FRAME_SAMPLES],
        }
    }
}

impl VoiceEnhancer {
    /// Processes one frame of [`FRAME_SAMPLES`] samples in place. Returns the
    /// probability (0..1) that the frame contains speech.
    pub fn process(&mut self, frame: &mut [f32]) -> f32 {
        debug_assert_eq!(frame.len(), nnnoiseless::DenoiseState::FRAME_SIZE);
        // RNNoise expects 16-bit sample magnitudes.
        for (d, &s) in self.scratch_in.iter_mut().zip(frame.iter()) {
            let x = self.highpass.iter_mut().fold(s, |x, bq| bq.process(x));
            *d = x * 32768.0;
        }
        let vad = self
            .denoise
            .process_frame(&mut self.scratch_out, &self.scratch_in);
        for (s, &d) in frame.iter_mut().zip(self.scratch_out.iter()) {
            *s = self.presence.process(d / 32768.0);
        }
        vad
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;
    use crate::{FRAME_SAMPLES, WIRE_RATE, rms_db};

    #[test]
    fn enhancer_removes_rumble_and_steady_noise() {
        let mut e = VoiceEnhancer::default();
        // 40 Hz rumble plus steady hiss, no speech: both should drop a lot.
        let rumble = sine(WIRE_RATE, 40.0, WIRE_RATE as usize * 2);
        let mut x = 3_u32;
        let input: Vec<f32> = rumble
            .iter()
            .map(|r| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32)
                    .mul_add(2.0, -1.0)
                    .mul_add(0.01, r * 0.1)
            })
            .collect();
        let mut out = input.clone();
        for f in out.chunks_mut(FRAME_SAMPLES) {
            e.process(f);
        }
        let tail = WIRE_RATE as usize;
        let before = rms_db(&input[tail..]);
        let after = rms_db(&out[tail..]);
        assert!(after < before - 20.0, "{before} -> {after} dBFS");
    }
}
