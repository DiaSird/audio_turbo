//! Build script: renders `assets/icon.svg` into
//!
//! * `$OUT_DIR/app.res` (icon in 16–256 px and version information), which the
//!   linker embeds into the Windows executable, and
//! * `$OUT_DIR/icon_256.rgba`, raw straight-alpha RGBA used as the window icon
//!   (title bar and taskbar) at run time.
//!
//! Keeping the SVG as the single source means the icon never has to be
//! exported by hand.

#[path = "build/resource.rs"]
mod resource;

use resvg::tiny_skia::{Pixmap, Transform};
use std::error::Error;
use std::path::PathBuf;

const SVG: &str = "assets/icon.svg";
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// Size of the run-time window icon (must match `src/main.rs`).
const WINDOW_ICON: u32 = 256;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={SVG}");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/resource.rs");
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
    let version = ["MAJOR", "MINOR", "PATCH"].map(|part| {
        std::env::var(format!("CARGO_PKG_VERSION_{part}"))
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    });
    let version_text = std::env::var("CARGO_PKG_VERSION")?;
    let res = out.join("app.res");
    std::fs::write(
        &res,
        resource::build_res(
            &pngs,
            [version[0], version[1], version[2], 0],
            &[
                ("FileDescription", "audio_turbo"),
                ("ProductName", "audio_turbo"),
                ("OriginalFilename", "audio_turbo.exe"),
                ("FileVersion", &version_text),
                ("ProductVersion", &version_text),
            ],
        ),
    )?;

    let target = |key: &str| std::env::var(format!("CARGO_CFG_TARGET_{key}")).unwrap_or_default();
    if target("ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else if target("OS") == "windows" {
        // GNU ld does not read .res files.
        println!("cargo:warning=the exe icon is only embedded with the MSVC toolchain");
    }
    Ok(())
}
