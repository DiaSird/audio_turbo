//! Right panel: chat tabs, header, message list, composer and image viewer.

use super::message::{chat_image, fit, message_text, preview_card, save_image};
use super::{
    AddFriend, App, Body, LineKind, MAX_MESSAGE_CHARS, MAX_PREVIEWS_PER_MESSAGE, PreviewState,
    same_ip,
};
use crate::ui::media::{self};
use crate::ui::theme::*;
use crate::ui::{util, widgets as w};
use audio_turbo_core::net::resolve;
use audio_turbo_core::{CallState, Friend};
use eframe::egui::{
    self, Align, Align2, CornerRadius, FontId, Frame, Key, KeyboardShortcut, Layout, Margin,
    Modifiers, RichText, ScrollArea, Ui, vec2,
};
use std::net::SocketAddr;
use std::sync::Arc;

impl App {
    pub(super) fn chat_area(&mut self, ui: &mut Ui) {
        if let Some(err) = self.engine_error.clone() {
            Frame::new()
                .fill(RED.gamma_multiply(0.25))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let port = self.settings.listen_port.to_string();
                    ui.label(
                        self.i18n
                            .tf("error.engine", &[("port", &port), ("error", &err)]),
                    );
                    if w::button(ui, self.i18n.t("error.retry")).clicked() {
                        self.start_engine();
                    }
                });
        }
        let Some(key) = self.active_tab.clone() else {
            self.welcome(ui);
            return;
        };
        let focused = ui.ctx().input(|i| i.viewport().focused.unwrap_or(true));
        if focused && let Some(c) = self.chats.get_mut(&key) {
            c.unread = 0;
        }
        self.tab_bar(ui);
        let Some(fi) = self.friend_by_key(&key) else {
            self.active_tab = None;
            return;
        };
        let friend = self.settings.friends[fi].clone();
        self.chat_header(ui, &friend);

        // Input box at the bottom.
        let mut send = false;
        let mut attach = false;
        egui::Panel::bottom("chat_input")
            .resizable(false)
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::same(12)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let chat = self.chats.entry(key.clone()).or_default();
                    let send_w = 130.0;
                    let edit = egui::TextEdit::multiline(&mut chat.input)
                        .desired_rows(2)
                        .desired_width(ui.available_width() - send_w)
                        .char_limit(MAX_MESSAGE_CHARS)
                        .hint_text(self.i18n.t("chat.placeholder"))
                        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
                    let resp = ui.add(edit);
                    if resp.has_focus()
                        && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift)
                    {
                        send = true;
                        resp.request_focus();
                    }
                    if w::icon_button(ui, "🖼")
                        .on_hover_text(self.i18n.t("chat.attach_image"))
                        .clicked()
                    {
                        attach = true;
                    }
                    if w::primary_button(ui, self.i18n.t("chat.send")).clicked() {
                        send = true;
                    }
                });
            });
        if send {
            self.send_current(&key);
        }
        if attach {
            self.attach_image();
        }

        // Message history.
        let mut open_viewer = None;
        let mut wanted_previews = Vec::new();
        let chat = self.chats.entry(key.clone()).or_default();
        let previews = &self.previews;
        let i18n = &self.i18n;
        let show_previews = self.settings.link_previews;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add_space(8.0);
                let mut prev: Option<(LineKind, &str)> = None;
                for line in &chat.lines {
                    if line.kind == LineKind::System {
                        if let Body::Text(text) = &line.body {
                            ui.horizontal(|ui| {
                                ui.add_space(16.0);
                                ui.label(
                                    RichText::new(format!("{}  {text}", line.time))
                                        .size(12.0)
                                        .color(TEXT_DIM)
                                        .italics(),
                                );
                            });
                        }
                        prev = None;
                        continue;
                    }
                    if prev != Some((line.kind, line.name.as_str())) {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            let color = if line.kind == LineKind::Mine {
                                ONLINE
                            } else {
                                IN_CALL
                            };
                            ui.label(RichText::new(&line.name).size(14.0).strong().color(color));
                            ui.label(RichText::new(&line.time).size(11.0).color(TEXT_DIM));
                        });
                    }
                    prev = Some((line.kind, line.name.as_str()));
                    match &line.body {
                        Body::Text(text) => {
                            let urls = media::find_urls(text);
                            message_text(ui, i18n, text, &urls);
                            if show_previews {
                                for r in urls.into_iter().take(MAX_PREVIEWS_PER_MESSAGE) {
                                    let url = &text[r];
                                    match previews.get(url) {
                                        None => wanted_previews.push(url.to_owned()),
                                        Some(state) => {
                                            if let Some(tex) = preview_card(ui, i18n, url, state) {
                                                open_viewer = Some((tex, Arc::new(Vec::new())));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Body::Image(img) => {
                            if chat_image(ui, i18n, img) {
                                open_viewer = Some((img.texture.clone(), Arc::clone(&img.data)));
                            }
                        }
                    }
                }
                ui.add_space(8.0);
            });
        for url in wanted_previews {
            self.previews.insert(url.clone(), PreviewState::Loading);
            media::fetch_preview(self.jobs_tx.clone(), url);
        }
        if open_viewer.is_some() {
            self.viewer = open_viewer;
        }

        // Drop hint while files are dragged over the window.
        if ui.ctx().input(|i| !i.raw.hovered_files.is_empty()) {
            let rect = ui.max_rect();
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, BG.gamma_multiply(0.85));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                self.i18n.t("chat.drop_image"),
                FontId::proportional(20.0),
                ACCENT_HOVER,
            );
        }
    }

    pub(super) fn image_viewer(&mut self, ctx: &egui::Context) {
        let Some((texture, data)) = self.viewer.clone() else {
            return;
        };
        let mut close = false;
        let screen = ctx.content_rect();
        let modal = egui::Modal::new(egui::Id::unique("image_viewer")).show(ctx, |ui| {
            let max = screen.size() * 0.85 - vec2(0.0, 60.0);
            let size = fit(texture.resolution_vec2(), max);
            ui.add(egui::Image::new((texture.id(), size)));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !data.is_empty() && w::button(ui, self.i18n.t("image.save")).clicked() {
                    save_image(&data);
                }
                if w::button(ui, self.i18n.t("image.close")).clicked() {
                    close = true;
                }
            });
        });
        if close || modal.should_close() {
            self.viewer = None;
        }
    }

    pub(super) fn welcome(&mut self, ui: &mut Ui) {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(self.i18n.t("welcome.title"))
                    .size(24.0)
                    .strong(),
            );
            ui.add_space(10.0);
            w::sublabel(ui, self.i18n.t("welcome.body"));
            ui.add_space(6.0);
            w::sublabel(ui, self.i18n.t("welcome.vpn"));
            ui.add_space(16.0);
            if let Some(port) = self.running_port {
                ui.label(RichText::new(self.i18n.t("connection.your_addresses")).color(TEXT_DIM));
                for ip in &self.local_ips {
                    let tag = if util::is_vpn_like(*ip) {
                        "  (VPN)"
                    } else {
                        ""
                    };
                    ui.label(
                        RichText::new(format!("{}{tag}", SocketAddr::new(*ip, port)))
                            .monospace()
                            .size(15.0),
                    );
                }
            }
            ui.add_space(16.0);
            if w::primary_button(ui, self.i18n.t("friend.add.title")).clicked() {
                self.add_friend = Some(AddFriend::default());
            }
        });
    }

    pub(super) fn tab_bar(&mut self, ui: &mut Ui) {
        let mut select = None;
        let mut close = None;
        Frame::new()
            .fill(PANEL)
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    for key in &self.tabs {
                        let name = self
                            .friend_by_key(key)
                            .map_or(key.as_str(), |i| self.settings.friends[i].name.as_str());
                        let unread = self.chats.get(key).map_or(0, |c| c.unread);
                        let active = self.active_tab.as_deref() == Some(key.as_str());
                        let (clicked, closed) = w::tab(ui, name, active, unread);
                        if clicked {
                            select = Some(key.clone());
                        }
                        if closed {
                            close = Some(key.clone());
                        }
                    }
                });
            });
        if let Some(k) = select {
            self.open_chat(&k);
        }
        if let Some(k) = close {
            self.tabs.retain(|t| *t != k);
            if self.active_tab.as_deref() == Some(&k) {
                self.active_tab = self.tabs.last().cloned();
            }
        }
    }

    pub(super) fn chat_header(&mut self, ui: &mut Ui, friend: &Friend) {
        let call = self.call_state();
        let addr = resolve(&friend.addr).ok();
        let this_call = same_ip(call.peer(), addr);
        let mut start = false;
        Frame::new()
            .fill(ROW_BG)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    w::avatar(ui, &friend.name, 40.0, this_call.then_some(IN_CALL));
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&friend.name).size(17.0).strong());
                        ui.label(
                            RichText::new(&friend.addr)
                                .size(12.0)
                                .color(TEXT_DIM)
                                .monospace(),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let Some(engine) = &self.engine else { return };
                        match &call {
                            CallState::Idle => {
                                let resp = ui.add_enabled_ui(addr.is_some(), |ui| {
                                    w::primary_button(ui, self.i18n.t("call.start"))
                                });
                                start = resp.inner.clicked();
                            }
                            CallState::Outgoing(_) if this_call => {
                                if w::danger_button(ui, self.i18n.t("call.cancel")).clicked() {
                                    engine.hangup();
                                }
                                w::sublabel(ui, self.i18n.t("call.calling"));
                            }
                            CallState::Incoming(..) if this_call => {
                                if w::danger_button(ui, self.i18n.t("call.decline")).clicked() {
                                    engine.hangup();
                                }
                                if w::primary_button(ui, self.i18n.t("call.accept")).clicked() {
                                    let _ = engine.accept_call();
                                }
                            }
                            CallState::Active(_) if this_call => {
                                if w::danger_button(ui, self.i18n.t("call.leave")).clicked() {
                                    engine.hangup();
                                }
                                ui.label(
                                    RichText::new(self.i18n.t("status.in_voice")).color(IN_CALL),
                                );
                            }
                            _ => {
                                w::sublabel(ui, self.i18n.t("call.busy"));
                            }
                        }
                    });
                });
            });
        if start {
            self.start_call(&friend.addr);
        }
    }
}
