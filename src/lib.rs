//! audio_turbo — IP 直結のボイスチャット / メッセージ用ライブラリ。
//!
//! WASAPI 共有モードで動作するため、Zoom・Teams・Discord などの会議アプリと
//! 同じマイク・スピーカーを同時に使える。音量調整はアプリ内ゲインで行い、
//! Windows のシステム音量（他アプリに影響する）は変更しない。
//!
//! ```no_run
//! use audio_turbo::{Engine, Settings, net::resolve};
//! let settings = Settings::default();
//! let (mut engine, events) = Engine::start(&settings).unwrap();
//! let peer = resolve("100.64.0.2:47015").unwrap();
//! engine.start_call(peer).unwrap();
//! // 設定変更は即時反映
//! let mut s = settings.clone();
//! s.output_gain = 1.5;
//! engine.apply(&s);
//! for ev in events.iter() { println!("{ev:?}"); }
//! ```

pub mod audio;
pub mod dsp;
pub mod engine;
pub mod hotkey;
pub mod jitter;
pub mod net;
pub mod protocol;
pub mod settings;

pub use engine::Engine;
pub use net::{CallState, NetEvent};
pub use settings::{Friend, Settings, Threshold, TransmitMode};
