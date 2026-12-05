//! Main window: friends list, chat tabs, voice panel and dialogs.
//!
//! The layout follows the Steam friends & chat window: the friends list on the
//! left with your own profile on top and the active voice chat docked at the
//! bottom, and tabbed chats on the right with a "Start voice chat" button in
//! the chat header.

use super::i18n::I18n;
use super::media::{self, Job, LinkPreview, Source};
use super::settings_view::{KeyTarget, Page};
use super::theme::*;
use super::{util, widgets as w};
use audio_turbo::net::resolve;
use audio_turbo::{CallState, Engine, Friend, NetEvent, Settings, TransmitMode};
use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Key, KeyboardShortcut, Layout,
    Margin, Modifiers, RichText, ScrollArea, Sense, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Delay between the last settings change and writing the file.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// How long a toast notification stays on screen.
const TOAST_TIME: Duration = Duration::from_secs(5);
/// Maximum chat message length accepted by the input box.
const MAX_MESSAGE_CHARS: usize = 500;
/// Link previews fetched per message.
const MAX_PREVIEWS_PER_MESSAGE: usize = 3;
/// Largest size of an image thumbnail in the chat.
const THUMB_MAX: egui::Vec2 = egui::vec2(360.0, 280.0);
/// Image file extensions offered by the attach dialog.
const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Who wrote a chat line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Mine,
    Theirs,
    /// Call started / ended, delivery errors, ...
    System,
}

struct ChatLine {
    kind: LineKind,
    name: String,
    body: Body,
    time: String,
}

/// Content of a chat line.
enum Body {
    Text(String),
    Image(ChatImage),
}

/// An image in the chat.
struct ChatImage {
    texture: TextureHandle,
    /// Encoded bytes as transmitted (for "Save image").
    data: Arc<Vec<u8>>,
    status: ImageStatus,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageStatus {
    /// Our image, transfer id still in flight.
    Sending(u32),
    Delivered,
    Failed,
    /// Received from the friend.
    Received,
}

/// State of a link preview, keyed by URL.
enum PreviewState {
    Loading,
    Ready {
        preview: LinkPreview,
        texture: Option<TextureHandle>,
    },
    None,
}

/// Conversation with one friend.
#[derive(Default)]
struct Chat {
    lines: Vec<ChatLine>,
    input: String,
    unread: u32,
}

/// State of the "Add a friend" dialog.
#[derive(Default)]
struct AddFriend {
    name: String,
    addr: String,
    error: Option<String>,
}

/// Deferred friend-list action (collected while iterating, applied after).
enum Action {
    OpenChat(String),
    Call(String),
    Remove(String),
}

/// The application.
pub struct App {
    pub(super) settings: Settings,
    path: PathBuf,
    saved: Settings,
    changed_at: Option<Instant>,
    pub(super) engine: Option<Engine>,
    events: Option<Receiver<NetEvent>>,
    pub(super) engine_error: Option<String>,
    pub(super) running_port: Option<u16>,
    pub(super) i18n: I18n,
    /// Chats keyed by [`Friend::addr`].
    chats: HashMap<String, Chat>,
    tabs: Vec<String>,
    active_tab: Option<String>,
    pub(super) settings_open: bool,
    pub(super) page: Page,
    add_friend: Option<AddFriend>,
    pub(super) capture: Option<KeyTarget>,
    toasts: Vec<(String, Instant)>,
    pub(super) local_ips: Vec<IpAddr>,
    /// `friends` as of the last address resolution, and the results.
    resolved_for: Vec<Friend>,
    resolved: Vec<Option<SocketAddr>>,
    /// Background jobs (image encode/decode, link previews).
    jobs_tx: Sender<Job>,
    jobs_rx: Receiver<Job>,
    previews: HashMap<String, PreviewState>,
    /// Full-size image viewer.
    viewer: Option<(TextureHandle, Arc<Vec<u8>>)>,
}

impl App {
    /// Loads settings from `path` and starts the engine.
    pub fn new(cc: &eframe::CreationContext<'_>, path: PathBuf) -> Self {
        super::theme::apply(&cc.egui_ctx);
        let settings = Settings::load(&path);
        let (jobs_tx, jobs_rx) = crossbeam_channel::unbounded();
        let mut app = Self {
            jobs_tx,
            jobs_rx,
            previews: HashMap::new(),
            viewer: None,
            i18n: I18n::new(settings.language),
            saved: settings.clone(),
            settings,
            path,
            changed_at: None,
            engine: None,
            events: None,
            engine_error: None,
            running_port: None,
            chats: HashMap::new(),
            tabs: Vec::new(),
            active_tab: None,
            settings_open: false,
            page: Page::Voice,
            add_friend: None,
            capture: None,
            toasts: Vec::new(),
            local_ips: util::local_addresses(),
            resolved_for: Vec::new(),
            resolved: Vec::new(),
        };
        app.start_engine();
        app
    }

