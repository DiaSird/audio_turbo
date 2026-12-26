//! Main window: friends list, chat tabs, voice panel and dialogs.
//!
//! The layout follows the Steam friends & chat window: the friends list on the
//! left with your own profile on top and the active voice chat docked at the
//! bottom, and tabbed chats on the right with a "Start voice chat" button in
//! the chat header.

mod chat;
mod dialogs;
mod events;
mod message;
mod mini;
mod sidebar;

use super::i18n::I18n;
use super::media::{Job, LinkPreview};
use super::settings_view::{KeyTarget, Page};
use super::theme::*;
use super::tray::Tray;
use super::util;
use audio_turbo_core::net::resolve;
use audio_turbo_core::{CallState, Engine, Friend, NetEvent, Settings, identity};
use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{self, Frame, TextureHandle, Ui};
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
    /// The friend's public key code.
    key: String,
    /// Index of the friend being edited; `None` adds a new one.
    editing: Option<usize>,
    error: Option<String>,
}

/// Deferred friend-list action (collected while iterating, applied after).
enum Action {
    OpenChat(String),
    Call(String),
    Edit(String),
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
    /// Our internet address as seen by a STUN server, once looked up.
    pub(super) public_addr: Option<SocketAddr>,
    /// `friends` as of the last address resolution, and the results.
    resolved_for: Vec<Friend>,
    resolved: Vec<Option<SocketAddr>>,
    /// Background jobs (image encode/decode, link previews).
    jobs_tx: Sender<Job>,
    jobs_rx: Receiver<Job>,
    previews: HashMap<String, PreviewState>,
    /// Full-size image viewer.
    viewer: Option<(TextureHandle, Arc<Vec<u8>>)>,
    /// `None` if the icon could not be created.
    tray: Option<Tray>,
    window: mini::WindowState,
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
            tray: Tray::new(&cc.egui_ctx, crate::ICON_RGBA, crate::ICON_SIZE).ok(),
            window: mini::WindowState::default(),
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
            public_addr: None,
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
        let path = identity::default_path();
        let me = match identity::load_or_create(&path) {
            Ok(me) => me,
            Err(e) => {
                self.running_port = None;
                self.engine_error = Some(format!("{e:#}"));
                return;
            }
        };
        for _ in 0..10 {
            match Engine::start(&self.settings, me.clone()) {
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
            .map_or(CallState::Idle, Engine::call_state)
    }

    pub(crate) fn toast(&mut self, text: String) {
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
        self.friend_by_addr(addr).map_or_else(
            || addr.to_string(),
            |i| self.settings.friends[i].name.clone(),
        )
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

    /// Address of the friend `key`, or why it cannot be reached.
    pub(super) fn reachable(&self, key: &str) -> anyhow::Result<SocketAddr> {
        if let Some(i) = self.friend_by_key(key)
            && self.settings.friends[i].key().is_none()
        {
            anyhow::bail!("{}", self.i18n.t("error.no_key"));
        }
        resolve(key)
    }

    fn start_call(&mut self, key: &str) {
        let Some(engine) = &self.engine else { return };
        let result = self.reachable(key).and_then(|addr| engine.start_call(addr));
        if let Err(e) = result {
            let msg = self
                .i18n
                .tf("error.call_failed", &[("error", &e.to_string())]);
            self.toast(msg);
        }
        self.settings.last_call = Some(key.to_owned());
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
            Some(engine) => self
                .reachable(key)
                .and_then(|addr| engine.send_message(addr, &text)),
            None => Err(anyhow::anyhow!(self.i18n.t("status.offline").to_owned())),
        };
        let Some(chat) = self.chats.get_mut(key) else {
            return;
        };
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
}

impl eframe::App for App {
    /// Everything that must go on while the window is hidden or minimized.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.i18n.set_language(self.settings.language);
        self.refresh_resolved();
        self.track_window(ctx, frame);
        self.handle_close(ctx);
        self.pump_events(ctx);
        self.pump_jobs(ctx);
        self.toasts.retain(|(_, t)| t.elapsed() < TOAST_TIME);
        if let Some(engine) = &mut self.engine {
            engine.apply(&self.settings);
            engine.poll_hotkey();
            // The microphone test only runs while the settings window is open.
            if !self.settings_open && engine.mic_test() {
                engine.set_mic_test(false);
            }
        }
        self.poll_key_capture();
        self.pump_tray(ctx);
        self.autosave();
        // Meters and network events need continuous updates.
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if self.window.mini {
            self.mini_ui(ui);
            return;
        }
        let ctx = ui.ctx().clone();
        self.handle_image_input(&ctx);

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
