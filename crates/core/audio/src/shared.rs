//! State shared between the audio thread, the network threads and the UI.

use super::devices::DeviceList;
use crate::mode::TransmitMode;
use audio_turbo_protocol::JitterBuffer;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// An `f32` stored in an [`AtomicU32`] (relaxed ordering).
#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    /// Creates a new atomic holding `v`.
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }

    /// Loads the current value.
    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Stores a new value.
    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// State shared between the audio thread, the network threads and the UI.
///
/// Every field is read by the audio thread on each processing tick, so changes
/// take effect in real time.
pub struct Shared {
    /// Linear microphone gain (1.0 = unity, up to 5.0).
    pub input_gain: AtomicF32,
    /// Linear playback gain (1.0 = unity, up to 5.0).
    pub output_gain: AtomicF32,
    /// Automatic volume: AGC on the microphone and on received voice.
    pub auto_volume: AtomicBool,
    /// Microphone clean-up: high-pass, noise suppression, presence EQ.
    pub enhance: AtomicBool,
    /// Acoustic echo cancellation on the microphone.
    pub echo_cancel: AtomicBool,
    /// Play a chime when a voice chat starts or ends.
    pub call_sounds: AtomicBool,
    /// Microphone level after gain, in dBFS.
    pub mic_level_db: AtomicF32,
    /// Level of the received voice, in dBFS.
    pub remote_level_db: AtomicF32,
    /// Gate threshold in dBFS. `NaN` disables the gate.
    pub threshold_db: AtomicF32,
    /// Gate hold time in milliseconds.
    pub gate_hold_ms: AtomicU32,
    /// Jitter buffer prefill in milliseconds.
    pub jitter_ms: AtomicU32,
    /// [`TransmitMode`] encoded as `u32`.
    pub mode: AtomicU32,
    /// Play a short beep when the microphone is toggled.
    pub beep_on_toggle: AtomicBool,
    /// Microphone muted, whatever the transmission mode.
    pub muted: AtomicBool,
    /// Microphone test (local loopback) is running.
    pub mic_test: AtomicBool,
    /// A call is active and voice frames should be sent and played.
    pub in_call: AtomicBool,
    /// Voice is currently being transmitted (for UI indicators).
    pub transmitting: AtomicBool,
    /// Voice packets sent to the peer (statistics).
    pub frames_sent: AtomicU64,
    /// Voice packets received from the peer (statistics).
    pub frames_received: AtomicU64,
    /// Detected devices.
    pub devices: Mutex<DeviceList>,
    /// Global hotkey state.
    pub hotkey: Arc<crate::hotkey::HotkeyState>,
    /// Received voice; filled by the network thread, drained by the audio thread.
    pub jitter: Mutex<JitterBuffer>,
}

impl Shared {
    /// Creates the shared state with default values.
    pub fn new(hotkey: Arc<crate::hotkey::HotkeyState>) -> Self {
        Self {
            input_gain: AtomicF32::new(1.0),
            output_gain: AtomicF32::new(1.0),
            auto_volume: AtomicBool::new(true),
            enhance: AtomicBool::new(true),
            echo_cancel: AtomicBool::new(true),
            call_sounds: AtomicBool::new(true),
            mic_level_db: AtomicF32::new(-100.0),
            remote_level_db: AtomicF32::new(-100.0),
            threshold_db: AtomicF32::new(f32::NAN),
            gate_hold_ms: AtomicU32::new(300),
            jitter_ms: AtomicU32::new(60),
            mode: AtomicU32::new(0),
            beep_on_toggle: AtomicBool::new(true),
            muted: AtomicBool::new(false),
            mic_test: AtomicBool::new(false),
            in_call: AtomicBool::new(false),
            transmitting: AtomicBool::new(false),
            frames_sent: AtomicU64::new(0),
            frames_received: AtomicU64::new(0),
            devices: Mutex::new(DeviceList::default()),
            hotkey,
            jitter: Mutex::new(JitterBuffer::new(3)),
        }
    }

    /// Current voice transmission mode.
    pub fn transmit_mode(&self) -> TransmitMode {
        match self.mode.load(Ordering::Relaxed) {
            1 => TransmitMode::PushToTalk,
            2 => TransmitMode::PushToMute,
            _ => TransmitMode::OpenMic,
        }
    }

    /// Sets the voice transmission mode.
    pub fn set_transmit_mode(&self, m: TransmitMode) {
        let v = match m {
            TransmitMode::OpenMic => 0,
            TransmitMode::PushToTalk => 1,
            TransmitMode::PushToMute => 2,
        };
        self.mode.store(v, Ordering::Relaxed);
    }
}
