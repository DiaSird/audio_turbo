//! Event pumps: engine events, background jobs, user actions and image input.

use super::{
    Action, AddFriend, App, Body, ChatImage, ChatLine, IMAGE_EXTENSIONS, ImageStatus, LineKind,
    PreviewState,
};
use crate::ui::media::{self, Job, Source};
use crate::ui::settings_view::KeyTarget;
use crate::ui::util;
use audio_turbo_core::NetEvent;
use audio_turbo_core::net::resolve;
use eframe::egui::{self, TextureOptions};
use std::path::PathBuf;
use std::sync::Arc;

impl App {
    pub(super) fn apply_action(&mut self, action: Action) {
        match action {
            Action::OpenChat(k) => self.open_chat(&k),
            Action::Call(k) => self.start_call(&k),
            Action::Edit(k) => {
                if let Some(i) = self.settings.friends.iter().position(|f| f.addr == k) {
                    let f = &self.settings.friends[i];
                    self.add_friend = Some(AddFriend {
                        name: f.name.clone(),
                        addr: f.addr.clone(),
                        key: f.public_key.clone(),
                        editing: Some(i),
                        error: None,
                    });
                }
            }
            Action::Remove(k) => {
                if self
                    .call_state()
                    .peer()
                    .is_some_and(|p| resolve(&k).is_ok_and(|a| a.ip() == p.ip()))
                    && let Some(e) = &self.engine
                {
                    e.hangup();
                }
                self.settings.friends.retain(|f| f.addr != k);
                self.tabs.retain(|t| *t != k);
                self.chats.remove(&k);
                if self.active_tab.as_deref() == Some(&k) {
                    self.active_tab = self.tabs.last().cloned();
                }
            }
        }
    }

