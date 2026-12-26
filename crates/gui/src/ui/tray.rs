//! Icon in the Windows notification area (system tray) with its menu.

use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use std::sync::Arc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// What the user asked for through the tray icon.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// Show the main window.
    Open,
    /// Show the mini window.
    Mini,
    ToggleMic,
    /// Start, accept or leave a voice chat, whichever applies.
    ToggleCall,
    Quit,
}

const COMMANDS: [(&str, TrayCommand); 5] = [
    ("open", TrayCommand::Open),
    ("mini", TrayCommand::Mini),
    ("mic", TrayCommand::ToggleMic),
    ("call", TrayCommand::ToggleCall),
    ("quit", TrayCommand::Quit),
];

/// Texts and states shown in the menu.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TrayState {
    pub open: String,
    pub mini: String,
    pub mic: String,
    pub mic_on: bool,
    pub call: String,
    pub call_enabled: bool,
    pub quit: String,
}

pub struct Tray {
    /// Removes the icon when dropped.
    _icon: TrayIcon,
    open: MenuItem,
    mini: MenuItem,
    mic: CheckMenuItem,
    call: MenuItem,
    quit: MenuItem,
    commands: Receiver<TrayCommand>,
    shown: TrayState,
}

impl Tray {
    /// Adds the icon. Must run on the UI thread, whose event loop serves it.
    pub fn new(ctx: &egui::Context, rgba: &[u8], size: u32) -> anyhow::Result<Self> {
        let open = MenuItem::with_id("open", "", true, None);
        let mini = MenuItem::with_id("mini", "", true, None);
        let mic = CheckMenuItem::with_id("mic", "", true, true, None);
        let call = MenuItem::with_id("call", "", false, None);
        let quit = MenuItem::with_id("quit", "", true, None);
        let menu = Menu::with_items(&[
            &open,
            &mini,
            &PredefinedMenuItem::separator(),
            &mic,
            &call,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;

        let (tx, commands) = crossbeam_channel::unbounded();
        forward_events(ctx, tx);
        let icon = TrayIconBuilder::new()
            .with_tooltip("audio_turbo")
            .with_icon(Icon::from_rgba(rgba.to_vec(), size, size)?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self {
            _icon: icon,
            open,
            mini,
            mic,
            call,
            quit,
            commands,
            shown: TrayState::default(),
        })
    }

    /// Next pending command, if any.
    pub fn poll(&self) -> Option<TrayCommand> {
        self.commands.try_recv().ok()
    }

    /// Updates the menu; does nothing while `state` is unchanged.
    pub fn sync(&mut self, state: TrayState) {
        if self.shown == state {
            return;
        }
        self.open.set_text(&state.open);
        self.mini.set_text(&state.mini);
        self.mic.set_text(&state.mic);
        self.mic.set_checked(state.mic_on);
        self.call.set_text(&state.call);
        self.call.set_enabled(state.call_enabled);
        self.quit.set_text(&state.quit);
        self.shown = state;
    }
}

/// Queues clicks as commands and wakes the UI, which may be hidden.
fn forward_events(ctx: &egui::Context, tx: Sender<TrayCommand>) {
    let (menu_ctx, menu_tx) = (ctx.clone(), tx.clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if let Some((_, cmd)) = COMMANDS.iter().find(|(id, _)| e.id == *id) {
            let _ = menu_tx.send(*cmd);
            menu_ctx.request_repaint();
        }
    })));
    let ctx = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            let _ = tx.send(TrayCommand::Open);
            ctx.request_repaint();
        }
    }));
}
