//! Images and link previews for the chat.
//!
//! Everything slow (decoding, encoding, HTTP) runs on short-lived worker
//! threads that report back through a channel as [`Job`]s; the UI thread only
//! turns the finished pixels into textures.

use audio_turbo_core::protocol::packet::MAX_IMAGE_BYTES;
use crossbeam_channel::Sender;
use eframe::egui::ColorImage;
use image::{DynamicImage, ImageFormat};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Longest side of images shown in the chat (and kept as textures).
const DISPLAY_MAX: u32 = 1600;
/// Longest side of re-encoded outgoing images.
const SEND_MAX: u32 = 2048;
/// Files up to this size in a widely supported format are sent unchanged.
const PASSTHROUGH_MAX: usize = 2 * 1024 * 1024;
/// JPEG quality for re-encoded images.
const JPEG_QUALITY: u8 = 85;
/// Link preview: maximum HTML read.
const HTML_LIMIT: u64 = 512 * 1024;
/// Link preview: maximum image download.
const PREVIEW_IMAGE_LIMIT: u64 = 8 * 1024 * 1024;
/// Link preview: longest side of the thumbnail.
const PREVIEW_MAX: u32 = 480;
/// Link preview: whole request timeout.
const HTTP_TIMEOUT: Duration = Duration::from_secs(8);

/// Result of a background job.
pub enum Job {
    /// An image is ready to be sent to the chat `key`.
    Outgoing {
        /// Chat key ([`audio_turbo_core::Friend::addr`]).
        key: String,
        /// Encoded bytes to transmit.
        data: Vec<u8>,
        /// Pixels for display.
        image: ColorImage,
    },
    /// A received image was decoded.
    Incoming {
        /// Chat key.
        key: String,
        /// Sender display name.
        name: String,
        /// Encoded bytes (kept for "Save image").
        data: Vec<u8>,
        /// Pixels for display.
        image: ColorImage,
    },
    /// Preparing or decoding an image failed.
    Failed {
        /// Chat key.
        key: String,
        /// Human readable reason.
        error: String,
    },
    /// A link preview finished (`None` = nothing to show).
    Preview {
        /// The URL as it appears in the message.
        url: String,
        /// Fetched preview.
        preview: Option<LinkPreview>,
    },
}

/// Where an outgoing image comes from.
pub enum Source {
    /// A file (attach button or drag and drop).
    File(PathBuf),
    /// Pixels from the clipboard.
    Pixels(Arc<ColorImage>),
}

/// Metadata and thumbnail of a web page, or a directly linked image.
pub struct LinkPreview {
    /// Site name (`og:site_name`, falling back to the host).
    pub site: String,
    /// Page title.
    pub title: Option<String>,
    /// Page description.
    pub description: Option<String>,
    /// Thumbnail (`og:image`) or the linked image itself.
    pub image: Option<ColorImage>,
    /// The URL points straight at an image.
    pub is_image: bool,
}

/// Prepares an outgoing image on a worker thread.
pub fn prepare_outgoing(tx: Sender<Job>, key: String, source: Source) {
    std::thread::spawn(move || {
        let job = match encode_outgoing(source) {
            Ok((data, image)) => Job::Outgoing { key, data, image },
            Err(e) => Job::Failed {
                key,
                error: e.to_string(),
            },
        };
        let _ = tx.send(job);
    });
}

/// Decodes a received image on a worker thread.
pub fn decode_incoming(tx: Sender<Job>, key: String, name: String, data: Vec<u8>) {
    std::thread::spawn(move || {
        let job = match image::load_from_memory(&data) {
            Ok(img) => Job::Incoming {
                key,
                name,
                image: to_color_image(&img, DISPLAY_MAX),
                data,
            },
            Err(e) => Job::Failed {
                key,
                error: e.to_string(),
            },
        };
        let _ = tx.send(job);
    });
}

/// Fetches a link preview on a worker thread.
pub fn fetch_preview(tx: Sender<Job>, url: String) {
    std::thread::spawn(move || {
        let preview = link_preview(&url).ok().flatten();
        let _ = tx.send(Job::Preview { url, preview });
    });
}

fn to_color_image(img: &DynamicImage, max: u32) -> ColorImage {
    let img = if img.width() > max || img.height() > max {
        img.thumbnail(max, max)
    } else {
        img.clone()
    };
    let rgba = img.to_rgba8();
    ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    )
}

fn encode_outgoing(source: Source) -> anyhow::Result<(Vec<u8>, ColorImage)> {
    let (original, img) = match source {
        Source::File(path) => {
            let bytes = std::fs::read(&path)?;
            let img = image::load_from_memory(&bytes)?;
            (Some(bytes), img)
        }
        Source::Pixels(pixels) => {
            let [w, h] = pixels.resolution();
            let raw: Vec<u8> = pixels
                .pixels()
                .iter()
                .flat_map(|c| c.to_srgba_unmultiplied())
                .collect();
            let buf = image::RgbaImage::from_raw(w as u32, h as u32, raw)
                .ok_or_else(|| anyhow::anyhow!("invalid clipboard image"))?;
            (None, DynamicImage::ImageRgba8(buf))
        }
    };
    let display = to_color_image(&img, DISPLAY_MAX);

    // Small files in a format every peer can decode are sent unchanged
    // (keeps quality and metadata-free formats as they are).
    if let Some(bytes) = original
        && bytes.len() <= PASSTHROUGH_MAX
        && matches!(
            image::guess_format(&bytes),
            Ok(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
        )
    {
        return Ok((bytes, display));
    }

    let img = if img.width() > SEND_MAX || img.height() > SEND_MAX {
        img.thumbnail(SEND_MAX, SEND_MAX)
    } else {
        img
    };
    let mut out = Vec::new();
    if img.color().has_alpha() {
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
    }
    if out.is_empty() || out.len() > PASSTHROUGH_MAX {
        out.clear();
        let rgb = img.to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode_image(&rgb)?;
    }
    if out.len() > MAX_IMAGE_BYTES {
        anyhow::bail!("image is too large ({} KiB)", out.len() / 1024);
    }
    Ok((out, display))
}

mod link;

pub use link::find_urls;
use link::link_preview;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_image_is_encoded_as_png() {
        let pixels = Arc::new(ColorImage::new(
            [4, 3],
            vec![eframe::egui::Color32::RED; 12],
        ));
        let (data, display) = encode_outgoing(Source::Pixels(pixels)).unwrap();
        assert_eq!(image::guess_format(&data).unwrap(), ImageFormat::Png);
        assert_eq!(display.resolution(), [4, 3]);
    }
}