    pub(super) fn pump_events(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.events.clone() else {
            return;
        };
        let chat_visible = self.chat_visible(ctx);
        while let Ok(ev) = rx.try_recv() {
            match ev {
                NetEvent::PublicAddress(addr) => self.public_addr = Some(addr),
                NetEvent::Message { from, name, text } => {
                    let Some(i) = self.friend_by_addr(from) else {
                        continue;
                    };
                    let key = self.settings.friends[i].addr.clone();
                    if !self.tabs.contains(&key) {
                        self.tabs.push(key.clone());
                        if self.active_tab.is_none() {
                            self.active_tab = Some(key.clone());
                        }
                    }
                    let visible = chat_visible && self.active_tab.as_deref() == Some(&key);
                    let chat = self.chats.entry(key).or_default();
                    chat.lines.push(ChatLine {
                        kind: LineKind::Theirs,
                        name,
                        body: Body::Text(text),
                        time: util::now_hhmm(),
                    });
                    if !visible {
                        chat.unread += 1;
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Informational,
                        ));
                    }
                }
                NetEvent::Invite { .. } => {
                    self.announce_call(ctx);
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Critical,
                    ));
                }
                NetEvent::CallStarted(peer) => {
                    if let Some(i) = self.friend_by_addr(peer) {
                        let key = self.settings.friends[i].addr.clone();
                        let msg = self.i18n.t("chat.system.call_started").to_owned();
                        self.system_line(&key, msg);
                        self.settings.last_call = Some(key);
                    }
                }
                NetEvent::CallEnded { peer, reason } => {
                    let reason_text = self
                        .i18n
                        .t(&format!("call.end.{}", reason.key()))
                        .to_owned();
                    let name = self.peer_name(peer);
                    if let Some(i) = self.friend_by_addr(peer) {
                        let key = self.settings.friends[i].addr.clone();
                        let msg = self
                            .i18n
                            .tf("chat.system.call_ended", &[("reason", &reason_text)]);
                        self.system_line(&key, msg);
                    }
                    self.toast(format!("{name}: {reason_text}"));
                }
                NetEvent::Image { from, data } => {
                    let Some(i) = self.friend_by_addr(from) else {
                        continue;
                    };
                    let f = &self.settings.friends[i];
                    media::decode_incoming(
                        self.jobs_tx.clone(),
                        f.addr.clone(),
                        f.name.clone(),
                        data,
                    );
                }
                NetEvent::ImageSent { id, ok } => {
                    let status = if ok {
                        ImageStatus::Delivered
                    } else {
                        ImageStatus::Failed
                    };
                    for chat in self.chats.values_mut() {
                        for line in &mut chat.lines {
                            if let Body::Image(img) = &mut line.body
                                && img.status == ImageStatus::Sending(id)
                            {
                                img.status = status;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Applies finished background jobs.
    pub(super) fn pump_jobs(&mut self, ctx: &egui::Context) {
        let chat_visible = self.chat_visible(ctx);
        while let Ok(job) = self.jobs_rx.try_recv() {
            match job {
                Job::Outgoing { key, data, image } => {
                    let texture = ctx.load_texture("chat-image", image, TextureOptions::LINEAR);
                    let result = match &self.engine {
                        Some(engine) => self
                            .reachable(&key)
                            .and_then(|addr| engine.send_image(addr, data.clone())),
                        None => Err(anyhow::anyhow!(self.i18n.t("status.offline").to_owned())),
                    };
                    let status = match &result {
                        Ok(id) => ImageStatus::Sending(*id),
                        Err(_) => ImageStatus::Failed,
                    };
                    self.chats
                        .entry(key.clone())
                        .or_default()
                        .lines
                        .push(ChatLine {
                            kind: LineKind::Mine,
                            name: self.settings.display_name.clone(),
                            body: Body::Image(ChatImage {
                                texture,
                                data: Arc::new(data),
                                status,
                            }),
                            time: util::now_hhmm(),
                        });
                    if let Err(e) = result {
                        let msg = self
                            .i18n
                            .tf("error.send_failed", &[("error", &e.to_string())]);
                        self.system_line(&key, msg);
                    }
                }
                Job::Incoming {
                    key,
                    name,
                    data,
                    image,
                } => {
                    let texture = ctx.load_texture("chat-image", image, TextureOptions::LINEAR);
                    if !self.tabs.contains(&key) {
                        self.tabs.push(key.clone());
                        if self.active_tab.is_none() {
                            self.active_tab = Some(key.clone());
                        }
                    }
                    let visible = chat_visible && self.active_tab.as_deref() == Some(&key);
                    let chat = self.chats.entry(key).or_default();
                    chat.lines.push(ChatLine {
                        kind: LineKind::Theirs,
                        name,
                        body: Body::Image(ChatImage {
                            texture,
                            data: Arc::new(data),
                            status: ImageStatus::Received,
                        }),
                        time: util::now_hhmm(),
                    });
                    if !visible {
                        chat.unread += 1;
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Informational,
                        ));
                    }
                }
                Job::Failed { key, error } => {
                    let msg = self.i18n.tf("error.image_failed", &[("error", &error)]);
                    self.system_line(&key, msg);
                }
                Job::Preview { url, preview } => {
                    let state = match preview {
                        Some(mut preview) => {
                            let texture = preview.image.take().map(|img| {
                                ctx.load_texture("link-preview", img, TextureOptions::LINEAR)
                            });
                            PreviewState::Ready { preview, texture }
                        }
                        None => PreviewState::None,
                    };
                    self.previews.insert(url, state);
                }
            }
        }
    }

    /// Sends an image to the active chat (encoding happens in the background).
    pub(super) fn send_image(&self, source: Source) {
        if let Some(key) = self.active_tab.clone() {
            media::prepare_outgoing(self.jobs_tx.clone(), key, source);
        }
    }

    /// Clipboard images (Ctrl+V) and files dropped onto the window.
    pub(super) fn handle_image_input(&mut self, ctx: &egui::Context) {
        if self.active_tab.is_none() || self.settings_open || self.add_friend.is_some() {
            return;
        }
        let (pasted, dropped) = ctx.input(|i| {
            let pasted: Vec<_> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PasteImage(img) => Some(Arc::clone(img)),
                    _ => None,
                })
                .collect();
            let dropped: Vec<PathBuf> = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (pasted, dropped)
        });
        for img in pasted {
            self.send_image(Source::Pixels(img));
        }
        for path in dropped {
            let is_image = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
            if is_image {
                self.send_image(Source::File(path));
            } else if let Some(key) = self.active_tab.clone() {
                let msg = self.i18n.t("error.not_an_image").to_owned();
                self.system_line(&key, msg);
            }
        }
    }

    pub(super) fn attach_image(&self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(self.i18n.t("chat.image_files"), &IMAGE_EXTENSIONS)
            .pick_file()
        {
            self.send_image(Source::File(path));
        }
    }

    pub(super) fn poll_key_capture(&mut self) {
        let (Some(target), Some(engine)) = (self.capture, &self.engine) else {
            return;
        };
        if let Some(result) = engine.poll_captured_key() {
            if let Some(vk) = result {
                match target {
                    KeyTarget::MuteToggle => self.settings.mute_toggle_key = Some(vk),
                    KeyTarget::PushToTalk => self.settings.ptt_key = Some(vk),
                }
            }
            self.capture = None;
        } else if !engine.is_capturing_key() {
            self.capture = None;
        }
    }
}
