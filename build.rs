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
use std::path::{Path, PathBuf};

const SVG: &str = "assets/icon.svg";
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// Size of the run-time window icon (must match `src/main.rs`).
const WINDOW_ICON: u32 = 256;

fn main() {
    println!("cargo:rerun-if-changed={SVG}");
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));

    let svg = std::fs::read(SVG).expect("read assets/icon.svg");
    let tree = resvg::usvg::Tree::from_data(&svg, &resvg::usvg::Options::default())
        .expect("parse icon.svg");
    let render = |size: u32| -> Pixmap {
        let mut pixmap = Pixmap::new(size, size).expect("non-zero size");
        let scale = size as f32 / tree.size().width().max(tree.size().height());
        resvg::render(
            &tree,
            Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        pixmap
    };

    // tiny-skia stores premultiplied alpha; winit expects straight alpha.
    let rgba: Vec<u8> = render(WINDOW_ICON)
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    std::fs::write(out.join("icon_256.rgba"), rgba).expect("write window icon");

    let pngs: Vec<(u32, Vec<u8>)> = ICO_SIZES
        .iter()
        .map(|&s| (s, render(s).encode_png().expect("encode png")))
        .collect();
    let ico = out.join("icon.ico");
    std::fs::write(&ico, build_ico(&pngs)).expect("write icon.ico");

    let target_windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let gui = std::env::var_os("CARGO_FEATURE_GUI").is_some();
    if target_windows && gui {
        embed_icon(&ico);
    }
}

/// Assembles an `.ico` file whose entries are PNG images (supported since
/// Windows Vista).
fn build_ico(pngs: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&(pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len() as u32;
    for (size, png) in pngs {
        let dim = if *size >= 256 { 0 } else { *size as u8 }; // 0 means 256
        ico.extend_from_slice(&[dim, dim, 0, 0]); // width, height, colors, reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in pngs {
        ico.extend_from_slice(png);
    }
    ico
}

fn embed_icon(ico: &Path) {
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().expect("UTF-8 OUT_DIR"));
    res.set("FileDescription", "audio_turbo");
    res.set("ProductName", "audio_turbo");
    res.compile()
        .expect("compile Windows resources (needs the Windows SDK's rc.exe)");
}
