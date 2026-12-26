//! Public facade of the library. The bundled GUI uses nothing but this API, so
//! any other front end (or a meeting tool embedding voice chat) can do the same.

use crate::audio::{self, AudioCmd, DeviceList, Shared, VirtualMic, VirtualSpeaker};
use crate::hotkey::{self, HotkeyState};
use crate::net::{self, CallState, Identity, Net, NetEvent, PublicKey};
use crate::settings::{Settings, TransmitMode};
use crossbeam_channel::{Receiver, Sender};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Running voice / messaging engine.
///
/// Dropping the engine hangs up any call and stops all background threads.
pub struct Engine {
    shared: Arc<Shared>,
    audio_cmd: Sender<AudioCmd>,
    net: Net,
    stop: Arc<AtomicBool>,
    applied: Option<Settings>,
    hotkey_seen: u32,
}

impl Engine {
    /// Starts the audio, network and hotkey threads.
    ///
    /// Returns the engine and a receiver for [`NetEvent`]s (messages, invites,
    /// call state changes).
    ///
    /// # Errors
    ///
    /// Fails when the UDP port in [`Settings::listen_port`] cannot be bound.
    /// Audio device problems are not fatal; they are reported through
    /// [`DeviceList::last_error`] and retried automatically.
    ///
    /// `identity` is this installation's key pair (see
    /// [`crate::identity::load_or_create`]).
    pub fn start(
        settings: &Settings,
        identity: Identity,
    ) -> anyhow::Result<(Self, Receiver<NetEvent>)> {
        let (engine, events, _audio) =
            Self::start_with(settings, identity, |shared, cmd_rx, voice_tx| {
                audio::spawn(
                    shared,
                    cmd_rx,
                    voice_tx,
                    settings.input_device.clone(),
                    settings.output_device.clone(),
                )
            })?;
        Ok((engine, events))
    }

    /// Like [`Engine::start`], but on virtual audio devices instead of sound
    /// cards: feed the microphone and drain the speaker in real time through
    /// the returned handles. The whole voice pipeline (DSP, network, jitter
    /// buffer) is the same as with real devices; device selection settings are
    /// ignored. Used by the integration tests.
    #[allow(clippy::type_complexity)]
    pub fn start_virtual(
        settings: &Settings,
        identity: Identity,
        mic_rate: u32,
        speaker_rate: u32,
    ) -> anyhow::Result<(Self, Receiver<NetEvent>, VirtualMic, VirtualSpeaker)> {
        let (engine, events, (mic, spk)) =
            Self::start_with(settings, identity, |shared, cmd_rx, voice_tx| {
                let (_, mic, spk) =
                    audio::spawn_virtual(shared, cmd_rx, voice_tx, mic_rate, speaker_rate)?;
                Ok((mic, spk))
            })?;
        Ok((engine, events, mic, spk))
    }

    /// Starts everything except the audio thread, which `spawn_audio` starts
    /// (on real or virtual devices). Its result is passed through.
    fn start_with<T>(
        settings: &Settings,
        identity: Identity,
        spawn_audio: impl FnOnce(
            Arc<Shared>,
            Receiver<AudioCmd>,
            Sender<Vec<i16>>,
        ) -> std::io::Result<T>,
    ) -> anyhow::Result<(Self, Receiver<NetEvent>, T)> {
        let stop = Arc::new(AtomicBool::new(false));
        let hk = Arc::new(HotkeyState::default());
        hotkey::spawn(Arc::clone(&hk), Arc::clone(&stop))?;
        let shared = Arc::new(Shared::new(hk));

        let (voice_tx, voice_rx) = crossbeam_channel::bounded(100); // one second
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let net = Net::start(
            settings.listen_port,
            identity,
            Arc::clone(&shared),
            voice_rx,
            ev_tx,
            Arc::clone(&stop),
        )?;

        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let mut engine = Self {
            shared: Arc::clone(&shared),
            audio_cmd: cmd_tx,
            net,
            stop,
            applied: None,
            hotkey_seen: 0,
        };
        // On failure, dropping `engine` stops the network threads again.
        let audio = spawn_audio(shared, cmd_rx, voice_tx)?;
        engine.apply(settings);
        Ok((engine, ev_rx, audio))
    }