    /// (Re)starts the engine, e.g. after the listen port changed.
    pub(super) fn start_engine(&mut self) {
        // Drop the old engine first so that its UDP port is released. Its
        // receive thread notices the stop flag within ~100 ms, so retry a few
        // times before giving up.
        self.engine = None;
        self.events = None;
        let mut last_err = None;
        for _ in 0..10 {
            match Engine::start(&self.settings) {
                Ok((engine, events)) => {
                    self.running_port = engine.local_port();
                    self.engine = Some(engine);
                    self.events = Some(events);
                    self.engine_error = None;
                    return;
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        self.running_port = None;
        self.engine_error = last_err.map(|e| e.to_string());
    }

    fn call_state(&self) -> CallState {
        self.engine
            .as_ref()
            .map(Engine::call_state)
            .unwrap_or(CallState::Idle)
    }

    fn toast(&mut self, text: String) {
        self.toasts.push((text, Instant::now()));
    }

    // ---------------------------------------------------------------- friends

    fn refresh_resolved(&mut self) {
        if self.resolved_for != self.settings.friends {
            self.resolved = self
                .settings
                .friends
                .iter()
                .map(|f| resolve(&f.addr).ok())
                .collect();
            self.resolved_for = self.settings.friends.clone();
        }
    }

    /// Index of the friend at `addr` (exact match first, then same IP).
    fn friend_by_addr(&self, addr: SocketAddr) -> Option<usize> {
        self.resolved
            .iter()
            .position(|r| *r == Some(addr))
            .or_else(|| {
                self.resolved
                    .iter()
                    .position(|r| r.is_some_and(|r| r.ip() == addr.ip()))
            })
    }

    fn friend_by_key(&self, key: &str) -> Option<usize> {
        self.settings.friends.iter().position(|f| f.addr == key)
    }

    fn peer_name(&self, addr: SocketAddr) -> String {
        self.friend_by_addr(addr)
            .map(|i| self.settings.friends[i].name.clone())
            .unwrap_or_else(|| addr.to_string())
    }

    fn open_chat(&mut self, key: &str) {
        if !self.tabs.iter().any(|t| t == key) {
            self.tabs.push(key.to_owned());
        }
        self.active_tab = Some(key.to_owned());
        self.chats.entry(key.to_owned()).or_default().unread = 0;
    }

    fn system_line(&mut self, key: &str, text: String) {
        self.chats
            .entry(key.to_owned())
            .or_default()
            .lines
            .push(ChatLine {
                kind: LineKind::System,
                name: String::new(),
                body: Body::Text(text),
                time: util::now_hhmm(),
            });
    }

    fn start_call(&mut self, key: &str) {
        let Some(engine) = &self.engine else { return };
        let result = resolve(key).and_then(|addr| engine.start_call(addr));
        if let Err(e) = result {
            let msg = self
                .i18n
                .tf("error.call_failed", &[("error", &e.to_string())]);
            self.toast(msg);
        }
        self.open_chat(key);
    }

    fn send_current(&mut self, key: &str) {
        let Some(chat) = self.chats.get_mut(key) else {
            return;
        };
        let text = chat.input.trim().to_owned();
        if text.is_empty() {
            return;
        }
        chat.input.clear();
        let result = match &self.engine {
            Some(engine) => resolve(key).and_then(|addr| engine.send_message(addr, &text)),
            None => Err(anyhow::anyhow!(self.i18n.t("status.offline").to_owned())),
        };
        let chat = self.chats.get_mut(key).expect("chat exists");
        chat.lines.push(ChatLine {
            kind: LineKind::Mine,
            name: self.settings.display_name.clone(),
            body: Body::Text(text),
            time: util::now_hhmm(),
        });
        if let Err(e) = result {
            let msg = self
                .i18n
                .tf("error.send_failed", &[("error", &e.to_string())]);
            self.system_line(key, msg);
        }
    }

    fn apply_action(&mut self, action: Action) {
        match action {
            Action::OpenChat(k) => self.open_chat(&k),
            Action::Call(k) => self.start_call(&k),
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

    // ----------------------------------------------------------------- events

    fn pump_events(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.events.clone() else {
            return;
        };
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        while let Ok(ev) = rx.try_recv() {
            match ev {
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
                    let visible = focused && self.active_tab.as_deref() == Some(&key);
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
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Critical,
                    ));
                }
                NetEvent::CallStarted(peer) => {
                    if let Some(i) = self.friend_by_addr(peer) {
                        let key = self.settings.friends[i].addr.clone();
                        let msg = self.i18n.t("chat.system.call_started").to_owned();
                        self.system_line(&key, msg);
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
    fn pump_jobs(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        while let Ok(job) = self.jobs_rx.try_recv() {
            match job {
                Job::Outgoing { key, data, image } => {
                    let texture = ctx.load_texture("chat-image", image, TextureOptions::LINEAR);
                    let result = match &self.engine {
                        Some(engine) => {
                            resolve(&key).and_then(|addr| engine.send_image(addr, data.clone()))
                        }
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
                    let visible = focused && self.active_tab.as_deref() == Some(&key);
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
    fn send_image(&mut self, source: Source) {
        if let Some(key) = self.active_tab.clone() {
            media::prepare_outgoing(self.jobs_tx.clone(), key, source);
        }
    }

    /// Clipboard images (Ctrl+V) and files dropped onto the window.
    fn handle_image_input(&mut self, ctx: &egui::Context) {
        if self.active_tab.is_none() || self.settings_open || self.add_friend.is_some() {
            return;
        }
        let (pasted, dropped) = ctx.input(|i| {
            let pasted: Vec<_> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PasteImage(img) => Some(img.clone()),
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

    fn attach_image(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(self.i18n.t("chat.image_files"), &IMAGE_EXTENSIONS)
            .pick_file()
        {
            self.send_image(Source::File(path));
        }
    }

    fn poll_key_capture(&mut self) {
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

    fn autosave(&mut self) {
        if self.settings == self.saved {
            self.changed_at = None;
            return;
        }
        let since = *self.changed_at.get_or_insert_with(Instant::now);
        if since.elapsed() >= SAVE_DELAY {
            self.save();
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save(&self.path) {
            let msg = self
                .i18n
                .tf("error.save_failed", &[("error", &e.to_string())]);
            self.toast(msg);
        }
        self.saved = self.settings.clone();
        self.changed_at = None;
    }

    // ------------------------------------------------------------ left panel

    fn friends_panel(&mut self, ui: &mut Ui) {
        let call = self.call_state();
        // Own profile.
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            let (status, color) = match (&self.engine, &call) {
                (None, _) => (self.i18n.t("status.offline"), TEXT_DIM),
                (Some(_), CallState::Active(_)) => (self.i18n.t("status.in_voice"), IN_CALL),
                _ => (self.i18n.t("status.online"), ONLINE),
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

    fn friend_row(&self, ui: &mut Ui, i: usize, call: &CallState) -> Option<Action> {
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
            _ => (f.addr.clone(), TEXT_DIM),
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

        let mut action = None;
        if resp.clicked() || resp.double_clicked() {
            action = Some(Action::OpenChat(f.addr.clone()));
        }
        resp.context_menu(|ui| {
            if ui.button(self.i18n.t("friend.send_message")).clicked() {
                action = Some(Action::OpenChat(f.addr.clone()));
                ui.close();
            }
            let can_call = self.engine.is_some() && *call == CallState::Idle && addr.is_some();
            if ui
                .add_enabled(can_call, egui::Button::new(self.i18n.t("call.start")))
                .clicked()
            {
                action = Some(Action::Call(f.addr.clone()));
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

    fn voice_panel(&mut self, ui: &mut Ui, call: &CallState) {
        let Some(peer) = call.peer() else { return };
        let name = match call {
            CallState::Incoming(_, n) if self.friend_by_addr(peer).is_none() => n.clone(),
            _ => self.peer_name(peer),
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
                    &[("key", &audio_turbo::hotkey::key_name(k))],
                )),
                (TransmitMode::PushToMute, Some(k)) => Some(self.i18n.tf(
                    "voice.ptm_hint",
                    &[("key", &audio_turbo::hotkey::key_name(k))],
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
        ui.horizontal(|ui| {
            if matches!(call, CallState::Active(_)) && self.settings.mode == TransmitMode::OpenMic {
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

    // ---------------------------------------------------------- chat area

    fn chat_area(&mut self, ui: &mut Ui) {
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
                                open_viewer = Some((img.texture.clone(), img.data.clone()));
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

    fn image_viewer(&mut self, ctx: &egui::Context) {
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

    fn welcome(&mut self, ui: &mut Ui) {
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

    fn tab_bar(&mut self, ui: &mut Ui) {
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

    fn chat_header(&mut self, ui: &mut Ui, friend: &Friend) {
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

    // --------------------------------------------------------------- dialogs

    fn incoming_call_modal(&mut self, ctx: &egui::Context) {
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

    fn add_friend_window(&mut self, ctx: &egui::Context) {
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

    fn show_toasts(&mut self, ctx: &egui::Context) {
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.i18n.set_language(self.settings.language);
        self.refresh_resolved();
        self.pump_events(&ctx);
        self.pump_jobs(&ctx);
        self.handle_image_input(&ctx);
        if let Some(engine) = &mut self.engine {
            engine.apply(&self.settings);
            engine.poll_hotkey();
            // The microphone test only runs while the settings window is open.
            if !self.settings_open && engine.mic_test() {
                engine.set_mic_test(false);
            }
        }
        self.poll_key_capture();
        self.autosave();

        egui::Panel::left("friends")
            .resizable(false)
            .exact_size(280.0)
            .frame(Frame::new().fill(PANEL))
            .show(ui, |ui| self.friends_panel(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG))
            .show(ui, |ui| self.chat_area(ui));

        self.image_viewer(&ctx);
        self.incoming_call_modal(&ctx);
        self.add_friend_window(&ctx);
        if self.settings_open {
            self.settings_window(&ctx);
        }
        self.show_toasts(&ctx);
        // Meters and network events need continuous updates.
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    fn on_exit(&mut self) {
        if self.settings != self.saved {
            self.save();
        }
    }
}

/// Whether two optional addresses share an IP (the port may differ when the
/// peer's traffic passes through a NAT or VPN).
fn same_ip(a: Option<SocketAddr>, b: Option<SocketAddr>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.ip() == b.ip())
}

/// Scales `size` down (never up) to fit into `max`.
fn fit(size: egui::Vec2, max: egui::Vec2) -> egui::Vec2 {
    let scale = (max.x / size.x).min(max.y / size.y).min(1.0);
    size * scale
}

/// Message text with clickable links.
fn message_text(ui: &mut Ui, i18n: &I18n, text: &str, urls: &[std::ops::Range<usize>]) {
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
fn open_in_browser(ctx: &egui::Context, url: &str) {
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

/// Right-click menu of a link: open in browser / copy.
fn link_menu(resp: &egui::Response, i18n: &I18n, url: &str) {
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
fn preview_card(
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
fn chat_image(ui: &mut Ui, i18n: &I18n, img: &ChatImage) -> bool {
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
fn save_image(data: &[u8]) {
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
