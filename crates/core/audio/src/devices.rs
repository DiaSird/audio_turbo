//! Audio endpoint discovery: the device list shown in the settings and
//! reopening streams when devices come and go.

use super::thread::AudioThread;
use cpal::traits::{DeviceTrait, HostTrait};

/// Form factor of an audio endpoint, as reported by Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// Built-in or external speakers.
    Speaker,
    /// Headphones without a microphone.
    Headphones,
    /// Headset (headphones with a microphone), earpiece or handset.
    Headset,
    /// Stand-alone microphone.
    Microphone,
    /// Anything else (digital output, line in/out, unknown, ...).
    Other,
}

impl DeviceKind {
    /// Stable identifier, suitable as a translation key suffix.
    pub fn key(self) -> &'static str {
        match self {
            Self::Speaker => "speaker",
            Self::Headphones => "headphones",
            Self::Headset => "headset",
            Self::Microphone => "microphone",
            Self::Other => "other",
        }
    }
}

/// One detected audio endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// `cpal` device id string. Store this in [`Settings`](crate::Settings) to
    /// select the device.
    pub id: String,
    /// Human readable name, e.g. "Headset (Jabra Evolve2 65)".
    pub name: String,
    /// Detected form factor.
    pub kind: DeviceKind,
    /// Whether this is the current Windows default device.
    pub is_default: bool,
}

/// Snapshot of the detected devices and the currently opened streams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceList {
    /// Capture devices.
    pub inputs: Vec<DeviceInfo>,
    /// Render devices.
    pub outputs: Vec<DeviceInfo>,
    /// Name of the capture device that is actually open.
    pub active_input: Option<String>,
    /// Name of the render device that is actually open.
    pub active_output: Option<String>,
    /// Last error while opening a stream, if any.
    pub last_error: Option<String>,
}

impl AudioThread {
    /// Refreshes the device list and drops streams whose device disappeared or
    /// whose default changed while following the default.
    pub(super) fn poll_devices(&mut self) {
        let default_in = self
            .host
            .default_input_device()
            .and_then(|d| d.id().ok())
            .map(|i| i.to_string());
        let default_out = self
            .host
            .default_output_device()
            .and_then(|d| d.id().ok())
            .map(|i| i.to_string());
        let collect = |devs: Option<Vec<cpal::Device>>,
                       default: &Option<String>,
                       is_input: bool|
         -> Vec<DeviceInfo> {
            devs.unwrap_or_default()
                .into_iter()
                .filter_map(|d| {
                    let id = d.id().ok()?.to_string();
                    let desc = d.description().ok();
                    let name = desc
                        .as_ref()
                        .map_or_else(|| d.to_string(), |x| x.name().to_string());
                    let kind = match desc.map(|x| x.device_type()) {
                        Some(cpal::DeviceType::Speaker) => DeviceKind::Speaker,
                        Some(cpal::DeviceType::Headphones) => DeviceKind::Headphones,
                        Some(
                            cpal::DeviceType::Headset
                            | cpal::DeviceType::Earpiece
                            | cpal::DeviceType::Handset,
                        ) => DeviceKind::Headset,
                        Some(cpal::DeviceType::Microphone) => DeviceKind::Microphone,
                        _ if is_input => DeviceKind::Microphone,
                        _ => DeviceKind::Other,
                    };
                    Some(DeviceInfo {
                        is_default: default.as_ref() == Some(&id),
                        id,
                        name,
                        kind,
                    })
                })
                .collect()
        };
        let inputs = collect(
            self.host.input_devices().ok().map(|i| i.collect()),
            &default_in,
            true,
        );
        let outputs = collect(
            self.host.output_devices().ok().map(|i| i.collect()),
            &default_out,
            false,
        );

        // Following the default device: reopen when the default changed.
        if let Some(inp) = &self.input
            && self.want_input.is_none()
            && inp.device_id != default_in
        {
            self.input = None;
        }
        if let Some(out) = &self.output
            && self.want_output.is_none()
            && out.device_id != default_out
        {
            self.output = None;
        }
        // Explicitly selected device was unplugged: reopen (falls back to default).
        if let Some(id) = &self.want_input
            && !inputs.iter().any(|d| &d.id == id)
        {
            self.input = None;
        }
        if let Some(id) = &self.want_output
            && !outputs.iter().any(|d| &d.id == id)
        {
            self.output = None;
        }

        let mut list = self.shared.devices.lock();
        list.inputs = inputs;
        list.outputs = outputs;
    }

    pub(super) fn find_device(&self, want: &Option<String>, input: bool) -> Option<cpal::Device> {
        if let Some(id) = want
            && let Ok(id) = id.parse::<cpal::DeviceId>()
            && let Some(d) = self.host.device_by_id(&id)
        {
            return Some(d);
        }
        if input {
            self.host.default_input_device()
        } else {
            self.host.default_output_device()
        }
    }
}
