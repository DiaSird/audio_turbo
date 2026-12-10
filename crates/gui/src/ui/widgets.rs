//! Custom widgets mimicking the Steam client look.

use super::theme::*;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Rect, Response, Sense, Stroke, Ui, Vec2, pos2,
    vec2,
};

/// Background frame of one settings row.
pub fn row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = egui::Frame::new()
        .fill(ROW_BG)
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(6.0);
    r
}

/// Regular settings label.
pub fn label(ui: &mut Ui, text: &str) -> Response {
    ui.label(egui::RichText::new(text).color(TEXT).size(15.0))
}

/// Dimmed secondary label.
pub fn sublabel(ui: &mut Ui, text: &str) -> Response {
    ui.label(egui::RichText::new(text).color(TEXT_DIM).size(13.0))
}

/// Slider with a blue fill and a white round knob (Steam volume slider).
///
/// Supports dragging, clicking and the mouse wheel.
pub fn slider(ui: &mut Ui, value: &mut f32, min: f32, max: f32) -> Response {
    let h = 26.0;
    let (rect, mut resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click_and_drag());
    let knob_r = 13.0;
    let track = Rect::from_min_max(
        pos2(
            f32::mul_add(knob_r, 0.0, rect.left()),
            rect.center().y - 3.0,
        ),
        pos2(rect.right(), rect.center().y + 3.0),
    );
    if let Some(p) = resp.interact_pointer_pos() {
        let t = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
        let v = t.mul_add(max - min, min);
        if v != *value {
            *value = v;
            resp.mark_changed();
        }
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            *value = (scroll.signum() * (max - min))
                .mul_add(0.02, *value)
                .clamp(min, max);
            resp.mark_changed();
        }
    }
    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let x = t.mul_add(track.width(), track.left());
    let p = ui.painter();
    p.rect_filled(track, CornerRadius::same(3), TRACK);
    p.rect_filled(
        Rect::from_min_max(track.min, pos2(x, track.max.y)),
        CornerRadius::same(3),
        ACCENT,
    );
    let knob_color = if resp.hovered() || resp.dragged() {
        Color32::WHITE
    } else {
        Color32::from_gray(240)
    };
    p.circle_filled(
        pos2(
            x.clamp(track.left() + knob_r, track.right() - knob_r),
            rect.center().y,
        ),
        knob_r,
        knob_color,
    );
    resp.on_hover_text(format!("{:.0}%", *value * 100.0))
}

/// Horizontal segmented selector (e.g. Open mic / Push-to-talk / Push-to-mute).
///
/// Returns `true` when the selection changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    let h = 46.0;
    let (outer, base) = ui.allocate_exact_size(vec2(ui.available_width(), h + 8.0), Sense::hover());
    ui.painter()
        .rect_filled(outer, CornerRadius::same(3), SEG_BG);
    let inner = outer.shrink(4.0);
    let w = inner.width() / options.len() as f32;
    for (i, (opt, text)) in options.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(w.mul_add(i as f32, inner.left()), inner.top()),
            vec2(w, h),
        );
        let resp = ui.interact(r, base.id.with(("seg", i)), Sense::click());
        if resp.clicked() && *value != *opt {
            *value = *opt;
            changed = true;
        }
        let selected = *value == *opt;
        let p = ui.painter();
        if selected {
            p.rect_filled(r.shrink(2.0), CornerRadius::same(3), ACCENT);
        } else if resp.hovered() {
            p.rect_filled(r.shrink(2.0), CornerRadius::same(3), SEG_HOVER);
        } else if i > 0 && *value != options[i - 1].0 {
            // Separator between two unselected segments.
            p.line_segment(
                [
                    pos2(r.left(), r.top() + 10.0),
                    pos2(r.left(), r.bottom() - 10.0),
                ],
                Stroke::new(1.0, TRACK),
            );
        }
        let color = if selected { Color32::WHITE } else { TEXT };
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            *text,
            FontId::proportional(15.0),
            color,
        );
    }
    changed
}

/// Animated on/off switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let size = vec2(46.0, 26.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let p = ui.painter();
    let bg = lerp_color(TRACK, ACCENT, t);
    p.rect_filled(rect, CornerRadius::same(13), bg);
    let x = egui::lerp(rect.left() + 13.0..=rect.right() - 13.0, t);
    p.circle_filled(pos2(x, rect.center().y), 10.5, Color32::WHITE);
    resp
}

