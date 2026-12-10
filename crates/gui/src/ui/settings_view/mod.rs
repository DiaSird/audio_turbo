//! Settings window, laid out like the Steam settings dialog: a page list on
//! the left and rows of label / control pairs on the right.
//!
//! Every control writes straight into [`App::settings`], and the engine applies
//! the difference on the next frame, so changes are heard immediately.

mod voice;

use super::app::App;
use super::theme::*;
use super::{util, widgets as w};
use audio_turbo_core::{DeviceInfo, Language};
use eframe::egui::{
    self, Align, Align2, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Ui, vec2,
};
use std::net::SocketAddr;

/// Settings page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// Devices, volume, transmission type and threshold.
    Voice,
    /// Language and display name.
    Interface,
    /// Port and local addresses.
    Connection,
}

/// Which hotkey is being bound.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyTarget {
    /// Open-mic mute toggle key.
    MuteToggle,
    /// Push-to-talk / push-to-mute key.
    PushToTalk,
}

/// Size of the settings window content.
const WINDOW_W: f32 = 860.0;
const WINDOW_H: f32 = 560.0;
/// Width of the page list.
const NAV_W: f32 = 190.0;

/// Width of the label column of a settings row.
const LABEL_W: f32 = 250.0;

/// One settings row: title (and optional description) on the left, control on
/// the right.
fn setting_row(ui: &mut Ui, title: &str, desc: Option<&str>, control: impl FnOnce(&mut Ui)) {
    w::row(ui, |ui| {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(vec2(LABEL_W, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(LABEL_W);
                w::label(ui, title);
                if let Some(d) = desc {
                    w::sublabel(ui, d);
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), control);
        });
    });
}

/// A setting row whose control is an on/off switch.
fn toggle_row(ui: &mut Ui, title: &str, desc: Option<&str>, value: &mut bool) {
    setting_row(ui, title, desc, |ui| {
        w::toggle(ui, value);
    });
}

fn section_title(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    ui.label(
        RichText::new(text.to_uppercase())
            .size(13.0)
            .strong()
            .color(TEXT_DIM),
    );
    ui.add_space(4.0);
}

