//! Level control: automatic gain and the output limiter.

use crate::{WIRE_RATE, apply_ramp, db_to_lin, rms_db};

/// Automatic gain control: keeps speech at a constant loudness, whether the
/// talker is close to the microphone or across the room.
///
/// * Only speech moves the gain, so pauses are not pumped up into loud hiss.
/// * The gain is capped so that the background noise floor stays below
///   [`Agc::MAX_NOISE_DB`] after amplification.
/// * Fast attack (a sudden loud voice is tamed within ~50 ms), slow release
///   (a voice moving away is brought back up over ~0.5 s), and the gain is
///   ramped across each frame, so there is no pumping or clicking.
#[derive(Clone, Debug)]
pub struct Agc {
    gain_db: f32,
    /// Smoothed speech level before the AGC, in dBFS.
    speech_db: f32,
    /// Tracked noise floor in dBFS; `None` until the first frame.
    floor_db: Option<f32>,
}

impl Default for Agc {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            speech_db: Self::TARGET_DB,
            floor_db: None,
        }
    }
}

impl Agc {
    /// Target speech level (RMS) in dBFS.
    pub const TARGET_DB: f32 = -20.0;
    /// Largest boost.
    pub const MAX_GAIN_DB: f32 = 30.0;
    /// Largest cut.
    pub const MIN_GAIN_DB: f32 = -15.0;
    /// Amplified background noise is kept below this level.
    pub const MAX_NOISE_DB: f32 = -55.0;

    /// Current gain in dB.
    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Processes one frame in place. `speech` is an external voice activity
    /// decision (e.g. from the noise suppressor); `None` detects speech from
    /// the level relative to the noise floor.
    pub fn process(&mut self, frame: &mut [f32], speech: Option<bool>) {
        let level = rms_db(frame);
        // Noise floor: follows drops quickly, rises slowly (~3 dB/s), so
        // speech does not drag it up.
        // Starts at the first frame's level: assuming a low floor would treat
        // steady background noise as speech and boost it.
        let floor = self.floor_db.get_or_insert(level);
        if level < *floor {
            *floor = (level - *floor).mul_add(0.5, *floor);
        } else {
            *floor += 0.03;
        }
        let floor = *floor;
        let is_speech = speech.unwrap_or(level > floor + 10.0) && level > -75.0;
        let max_gain = (Self::MAX_NOISE_DB - floor).clamp(0.0, Self::MAX_GAIN_DB);
        let before = self.gain_db;
        if is_speech {
            // ~100 ms average of the speech level.
            self.speech_db = (level - self.speech_db).mul_add(0.1, self.speech_db);

            let want = (Self::TARGET_DB - self.speech_db).clamp(Self::MIN_GAIN_DB, max_gain);
            let k = if want < self.gain_db { 0.2 } else { 0.03 };
            self.gain_db = (want - self.gain_db).mul_add(k, self.gain_db);

            // A single loud frame must never come out far above the target.
            let peak_limit = Self::TARGET_DB + 12.0 - level;
            self.gain_db = self.gain_db.min(peak_limit.max(Self::MIN_GAIN_DB));
        } else if self.gain_db > max_gain {
            self.gain_db = (max_gain - self.gain_db).mul_add(0.05, self.gain_db);
        }

        // Ramp the gain across the frame to avoid clicks.
        apply_ramp(frame, db_to_lin(before), db_to_lin(self.gain_db));
    }
}

/// Brick-wall peak limiter applied after the volume controls, so boosts of
/// up to 500 % do not distort with hard clipping.
///
/// Below [`Limiter::CEILING`] the signal is passed through untouched (bit
/// exact). Above it the gain drops within 1 ms and recovers over ~100 ms.
#[derive(Clone, Debug)]
pub struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Limiter {
    /// Output peak ceiling (-1 dBFS).
    pub const CEILING: f32 = 0.891;

    /// Processes one frame in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        let peak = buf.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        let need = if peak > Self::CEILING {
            Self::CEILING / peak
        } else {
            1.0
        };
        if need >= 1.0 && self.gain == 1.0 {
            return;
        }
        let start = self.gain;
        let target = if need < start {
            need
        } else {
            // Release: ~100 ms time constant at 10 ms frames.
            let g = (1.0 - start).mul_add(0.1, start);
            if g > 0.999 { 1.0 } else { g.min(need) }
        };

        // Attack within the first millisecond, then hold.
        let attack = (WIRE_RATE as usize / 1000).min(buf.len());
        let len = buf.len() as f32;
        for (i, s) in buf.iter_mut().enumerate() {
            let g = if target < start && i < attack {
                start + (target - start) * (i + 1) as f32 / attack as f32
            } else if target < start {
                target
            } else {
                start + (target - start) * (i + 1) as f32 / len
            };
            *s = (*s * g).clamp(-Self::CEILING, Self::CEILING);
        }
        self.gain = target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;
    use crate::{FRAME_SAMPLES, WIRE_RATE, rms_db};

    #[test]
    fn limiter_is_transparent_below_ceiling_and_never_clips() {
        let mut l = Limiter::default();
        let quiet: Vec<f32> = sine(WIRE_RATE, 500.0, FRAME_SAMPLES)
            .iter()
            .map(|s| s * 0.5)
            .collect();
        let mut q = quiet.clone();
        l.process(&mut q);
        assert_eq!(q, quiet);

        // 500 % of a -6 dBFS tone.
        let loud = sine(WIRE_RATE, 500.0, WIRE_RATE as usize);
        let mut peak = 0.0_f32;
        for chunk in loud.chunks(FRAME_SAMPLES) {
            let mut f: Vec<f32> = chunk.iter().map(|s| s * 0.5 * 5.0).collect();
            l.process(&mut f);
            peak = f.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        assert!(peak <= Limiter::CEILING + 1e-6, "{peak}");
    }

    /// Speech-like test signal: noise bursts (syllables) with short pauses.
    fn speech_level_after_agc(agc: &mut Agc, frames: Vec<Vec<f32>>) -> f32 {
        let mut levels = Vec::new();
        let n = frames.len();
        for (i, mut f) in frames.into_iter().enumerate() {
            let in_db = rms_db(&f);
            agc.process(&mut f, None);
            if i > n / 2 && in_db > -90.0 {
                levels.push(rms_db(&f));
            }
        }
        levels.iter().sum::<f32>() / levels.len() as f32
    }

    #[test]
    fn agc_levels_near_and_far_talkers() {
        let mut agc = Agc::default();
        // Far from the microphone (-45 dBFS), then close (-12 dBFS).
        let far = speech_level_after_agc(&mut agc, babble(-45.0, 300, 1));
        let near = speech_level_after_agc(&mut agc, babble(-12.0, 300, 2));
        assert!((far - Agc::TARGET_DB).abs() < 3.0, "far {far}");
        assert!((near - Agc::TARGET_DB).abs() < 3.0, "near {near}");
    }

    #[test]
    fn agc_does_not_pump_up_background_noise() {
        let mut agc = Agc::default();

        // Constant noise at -60 dBFS and nothing else for 3 s.
        let mut x = 7_u32;
        let mut out_db = 0.0;
        for _ in 0..300 {
            let mut f: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    (x as f32 / u32::MAX as f32).mul_add(2.0, -1.0) * 10_f32.powi(-3) * 3_f32.sqrt()
                })
                .collect();
            agc.process(&mut f, None);
            out_db = rms_db(&f);
        }

        assert!(
            out_db <= Agc::MAX_NOISE_DB + 1.0,
            "noise boosted to {out_db} dBFS"
        );
    }
}
