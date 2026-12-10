//! Per-frame signal processing chains, kept separate from the thread and
//! device plumbing so the order of the stages is visible in one place.
//!
//! ```text
//! microphone: input gain -> clean-up -> automatic volume -> limiter
//! received:   automatic volume
//! speaker:    output gain -> limiter
//! ```

use super::shared::Shared;
use audio_turbo_dsp::{Agc, Limiter, VoiceEnhancer};
use std::sync::atomic::Ordering;

/// Voice processing settings, read from [`Shared`] once per tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Params {
    pub input_gain: f32,
    pub output_gain: f32,
    pub enhance: bool,
    pub auto_volume: bool,
}

impl Params {
    pub fn load(sh: &Shared) -> Self {
        Self {
            input_gain: sh.input_gain.load(),
            output_gain: sh.output_gain.load(),
            enhance: sh.enhance.load(Ordering::Relaxed),
            auto_volume: sh.auto_volume.load(Ordering::Relaxed),
        }
    }
}

/// Microphone chain.
///
/// Automatic volume runs before the noise gate (which follows this chain),
/// so a distant talker brought up by the AGC is not cut by the threshold.
#[derive(Default)]
pub(super) struct MicChain {
    /// Created on first use: RNNoise state is large.
    enhancer: Option<VoiceEnhancer>,
    agc: Agc,
    limiter: Limiter,
}

impl MicChain {
    pub fn process(&mut self, frame: &mut [f32], p: &Params) {
        for s in frame.iter_mut() {
            *s *= p.input_gain;
        }
        let speech = if p.enhance {
            let e = self.enhancer.get_or_insert_with(VoiceEnhancer::default);
            Some(e.process(frame) > 0.5)
        } else {
            self.enhancer = None;
            None
        };
        if p.auto_volume {
            self.agc.process(frame, speech);
        }
        self.limiter.process(frame);
    }
}

/// Received-voice chain: evens out a caller who is too quiet or too loud.
#[derive(Default)]
pub(super) struct RemoteChain {
    agc: Agc,
}

impl RemoteChain {
    pub fn process(&mut self, frame: &mut [f32], p: &Params) {
        if p.auto_volume {
            self.agc.process(frame, None);
        }
    }

    /// Forgets the previous caller's level.
    pub fn reset(&mut self) {
        self.agc = Agc::default();
    }
}

/// Final stage before the speaker: the user's volume (up to 500 %) and a
/// limiter so loud settings do not clip.
#[derive(Default)]
pub(super) struct SpeakerChain {
    limiter: Limiter,
}

impl SpeakerChain {
    pub fn process(&mut self, frame: &mut [f32], p: &Params) {
        for s in frame.iter_mut() {
            *s *= p.output_gain;
        }
        self.limiter.process(frame);
    }
}
