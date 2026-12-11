//! Packet loss concealment: hides a missing voice frame instead of leaving a
//! 10 ms hole, which is heard as a crackle or a choppy voice.

use crate::{FRAME_SAMPLES, apply_ramp};

/// Concealed frames before falling silent (60 ms).
const MAX_CONCEALED: u32 = 6;
/// Level of each further concealed frame relative to the previous one.
const DECAY: f32 = 0.7;
/// Crossfade length when real audio resumes after concealment (2.5 ms).
const CROSSFADE: usize = 120;

/// Fills gaps with the last received audio, played alternately backwards
/// and forwards (so the joins are continuous) and fading out.
#[derive(Clone, Debug)]
pub struct Concealer {
    last: [f32; FRAME_SAMPLES],
    /// Consecutive frames concealed so far.
    concealed: u32,
    /// Gain of the last concealed frame.
    gain: f32,
    /// What the next concealed frame would have been, for the crossfade.
    next: [f32; FRAME_SAMPLES],
}

impl Default for Concealer {
    fn default() -> Self {
        Self {
            last: [0.0; FRAME_SAMPLES],
            concealed: 0,
            gain: 0.0,
            next: [0.0; FRAME_SAMPLES],
        }
    }
}

impl Concealer {
    /// A real frame arrived: remember it and, after concealment, blend
    /// smoothly from the concealed audio into it.
    pub fn received(&mut self, frame: &mut [f32]) {
        if self.concealed > 0 && self.gain > 0.0 {
            self.synthesize_next();
            let n = CROSSFADE.min(frame.len());
            for i in 0..n {
                let t = (i + 1) as f32 / (n + 1) as f32;
                frame[i] = self.next[i].mul_add(1.0 - t, frame[i] * t);
            }
        }
        self.concealed = 0;
        self.gain = 1.0;
        let n = frame.len().min(FRAME_SAMPLES);
        self.last[..n].copy_from_slice(&frame[..n]);
    }

    /// A frame is missing: writes a substitute into `frame`.
    pub fn conceal(&mut self, frame: &mut [f32]) {
        if self.concealed >= MAX_CONCEALED || self.gain == 0.0 {
            frame.fill(0.0);
            self.gain = 0.0;
            return;
        }
        self.concealed += 1;
        self.synthesize_next();
        let from = self.gain;
        let to = if self.concealed == MAX_CONCEALED {
            0.0
        } else {
            from * DECAY
        };
        let n = frame.len().min(FRAME_SAMPLES);
        frame[..n].copy_from_slice(&self.next[..n]);
        apply_ramp(&mut frame[..n], from, to);
        self.gain = to;
    }

    /// Nothing is being received (the peer stopped sending, or buffering).
    /// The sender fades its last frame out, so silence follows smoothly;
    /// repeating that frame here would add a muffled buzz to the end of
    /// every sentence.
    pub fn silence(&mut self, frame: &mut [f32]) {
        frame.fill(0.0);
        self.gain = 0.0;
        self.concealed = 0;
    }

    /// The `concealed`-th repetition of the last frame: odd ones reversed,
    /// so each repetition starts where the previous one ended.
    fn synthesize_next(&mut self) {
        self.next = self.last;
        if self.concealed % 2 == 1 {
            self.next.reverse();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::sine;

    #[test]
    fn fills_a_gap_continuously_and_fades_out() {
        let tone = sine(48_000, 440.0, FRAME_SAMPLES * 10);
        let mut c = Concealer::default();
        let mut f = tone[..FRAME_SAMPLES].to_vec();
        c.received(&mut f);

        let mut out = f.clone();
        for _ in 0..8 {
            let mut g = vec![0.0; FRAME_SAMPLES];
            c.conceal(&mut g);
            out.extend_from_slice(&g);
        }

        // No jump at any join (a 440 Hz sine moves < 0.06 per sample).
        let max_step = out
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_step < 0.1, "discontinuity {max_step}");

        // The first concealed frame is loud, the end is silent.
        let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
        assert!(rms(&out[FRAME_SAMPLES..2 * FRAME_SAMPLES]) > 0.4);
        assert!(out[out.len() - FRAME_SAMPLES..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn untouched_when_nothing_is_lost() {
        let tone = sine(48_000, 440.0, FRAME_SAMPLES * 3);
        let mut c = Concealer::default();
        for chunk in tone.chunks(FRAME_SAMPLES) {
            let mut f = chunk.to_vec();
            c.received(&mut f);
            assert_eq!(f, chunk);
        }
    }
}
