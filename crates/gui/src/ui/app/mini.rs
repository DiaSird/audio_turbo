//! Mini window in the corner of the screen, and hiding to the system tray.
//!
//! The mini window is the main window made small, borderless and always on
//! top, so both share all state and only one of them is ever visible.

use super::App;
use crate::ui::theme::*;
use crate::ui::tray::{TrayCommand, TrayState};
use crate::ui::widgets as w;
use crate::{DEFAULT_SIZE, MIN_SIZE};
use audio_turbo_core::{CallState, Engine};
use eframe::egui::{
    self, Align, Frame, Label, Layout, Margin, Pos2, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
    ViewportCommand, WindowLevel, pos2, vec2,
};

const MINI_SIZE: Vec2 = vec2(330.0, 116.0);
/// Gap to the right screen edge.
const MARGIN_RIGHT: f32 = 12.0;
/// Gap to the bottom screen edge: the 48 px Windows taskbar and a margin.
const MARGIN_BOTTOM: f32 = 60.0;

/// Where the window is and what it looks like.
#[derive(Default)]
pub(super) struct WindowState {
    pub mini: bool,
    /// Only the tray icon is visible.
    pub hidden: bool,
    /// Quit was chosen: closing really ends the application.
    quitting: bool,
    /// Position and size of the main window when neither maximized nor
    /// minimized, to return to from the mini window.
    normal: Option<(Pos2, Vec2)>,
    maximized: bool,
    /// Top left of the mini window at the bottom right of the current monitor.
    corner: Option<Pos2>,
    /// The mini window shows the friend picker.
    picking: bool,
}

