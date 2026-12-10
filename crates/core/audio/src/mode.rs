//! How the user decides when their microphone is live.

use serde::{Deserialize, Serialize};

/// Voice transmission type (the same three choices as Steam).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TransmitMode {
    /// Always transmit; the hotkey toggles mute.
    #[default]
    OpenMic,
    /// Transmit only while the hotkey is held.
    PushToTalk,
    /// Transmit unless the hotkey is held.
    PushToMute,
}