/// Level meter (-60..0 dBFS) with an optional threshold marker.
///
/// The bar turns green while the level is above the threshold, i.e. while
/// voice would be transmitted.
pub fn level_meter(
    ui: &mut Ui,
    width: f32,
    level_db: f32,
    threshold_db: Option<f32>,
    active: bool,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(5), TRACK);
    let to_t = |db: f32| ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    if active {
        let t = to_t(level_db);
        let over = threshold_db.is_none_or(|th| level_db >= th);
        let color = if over { GREEN } else { ACCENT_DIM };
        p.rect_filled(
            Rect::from_min_max(
                rect.min,
                pos2(f32::mul_add(rect.width(), t, rect.left()), rect.bottom()),
            ),
            CornerRadius::same(5),
            color,
        );
    }
    if let Some(th) = threshold_db {
        let x = f32::mul_add(rect.width(), to_t(th), rect.left());
        p.line_segment(
            [pos2(x, rect.top() - 4.0), pos2(x, rect.bottom() + 4.0)],
            Stroke::new(2.0, Color32::WHITE),
        );
    }
}

/// Grey rounded button.
pub fn button(ui: &mut Ui, text: &str) -> Response {
    let font = FontId::proportional(15.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, TEXT);
    let size = galley.size() + vec2(28.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size.max(Vec2::new(44.0, 40.0)), Sense::click());
    let fill = if resp.is_pointer_button_down_on() {
        SEG_BG
    } else if resp.hovered() {
        BUTTON_HOVER
    } else {
        BUTTON
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), fill);
    p.galley(rect.center() - galley.size() / 2.0, galley, TEXT);
    resp
}

/// Blue button for the primary action.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    let font = FontId::proportional(15.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    let size = galley.size() + vec2(28.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if resp.hovered() { ACCENT_HOVER } else { ACCENT };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), fill);
    p.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
    resp
}

/// Square avatar with the first letter of `name`, optionally with a status ring.
pub fn avatar(ui: &mut Ui, name: &str, size: f32, ring: Option<Color32>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_avatar(ui.painter(), rect, name, ring);
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (y as f32 - x as f32).mul_add(t, x as f32) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Paints an avatar into `rect` without allocating space (for custom rows).
pub fn paint_avatar(p: &egui::Painter, rect: Rect, name: &str, ring: Option<Color32>) {
    let hue = name
        .bytes()
        .fold(0_u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32))
        % 360;
    let color = egui::ecolor::Hsva::new(hue as f32 / 360.0, 0.45, 0.55, 1.0);
    p.rect_filled(rect, CornerRadius::same(3), Color32::from(color));
    let initial: String = name
        .chars()
        .next()
        .map_or_default(|c| c.to_uppercase().collect());
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        FontId::proportional(rect.height() * 0.5),
        Color32::WHITE,
    );
    if let Some(c) = ring {
        p.rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(4),
            Stroke::new(2.0, c),
            egui::StrokeKind::Outside,
        );
    }
}

/// Small square icon button (settings gear, add friend, ...).
pub fn icon_button(ui: &mut Ui, icon: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(3), BUTTON_HOVER);
    }
    let color = if resp.hovered() {
        Color32::WHITE
    } else {
        TEXT_DIM
    };
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(18.0),
        color,
    );
    resp
}

/// Red button for destructive actions (hang up, decline).
pub fn danger_button(ui: &mut Ui, text: &str) -> Response {
    let font = FontId::proportional(15.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    let size = galley.size() + vec2(28.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if resp.hovered() {
        lerp_color(RED, Color32::WHITE, 0.15)
    } else {
        RED
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), fill);
    p.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
    resp
}

/// Chat tab with an unread badge and a close cross.
///
/// Returns `(clicked, close_clicked)`.
pub fn tab(ui: &mut Ui, text: &str, active: bool, unread: u32) -> (bool, bool) {
    let font = FontId::proportional(14.0);
    let label = if unread > 0 {
        format!("{text} ({unread})")
    } else {
        text.to_owned()
    };
    let color = if active {
        Color32::WHITE
    } else if unread > 0 {
        ACCENT_HOVER
    } else {
        TEXT_DIM
    };
    let galley = ui.painter().layout_no_wrap(label, font, color);
    let close_w = 22.0;
    let size = vec2(galley.size().x + 24.0 + close_w, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let close_rect = Rect::from_center_size(
        pos2(rect.right() - 14.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
    let p = ui.painter();
    let fill = if active {
        SEG_HOVER
    } else if resp.hovered() {
        SEG_BG
    } else {
        Color32::TRANSPARENT
    };
    p.rect_filled(rect, CornerRadius::same(3), fill);
    p.galley(
        pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if resp.hovered() || close.hovered() || active {
        let c = if close.hovered() {
            Color32::WHITE
        } else {
            TEXT_DIM
        };
        p.text(
            close_rect.center(),
            Align2::CENTER_CENTER,
            "✕",
            FontId::proportional(12.0),
            c,
        );
    }
    (resp.clicked() && !close.clicked(), close.clicked())
}
