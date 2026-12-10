//! Global hotkey that works while the window is not focused.
//!
//! The keyboard and mouse state is polled every 10 ms on a dedicated thread.
//! Polling (instead of a low-level keyboard hook) never swallows keys, so the
//! same key keeps working in games and meeting apps.

mod keys;

pub use keys::key_name;

use device_query::{DeviceQuery, DeviceState};
use keys::{VK_ESCAPE, VK_LBUTTON};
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

/// How often the keyboard and mouse are polled.
const POLL: Duration = Duration::from_millis(10);

/// Spawns the polling thread; it exits when `stop` becomes true.
///
/// # Errors
///
/// Fails when the OS cannot create the thread.
pub fn spawn(
    state: Arc<HotkeyState>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("hotkey".into())
        .spawn(move || Poller::default().run(&state, &stop))
}

/// Edge detection and key-capture state of the polling thread.
#[derive(Default)]
struct Poller {
    device: DeviceState,
    was_down: bool,
    /// Key capture waits until everything is released first, so the mouse
    /// click on the "bind" button itself is not captured.
    capture_armed: bool,
}

impl Poller {
    fn run(&mut self, state: &HotkeyState, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) {
            let pressed = self.pressed();
            if state.capturing.load(Ordering::Relaxed) {
                self.capture(state, &pressed);
            } else {
                self.watch(state, &pressed);
            }
            std::thread::sleep(POLL);
        }
    }

    /// Virtual-key codes of every key and mouse button held right now.
    fn pressed(&self) -> Vec<u32> {
        let mouse = self.device.get_mouse();
        let keys = self.device.get_keys();
        keys.iter()
            .filter_map(keys::vk_of)
            .chain(keys::pressed_mouse_vks(&mouse))
            .collect()
    }

    fn capture(&mut self, state: &HotkeyState, pressed: &[u32]) {
        if !self.capture_armed {
            self.capture_armed = pressed.is_empty();
            return;
        }
        let Some(&vk) = pressed.iter().find(|&&vk| vk != VK_LBUTTON) else {
            return;
        };
        let result = if vk == VK_ESCAPE {
            CAPTURE_CANCELLED
        } else {
            vk
        };
        state.captured.store(result, Ordering::Relaxed);
        state.capturing.store(false, Ordering::Relaxed);
        self.capture_armed = false;
        // Do not treat the binding press as a toggle.
        self.was_down = true;
    }

    fn watch(&mut self, state: &HotkeyState, pressed: &[u32]) {
        let vk = state.watch_key.load(Ordering::Relaxed);
        let down = vk != 0 && pressed.contains(&vk);
        if down && !self.was_down {
            state.press_count.fetch_add(1, Ordering::Relaxed);
        }
        state.down.store(down, Ordering::Relaxed);
        self.was_down = down;
    }
}
