//! Windows virtual-key codes (the format stored in the settings) and their
//! mapping to the key names reported by `device_query`.

use device_query::{Keycode, MouseState};

/// Virtual-key code of the Esc key (cancels key capture).
pub const VK_ESCAPE: u32 = 0x1B;
/// Virtual-key code of the left mouse button.
pub const VK_LBUTTON: u32 = 0x01;

/// Mouse buttons as `(device_query button index, virtual-key code, name)`.
const MOUSE: [(usize, u32, &str); 5] = [
    (1, VK_LBUTTON, "Mouse 1"),
    (2, 0x02, "Mouse 2"),
    (3, 0x04, "Mouse 3"),
    (4, 0x05, "Mouse 4"),
    (5, 0x06, "Mouse 5"),
];

/// Keys that have a fixed virtual-key code (letters, digits, F-keys and the
/// numeric keypad are computed in [`vk_of`]).
const NAMED: [(Keycode, u32); 41] = [
    (Keycode::Backspace, 0x08),
    (Keycode::Tab, 0x09),
    (Keycode::Enter, 0x0D),
    (Keycode::CapsLock, 0x14),
    (Keycode::Escape, VK_ESCAPE),
    (Keycode::Space, 0x20),
    (Keycode::PageUp, 0x21),
    (Keycode::PageDown, 0x22),
    (Keycode::End, 0x23),
    (Keycode::Home, 0x24),
    (Keycode::Left, 0x25),
    (Keycode::Up, 0x26),
    (Keycode::Right, 0x27),
    (Keycode::Down, 0x28),
    (Keycode::Insert, 0x2D),
    (Keycode::Delete, 0x2E),
    (Keycode::LMeta, 0x5B),
    (Keycode::RMeta, 0x5C),
    (Keycode::NumpadMultiply, 0x6A),
    (Keycode::NumpadAdd, 0x6B),
    (Keycode::NumpadSubtract, 0x6D),
    (Keycode::NumpadDecimal, 0x6E),
    (Keycode::NumpadDivide, 0x6F),
    (Keycode::NumpadEquals, 0x92),
    (Keycode::LShift, 0xA0),
    (Keycode::RShift, 0xA1),
    (Keycode::LControl, 0xA2),
    (Keycode::RControl, 0xA3),
    (Keycode::LAlt, 0xA4),
    (Keycode::RAlt, 0xA5),
    (Keycode::Semicolon, 0xBA),
    (Keycode::Equal, 0xBB),
    (Keycode::Comma, 0xBC),
    (Keycode::Minus, 0xBD),
    (Keycode::Dot, 0xBE),
    (Keycode::Slash, 0xBF),
    (Keycode::Grave, 0xC0),
    (Keycode::LeftBracket, 0xDB),
    (Keycode::BackSlash, 0xDC),
    (Keycode::RightBracket, 0xDD),
    (Keycode::Apostrophe, 0xDE),
];

/// Keys whose virtual-key code follows from their position in a run.
const RUNS: [(&[Keycode], u32); 4] = [
    (
        &[
            Keycode::Key0,
            Keycode::Key1,
            Keycode::Key2,
            Keycode::Key3,
            Keycode::Key4,
            Keycode::Key5,
            Keycode::Key6,
            Keycode::Key7,
            Keycode::Key8,
            Keycode::Key9,
        ],
        0x30,
    ),
    (
        &[
            Keycode::A,
            Keycode::B,
            Keycode::C,
            Keycode::D,
            Keycode::E,
            Keycode::F,
            Keycode::G,
            Keycode::H,
            Keycode::I,
            Keycode::J,
            Keycode::K,
            Keycode::L,
            Keycode::M,
            Keycode::N,
            Keycode::O,
            Keycode::P,
            Keycode::Q,
            Keycode::R,
            Keycode::S,
            Keycode::T,
            Keycode::U,
            Keycode::V,
            Keycode::W,
            Keycode::X,
            Keycode::Y,
            Keycode::Z,
        ],
        0x41,
    ),
    (
        &[
            Keycode::Numpad0,
            Keycode::Numpad1,
            Keycode::Numpad2,
            Keycode::Numpad3,
            Keycode::Numpad4,
            Keycode::Numpad5,
            Keycode::Numpad6,
            Keycode::Numpad7,
            Keycode::Numpad8,
            Keycode::Numpad9,
        ],
        0x60,
    ),
    (
        &[
            Keycode::F1,
            Keycode::F2,
            Keycode::F3,
            Keycode::F4,
            Keycode::F5,
            Keycode::F6,
            Keycode::F7,
            Keycode::F8,
            Keycode::F9,
            Keycode::F10,
            Keycode::F11,
            Keycode::F12,
            Keycode::F13,
            Keycode::F14,
            Keycode::F15,
            Keycode::F16,
            Keycode::F17,
            Keycode::F18,
            Keycode::F19,
            Keycode::F20,
        ],
        0x70,
    ),
];

/// Virtual-key code of a keyboard key, if it has one we know.
pub fn vk_of(key: &Keycode) -> Option<u32> {
    if let Some((_, vk)) = NAMED.iter().find(|(k, _)| k == key) {
        return Some(*vk);
    }
    RUNS.iter().find_map(|(run, first)| {
        let pos = run.iter().position(|k| k == key)?;
        u32::try_from(pos).ok().map(|p| first + p)
    })
}

/// Keyboard key of a virtual-key code (inverse of [`vk_of`]).
fn keycode_of(vk: u32) -> Option<Keycode> {
    if let Some((k, _)) = NAMED.iter().find(|(_, v)| *v == vk) {
        return Some(*k);
    }
    RUNS.iter().find_map(|(run, first)| {
        let pos = usize::try_from(vk.checked_sub(*first)?).ok()?;
        run.get(pos).copied()
    })
}

/// Virtual-key codes of the mouse buttons held in `mouse`.
pub fn pressed_mouse_vks(mouse: &MouseState) -> impl Iterator<Item = u32> + '_ {
    MOUSE.iter().filter_map(|&(button, vk, _)| {
        mouse
            .button_pressed
            .get(button)
            .copied()
            .unwrap_or(false)
            .then_some(vk)
    })
}

/// Display name of a virtual-key code.
pub fn key_name(vk: u32) -> String {
    if let Some((_, _, name)) = MOUSE.iter().find(|(_, v, _)| *v == vk) {
        return (*name).to_owned();
    }
    keycode_of(vk).map_or_else(|| format!("VK 0x{vk:02X}"), |k| k.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_key_roundtrips() {
        for vk in 0..=0xFF {
            if let Some(k) = keycode_of(vk) {
                assert_eq!(vk_of(&k), Some(vk), "{k:?}");
            }
        }
        assert_eq!(vk_of(&Keycode::F13), Some(0x7C));
        assert_eq!(key_name(0x05), "Mouse 4");
        assert_eq!(key_name(0x41), "A");
    }
}
