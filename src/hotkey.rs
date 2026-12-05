//! グローバルホットキー（ウィンドウ非アクティブでも動作）。
//! GetAsyncKeyState を 10ms 周期でポーリングする。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// 0 = 未割当
#[derive(Default)]
pub struct HotkeyState {
    /// 監視対象キー（VK コード）
    pub watch_key: AtomicU32,
    /// 監視キーが押下中か
    pub down: AtomicBool,
    /// 押下エッジ回数（ミュート切替用カウンタ）
    pub press_count: AtomicU32,
    /// キー割当待ち中
    pub capturing: AtomicBool,
    /// 割当結果（u32::MAX = キャンセル）
    pub captured: AtomicU32,
}

pub const CAPTURE_CANCELLED: u32 = u32::MAX;

#[cfg(windows)]
fn is_down(vk: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: 引数は整数のみ。副作用なし。
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

#[cfg(not(windows))]
fn is_down(_vk: u32) -> bool {
    false
}

pub fn spawn(state: Arc<HotkeyState>, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("hotkey".into())
        .spawn(move || {
            let mut was_down = false;
            let mut capture_armed = false;
            while !stop.load(Ordering::Relaxed) {
                if state.capturing.load(Ordering::Relaxed) {
                    // 割当ボタンをクリックした左ボタンを拾わないよう、全キー離されるまで待つ
                    let pressed = (0x03..0xFF).find(|&vk| is_down(vk) && !matches!(vk, 0x10 | 0x11 | 0x12));
                    if !capture_armed {
                        capture_armed = pressed.is_none() && !is_down(0x01);
                    } else if let Some(vk) = pressed {
                        let v = if vk == 0x1B { CAPTURE_CANCELLED } else { vk };
                        state.captured.store(v, Ordering::Relaxed);
                        state.capturing.store(false, Ordering::Relaxed);
                        capture_armed = false;
                        was_down = true; // 割当直後の押下をトグル扱いしない
                    }
                } else {
                    let vk = state.watch_key.load(Ordering::Relaxed);
                    let down = vk != 0 && is_down(vk);
                    if down && !was_down {
                        state.press_count.fetch_add(1, Ordering::Relaxed);
                    }
                    state.down.store(down, Ordering::Relaxed);
                    was_down = down;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
        .expect("spawn hotkey thread")
}

/// VK コードの表示名。
pub fn key_name(vk: u32) -> String {
    match vk {
        0x04 => "マウス中".into(),
        0x05 => "マウス4".into(),
        0x06 => "マウス5".into(),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x14 => "CapsLock".into(),
        0x1C => "変換".into(),
        0x1D => "無変換".into(),
        0x20 => "Space".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x90 => "NumLock".into(),
        0x91 => "ScrollLock".into(),
        0xA0 => "左Shift".into(),
        0xA1 => "右Shift".into(),
        0xA2 => "左Ctrl".into(),
        0xA3 => "右Ctrl".into(),
        0xA4 => "左Alt".into(),
        0xA5 => "右Alt".into(),
        0xC0 => "@".into(),
        0xF3 | 0xF4 => "半角/全角".into(),
        _ => format!("VK 0x{vk:02X}"),
    }
}