    /// Applies settings immediately. Only the fields that changed since the
    /// previous call are pushed, so calling this every UI frame is cheap.
    ///
    /// [`Settings::listen_port`] is only read by [`Engine::start`].
    pub fn apply(&mut self, s: &Settings) {
        if self.applied.as_ref() == Some(s) {
            return;
        }

        let sh = &self.shared;
        sh.input_gain.store(s.input_gain);
        sh.output_gain.store(s.output_gain);
        sh.auto_volume.store(s.auto_volume, Ordering::Relaxed);
        sh.enhance.store(s.voice_enhance, Ordering::Relaxed);
        sh.echo_cancel.store(s.echo_cancel, Ordering::Relaxed);
        sh.call_sounds.store(s.call_sounds, Ordering::Relaxed);
        sh.threshold_db.store(s.threshold_db().unwrap_or(f32::NAN));
        sh.gate_hold_ms.store(s.gate_hold_ms, Ordering::Relaxed);
        sh.jitter_ms.store(s.jitter_ms, Ordering::Relaxed);
        sh.set_transmit_mode(s.mode);
        sh.beep_on_toggle.store(s.beep_on_toggle, Ordering::Relaxed);

        let key = match s.mode {
            TransmitMode::OpenMic => s.mute_toggle_key,
            _ => s.ptt_key,
        };
        sh.hotkey
            .watch_key
            .store(key.unwrap_or(0), Ordering::Relaxed);

        let prev = self.applied.as_ref();
        if let Some(p) = prev {
            if p.input_device != s.input_device {
                let _ = self
                    .audio_cmd
                    .send(AudioCmd::SetInputDevice(s.input_device.clone()));
            }
            if p.output_device != s.output_device {
                let _ = self
                    .audio_cmd
                    .send(AudioCmd::SetOutputDevice(s.output_device.clone()));
            }
        }

        if prev.map(|p| (&p.friends, &p.display_name)) != Some((&s.friends, &s.display_name)) {
            self.net.set_display_name(&s.display_name);
            // Friends without a valid key cannot be reached until one is set.
            self.net.set_friends(
                s.friends
                    .iter()
                    .filter_map(|f| Some((net::resolve(&f.addr).ok()?, f.key()?))),
            );
        }
        self.applied = Some(s.clone());
    }

    /// This installation's public key: friends enter its code to add us.
    pub fn public_key(&self) -> PublicKey {
        self.net.public_key()
    }

    /// Whether `friend` is online (Steam-style presence). Every friend is
    /// pinged every few seconds; a friend without a valid key is offline.
    pub fn is_online(&self, friend: &crate::Friend) -> bool {
        friend.key().is_some_and(|k| self.net.is_online(&k))
    }

    /// Detected devices and the currently opened ones.
    pub fn devices(&self) -> DeviceList {
        self.shared.devices.lock().clone()
    }

    /// Microphone level after gain, in dBFS (-100 = silence).
    pub fn mic_level_db(&self) -> f32 {
        self.shared.mic_level_db.load()
    }

    /// Received voice level, in dBFS (-100 = silence).
    pub fn remote_level_db(&self) -> f32 {
        self.shared.remote_level_db.load()
    }

    /// Whether voice is being transmitted right now (in a call or mic test).
    pub fn is_transmitting(&self) -> bool {
        self.shared.transmitting.load(Ordering::Relaxed)
    }

    /// Starts or stops the microphone test (your voice is played back locally).
    pub fn set_mic_test(&self, on: bool) {
        self.shared.mic_test.store(on, Ordering::Relaxed);
    }

