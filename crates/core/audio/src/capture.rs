//! Microphone -> network: resampling to the wire rate, framing, processing,
//! noise gate, and the microphone-test loopback.

use super::chain::Params;
use super::pipeline::Mode;
use super::thread::AudioThread;
use audio_turbo_dsp::{FRAME_MS, FRAME_SAMPLES, rms_db};
use ringbuf::traits::Consumer;
use std::sync::atomic::Ordering;

/// Shortest gate hold. Without any hold the gate closes in the dips
/// between syllables and chops words.
const MIN_GATE_HOLD_MS: u32 = 100;
/// Most mic-test audio kept waiting for playback before old audio is dropped.
const LOOPBACK_MAX: usize = FRAME_SAMPLES * 20;
/// How much is kept after trimming the loopback.
const LOOPBACK_KEEP: usize = FRAME_SAMPLES * 10;

impl AudioThread {
    pub(super) fn capture(&mut self, mode: &Mode, params: &Params) {
        self.pull_microphone();
        let mut consumed = 0;
        while self.cap_wire.len() - consumed >= FRAME_SAMPLES {
            let mut frame = [0.0_f32; FRAME_SAMPLES];
            frame.copy_from_slice(&self.cap_wire[consumed..consumed + FRAME_SAMPLES]);
            consumed += FRAME_SAMPLES;
            self.capture_frame(&mut frame, mode, params);
        }
        self.cap_wire.drain(..consumed);
        self.trim_loopback(mode.mic_test);
        if self.input.is_none() {
            self.shared.mic_level_db.store(-100.0);
        }
    }

    /// Drains the device ring buffer and converts it to the wire rate.
    fn pull_microphone(&mut self) {
        let Some(input) = &mut self.input else {
            return;
        };
        loop {
            let n = input.cons.pop_slice(&mut self.cap_buf);
            if n == 0 {
                break;
            }
            input
                .resampler
                .process(&self.cap_buf[..n], &mut self.cap_wire);
        }
    }

    /// Processes one wire frame and sends it where it needs to go.
    fn capture_frame(&mut self, frame: &mut [f32], mode: &Mode, params: &Params) {
        let sh = &self.shared;
        self.mic_chain.process(frame, params);
        let level = rms_db(frame);
        sh.mic_level_db.store(level);

        let threshold = Some(sh.threshold_db.load()).filter(|t| !t.is_nan());
        let hold = sh
            .gate_hold_ms
            .load(Ordering::Relaxed)
            .max(MIN_GATE_HOLD_MS);
        let open = mode.key_ok && self.gate.update(level, threshold, hold, FRAME_MS);
        sh.transmitting
            .store(open && (mode.in_call || mode.mic_test), Ordering::Relaxed);

        // Fade in when transmission starts and send one faded-out frame when
        // it stops, so the voice never starts or ends with a hard cut.
        let was_open = std::mem::replace(&mut self.gate_was_open, open);
        if open && !was_open {
            fade(frame, false);
        } else if !open && was_open {
            fade(frame, true);
        }
        let open = open || was_open;

        if open && mode.in_call {
            let pcm = frame
                .iter()
                .map(|&s| (s * i16::MAX as f32) as i16)
                .collect();
            // A full queue means the network thread is stalled; drop.
            let _ = self.voice_tx.try_send(pcm);
        }
        if mode.mic_test {
            // Play back exactly what would be sent (silence while gated).
            if open {
                self.loopback.extend(frame.iter().copied());
            } else {
                self.loopback.extend(std::iter::repeat_n(0.0, frame.len()));
            }
        }
    }

    fn trim_loopback(&mut self, mic_test: bool) {
        if !mic_test {
            self.loopback.clear();
        } else if self.loopback.len() > LOOPBACK_MAX {
            let excess = self.loopback.len() - LOOPBACK_KEEP;
            self.loopback.drain(..excess);
        }
    }
}

/// Linear fade across `frame`: out (1 -> 0) or in (0 -> 1).
fn fade(frame: &mut [f32], out: bool) {
    let n = frame.len() as f32;
    for (i, s) in frame.iter_mut().enumerate() {
        let t = (i + 1) as f32 / n;
        *s *= if out { 1.0 - t } else { t };
    }
}
