//! Virtual sound cards: the same voice pipeline without hardware, driven by
//! tests or headless hosts.

use super::shared::Shared;
use super::thread::{AudioThread, InputSide, OutputSide};
use super::{AudioCmd, VoiceTx};
use audio_turbo_dsp::{Resampler, WIRE_RATE};
use crossbeam_channel::Receiver;
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Producer, Split};
use std::sync::Arc;

/// Capture side of a virtual audio device (see [`spawn_virtual`]).
///
/// Stands in for a microphone driver: whoever owns it must deliver mono
/// samples at [`VirtualMic::rate`] in real time, as a sound card would.
pub struct VirtualMic {
    prod: ringbuf::HeapProd<f32>,
    rate: u32,
}

impl VirtualMic {
    /// Device sample rate in Hz.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Delivers captured mono samples. Like the cpal input callback, samples
    /// that do not fit into the one-second ring buffer are dropped; returns
    /// how many were accepted.
    pub fn write(&mut self, samples: &[f32]) -> usize {
        self.prod.push_slice(samples)
    }
}

/// Render side of a virtual audio device (see [`spawn_virtual`]).
///
/// Stands in for a speaker driver: whoever owns it must pull mono samples at
/// [`VirtualSpeaker::rate`] in real time, as a sound card would.
pub struct VirtualSpeaker {
    cons: ringbuf::HeapCons<f32>,
    rate: u32,
}

impl VirtualSpeaker {
    /// Device sample rate in Hz.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Fills `out` exactly as the cpal output callback does: clipping and
    /// silence on underrun.
    pub fn read(&mut self, out: &mut [f32]) {
        for o in out.iter_mut() {
            *o = self.cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0);
        }
    }
}

/// Spawns the audio thread on virtual devices instead of sound cards.
///
/// Everything between the device callbacks and the network (resampling, gain,
/// noise gate, framing, jitter buffer, mic test, beeps) is the same code as
/// with real devices. Device detection and switching are disabled. Intended
/// for automated tests and headless use.
///
/// # Errors
///
/// Fails when the OS cannot create the thread.
pub fn spawn_virtual(
    shared: Arc<Shared>,
    cmd_rx: Receiver<AudioCmd>,
    voice_tx: VoiceTx,
    mic_rate: u32,
    speaker_rate: u32,
) -> std::io::Result<(std::thread::JoinHandle<()>, VirtualMic, VirtualSpeaker)> {
    let (mic_prod, mic_cons) = HeapRb::<f32>::new(mic_rate as usize).split();
    let (spk_prod, spk_cons) = HeapRb::<f32>::new(speaker_rate as usize).split();
    {
        let mut d = shared.devices.lock();
        d.active_input = Some("Virtual microphone".into());
        d.active_output = Some("Virtual speaker".into());
    }
    let speaker = VirtualSpeaker {
        cons: spk_cons,
        rate: speaker_rate,
    };
    let handle = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let mut t = AudioThread::new(shared, voice_tx, None, None);
            t.virtual_io = true;
            t.input = Some(InputSide {
                _stream: None,
                cons: mic_cons,
                resampler: Resampler::new(mic_rate, WIRE_RATE),
                device_id: None,
            });
            t.output = Some(OutputSide {
                _stream: None,
                prod: spk_prod,
                resampler: Resampler::new(WIRE_RATE, speaker_rate),
                rate: speaker_rate,
                device_id: None,
            });
            t.run(cmd_rx);
        })?;
    Ok((
        handle,
        VirtualMic {
            prod: mic_prod,
            rate: mic_rate,
        },
        speaker,
    ))
}
