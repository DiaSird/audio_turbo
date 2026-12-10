//! Floating windows: incoming call, add friend and toasts.

use super::{AddFriend, App, TOAST_TIME};
use crate::ui::theme::*;
use crate::ui::widgets as w;
use audio_turbo_core::net::resolve;
use audio_turbo_core::{CallState, Friend, PublicKey};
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
        let title = if form.editing.is_some() {
            self.i18n.t("friend.edit.title")
        } else {
            self.i18n.t("friend.add.title")
        };
        egui::Window::new(title)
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
                w::label(ui, self.i18n.t("friend.add.key"));
                ui.add(
                    egui::TextEdit::singleline(&mut form.key)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace)
                        .hint_text(self.i18n.t("friend.add.key_hint")),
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
                        form.error = self.save_friend(&form).err();
                        done = form.error.is_none();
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

    /// Validates the dialog and adds (or updates) the friend; returns the
    /// message to show otherwise.
    fn save_friend(&mut self, form: &AddFriend) -> Result<(), String> {
        let name = form.name.trim().to_owned();
        let addr = form.addr.trim().to_owned();
        let err = |k: &str| Err(self.i18n.t(k).to_owned());
        if name.is_empty() {
            return err("friend.add.error_name");
        }
        if resolve(&addr).is_err() {
            return err("friend.add.error_address");
        }
        let Ok(key) = PublicKey::from_code(&form.key) else {
            return err("friend.add.error_key");
        };
        if self.engine.as_ref().is_some_and(|e| e.public_key() == key) {
            return err("friend.add.error_own_key");
        }
        let others = || {
            self.settings
                .friends
                .iter()
                .enumerate()
                .filter(|(i, _)| Some(*i) != form.editing)
                .map(|(_, f)| f)
        };
        if others().any(|f| f.addr == addr) {
            return err("friend.add.error_duplicate");
        }
        if others().any(|f| f.key() == Some(key)) {
            return err("friend.add.error_duplicate_key");
        }
        let friend = Friend {
            name,
            addr,
            public_key: key.to_code(),
        };
        match form.editing {
            Some(i) if i < self.settings.friends.len() => {
                let old = std::mem::replace(&mut self.settings.friends[i], friend);
                self.rekey_chat(&old.addr, &self.settings.friends[i].addr.clone());
            }
            _ => self.settings.friends.push(friend),
        }
        Ok(())
    }

    /// Chats, tabs and the active tab are keyed by address: follow an edit.
    fn rekey_chat(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        if let Some(chat) = self.chats.remove(old) {
            self.chats.insert(new.to_owned(), chat);
        }
        for t in &mut self.tabs {
            if t == old {
                new.clone_into(t);
            }
        }
        if self.active_tab.as_deref() == Some(old) {
            self.active_tab = Some(new.to_owned());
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
