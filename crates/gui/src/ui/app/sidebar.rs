//! Left panel: own profile, friends list and the docked voice panel.

use super::{Action, AddFriend, App, same_ip};
use crate::ui::theme::*;
use crate::ui::widgets as w;
use audio_turbo_core::{CallState, TransmitMode};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText,
    ScrollArea, Sense, Ui, pos2, vec2,
};
use std::time::Instant;

impl App {
    pub(super) fn friends_panel(&mut self, ui: &mut Ui) {
        let call = self.call_state();
        // Own profile.
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            let (status, color) = match (&self.engine, &call) {
                (None, _) => (self.i18n.t("status.offline"), TEXT_DIM),
                (Some(_), CallState::Active(_)) => (self.i18n.t("status.in_voice"), IN_CALL),
                _ => (self.i18n.t("status.online"), GREEN),
            };
            w::avatar(ui, &self.settings.display_name, 44.0, Some(color));
            ui.vertical(|ui| {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(&self.settings.display_name)
                        .size(16.0)
                        .strong()
                        .color(color),
                );
                ui.label(RichText::new(status).size(12.0).color(color));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if w::icon_button(ui, "⚙")
                    .on_hover_text(self.i18n.t("settings.title"))
                    .clicked()
                {
                    self.settings_open = true;
                }
                if w::icon_button(ui, "↘")
                    .on_hover_text(self.i18n.t("mini.enter"))
                    .clicked()
                {
                    self.show_mini(ui.ctx());
                }
            });
        });
        ui.add_space(12.0);
        ui.separator();

        // Voice chat docked at the bottom, like Steam.
        if call != CallState::Idle {
            egui::Panel::bottom("voice_panel")
                .resizable(false)
                .frame(Frame::new().fill(ROW_BG).inner_margin(Margin::same(12)))
                .show(ui, |ui| self.voice_panel(ui, &call));
        }

        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(
                RichText::new(self.i18n.t("friends.header"))
                    .size(12.0)
                    .color(TEXT_DIM)
                    .strong(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if w::icon_button(ui, "+")
                    .on_hover_text(self.i18n.t("friend.add.title"))
                    .clicked()
                {
                    self.add_friend = Some(AddFriend::default());
                }
            });
        });

        let mut action = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.settings.friends.is_empty() {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(14.0);
                        w::sublabel(ui, self.i18n.t("friends.empty"));
                    });
                }
                for i in 0..self.settings.friends.len() {
                    if let Some(a) = self.friend_row(ui, i, &call) {
                        action = Some(a);
                    }
                }
            });
        if let Some(a) = action {
            self.apply_action(a);
        }
    }

    pub(super) fn friend_row(&self, ui: &mut Ui, i: usize, call: &CallState) -> Option<Action> {
        let f = &self.settings.friends[i];
        let addr = self.resolved.get(i).copied().flatten();
        let in_this_call = same_ip(call.peer(), addr);
        let (status, color) = match call {
            CallState::Active(_) if in_this_call => {
                (self.i18n.t("status.in_voice").to_owned(), IN_CALL)
            }
            CallState::Outgoing(_) if in_this_call => {
                (self.i18n.t("call.calling").to_owned(), ONLINE)
            }
            CallState::Incoming(..) if in_this_call => {
                (self.i18n.t("call.ringing").to_owned(), ONLINE)
            }
            _ if addr.is_none() => (self.i18n.t("friend.bad_address").to_owned(), RED),
            _ if f.key().is_none() => (self.i18n.t("friend.no_key").to_owned(), RED),
            // Presence, as on Steam: every friend is pinged every few seconds.
            _ if self.engine.as_ref().is_some_and(|e| e.is_online(f)) => {
                (self.i18n.t("status.online").to_owned(), GREEN)
            }
            _ => (self.i18n.t("status.offline").to_owned(), TEXT_DIM),
        };
        let name_color = if in_this_call { IN_CALL } else { TEXT };
        let unread = self.chats.get(&f.addr).map_or(0, |c| c.unread);
        let selected = self.active_tab.as_deref() == Some(&f.addr);

        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, CornerRadius::ZERO, SEG_BG);
        } else if resp.hovered() {
            p.rect_filled(rect, CornerRadius::ZERO, ROW_BG);
        }
        let av =
            egui::Rect::from_min_size(pos2(rect.left() + 14.0, rect.top() + 8.0), vec2(36.0, 36.0));
        w::paint_avatar(p, av, &f.name, in_this_call.then_some(IN_CALL));
        let tx = av.right() + 12.0;
        p.text(
            pos2(tx, rect.top() + 17.0),
            Align2::LEFT_CENTER,
            &f.name,
            FontId::proportional(15.0),
            name_color,
        );
        p.text(
            pos2(tx, rect.top() + 36.0),
            Align2::LEFT_CENTER,
            status,
            FontId::proportional(12.0),
            color,
        );
        if unread > 0 {
            let c = pos2(rect.right() - 22.0, rect.center().y);
            p.circle_filled(c, 10.0, ACCENT);
            p.text(
                c,
                Align2::CENTER_CENTER,
                unread.min(99).to_string(),
                FontId::proportional(11.0),
                Color32::WHITE,
            );
        }

        let mut action =
            (resp.clicked() || resp.double_clicked()).then(|| Action::OpenChat(f.addr.clone()));
        resp.context_menu(|ui| {
            if ui.button(self.i18n.t("friend.send_message")).clicked() {
                action = Some(Action::OpenChat(f.addr.clone()));
                ui.close();
            }
            let can_call = self.engine.is_some()
                && *call == CallState::Idle
                && addr.is_some()
                && f.key().is_some();
            if ui
                .add_enabled(can_call, egui::Button::new(self.i18n.t("call.start")))
                .clicked()
            {
                action = Some(Action::Call(f.addr.clone()));
                ui.close();
            }
            if ui.button(self.i18n.t("friend.edit")).clicked() {
                action = Some(Action::Edit(f.addr.clone()));
                ui.close();
            }
            ui.separator();
            if ui
                .button(RichText::new(self.i18n.t("friend.remove")).color(RED))
                .clicked()
            {
                action = Some(Action::Remove(f.addr.clone()));
                ui.close();
            }
        });
        action
    }

    /// Name of the other side of `call`; `None` when idle.
    pub(super) fn call_name(&self, call: &CallState) -> Option<String> {
        let peer = call.peer()?;
        Some(match call {
            CallState::Incoming(_, n) if self.friend_by_addr(peer).is_none() => n.clone(),
            _ => self.peer_name(peer),
        })
    }

    pub(super) fn voice_panel(&mut self, ui: &mut Ui, call: &CallState) {
        let Some(name) = self.call_name(call) else {
            return;
        };
        let state = match call {
            CallState::Outgoing(_) => self.i18n.t("call.calling"),
            CallState::Incoming(..) => self.i18n.t("call.ringing"),
            _ => self.i18n.t("call.connected"),
        };
        ui.label(
            RichText::new(self.i18n.t("voice.header"))
                .size(11.0)
                .color(TEXT_DIM)
                .strong(),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            w::avatar(ui, &name, 32.0, Some(IN_CALL));
            ui.vertical(|ui| {
                ui.label(RichText::new(&name).size(14.0).color(IN_CALL));
                ui.label(RichText::new(state).size(12.0).color(TEXT_DIM));
            });
        });
        let Some(engine) = &self.engine else { return };
        if matches!(call, CallState::Active(_)) {
            ui.add_space(6.0);
            let width = ui.available_width();
            let tx = engine.is_transmitting();
            ui.horizontal(|ui| {
                ui.label(RichText::new("🎤").color(if tx { GREEN } else { TEXT_DIM }));
                w::level_meter(
                    ui,
                    width - 30.0,
                    engine.mic_level_db(),
                    self.settings.threshold_db(),
                    true,
                );
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔊").color(TEXT_DIM));
                w::level_meter(ui, width - 30.0, engine.remote_level_db(), None, true);
            });
            let hint = match (self.settings.mode, self.settings.ptt_key) {
                (TransmitMode::PushToTalk, Some(k)) => Some(self.i18n.tf(
                    "voice.ptt_hint",
                    &[("key", &audio_turbo_core::hotkey::key_name(k))],
                )),
                (TransmitMode::PushToMute, Some(k)) => Some(self.i18n.tf(
                    "voice.ptm_hint",
                    &[("key", &audio_turbo_core::hotkey::key_name(k))],
                )),
                (TransmitMode::OpenMic, _) => None,
                _ => Some(self.i18n.t("voice.no_key_hint").to_owned()),
            };
            if let Some(h) = hint {
                w::sublabel(ui, &h);
            }
            let (sent, received) = engine.voice_packets();
            ui.label(
                RichText::new(self.i18n.tf(
                    "voice.packets",
                    &[
                        ("sent", &sent.to_string()),
                        ("received", &received.to_string()),
                    ],
                ))
                .size(11.0)
                .color(TEXT_DIM),
            )
            .on_hover_text(self.i18n.t("voice.packets_hint"));
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if matches!(call, CallState::Active(_)) {
                let muted = engine.is_muted();
                let label = if muted {
                    self.i18n.t("voice.unmute")
                } else {
                    self.i18n.t("voice.mute")
                };
                if w::button(ui, label).clicked() {
                    engine.set_muted(!muted);
                }
            }
            if let CallState::Incoming(..) = call
                && w::primary_button(ui, self.i18n.t("call.accept")).clicked()
                && let Err(e) = engine.accept_call()
            {
                let msg = self
                    .i18n
                    .tf("error.call_failed", &[("error", &e.to_string())]);
                self.toasts.push((msg, Instant::now()));
            }
            let hang = match call {
                CallState::Incoming(..) => self.i18n.t("call.decline"),
                CallState::Outgoing(_) => self.i18n.t("call.cancel"),
                _ => self.i18n.t("call.leave"),
            };
            if w::danger_button(ui, hang).clicked() {
                engine.hangup();
            }
        });
    }
}
