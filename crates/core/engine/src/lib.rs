//! # audio_turbo_core
//!
//! Peer-to-peer text messaging and voice chat over plain IP addresses, modelled
//! after the Steam friends / voice chat experience.
//!
//! ## Design goals
//!
//! * **Coexists with meeting apps.** Audio devices are opened through WASAPI in
//!   *shared mode* (the `cpal` default on Windows), so Zoom, Teams, Discord and
//!   other conferencing software can keep using the same microphone and
//!   speakers at the same time. Volume is adjusted with in-app gain only; the
//!   Windows system volume (which would affect every other application) is
//!   never touched.
//! * **Automatic device detection.** Speakers, headphones, headsets and
//!   microphones are enumerated periodically. Hot-plugging a headset or
//!   changing the Windows default device rebuilds the streams automatically.
//! * **Real-time settings.** [`Engine::apply`] diffs the new [`Settings`] against
//!   the previously applied ones and pushes the changes to the audio thread
//!   through atomics, so sliders take effect while you drag them.
//! * **Embeddable.** The GUI is behind the default `gui` feature. Disable default
//!   features to use the engine from another program without pulling in
//!   `eframe`.
//!
//! ## Networking
//!
//! Peers talk over UDP on [`settings::DEFAULT_PORT`]. Every packet is
//! encrypted and authenticated with the Noise protocol (as in WireGuard).
//! Each installation has a key pair ([`identity`]); friends exchange their
//! public key codes once, and packets from anyone else are ignored.
//!
//! ## Example
//!
//! ```no_run
//! use audio_turbo_core::{Engine, Friend, Settings, identity, net::resolve};
//!
//! let mut settings = Settings::default();
//! settings.friends.push(Friend {
//!     name: "Alice".into(),
//!     addr: "100.64.0.2".into(),
//!     public_key: "Alice's key code".into(),
//! });
//!
//! let me = identity::load_or_create(&identity::default_path()).unwrap();
//! println!("my key: {}", me.public_key());
//! let (mut engine, events) = Engine::start(&settings, me).unwrap();
//! let alice = resolve("100.64.0.2").unwrap();
//! engine.send_message(alice, "Hi!").unwrap();
//! engine.start_call(alice).unwrap();
//!
//! // Settings changes take effect immediately.
//! settings.output_gain = 1.5;
//! engine.apply(&settings);
//!
//! for ev in events.iter() {
//!     println!("{ev:?}");
//! }
//! ```

pub mod engine;
pub mod identity;
pub mod settings;

pub use audio_turbo_audio as audio;
pub use audio_turbo_audio::hotkey;
pub use audio_turbo_dsp as dsp;
pub use audio_turbo_net as net;
pub use audio_turbo_protocol as protocol;

pub use audio::{DeviceInfo, DeviceKind, DeviceList, VirtualMic, VirtualSpeaker};
pub use engine::Engine;
pub use net::{CallState, EndReason, Identity, NetEvent, PublicKey};
pub use settings::{Friend, Language, Settings, Threshold, TransmitMode};
