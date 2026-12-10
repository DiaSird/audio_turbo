//! Opening cpal capture/render streams and their real-time callbacks.

use super::thread::{AudioThread, InputSide, OutputSide};
use audio_turbo_dsp::{Resampler, WIRE_RATE};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Producer, Split};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl AudioThread {
    pub(super) fn ensure_streams(&mut self) {
        let mut err = None;
        if self.input.is_none() {
            match self.open_input() {
                Ok(i) => self.input = Some(i),
                Err(e) => {
                    self.shared.devices.lock().active_input = None;
                    err = Some(format!("input device: {e}"));
                }
            }
        }
        if self.output.is_none() {
            match self.open_output() {
                Ok(o) => self.output = Some(o),
                Err(e) => {
                    self.shared.devices.lock().active_output = None;
                    err = Some(format!("output device: {e}"));
                }
            }
        }
        self.shared.devices.lock().last_error = err;
    }

    fn error_callback(&self) -> impl FnMut(cpal::Error) + Send + 'static {
        let broken = Arc::clone(&self.broken);
        move |e: cpal::Error| {
            if stream_error_is_fatal(e.kind()) {
                broken.store(true, Ordering::Relaxed);
            }
        }
    }

    fn open_input(&self) -> anyhow::Result<InputSide> {
        let dev = self
            .find_device(&self.want_input, true)
            .ok_or_else(|| anyhow::anyhow!("not found"))?;
        let cfg = dev.default_input_config()?;
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let (prod, cons) = HeapRb::<f32>::new(rate as usize).split(); // one second
        let stream_cfg = cfg.config();
        let errf = self.error_callback();
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::I16 => build_input::<i16>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::I32 => build_input::<i32>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::U16 => build_input::<u16>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::U8 => build_input::<u8>(&dev, stream_cfg, channels, prod, errf)?,
            f => anyhow::bail!("unsupported sample format {f:?}"),
        };
        stream.play()?;
        let name = dev
            .description()
            .map_or_else(|_| dev.to_string(), |d| d.name().to_string());
        self.shared.devices.lock().active_input = Some(name);
        Ok(InputSide {
            _stream: Some(stream),
            cons,
            resampler: Resampler::new(rate, WIRE_RATE),
            device_id: dev.id().ok().map(|i| i.to_string()),
        })
    }

    fn open_output(&self) -> anyhow::Result<OutputSide> {
        let dev = self
            .find_device(&self.want_output, false)
            .ok_or_else(|| anyhow::anyhow!("not found"))?;
        let cfg = dev.default_output_config()?;
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let (prod, cons) = HeapRb::<f32>::new(rate as usize).split();
        let stream_cfg = cfg.config();
        let errf = self.error_callback();
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => build_output::<f32>(&dev, stream_cfg, channels, cons, errf)?,
            SampleFormat::I16 => build_output::<i16>(&dev, stream_cfg, channels, cons, errf)?,
            SampleFormat::I32 => build_output::<i32>(&dev, stream_cfg, channels, cons, errf)?,
            SampleFormat::U16 => build_output::<u16>(&dev, stream_cfg, channels, cons, errf)?,
            SampleFormat::U8 => build_output::<u8>(&dev, stream_cfg, channels, cons, errf)?,
            f => anyhow::bail!("unsupported sample format {f:?}"),
        };
        stream.play()?;
        let name = dev
            .description()
            .map_or_else(|_| dev.to_string(), |d| d.name().to_string());
        self.shared.devices.lock().active_output = Some(name);
        Ok(OutputSide {
            _stream: Some(stream),
            prod,
            resampler: Resampler::new(WIRE_RATE, rate),
            rate,
            device_id: dev.id().ok().map(|i| i.to_string()),
        })
    }
}

/// Whether a stream error requires rebuilding the streams.
///
/// Reopening on non-fatal reports is harmful: WASAPI reports an `Xrun` right
/// after a stream starts (and on any glitch), so treating it as fatal tore
/// down and reopened both streams over and over, and almost no voice was ever
/// captured or played.
/// * `DeviceChanged`: cpal already re-routed the stream.
/// * `Xrun`: a buffer under/overrun; the stream keeps running.
/// * `RealtimeDenied`: audio still plays, just without real-time priority.
fn stream_error_is_fatal(kind: cpal::ErrorKind) -> bool {
    !matches!(
        kind,
        cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
    )
}

fn build_input<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    channels: usize,
    mut prod: ringbuf::HeapProd<f32>,
    err: impl FnMut(cpal::Error) + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let inv = 1.0 / channels as f32;
    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            // Downmix to mono. Overflow is dropped instead of blocking.
            for frame in data.chunks_exact(channels) {
                let s: f32 = frame.iter().map(|x| x.to_sample::<f32>()).sum::<f32>() * inv;
                let _ = prod.try_push(s);
            }
        },
        err,
        None,
    )?;
    Ok(stream)
}

fn build_output<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    channels: usize,
    mut cons: ringbuf::HeapCons<f32>,
    err: impl FnMut(cpal::Error) + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            // Output gain and limiting happen on the audio thread.
            for frame in data.chunks_exact_mut(channels) {
                let s = cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0);
                let v = T::from_sample(s);
                for o in frame.iter_mut() {
                    *o = v;
                }
            }
        },
        err,
        None,
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fatal_stream_errors_rebuild_streams() {
        use cpal::ErrorKind as K;
        for k in [K::Xrun, K::RealtimeDenied, K::DeviceChanged] {
            assert!(!stream_error_is_fatal(k), "{k:?}");
        }
        for k in [K::DeviceNotAvailable, K::StreamInvalidated, K::BackendError] {
            assert!(stream_error_is_fatal(k), "{k:?}");
        }
    }
}