    /// Whether the microphone test is running.
    pub fn mic_test(&self) -> bool {
        self.shared.mic_test.load(Ordering::Relaxed)
    }

    /// Whether the microphone is muted.
    pub fn is_muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    /// Mutes the microphone, whatever the transmission mode.
    pub fn set_muted(&self, m: bool) {
        self.shared.muted.store(m, Ordering::Relaxed);
    }

    /// Consumes hotkey presses and toggles mute in open-mic mode.
    ///
    /// Call this regularly (e.g. once per UI frame).
    pub fn poll_hotkey(&mut self) {
        let c = self.shared.hotkey.press_count.load(Ordering::Relaxed);
        if c != self.hotkey_seen {
            let presses = c.wrapping_sub(self.hotkey_seen);
            self.hotkey_seen = c;
            if self.shared.transmit_mode() == TransmitMode::OpenMic && presses % 2 == 1 {
                self.set_muted(!self.is_muted());
            }
        }
    }

    /// Starts waiting for a key press to bind; read the result with
    /// [`Engine::poll_captured_key`].
    pub fn begin_key_capture(&self) {
        self.shared.hotkey.captured.store(0, Ordering::Relaxed);
        self.shared.hotkey.capturing.store(true, Ordering::Relaxed);
    }

    /// Whether key capture is in progress.
    pub fn is_capturing_key(&self) -> bool {
        self.shared.hotkey.capturing.load(Ordering::Relaxed)
    }

    /// Result of key capture.
    ///
    /// `Some(Some(vk))` = key bound, `Some(None)` = cancelled with Esc,
    /// `None` = still waiting (or no capture running).
    pub fn poll_captured_key(&self) -> Option<Option<u32>> {
        match self.shared.hotkey.captured.swap(0, Ordering::Relaxed) {
            0 => None,
            hotkey::CAPTURE_CANCELLED => Some(None),
            vk => Some(Some(vk)),
        }
    }

    /// Asks a public STUN server for our internet address (for direct
    /// connections without a VPN); see [`NetEvent::PublicAddress`].
    ///
    /// # Errors
    ///
    /// Fails when the server cannot be resolved or reached.
    pub fn lookup_public_address(&self) -> anyhow::Result<()> {
        self.net.lookup_public_address()
    }

    /// UDP port actually bound.
    pub fn local_port(&self) -> Option<u16> {
        self.net.local_port()
    }

    /// Current call state.
    pub fn call_state(&self) -> CallState {
        self.net.call_state()
    }

    /// Sends a chat message. `to` must also have us in their friend list.
    pub fn send_message(&self, to: SocketAddr, text: &str) -> anyhow::Result<()> {
        self.net.send_message(to, text)
    }

    /// Sends an encoded image (PNG, JPEG, ...; at most
    /// [`MAX_IMAGE_BYTES`](crate::protocol::packet::MAX_IMAGE_BYTES)).
    ///
    /// Returns a transfer id; [`NetEvent::ImageSent`] reports delivery.
    pub fn send_image(&self, to: SocketAddr, data: Vec<u8>) -> anyhow::Result<u32> {
        self.net.send_image(to, data)
    }

    /// Voice packets `(sent, received)` since the engine started. Useful to
    /// tell whether audio is leaving this machine and arriving from the peer.
    pub fn voice_packets(&self) -> (u64, u64) {
        (
            self.shared.frames_sent.load(Ordering::Relaxed),
            self.shared.frames_received.load(Ordering::Relaxed),
        )
    }

    /// Starts a voice chat (sends an invite).
    pub fn start_call(&self, to: SocketAddr) -> anyhow::Result<()> {
        self.net.start_call(to)
    }

    /// Accepts the pending incoming invite.
    pub fn accept_call(&self) -> anyhow::Result<()> {
        self.net.accept_call()
    }

    /// Cancels, declines or ends the current call.
    pub fn hangup(&self) {
        self.net.hangup();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.net.hangup();
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.audio_cmd.send(AudioCmd::Shutdown);
    }
}
