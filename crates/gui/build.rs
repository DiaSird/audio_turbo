//! Build script: renders `assets/icon.svg` into
//!
//! * `$OUT_DIR/icon.ico` (16–256 px, PNG-compressed entries), embedded into the
//!   Windows executable as its resource icon via `winresource`, and
//! * `$OUT_DIR/icon_256.rgba`, raw straight-alpha RGBA used as the window icon
//!   (title bar and taskbar) at run time.
//!
//! Keeping the SVG as the single source means the icon never has to be
//! exported by hand.

use resvg::tiny_skia::{Pixmap, Transform};
use std::error::Error;
use std::path::{Path, PathBuf};

const SVG: &str = "assets/icon.svg";
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// Size of the run-time window icon (must match `src/main.rs`).
const WINDOW_ICON: u32 = 256;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={SVG}");
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var("OUT_DIR")?);

    let svg = std::fs::read(SVG)?;
    let tree = resvg::usvg::Tree::from_data(&svg, &resvg::usvg::Options::default())?;
    let render = |size: u32| -> Result<Pixmap, String> {
        let mut pixmap = Pixmap::new(size, size).ok_or("icon size must be non-zero")?;
        let scale = size as f32 / tree.size().width().max(tree.size().height());
        resvg::render(
            &tree,
            Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        Ok(pixmap)
    };

    // tiny-skia stores premultiplied alpha; winit expects straight alpha.
    let rgba: Vec<u8> = render(WINDOW_ICON)?
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    std::fs::write(out.join("icon_256.rgba"), rgba)?;

    let pngs = ICO_SIZES
        .iter()
        .map(|&s| Ok((s, render(s)?.encode_png()?)))
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    let ico = out.join("icon.ico");
    std::fs::write(&ico, build_ico(&pngs))?;

    let target_windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    if target_windows {
        embed_icon(&ico)?;
    }
    Ok(())
}

/// Assembles an `.ico` file whose entries are PNG images (supported since
/// Windows Vista).
fn build_ico(pngs: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut ico = Vec::new();
    ico.extend_from_slice(&0_u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1_u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&(pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len() as u32;
    for (size, png) in pngs {
        let dim = if *size >= 256 { 0 } else { *size as u8 }; // 0 means 256
        ico.extend_from_slice(&[dim, dim, 0, 0]); // width, height, colors, reserved
        ico.extend_from_slice(&1_u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32_u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in pngs {
        ico.extend_from_slice(png);
    }
    ico
}

/// Embeds the icon in the exe. Needs the Windows SDK's `rc.exe`.
fn embed_icon(ico: &Path) -> Result<(), Box<dyn Error>> {
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().ok_or("OUT_DIR is not valid UTF-8")?);
    res.set("FileDescription", "audio_turbo");
    res.set("ProductName", "audio_turbo");
    res.compile()?;
    Ok(())
}
