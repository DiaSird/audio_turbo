//! Network -> speaker: jitter buffer, received-voice processing, mixing
//! (mic test, beep), volume and resampling to the device rate.

use super::chain::Params;
use super::pipeline::Mode;
use super::thread::AudioThread;
use audio_turbo_dsp::{FRAME_MS, FRAME_SAMPLES, rms_db};
use audio_turbo_protocol::Pop;
use ringbuf::traits::{Observer, Producer};
use std::sync::atomic::Ordering;

/// Audio kept queued for the device, in milliseconds. Absorbs the audio
/// thread's scheduling jitter and the device period.
const DEVICE_QUEUE_MS: usize = 60;

impl AudioThread {
    pub(super) fn playback(&mut self, mode: &Mode, params: &Params) {
        let Some(out) = &self.output else {
            // No output device: do not let received audio pile up.
            self.shared.jitter.lock().reset();
            return;
        };
        let target = out.rate as usize * DEVICE_QUEUE_MS / 1000;
        while self
            .output
            .as_ref()
            .is_some_and(|o| o.prod.occupied_len() < target)
        {
            let mut mix = [0.0_f32; FRAME_SAMPLES];
            self.receive_frame(&mut mix, mode, params);
            if mode.mic_test {
                for m in mix.iter_mut() {
                    *m += self.loopback.pop_front().unwrap_or(0.0);
                }
            }
            self.beep.mix_into(&mut mix);
            self.chime.mix_into(&mut mix);
            self.speaker_chain.process(&mut mix, params);
            // Exactly what the speaker plays is what the microphone may echo.
            self.mic_chain.push_reference(&mix);
            self.push_to_device(&mix);
        }
    }

    /// Takes the peer's next frame from the jitter buffer. A lost frame is
    /// concealed; silence while buffering fades in and out smoothly.
    fn receive_frame(&mut self, mix: &mut [f32], mode: &Mode, params: &Params) {
        let sh = &self.shared;
        if !mode.in_call {
            sh.jitter.lock().reset();
            sh.remote_level_db.store(-100.0);
            self.remote_chain.reset();
            return;
        }
        let pcm = {
            let mut jb = sh.jitter.lock();
            jb.set_prefill(prefill_frames(sh.jitter_ms.load(Ordering::Relaxed)));
            jb.pop()
        };
        match pcm {
            Pop::Frame(pcm) => {
                for (m, s) in mix.iter_mut().zip(pcm) {
                    *m = f32::from(s) / f32::from(i16::MAX);
                }
                self.concealer.received(mix);
            }
            Pop::Lost => self.concealer.conceal(mix),
            Pop::Silent => self.concealer.silence(mix),
        }
        self.remote_chain.process(mix, params);
        sh.remote_level_db.store(rms_db(mix));
    }

    fn push_to_device(&mut self, mix: &[f32]) {
        let Some(out) = &mut self.output else {
            return;
        };
        self.out_tmp.clear();
        out.resampler.process(mix, &mut self.out_tmp);
        out.prod.push_slice(&self.out_tmp);
    }
}

/// Frames to buffer before playback starts.
///
/// Playback starts as soon as the prefill-th frame arrives, so only
/// `prefill - 1` frames of slack remain for later frames. One extra frame
/// makes the buffer absorb the full `jitter_ms` of delay variation (without
/// it, 30 ms of network jitter caused dropouts at the 60 ms setting).
fn prefill_frames(jitter_ms: u32) -> usize {
    (jitter_ms / FRAME_MS).max(1) as usize + 1
}
