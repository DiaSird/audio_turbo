//! One tick of the voice pipeline: microphone -> network and
//! network -> speaker, plus the beep when the microphone is toggled and the
//! chimes when a voice chat starts or ends.

use super::chain::Params;
use super::thread::AudioThread;
use crate::mode::TransmitMode;
use audio_turbo_dsp::ChimeKind;
use std::sync::atomic::Ordering;

/// What the pipeline should do during one tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mode {
    /// A call is active: send the microphone and play the peer.
    pub in_call: bool,
    /// The microphone test is running: play our own voice back.
    pub mic_test: bool,
    /// The hotkey / mute state allows transmitting.
    pub key_ok: bool,
}

impl AudioThread {
    /// Moves all audio that is ready, in both directions.
    pub(super) fn process(&mut self) {
        let sh = &self.shared;
        let mode = Mode {
            in_call: sh.in_call.load(Ordering::Relaxed),
            mic_test: sh.mic_test.load(Ordering::Relaxed),
            key_ok: self.key_ok(),
        };
        let params = Params::load(sh);
        self.beep_on_toggle(&mode);
        self.chime_on_call_change(&mode);
        self.capture(&mode, &params);
        self.playback(&mode, &params);
    }

    /// Whether the hotkey / mute state currently allows transmitting.
    fn key_ok(&self) -> bool {
        let sh = &self.shared;
        let key_down = sh.hotkey.down.load(Ordering::Relaxed);
        if sh.muted.load(Ordering::Relaxed) {
            return false;
        }
        match sh.transmit_mode() {
            TransmitMode::OpenMic => true,
            TransmitMode::PushToTalk => key_down,
            TransmitMode::PushToMute => !key_down,
        }
    }

    /// Plays the join chime when a voice chat starts and the leave chime
    /// when it ends, whoever ended it.
    fn chime_on_call_change(&mut self, mode: &Mode) {
        if mode.in_call == self.last_in_call {
            return;
        }
        self.last_in_call = mode.in_call;
        if self.shared.call_sounds.load(Ordering::Relaxed) {
            let kind = if mode.in_call {
                ChimeKind::Join
            } else {
                ChimeKind::Leave
            };
            self.chime.trigger(kind);
        }
    }

    /// Plays a high beep when the microphone opens and a low one when it
    /// closes, while someone can hear it.
    fn beep_on_toggle(&mut self, mode: &Mode) {
        if mode.key_ok == self.last_key_ok {
            return;
        }
        self.last_key_ok = mode.key_ok;
        let audible = mode.in_call || mode.mic_test;
        if audible && self.shared.beep_on_toggle.load(Ordering::Relaxed) {
            self.beep.trigger(mode.key_ok);
        }
    }
}
