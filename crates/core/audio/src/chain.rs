//! Per-frame signal processing chains, kept separate from the thread and
//! device plumbing so the order of the stages is visible in one place.
//!
//! ```text
//! microphone: echo cancellation -> input gain -> clean-up -> automatic volume -> limiter
//! received:   automatic volume
//! speaker:    output gain -> limiter
//! ```

use super::shared::Shared;
use audio_turbo_dsp::{Agc, EchoActivity, EchoCanceller, FRAME_SAMPLES, Limiter, VoiceEnhancer};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;

/// Speaker audio kept for the echo canceller beyond what the microphone has
/// caught up with (input and output clocks drift apart slowly).
const REFERENCE_MAX: usize = FRAME_SAMPLES * 25;

/// Voice processing settings, read from [`Shared`] once per tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Params {
    pub input_gain: f32,
    pub output_gain: f32,
    pub enhance: bool,
    pub auto_volume: bool,
    pub echo_cancel: bool,
}

impl Params {
    pub fn load(sh: &Shared) -> Self {
        Self {
            input_gain: sh.input_gain.load(),
            output_gain: sh.output_gain.load(),
            enhance: sh.enhance.load(Ordering::Relaxed),
            auto_volume: sh.auto_volume.load(Ordering::Relaxed),
            echo_cancel: sh.echo_cancel.load(Ordering::Relaxed),
        }
    }
}

/// Microphone chain.
///
/// Echo cancellation runs first, on the raw microphone, so the echo path it
/// learns does not change with the volume slider. Automatic volume runs
/// before the noise gate (which follows this chain), so a distant talker
/// brought up by the AGC is not cut by the threshold.
#[derive(Default)]
pub(super) struct MicChain {
    /// Created on first use: the filter state is large.
    echo: Option<Box<EchoCanceller>>,
    /// What was sent to the speaker and has not been matched with a
    /// microphone frame yet.
    reference: VecDeque<f32>,
    /// Created on first use: RNNoise state is large.
    enhancer: Option<VoiceEnhancer>,
    agc: Agc,
    limiter: Limiter,
}

impl MicChain {
    /// Records one frame that was sent to the speaker, so its echo can be
    /// removed from the microphone.
    pub fn push_reference(&mut self, played: &[f32]) {
        self.reference.extend(played.iter().copied());
        if self.reference.len() > REFERENCE_MAX {
            let excess = self.reference.len() - REFERENCE_MAX;
            self.reference.drain(..excess);
        }
    }

    pub fn process(&mut self, frame: &mut [f32], p: &Params) {
        let echo = self.cancel_echo(frame, p);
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
            // Residual echo is not a voice to level: hold the gain.
            let speech = if echo.far_only { Some(false) } else { speech };
            self.agc.process(frame, speech);
        }
        self.limiter.process(frame);
    }

    fn cancel_echo(&mut self, frame: &mut [f32], p: &Params) -> EchoActivity {
        if !p.echo_cancel {
            self.echo = None;
            self.reference.clear();
            return EchoActivity::default();
        }
        let mut far = [0.0_f32; FRAME_SAMPLES];
        let n = self.reference.len().min(far.len());
        for (f, r) in far.iter_mut().zip(self.reference.drain(..n)) {
            *f = r;
        }
        self.echo
            .get_or_insert_with(Box::default)
            .process(frame, &far[..frame.len()])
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
