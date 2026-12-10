//! The audio thread: owns the (`!Send`) cpal streams and runs the voice
//! pipeline every few milliseconds.

use super::AudioCmd;
use super::VoiceTx;
use super::chain::{MicChain, RemoteChain, SpeakerChain};
use super::shared::Shared;
use audio_turbo_dsp::{Beep, Chime, Concealer, Gate, Resampler};
use crossbeam_channel::Receiver;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the device list is refreshed.
const DEVICE_POLL: Duration = Duration::from_millis(1500);
/// Minimum delay between attempts to reopen a failed stream.
const REOPEN_RETRY: Duration = Duration::from_millis(500);

pub(super) struct InputSide {
    /// `None` for a [`VirtualMic`].
    pub(super) _stream: Option<cpal::Stream>,
    pub(super) cons: ringbuf::HeapCons<f32>,
    pub(super) resampler: Resampler,
    pub(super) device_id: Option<String>,
}

pub(super) struct OutputSide {
    /// `None` for a [`VirtualSpeaker`].
    pub(super) _stream: Option<cpal::Stream>,
    pub(super) prod: ringbuf::HeapProd<f32>,
    pub(super) resampler: Resampler,
    pub(super) rate: u32,
    pub(super) device_id: Option<String>,
}

pub(super) struct AudioThread {
    pub(super) shared: Arc<Shared>,
    pub(super) voice_tx: VoiceTx,
    pub(super) want_input: Option<String>,
    pub(super) want_output: Option<String>,
    pub(super) input: Option<InputSide>,
    pub(super) output: Option<OutputSide>,
    /// Set by stream error callbacks to request a rebuild.
    pub(super) broken: Arc<AtomicBool>,
    pub(super) host: cpal::Host,
    // Capture side.
    pub(super) cap_buf: Vec<f32>,
    pub(super) cap_wire: Vec<f32>,
    pub(super) gate: Gate,
    // Playback side.
    pub(super) loopback: VecDeque<f32>,
    pub(super) beep: Beep,
    pub(super) last_key_ok: bool,
    /// The gate was open for the previous frame.
    pub(super) gate_was_open: bool,
    pub(super) chime: Chime,
    pub(super) concealer: Concealer,
    pub(super) last_in_call: bool,
    pub(super) out_tmp: Vec<f32>,
    /// Streams are virtual devices: never touch cpal.
    pub(super) virtual_io: bool,
    // Voice processing.
    pub(super) mic_chain: MicChain,
    pub(super) remote_chain: RemoteChain,
    pub(super) speaker_chain: SpeakerChain,
}

impl AudioThread {
    pub(super) fn new(
        shared: Arc<Shared>,
        voice_tx: VoiceTx,
        want_input: Option<String>,
        want_output: Option<String>,
    ) -> Self {
        Self {
            shared,
            voice_tx,
            want_input,
            want_output,
            input: None,
            output: None,
            broken: Arc::new(AtomicBool::new(false)),
            host: cpal::default_host(),
            cap_buf: vec![0.0; 4096],
            cap_wire: Vec::with_capacity(4096),
            gate: Gate::default(),
            loopback: VecDeque::new(),
            beep: Beep::default(),
            last_key_ok: true,
            gate_was_open: false,
            chime: Chime::default(),
            concealer: Concealer::default(),
            last_in_call: false,
            out_tmp: Vec::with_capacity(4096),
            virtual_io: false,
            mic_chain: MicChain::default(),
            remote_chain: RemoteChain::default(),
            speaker_chain: SpeakerChain::default(),
        }
    }

    pub(super) fn run(mut self, cmd_rx: Receiver<AudioCmd>) {
        let mut last_poll = Instant::now() - DEVICE_POLL;
        let mut last_retry = Instant::now();
        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    // Virtual devices cannot be switched.
                    AudioCmd::SetInputDevice(_) | AudioCmd::SetOutputDevice(_)
                        if self.virtual_io => {}
                    AudioCmd::SetInputDevice(id) => {
                        self.want_input = id;
                        self.input = None;
                    }
                    AudioCmd::SetOutputDevice(id) => {
                        self.want_output = id;
                        self.output = None;
                    }
                    AudioCmd::Shutdown => return,
                }
            }
            if self.virtual_io {
                self.process();
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            if last_poll.elapsed() >= DEVICE_POLL {
                last_poll = Instant::now();
                self.poll_devices();
            }
            if self.broken.swap(false, Ordering::Relaxed) {
                self.input = None;
                self.output = None;
            }
            if (self.input.is_none() || self.output.is_none())
                && last_retry.elapsed() >= REOPEN_RETRY
            {
                last_retry = Instant::now();
                self.ensure_streams();
            }
            self.process();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
