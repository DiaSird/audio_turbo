//! Rendering helpers for chat message contents (text, links, previews, images).

use super::{ChatImage, ImageStatus, PreviewState, THUMB_MAX};
use crate::ui::i18n::I18n;
use crate::ui::theme::*;
use eframe::egui::{
    self, CornerRadius, Frame, Margin, RichText, Sense, TextureHandle, Ui, pos2, vec2,
};

/// Scales `size` down (never up) to fit into `max`.
pub(super) fn fit(size: egui::Vec2, max: egui::Vec2) -> egui::Vec2 {
    let scale = (max.x / size.x).min(max.y / size.y).min(1.0);
    size * scale
}

/// Message text with clickable links.
pub(super) fn message_text(ui: &mut Ui, i18n: &I18n, text: &str, urls: &[std::ops::Range<usize>]) {
    ui.horizontal_wrapped(|ui| {
        ui.add_space(16.0);
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut pos = 0;
        for r in urls {
            if r.start > pos {
                ui.add(
                    egui::Label::new(RichText::new(&text[pos..r.start]).size(15.0))
                        .selectable(true),
                );
            }
            let url = &text[r.clone()];
            // Click opens the default browser (eframe's `links` feature).
            let resp = ui.hyperlink_to(RichText::new(url).size(15.0), url);
            link_menu(&resp, i18n, url);
            pos = r.end;
        }
        if pos < text.len() {
            ui.add(egui::Label::new(RichText::new(&text[pos..]).size(15.0)).selectable(true));
        }
    });
}

/// Opens `url` in the default browser.
pub(super) fn open_in_browser(ctx: &egui::Context, url: &str) {
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

/// Right-click menu of a link: open in browser / copy.
pub(super) fn link_menu(resp: &egui::Response, i18n: &I18n, url: &str) {
    resp.context_menu(|ui| {
        if ui.button(i18n.t("link.open")).clicked() {
            open_in_browser(ui.ctx(), url);
            ui.close();
        }
        if ui.button(i18n.t("link.copy")).clicked() {
            ui.ctx().copy_text(url.to_owned());
            ui.close();
        }
    });
}

/// Steam-like embed under a message. Clicking a page card opens the link in
/// the browser; clicking a directly linked image returns its texture so the
/// caller can show it in the viewer.
pub(super) fn preview_card(
    ui: &mut Ui,
    i18n: &I18n,
    url: &str,
    state: &PreviewState,
) -> Option<TextureHandle> {
    let PreviewState::Ready { preview, texture } = state else {
        return None;
    };
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.add_space(16.0);
        if preview.is_image {
            if let Some(tex) = texture {
                let size = fit(tex.resolution_vec2(), THUMB_MAX);
                let resp = ui
                    .add(egui::Image::new((tex.id(), size)).sense(Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::ZoomIn)
                    .on_hover_text(url);
                if resp.clicked() {
                    clicked = Some(tex.clone());
                }
                link_menu(&resp, i18n, url);
            }
            return;
        }
        let card = Frame::new()
            .fill(ROW_BG)
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin {
                left: 12,
                right: 12,
                top: 8,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_max_width(420.0);
                // Accent bar on the left, like Steam and Discord embeds.
                let r = ui.max_rect();
                ui.painter().rect_filled(
                    egui::Rect::from_min_max(
                        pos2(r.left() - 12.0, r.top() - 8.0),
                        pos2(r.left() - 9.0, r.bottom() + 10.0),
                    ),
                    CornerRadius::ZERO,
                    ACCENT,
                );
                ui.label(RichText::new(&preview.site).size(11.0).color(TEXT_DIM));
                if let Some(title) = &preview.title {
                    ui.label(RichText::new(title).size(14.0).strong().color(ACCENT_HOVER));
                }
                if let Some(desc) = &preview.description {
                    let short: String = desc.chars().take(240).collect();
                    let ellipsis = if short.len() < desc.len() { "…" } else { "" };
                    ui.label(
                        RichText::new(format!("{short}{ellipsis}"))
                            .size(13.0)
                            .color(TEXT),
                    );
                }
                if let Some(tex) = texture {
                    ui.add_space(4.0);
                    let size = fit(tex.resolution_vec2(), vec2(400.0, 220.0));
                    ui.add(egui::Image::new((tex.id(), size)));
                }
            });
        // The whole card is one link.
        let resp = ui
            .interact(
                card.response.rect,
                ui.scope_id().with(("preview", url)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(url);
        if resp.hovered() {
            ui.painter().rect_stroke(
                card.response.rect,
                CornerRadius::same(3),
                egui::Stroke::new(1.0, ACCENT_DIM),
                egui::StrokeKind::Inside,
            );
        }
        if resp.clicked() {
            open_in_browser(ui.ctx(), url);
        }
        link_menu(&resp, i18n, url);
    });
    clicked
}

/// Image line with its delivery status. Returns `true` when clicked.
pub(super) fn chat_image(ui: &mut Ui, i18n: &I18n, img: &ChatImage) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.add_space(16.0);
        let size = fit(img.texture.resolution_vec2(), THUMB_MAX);
        let resp = ui.add(
            egui::Image::new((img.texture.id(), size))
                .corner_radius(CornerRadius::same(3))
                .sense(Sense::click()),
        );
        let resp = resp.on_hover_cursor(egui::CursorIcon::ZoomIn);
        clicked = resp.clicked();
        resp.context_menu(|ui| {
            if ui.button(i18n.t("image.save")).clicked() {
                save_image(&img.data);
                ui.close();
            }
        });
    });
    let status = match img.status {
        ImageStatus::Sending(_) => Some((i18n.t("image.sending"), TEXT_DIM)),
        ImageStatus::Failed => Some((i18n.t("image.failed"), RED)),
        ImageStatus::Delivered | ImageStatus::Received => None,
    };
    if let Some((text, color)) = status {
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.label(RichText::new(text).size(11.0).color(color));
        });
    }
    clicked
}

/// Asks for a file name and writes the encoded image.
pub(super) fn save_image(data: &[u8]) {
    let ext = match image::guess_format(data) {
        Ok(image::ImageFormat::Jpeg) => "jpg",
        Ok(image::ImageFormat::Gif) => "gif",
        Ok(image::ImageFormat::WebP) => "webp",
        Ok(image::ImageFormat::Bmp) => "bmp",
        _ => "png",
    };
    if let Some(path) = rfd::FileDialog::new()
        .set_file_name(format!("image.{ext}"))
        .add_filter(ext, &[ext])
        .save_file()
    {
        let _ = std::fs::write(path, data);
    }
}