impl App {
    /// Records the window geometry. Runs before anything changes the window.
    pub(super) fn track_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if let Some(monitor) = frame.winit_window().and_then(|w| w.current_monitor()) {
            let (pos, size) = (monitor.position(), monitor.size());
            let right = pos.x as f32 + size.width as f32;
            let bottom = pos.y as f32 + size.height as f32;
            let scale = ctx.pixels_per_point();
            self.window.corner = Some(pos2(
                right / scale - MINI_SIZE.x - MARGIN_RIGHT,
                bottom / scale - MINI_SIZE.y - MARGIN_BOTTOM,
            ));
        }
        if self.window.mini || self.window.hidden {
            return;
        }
        ctx.input(|i| {
            let v = i.viewport();
            if v.minimized == Some(true) {
                return;
            }
            self.window.maximized = v.maximized == Some(true);
            if !self.window.maximized
                && let (Some(outer), Some(inner)) = (v.outer_rect, v.inner_rect)
            {
                self.window.normal = Some((outer.min, inner.size()));
            }
        });
    }

    /// Whether the user is looking at the chat.
    pub(super) fn chat_visible(&self, ctx: &egui::Context) -> bool {
        !self.window.mini
            && !self.window.hidden
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
    }

    pub(super) fn show_mini(&mut self, ctx: &egui::Context) {
        if !self.window.mini {
            self.window.mini = true;
            self.window.picking = false;
            self.close_settings();
            for cmd in [
                ViewportCommand::Minimized(false),
                ViewportCommand::Maximized(false),
                ViewportCommand::MinInnerSize(MINI_SIZE),
                ViewportCommand::Decorations(false),
                ViewportCommand::Resizable(false),
                ViewportCommand::InnerSize(MINI_SIZE),
                ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop),
            ] {
                ctx.send_viewport_cmd(cmd);
            }
            if let Some(pos) = self.window.corner {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
            }
        }
        self.unhide(ctx);
    }

    pub(super) fn show_full(&mut self, ctx: &egui::Context) {
        if self.window.mini {
            self.window.mini = false;
            let (pos, size) = self
                .window
                .normal
                .map_or_else(|| (None, DEFAULT_SIZE.into()), |(p, s)| (Some(p), s));
            for cmd in [
                ViewportCommand::WindowLevel(WindowLevel::Normal),
                ViewportCommand::Decorations(true),
                ViewportCommand::Resizable(true),
                ViewportCommand::InnerSize(size),
                ViewportCommand::MinInnerSize(MIN_SIZE.into()),
            ] {
                ctx.send_viewport_cmd(cmd);
            }
            if let Some(pos) = pos {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
            }
            if self.window.maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        }
        self.unhide(ctx);
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn unhide(&mut self, ctx: &egui::Context) {
        if self.window.hidden {
            self.window.hidden = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.window.hidden = true;
        self.close_settings();
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    /// Also ends the microphone test and key capture, which must not go on
    /// unseen.
    fn close_settings(&mut self) {
        self.settings_open = false;
        self.capture = None;
    }

    /// The close button hides to the tray, unless there is no tray icon to
    /// come back from.
    pub(super) fn handle_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && !self.window.quitting
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }
    }

    /// Brings up the mini window for an incoming call nobody would see.
    pub(super) fn announce_call(&mut self, ctx: &egui::Context) {
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if self.window.hidden || minimized {
            self.show_mini(ctx);
        }
    }

    // ------------------------------------------------------------------- tray

    pub(super) fn pump_tray(&mut self, ctx: &egui::Context) {
        while let Some(cmd) = self.tray.as_ref().and_then(|t| t.poll()) {
            match cmd {
                TrayCommand::Open => self.show_full(ctx),
                TrayCommand::Mini => self.show_mini(ctx),
                TrayCommand::ToggleMic => self.toggle_mic(),
                TrayCommand::ToggleCall => self.toggle_call(),
                TrayCommand::Quit => {
                    self.window.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
        let call = self.call_state();
        let target = self.call_target();
        let state = TrayState {
            open: self.i18n.t("tray.open").to_owned(),
            mini: self.i18n.t("mini.enter").to_owned(),
            mic: self.i18n.t("tray.mic").to_owned(),
            mic_on: self.mic_on(),
            call: match (&call, target) {
                (CallState::Idle, Some(i)) => self
                    .i18n
                    .tf("tray.call", &[("name", &self.settings.friends[i].name)]),
                (CallState::Idle, None) => self.i18n.t("call.start").to_owned(),
                (CallState::Incoming(..), _) => self.i18n.t("call.accept").to_owned(),
                (CallState::Outgoing(_), _) => self.i18n.t("call.cancel").to_owned(),
                (CallState::Active(_), _) => self.i18n.t("call.leave").to_owned(),
            },
            call_enabled: call != CallState::Idle || target.is_some(),
            quit: self.i18n.t("tray.quit").to_owned(),
        };
        if let Some(tray) = &mut self.tray {
            tray.sync(state);
        }
    }

    // ---------------------------------------------------------------- actions

    fn mic_on(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| !e.is_muted())
    }

    fn toggle_mic(&self) {
        if let Some(e) = &self.engine {
            e.set_muted(!e.is_muted());
        }
    }

    fn can_call(&self, i: usize) -> bool {
        self.engine.is_some()
            && self.resolved.get(i).copied().flatten().is_some()
            && self.settings.friends[i].key().is_some()
    }

    /// Friend the call button calls: the last one talked to, otherwise the
    /// first one that can be called.
    fn call_target(&self) -> Option<usize> {
        self.settings
            .last_call
            .as_deref()
            .and_then(|k| self.friend_by_key(k))
            .filter(|&i| self.can_call(i))
            .or_else(|| (0..self.settings.friends.len()).find(|&i| self.can_call(i)))
    }

    /// Starts, accepts or leaves a voice chat, whichever applies.
    fn toggle_call(&mut self) {
        match self.call_state() {
            CallState::Idle => {
                if let Some(i) = self.call_target() {
                    let key = self.settings.friends[i].addr.clone();
                    self.start_call(&key);
                }
            }
            CallState::Incoming(..) => {
                if let Some(Err(e)) = self.engine.as_ref().map(Engine::accept_call) {
                    let msg = self
                        .i18n
                        .tf("error.call_failed", &[("error", &e.to_string())]);
                    self.toast(msg);
                }
            }
            CallState::Outgoing(_) | CallState::Active(_) => {
                if let Some(e) = &self.engine {
                    e.hangup();
                }
            }
        }
    }

    // --------------------------------------------------------------------- ui

    pub(super) fn mini_ui(&mut self, ui: &mut Ui) {
        let frame = Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, SEG_HOVER))
            .inner_margin(Margin::same(11));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            // Registered first, so that the buttons on top get their clicks.
            // With only `Sense::drag()` a drag would start on every press, and
            // the system's window move would swallow the release.
            let bg = ui.interact(
                ui.max_rect().expand(11.0),
                ui.scope_id().with("drag"),
                Sense::click_and_drag(),
            );
            if bg.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let call = self.call_state();
            if call == CallState::Idle && self.window.picking {
                self.mini_picker(ui);
            } else {
                self.window.picking = false;
                self.mini_header(ui, &call);
                ui.add_space(8.0);
                self.mini_buttons(ui, &call);
            }
        });
    }

    /// Who the call is (or would be) with, and the window buttons.
    fn mini_header(&mut self, ui: &mut Ui, call: &CallState) {
        let target = self.call_target();
        let name = self
            .call_name(call)
            .or_else(|| target.map(|i| self.settings.friends[i].name.clone()));
        let (status, color) = match call {
            _ if self.engine.is_none() => (self.i18n.t("status.offline"), RED),
            CallState::Active(_) => (self.i18n.t("call.connected"), IN_CALL),
            CallState::Outgoing(_) => (self.i18n.t("call.calling"), ONLINE),
            CallState::Incoming(..) => (self.i18n.t("call.ringing"), ONLINE),
            CallState::Idle => match (target, &self.engine) {
                (Some(i), Some(e)) if e.is_online(&self.settings.friends[i]) => {
                    (self.i18n.t("status.online"), GREEN)
                }
                (Some(_), _) => (self.i18n.t("status.offline"), TEXT_DIM),
                (None, _) => (self.i18n.t("mini.no_friend"), TEXT_DIM),
            },
        };
        // There is no room for toasts: the latest one replaces the status.
        let (status, color) = self
            .toasts
            .last()
            .map_or((status, color), |(text, _)| (text.as_str(), TEXT));
        let (mut restore, mut hide, mut pick) = (false, false, false);
        ui.horizontal(|ui| {
            w::avatar(
                ui,
                name.as_deref().unwrap_or("?"),
                36.0,
                (*call != CallState::Idle).then_some(IN_CALL),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                restore = w::icon_button(ui, "□")
                    .on_hover_text(self.i18n.t("mini.leave"))
                    .clicked();
                hide = self.tray.is_some()
                    && w::icon_button(ui, "－")
                        .on_hover_text(self.i18n.t("mini.hide"))
                        .clicked();
                pick = *call == CallState::Idle
                    && self.settings.friends.len() > 1
                    && w::icon_button(ui, "▼")
                        .on_hover_text(self.i18n.t("mini.pick"))
                        .clicked();
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let name = name.as_deref().unwrap_or("audio_turbo");
                    for text in [
                        RichText::new(name).size(15.0),
                        RichText::new(status).size(12.0).color(color),
                    ] {
                        ui.add(Label::new(text).truncate().selectable(false));
                    }
                });
            });
        });
        let ctx = ui.ctx().clone();
        if restore {
            self.show_full(&ctx);
        } else if hide {
            self.hide_to_tray(&ctx);
        } else if pick {
            self.window.picking = true;
        }
    }

    fn mini_buttons(&mut self, ui: &mut Ui, call: &CallState) {
        let (mut mic, mut toggle, mut decline) = (false, false, false);
        let can_start = self.call_target().is_some();
        ui.horizontal(|ui| {
            if self.engine.is_none() {
                return;
            }
            if let CallState::Incoming(..) = call {
                toggle = w::primary_button(ui, self.i18n.t("call.accept")).clicked();
                decline = w::danger_button(ui, self.i18n.t("call.decline")).clicked();
                return;
            }
            mic = if self.mic_on() {
                w::button(ui, self.i18n.t("mini.mic_on")).clicked()
            } else {
                w::danger_button(ui, self.i18n.t("mini.mic_off")).clicked()
            };
            toggle = match call {
                CallState::Idle => {
                    ui.add_enabled_ui(can_start, |ui| {
                        w::primary_button(ui, self.i18n.t("mini.start"))
                    })
                    .inner
                }
                CallState::Outgoing(_) => w::danger_button(ui, self.i18n.t("call.cancel")),
                _ => w::danger_button(ui, self.i18n.t("mini.end")),
            }
            .clicked();
        });
        if mic {
            self.toggle_mic();
        }
        if toggle {
            self.toggle_call();
        }
        if decline && let Some(e) = &self.engine {
            e.hangup();
        }
    }

    /// Chooses the friend to call. Fills the window, which is too small for a
    /// drop-down list.
    fn mini_picker(&mut self, ui: &mut Ui) {
        let target = self.call_target();
        let mut picked = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, f) in self.settings.friends.iter().enumerate() {
                    ui.add_enabled_ui(self.can_call(i), |ui| {
                        if ui.selectable_label(target == Some(i), &f.name).clicked() {
                            picked = Some(f.addr.clone());
                        }
                    });
                }
            });
        if picked.is_some() {
            self.settings.last_call = picked;
            self.window.picking = false;
        } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.window.picking = false;
        }
    }
}
