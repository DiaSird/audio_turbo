//! Dark theme modelled after the Steam client.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke};

pub const BG: Color32 = Color32::from_rgb(0x17, 0x1a, 0x21);
pub const PANEL: Color32 = Color32::from_rgb(0x1e, 0x21, 0x28);
pub const ROW_BG: Color32 = Color32::from_rgb(0x23, 0x26, 0x2e);
pub const SEG_BG: Color32 = Color32::from_rgb(0x2a, 0x2e, 0x37);
pub const SEG_HOVER: Color32 = Color32::from_rgb(0x3a, 0x3f, 0x4a);
pub const BUTTON: Color32 = Color32::from_rgb(0x32, 0x36, 0x3f);
pub const BUTTON_HOVER: Color32 = Color32::from_rgb(0x44, 0x49, 0x55);
pub const TRACK: Color32 = Color32::from_rgb(0x3d, 0x43, 0x50);
pub const ACCENT: Color32 = Color32::from_rgb(0x1a, 0x9f, 0xff);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x47, 0xb2, 0xff);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x2d, 0x5f, 0x8a);
pub const GREEN: Color32 = Color32::from_rgb(0x5b, 0xa3, 0x2b);
pub const ONLINE: Color32 = Color32::from_rgb(0x57, 0xcb, 0xde);
pub const IN_CALL: Color32 = Color32::from_rgb(0x90, 0xba, 0x3c);
pub const RED: Color32 = Color32::from_rgb(0xd9, 0x4f, 0x4f);
pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xde, 0xdf);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8b, 0x92, 0x9a);

/// Installs fonts, colors and spacing.
pub fn apply(ctx: &egui::Context) {
    install_japanese_font(ctx);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(0x12, 0x14, 0x19);
    v.faint_bg_color = ROW_BG;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    v.window_corner_radius = CornerRadius::same(4);
    v.menu_corner_radius = CornerRadius::same(2);
    v.window_stroke = Stroke::new(1.0, Color32::from_rgb(0x30, 0x34, 0x3d));
    for w in [&mut v.widgets.inactive, &mut v.widgets.noninteractive] {
        w.bg_fill = BUTTON;
        w.weak_bg_fill = BUTTON;
        w.corner_radius = CornerRadius::same(3);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x2a, 0x2e, 0x37));
    v.widgets.hovered.bg_fill = BUTTON_HOVER;
    v.widgets.hovered.weak_bg_fill = BUTTON_HOVER;
    v.widgets.active.bg_fill = ACCENT;
    v.widgets.active.weak_bg_fill = ACCENT;
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        for (style, size) in [
            (egui::TextStyle::Body, 15.0),
            (egui::TextStyle::Button, 15.0),
            (egui::TextStyle::Small, 12.0),
            (egui::TextStyle::Heading, 26.0),
        ] {
            if let Some(f) = s.text_styles.get_mut(&style) {
                f.size = size;
            }
        }
    });
}

/// The bundled egui fonts have no CJK glyphs, so a Windows system font is
/// appended as a fallback (Latin text keeps the default font).
fn install_japanese_font(ctx: &egui::Context) {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let candidates = ["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc", "YuGothR.ttc"];
    let Some(bytes) = candidates
        .iter()
        .find_map(|f| std::fs::read(std::path::Path::new(&dir).join("Fonts").join(f)).ok())
    else {
        return;
    };
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "jp".into(),
        std::sync::Arc::new(FontData::from_owned(bytes)),
    );
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("jp".into());
    }
    ctx.set_fonts(fonts);
}
