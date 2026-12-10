//! Floating windows: incoming call, add friend and toasts.

use super::{App, TOAST_TIME};
use crate::ui::theme::*;
use crate::ui::widgets as w;
use audio_turbo_core::net::resolve;
use audio_turbo_core::{CallState, Friend};
use eframe::egui::{self, Align2, CornerRadius, Frame, Key, Margin, RichText, vec2};

impl App {
    pub(super) fn incoming_call_modal(&mut self, ctx: &egui::Context) {
        let CallState::Incoming(peer, remote_name) = self.call_state() else {
            return;
        };
        let name = self
            .friend_by_addr(peer)
            .map_or(remote_name, |i| self.settings.friends[i].name.clone());
        let mut accept = false;
        let mut decline = false;
        egui::Modal::new(egui::Id::unique("incoming_call")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                w::avatar(ui, &name, 64.0, Some(ONLINE));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(self.i18n.tf("call.incoming", &[("name", &name)])).size(16.0),
                );
                w::sublabel(ui, &peer.to_string());
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space(60.0);
                    accept = w::primary_button(ui, self.i18n.t("call.accept")).clicked();
                    decline = w::danger_button(ui, self.i18n.t("call.decline")).clicked();
                });
            });
        });
        let Some(engine) = &self.engine else { return };
        if accept {
            if let Err(e) = engine.accept_call() {
                let msg = self
                    .i18n
                    .tf("error.call_failed", &[("error", &e.to_string())]);
                self.toast(msg);
            } else if let Some(i) = self.friend_by_addr(peer) {
                let key = self.settings.friends[i].addr.clone();
                self.open_chat(&key);
            }
        } else if decline {
            engine.hangup();
        }
    }

    pub(super) fn add_friend_window(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.add_friend.take() else {
            return;
        };
        let mut open = true;
        let mut done = false;
        egui::Window::new(self.i18n.t("friend.add.title"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .fixed_size(vec2(400.0, 0.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                w::label(ui, self.i18n.t("friend.add.name"));
                ui.add(
                    egui::TextEdit::singleline(&mut form.name)
                        .desired_width(f32::INFINITY)
                        .char_limit(64),
                );
                ui.add_space(6.0);
                w::label(ui, self.i18n.t("friend.add.address"));
                ui.add(
                    egui::TextEdit::singleline(&mut form.addr)
                        .desired_width(f32::INFINITY)
                        .hint_text("100.64.0.2  /  100.64.0.2:47015"),
                );
                ui.add_space(6.0);
                w::sublabel(ui, self.i18n.t("friend.add.vpn_hint"));
                w::sublabel(ui, self.i18n.t("friend.add.mutual_hint"));
                if let Some(e) = &form.error {
                    ui.label(RichText::new(e).color(RED));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let enter = ui.input(|i| i.key_pressed(Key::Enter));
                    if w::primary_button(ui, self.i18n.t("friend.add.confirm")).clicked() || enter {
                        let name = form.name.trim().to_owned();
                        let addr = form.addr.trim().to_owned();
                        form.error = if name.is_empty() {
                            Some(self.i18n.t("friend.add.error_name").to_owned())
                        } else if resolve(&addr).is_err() {
                            Some(self.i18n.t("friend.add.error_address").to_owned())
                        } else if self.settings.friends.iter().any(|f| f.addr == addr) {
                            Some(self.i18n.t("friend.add.error_duplicate").to_owned())
                        } else {
                            self.settings.friends.push(Friend { name, addr });
                            done = true;
                            None
                        };
                    }
                    if w::button(ui, self.i18n.t("common.cancel")).clicked() {
                        done = true;
                    }
                });
            });
        if open && !done {
            self.add_friend = Some(form);
        }
    }

    pub(super) fn show_toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|(_, t)| t.elapsed() < TOAST_TIME);
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                for (text, _) in &self.toasts {
                    Frame::new()
                        .fill(SEG_BG)
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(320.0);
                            ui.label(text);
                        });
                    ui.add_space(6.0);
                }
            });
    }
}