impl App {
    /// Draws the settings window.
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        egui::Window::new(self.i18n.t("settings.title"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .fixed_size(vec2(WINDOW_W, WINDOW_H))
            .frame(
                Frame::window(&ctx.global_style())
                    .fill(BG)
                    .inner_margin(Margin::ZERO),
            )
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_size(vec2(WINDOW_W, WINDOW_H));
                egui::Panel::left("settings_pages")
                    .resizable(false)
                    .exact_size(NAV_W)
                    .frame(
                        Frame::new()
                            .fill(PANEL)
                            .inner_margin(Margin::symmetric(0, 12)),
                    )
                    .show(ui, |ui| self.page_list(ui));
                egui::CentralPanel::default()
                    .frame(Frame::new().inner_margin(Margin::symmetric(24, 12)))
                    .show(ui, |ui| {
                        ScrollArea::vertical().auto_shrink([false, false]).show(
                            ui,
                            |ui| match self.page {
                                Page::Voice => self.voice_page(ui),
                                Page::Interface => self.interface_page(ui),
                                Page::Connection => self.connection_page(ui),
                            },
                        );
                    });
            });
        if !open {
            self.settings_open = false;
            self.capture = None;
        }
    }

    fn page_list(&mut self, ui: &mut Ui) {
        for (page, key) in [
            (Page::Voice, "settings.page.voice"),
            (Page::Interface, "settings.page.interface"),
            (Page::Connection, "settings.page.connection"),
        ] {
            let (rect, resp) = ui.allocate_exact_size(vec2(NAV_W, 38.0), Sense::click());
            let selected = self.page == page;
            let p = ui.painter();
            if selected {
                p.rect_filled(rect, CornerRadius::ZERO, SEG_BG);
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::ZERO, ROW_BG);
            }
            let color = if selected {
                egui::Color32::WHITE
            } else {
                TEXT_DIM
            };
            p.text(
                rect.left_center() + vec2(20.0, 0.0),
                Align2::LEFT_CENTER,
                self.i18n.t(key),
                egui::FontId::proportional(15.0),
                color,
            );
            if resp.clicked() {
                self.page = page;
            }
        }
    }

    fn device_label(&self, d: &DeviceInfo) -> String {
        let kind = self
            .i18n
            .t(&format!("device.kind.{}", d.kind.key()))
            .to_owned();
        format!("{}  ·  {kind}", d.name)
    }

    /// Combo box for one device direction. `None` = follow the Windows default.
    fn device_combo(
        &self,
        ui: &mut Ui,
        id: &str,
        devices: &[DeviceInfo],
        value: &mut Option<String>,
    ) {
        let default_name = devices
            .iter()
            .find(|d| d.is_default)
            .map(|d| self.device_label(d));
        let default_text = match &default_name {
            Some(n) => self.i18n.tf("device.default_named", &[("name", n)]),
            None => self.i18n.t("device.default").to_owned(),
        };
        // The row description already names the active device, so the closed
        // combo box stays short.
        let selected = match value {
            None => self.i18n.t("device.default").to_owned(),
            Some(v) => devices.iter().find(|d| &d.id == v).map_or_else(
                || self.i18n.t("device.disconnected").to_owned(),
                |d| self.device_label(d),
            ),
        };
        egui::ComboBox::new(id, "")
            .width(300.0)
            .truncate()
            .selected_text(selected)
            .show_ui(ui, |ui| {
                ui.selectable_value(value, None, default_text);
                for d in devices {
                    ui.selectable_value(value, Some(d.id.clone()), self.device_label(d));
                }
            });
    }

    fn interface_page(&mut self, ui: &mut Ui) {
        ui.label(
            RichText::new(self.i18n.t("settings.page.interface"))
                .size(24.0)
                .strong(),
        );
        ui.add_space(8.0);
        let mut lang = self.settings.language;
        setting_row(
            ui,
            self.i18n.t("interface.language"),
            Some(self.i18n.t("interface.language_desc")),
            |ui| {
                egui::ComboBox::new("language", "")
                    .width(200.0)
                    .selected_text(lang.native_name())
                    .show_ui(ui, |ui| {
                        for l in Language::ALL {
                            ui.selectable_value(&mut lang, l, l.native_name());
                        }
                    });
            },
        );
        self.settings.language = lang;
        let mut name = self.settings.display_name.clone();
        setting_row(
            ui,
            self.i18n.t("interface.display_name"),
            Some(self.i18n.t("interface.display_name_desc")),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut name)
                        .desired_width(260.0)
                        .char_limit(32),
                );
            },
        );
        if !name.trim().is_empty() {
            self.settings.display_name = name;
        }
        let mut previews = self.settings.link_previews;
        setting_row(
            ui,
            self.i18n.t("interface.link_previews"),
            Some(self.i18n.t("interface.link_previews_desc")),
            |ui| {
                w::toggle(ui, &mut previews);
            },
        );
        self.settings.link_previews = previews;
    }

    fn connection_page(&mut self, ui: &mut Ui) {
        ui.label(
            RichText::new(self.i18n.t("settings.page.connection"))
                .size(24.0)
                .strong(),
        );
        ui.add_space(8.0);
        w::row(ui, |ui| {
            ui.label(RichText::new(self.i18n.t("connection.vpn_title")).strong());
            w::sublabel(ui, self.i18n.t("connection.vpn_body"));
        });

        let mut port = self.settings.listen_port;
        let mut restart = false;
        let pending = self.running_port != Some(port);
        setting_row(
            ui,
            self.i18n.t("connection.port"),
            Some(self.i18n.t("connection.port_desc")),
            |ui| {
                if pending
                    && w::primary_button(ui, self.i18n.t("connection.apply_restart")).clicked()
                {
                    restart = true;
                }
                ui.add(egui::DragValue::new(&mut port).range(1024..=65535));
            },
        );
        self.settings.listen_port = port;
        if restart {
            self.start_engine();
        }

        w::row(ui, |ui| {
            ui.horizontal(|ui| {
                w::label(ui, self.i18n.t("connection.your_addresses"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if w::button(ui, self.i18n.t("connection.refresh")).clicked() {
                        self.local_ips = util::local_addresses();
                    }
                });
            });
            w::sublabel(ui, self.i18n.t("connection.your_addresses_desc"));
            ui.add_space(4.0);
            match self.running_port {
                Some(port) => {
                    for ip in &self.local_ips {
                        let tag = if util::is_vpn_like(*ip) {
                            "  (VPN)"
                        } else {
                            ""
                        };
                        ui.label(
                            RichText::new(format!("{}{tag}", SocketAddr::new(*ip, port)))
                                .monospace(),
                        );
                    }
                }
                None => {
                    ui.label(RichText::new(self.i18n.t("status.offline")).color(RED));
                }
            }
        });

        self.own_key(ui);
        self.direct_connection(ui);
    }

    /// Our public key, which friends enter to add us.
    fn own_key(&mut self, ui: &mut Ui) {
        section_title(ui, self.i18n.t("connection.key_title"));
        w::row(ui, |ui| {
            w::sublabel(ui, self.i18n.t("connection.key_desc"));
            ui.add_space(6.0);
            let Some(engine) = &self.engine else { return };
            let code = engine.public_key().to_code();
            ui.horizontal(|ui| {
                ui.label(RichText::new(&code).monospace());
                if ui.button(self.i18n.t("connection.copy_key")).clicked() {
                    ui.ctx().copy_text(code.clone());
                    self.toast(self.i18n.t("connection.key_copied").to_owned());
                }
            });
        });
    }

    /// Direct connection over the internet without a VPN (hole punching),
    /// with an optional lookup of our public address.
    fn direct_connection(&mut self, ui: &mut Ui) {
        section_title(ui, self.i18n.t("connection.direct_title"));
        w::row(ui, |ui| {
            w::sublabel(ui, self.i18n.t("connection.direct_body"));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let enabled = self.engine.is_some();
                let button = ui.add_enabled(
                    enabled,
                    egui::Button::new(self.i18n.t("connection.lookup_public")),
                );
                if button.clicked()
                    && let Some(engine) = &self.engine
                    && let Err(e) = engine.lookup_public_address()
                {
                    let msg = self
                        .i18n
                        .tf("connection.lookup_failed", &[("error", &e.to_string())]);
                    self.toast(msg);
                }
                if let Some(addr) = self.public_addr {
                    ui.label(RichText::new(addr.to_string()).monospace());
                }
            });
            w::sublabel(ui, self.i18n.t("connection.lookup_note"));
        });
    }
}
