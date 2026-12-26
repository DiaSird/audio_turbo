//! User settings, persisted as JSON in `%APPDATA%\audio_turbo\settings.json`.

use crate::net::PublicKey;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub use audio_turbo_audio::TransmitMode;
pub use audio_turbo_net::DEFAULT_PORT;

/// Voice transmission threshold (noise gate).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Threshold {
    /// Gate disabled.
    #[default]
    Off,
    /// -45 dBFS.
    Medium,
    /// -30 dBFS.
    High,
    /// [`Settings::custom_threshold_db`].
    Custom,
}

/// User interface language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    /// English (default).
    #[default]
    #[serde(rename = "en")]
    English,
    /// Japanese.
    #[serde(rename = "ja")]
    Japanese,
}

impl Language {
    /// All supported languages.
    pub const ALL: [Self; 2] = [Self::English, Self::Japanese];

    /// ISO 639-1 code, which is also the translation file name.
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Japanese => "ja",
        }
    }

    /// The language's own name.
    pub fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "日本語",
        }
    }
}

/// A peer we accept packets from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friend {
    /// Display name chosen by the local user.
    pub name: String,
    /// `"ip"` or `"ip:port"`, e.g. `100.64.0.2` or `100.64.0.2:47015`.
    pub addr: String,
    /// The friend's public key code ([`PublicKey::to_code`]). Empty for
    /// friends saved by older versions: they cannot be reached until set.
    #[serde(default)]
    pub public_key: String,
}

impl Friend {
    /// The parsed public key, if one is set and valid.
    pub fn key(&self) -> Option<PublicKey> {
        PublicKey::from_code(&self.public_key).ok()
    }
}

/// All user settings. Missing fields fall back to their defaults when loading.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Name shown to peers.
    pub display_name: String,
    /// UI language.
    pub language: Language,
    /// Capture device id. `None` follows the Windows default device.
    pub input_device: Option<String>,
    /// Render device id. `None` follows the Windows default device.
    pub output_device: Option<String>,
    /// Linear microphone gain (1.0 = 100 %), range `0.0..=5.0`.
    pub input_gain: f32,
    /// Linear playback gain (1.0 = 100 %), range `0.0..=5.0`.
    pub output_gain: f32,
    /// Keep voices at a constant loudness (automatic gain control on the
    /// microphone and on received voice), e.g. when a talker moves away from
    /// the microphone.
    pub auto_volume: bool,
    /// Clean up the microphone: high-pass, noise suppression and a presence
    /// boost that helps cheap headsets and earphones.
    pub voice_enhance: bool,
    /// Remove the far-end voice that the microphone picks up from the
    /// speakers (acoustic echo cancellation), which also prevents howling.
    pub echo_cancel: bool,
    /// Voice transmission type.
    pub mode: TransmitMode,
    /// Virtual-key code (`VK_*`) toggling mute in open-mic mode.
    pub mute_toggle_key: Option<u32>,
    /// Virtual-key code (`VK_*`) for push-to-talk / push-to-mute.
    pub ptt_key: Option<u32>,
    /// Play a beep when the microphone is toggled.
    pub beep_on_toggle: bool,
    /// Play a chime when a voice chat starts or ends.
    pub call_sounds: bool,
    /// Voice transmission threshold.
    pub threshold: Threshold,
    /// Threshold used by [`Threshold::Custom`], in dBFS.
    pub custom_threshold_db: f32,
    /// How long the gate stays open after the level drops below the threshold.
    pub gate_hold_ms: u32,
    /// Receive jitter buffer prefill.
    pub jitter_ms: u32,
    /// Local UDP port. Changing it requires restarting the engine.
    pub listen_port: u16,
    /// Friend list.
    pub friends: Vec<Friend>,
    /// [`Friend::addr`] of the last voice chat, offered first for the next one.
    pub last_call: Option<String>,
    /// Fetch previews for links in chat messages. Fetching contacts the linked
    /// site, which can see your IP address.
    pub link_previews: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            display_name: std::env::var("USERNAME").unwrap_or_else(|_| "User".into()),
            language: Language::English,
            input_device: None,
            output_device: None,
            input_gain: 1.0,
            output_gain: 1.0,
            auto_volume: true,
            voice_enhance: true,
            echo_cancel: true,
            mode: TransmitMode::OpenMic,
            mute_toggle_key: None,
            ptt_key: None,
            beep_on_toggle: true,
            call_sounds: true,
            threshold: Threshold::Off,
            custom_threshold_db: -40.0,
            gate_hold_ms: 300,
            jitter_ms: 60,
            listen_port: DEFAULT_PORT,
            friends: Vec::new(),
            last_call: None,
            link_previews: true,
        }
    }
}

impl Settings {
    /// Effective gate threshold in dBFS, `None` when the gate is off.
    pub fn threshold_db(&self) -> Option<f32> {
        match self.threshold {
            Threshold::Off => None,
            Threshold::Medium => Some(-45.0),
            Threshold::High => Some(-30.0),
            Threshold::Custom => Some(self.custom_threshold_db),
        }
    }

    /// `%APPDATA%\audio_turbo\settings.json`.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        base.join("audio_turbo").join("settings.json")
    }

    /// Loads settings, falling back to defaults when the file is missing or
    /// invalid.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Saves settings atomically (write to a temporary file, then rename).
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip_and_partial_load() {
        let s = Settings {
            language: Language::Japanese,
            ..Default::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""language":"ja""#));
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
        // Unknown / missing fields fall back to defaults.
        let partial: Settings = serde_json::from_str(r#"{"output_gain":1.5}"#).unwrap();
        assert_eq!(partial.output_gain, 1.5);
        assert_eq!(partial.language, Language::English);
        // Friends saved before encryption have no key.
        let old: Settings =
            serde_json::from_str(r#"{"friends":[{"name":"a","addr":"10.0.0.1"}]}"#).unwrap();
        assert_eq!(old.friends[0].public_key, "");
        assert_eq!(old.friends[0].key(), None);
    }
}
