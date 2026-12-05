//! ユーザー設定（%APPDATA%\audio_turbo\settings.json に保存）。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// ボイス伝達タイプ（Steam と同じ 3 種）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TransmitMode {
    /// マイクを開く（常時送信。ホットキーでミュート切替）
    #[default]
    OpenMic,
    /// プッシュトゥトーク（キー押下中のみ送信）
    PushToTalk,
    /// プッシュトゥミュート（キー押下中のみミュート）
    PushToMute,
}

/// 音声伝達しきい値。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Threshold {
    #[default]
    Off,
    Medium,
    High,
    /// 詳細オプションで指定した dBFS 値を使う
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friend {
    pub name: String,
    /// "IP:ポート" 形式（例: 100.64.0.2:47015）
    pub addr: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub display_name: String,
    /// None = Windows の既定デバイスに追従
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// 線形ゲイン（1.0 = 100%）。範囲 0.0..=2.0
    pub input_gain: f32,
    pub output_gain: f32,
    pub mode: TransmitMode,
    /// 仮想キーコード（VK_*）
    pub mute_toggle_key: Option<u32>,
    pub ptt_key: Option<u32>,
    pub beep_on_toggle: bool,
    pub threshold: Threshold,
    pub custom_threshold_db: f32,
    /// しきい値を下回ってからゲートを閉じるまでの保持時間
    pub gate_hold_ms: u32,
    /// 受信側ジッタバッファの事前充填量
    pub jitter_ms: u32,
    pub listen_port: u16,
    pub friends: Vec<Friend>,
}

pub const DEFAULT_PORT: u16 = 47015;

impl Default for Settings {
    fn default() -> Self {
        Self {
            display_name: std::env::var("USERNAME").unwrap_or_else(|_| "User".into()),
            input_device: None,
            output_device: None,
            input_gain: 1.0,
            output_gain: 1.0,
            mode: TransmitMode::OpenMic,
            mute_toggle_key: None,
            ptt_key: None,
            beep_on_toggle: true,
            threshold: Threshold::Off,
            custom_threshold_db: -40.0,
            gate_hold_ms: 300,
            jitter_ms: 60,
            listen_port: DEFAULT_PORT,
            friends: Vec::new(),
        }
    }
}

impl Settings {
    /// しきい値（dBFS）。Off は None。
    pub fn threshold_db(&self) -> Option<f32> {
        match self.threshold {
            Threshold::Off => None,
            Threshold::Medium => Some(-45.0),
            Threshold::High => Some(-30.0),
            Threshold::Custom => Some(self.custom_threshold_db),
        }
    }

    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("audio_turbo").join("settings.json")
    }

    /// 読込失敗時は既定値。
    pub fn load(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}
