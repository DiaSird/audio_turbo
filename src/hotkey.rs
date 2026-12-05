//! Global hotkey that works while the window is not focused.
//!
//! `GetAsyncKeyState` is polled every 10 ms on a dedicated thread. Polling
//! (instead of a low-level keyboard hook) never swallows keys, so the same key
//! keeps working in games and meeting apps.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// Hotkey state shared with the audio thread and the UI.
///
/// A key code of 0 means "unassigned".
#[derive(Default)]
pub struct HotkeyState {
    /// Watched virtual-key code.
    pub watch_key: AtomicU32,
    /// Whether the watched key is held down.
    pub down: AtomicBool,
    /// Number of press edges (used to toggle mute).
    pub press_count: AtomicU32,
    /// Waiting for the user to press a key to bind.
    pub capturing: AtomicBool,
    /// Captured key ([`CAPTURE_CANCELLED`] when Esc was pressed).
    pub captured: AtomicU32,
}

/// Value of [`HotkeyState::captured`] when key capture was cancelled.
pub const CAPTURE_CANCELLED: u32 = u32::MAX;

#[cfg(windows)]
fn is_down(vk: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: takes a plain integer and has no side effects.
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

#[cfg(not(windows))]
fn is_down(_vk: u32) -> bool {
    false
}

/// Spawns the polling thread; it exits when `stop` becomes true.
pub fn spawn(state: Arc<HotkeyState>, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("hotkey".into())
        .spawn(move || {
            let mut was_down = false;
            let mut capture_armed = false;
            while !stop.load(Ordering::Relaxed) {
                if state.capturing.load(Ordering::Relaxed) {
                    // Wait until every key is released, so the mouse click on the
                    // "bind" button itself is not captured.
                    let pressed =
                        (0x03..0xFF).find(|&vk| is_down(vk) && !matches!(vk, 0x10..=0x12));
                    if !capture_armed {
                        capture_armed = pressed.is_none() && !is_down(0x01);
                    } else if let Some(vk) = pressed {
                        let v = if vk == 0x1B { CAPTURE_CANCELLED } else { vk };
                        state.captured.store(v, Ordering::Relaxed);
                        state.capturing.store(false, Ordering::Relaxed);
                        capture_armed = false;
                        was_down = true; // do not treat the binding press as a toggle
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

/// Display name of a virtual-key code.
pub fn key_name(vk: u32) -> String {
    match vk {
        0x04 => "Mouse 3".into(),
        0x05 => "Mouse 4".into(),
        0x06 => "Mouse 5".into(),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x14 => "CapsLock".into(),
        0x1C => "Convert".into(),
        0x1D => "NonConvert".into(),
        0x20 => "Space".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x90 => "NumLock".into(),
        0x91 => "ScrollLock".into(),
        0xA0 => "LShift".into(),
        0xA1 => "RShift".into(),
        0xA2 => "LCtrl".into(),
        0xA3 => "RCtrl".into(),
        0xA4 => "LAlt".into(),
        0xA5 => "RAlt".into(),
        0xC0 => "@".into(),
        0xF3 | 0xF4 => "Hankaku/Zenkaku".into(),
        _ => format!("VK 0x{vk:02X}"),
    }
}
