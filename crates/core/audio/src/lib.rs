//! Audio thread: capture, playback, device detection and mixing.
//!
//! * Streams are opened in WASAPI shared mode (the `cpal` default), so other
//!   applications such as Zoom or Teams can use the same microphone and
//!   speakers concurrently.
//! * `cpal::Stream` is `!Send`, so all streams are owned by one dedicated
//!   thread that is controlled through a command channel ([`AudioCmd`]).
//! * The `cpal` callbacks never lock or allocate; they only touch lock-free
//!   SPSC ring buffers and atomics.
//! * The device list and the Windows default devices are polled periodically.
//!   Streams are rebuilt automatically when a device is unplugged or the
//!   default device changes.

mod capture;
mod chain;
mod devices;
pub mod hotkey;
mod mode;
mod pipeline;
mod playback;
mod shared;
mod streams;
mod thread;
mod virtual_io;

pub use devices::{DeviceInfo, DeviceKind, DeviceList};
pub use mode::TransmitMode;
pub use shared::{AtomicF32, Shared};
pub use virtual_io::{VirtualMic, VirtualSpeaker, spawn_virtual};

use crossbeam_channel::{Receiver, Sender};
use std::sync::Arc;
use thread::AudioThread;

/// Commands accepted by the audio thread.
pub enum AudioCmd {
    /// Switch the capture device. `None` follows the Windows default.
    SetInputDevice(Option<String>),
    /// Switch the render device. `None` follows the Windows default.
    SetOutputDevice(Option<String>),
    /// Close all streams and exit the thread.
    Shutdown,
}

/// Sink for outgoing voice frames (implemented by the network layer).
pub type VoiceTx = Sender<Vec<i16>>;

/// Spawns the audio thread.
///
/// # Errors
///
/// Fails when the OS cannot create the thread.
///
/// `input` / `output` are the initially selected device ids (`None` = Windows
/// default).
pub fn spawn(
    shared: Arc<Shared>,
    cmd_rx: Receiver<AudioCmd>,
    voice_tx: VoiceTx,
    input: Option<String>,
    output: Option<String>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || AudioThread::new(shared, voice_tx, input, output).run(cmd_rx))
}
