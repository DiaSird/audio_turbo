//! Settings window, laid out like the Steam settings dialog: a page list on
//! the left and rows of label / control pairs on the right.
//!
//! Every control writes straight into [`App::settings`], and the engine applies
//! the difference on the next frame, so changes are heard immediately.

use super::app::App;
use super::theme::*;
use super::{util, widgets as w};
use audio_turbo::hotkey::key_name;
use audio_turbo::{DeviceInfo, Language, Threshold, TransmitMode};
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
            Some(v) => devices
                .iter()
                .find(|d| &d.id == v)
                .map(|d| self.device_label(d))
                .unwrap_or_else(|| self.i18n.t("device.disconnected").to_owned()),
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

    fn voice_page(&mut self, ui: &mut Ui) {
        let Some(engine) = &self.engine else {
            w::sublabel(ui, self.i18n.t("status.offline"));
            return;
        };
        let devices = engine.devices();
        ui.label(
            RichText::new(self.i18n.t("settings.page.voice"))
                .size(24.0)
                .strong(),
        );
        ui.add_space(8.0);

        // ---- Devices ----
        let in_desc = devices
            .active_input
            .as_deref()
            .map(|n| self.i18n.tf("device.using", &[("name", n)]));
        let mut input = self.settings.input_device.clone();
        setting_row(
            ui,
            self.i18n.t("voice.input_device"),
            in_desc.as_deref(),
            |ui| {
                self.device_combo(ui, "input_device", &devices.inputs, &mut input);
            },
        );
        self.settings.input_device = input;

        let out_desc = devices
            .active_output
            .as_deref()
            .map(|n| self.i18n.tf("device.using", &[("name", n)]));
        let mut output = self.settings.output_device.clone();
        setting_row(
            ui,
            self.i18n.t("voice.output_device"),
            out_desc.as_deref(),
            |ui| {
                self.device_combo(ui, "output_device", &devices.outputs, &mut output);
            },
        );
        self.settings.output_device = output;
        if let Some(e) = &devices.last_error {
            ui.label(RichText::new(e).color(RED).size(12.0));
        }

        // ---- Volume ----
        let mut in_gain = self.settings.input_gain;
        setting_row(ui, self.i18n.t("voice.input_volume"), None, |ui| {
            ui.label(format!("{:>3.0}%", in_gain * 100.0));
            ui.allocate_ui(vec2(240.0, 26.0), |ui| {
                w::slider(ui, &mut in_gain, 0.0, 2.0)
            });
        });
        self.settings.input_gain = in_gain;
        let mut out_gain = self.settings.output_gain;
        setting_row(ui, self.i18n.t("voice.output_volume"), None, |ui| {
            ui.label(format!("{:>3.0}%", out_gain * 100.0));
            ui.allocate_ui(vec2(240.0, 26.0), |ui| {
                w::slider(ui, &mut out_gain, 0.0, 2.0)
            });
        });
        self.settings.output_gain = out_gain;

        // ---- Microphone test ----
        let testing = engine.mic_test();
        let level = engine.mic_level_db();
        let threshold = self.settings.threshold_db();
        w::row(ui, |ui| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(LABEL_W, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(LABEL_W);
                        w::label(ui, self.i18n.t("voice.mic_test"));
                        w::sublabel(ui, self.i18n.t("voice.mic_test_desc"));
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if testing {
                        self.i18n.t("voice.mic_test_stop")
                    } else {
                        self.i18n.t("voice.mic_test_start")
                    };
                    if w::button(ui, label).clicked() {
                        engine.set_mic_test(!testing);
                    }
                    w::level_meter(ui, 200.0, level, threshold, testing);
                });
            });
        });

        // ---- Transmission type ----
        section_title(ui, self.i18n.t("voice.transmission_type"));
        let mut mode = self.settings.mode;
        w::segmented(
            ui,
            &mut mode,
            &[
                (TransmitMode::OpenMic, self.i18n.t("voice.mode.open_mic")),
                (
                    TransmitMode::PushToTalk,
                    self.i18n.t("voice.mode.push_to_talk"),
                ),
                (
                    TransmitMode::PushToMute,
                    self.i18n.t("voice.mode.push_to_mute"),
                ),
            ],
        );
        self.settings.mode = mode;
        ui.add_space(6.0);
        let (key_title, key_desc, target, key) = match mode {
            TransmitMode::OpenMic => (
                self.i18n.t("voice.key.mute_toggle"),
                self.i18n.t("voice.key.mute_toggle_desc"),
                KeyTarget::MuteToggle,
                self.settings.mute_toggle_key,
            ),
            TransmitMode::PushToTalk => (
                self.i18n.t("voice.key.push_to_talk"),
                self.i18n.t("voice.key.push_to_talk_desc"),
                KeyTarget::PushToTalk,
                self.settings.ptt_key,
            ),
            TransmitMode::PushToMute => (
                self.i18n.t("voice.key.push_to_mute"),
                self.i18n.t("voice.key.push_to_mute_desc"),
                KeyTarget::PushToTalk,
                self.settings.ptt_key,
            ),
        };
        let capturing = self.capture == Some(target);
        let mut begin = false;
        let mut clear = false;
        setting_row(ui, key_title, Some(key_desc), |ui| {
            if key.is_some()
                && !capturing
                && w::button(ui, "✕")
                    .on_hover_text(self.i18n.t("voice.key.clear"))
                    .clicked()
            {
                clear = true;
            }
            let text = if capturing {
                self.i18n.t("voice.key.press").to_owned()
            } else {
                key.map(key_name)
                    .unwrap_or_else(|| self.i18n.t("voice.key.none").to_owned())
            };
            if w::button(ui, &text).clicked() && !capturing {
                begin = true;
            }
        });
        if begin {
            engine.begin_key_capture();
            self.capture = Some(target);
        }
        if clear {
            match target {
                KeyTarget::MuteToggle => self.settings.mute_toggle_key = None,
                KeyTarget::PushToTalk => self.settings.ptt_key = None,
            }
        }
        let mut beep = self.settings.beep_on_toggle;
        setting_row(ui, self.i18n.t("voice.beep"), None, |ui| {
            w::toggle(ui, &mut beep);
        });
        self.settings.beep_on_toggle = beep;

        // ---- Threshold ----
        section_title(ui, self.i18n.t("voice.threshold"));
        w::sublabel(ui, self.i18n.t("voice.threshold_desc"));
        ui.add_space(4.0);
        let mut th = self.settings.threshold;
        w::segmented(
            ui,
            &mut th,
            &[
                (Threshold::Off, self.i18n.t("voice.threshold.off")),
                (Threshold::Medium, self.i18n.t("voice.threshold.medium")),
                (Threshold::High, self.i18n.t("voice.threshold.high")),
                (Threshold::Custom, self.i18n.t("voice.threshold.custom")),
            ],
        );
        self.settings.threshold = th;
        ui.add_space(6.0);
        w::level_meter(
            ui,
            ui.available_width(),
            level,
            self.settings.threshold_db(),
            true,
        );

        // ---- Advanced ----
        ui.add_space(10.0);
        egui::CollapsingHeader::new(
            RichText::new(self.i18n.t("voice.advanced"))
                .size(14.0)
                .color(TEXT_DIM),
        )
        .id_salt("voice_advanced")
        .show(ui, |ui| {
            let mut db = self.settings.custom_threshold_db;
            setting_row(
                ui,
                self.i18n.t("voice.custom_threshold"),
                Some(self.i18n.t("voice.custom_threshold_desc")),
                |ui| {
                    ui.label(format!("{db:>4.0} dBFS"));
                    ui.allocate_ui(vec2(220.0, 26.0), |ui| w::slider(ui, &mut db, -70.0, -10.0));
                },
            );
            if db != self.settings.custom_threshold_db {
                self.settings.custom_threshold_db = db.round();
                self.settings.threshold = Threshold::Custom;
            }
            let mut hold = self.settings.gate_hold_ms as f32;
            setting_row(
                ui,
                self.i18n.t("voice.gate_hold"),
                Some(self.i18n.t("voice.gate_hold_desc")),
                |ui| {
                    ui.label(format!("{hold:>4.0} ms"));
                    ui.allocate_ui(vec2(220.0, 26.0), |ui| {
                        w::slider(ui, &mut hold, 0.0, 1000.0)
                    });
                },
            );
            self.settings.gate_hold_ms = (hold / 20.0).round() as u32 * 20;
            let mut jitter = self.settings.jitter_ms as f32;
            setting_row(
                ui,
                self.i18n.t("voice.jitter"),
                Some(self.i18n.t("voice.jitter_desc")),
                |ui| {
                    ui.label(format!("{jitter:>4.0} ms"));
                    ui.allocate_ui(vec2(220.0, 26.0), |ui| {
                        w::slider(ui, &mut jitter, 20.0, 300.0)
                    });
                },
            );
            self.settings.jitter_ms = (jitter / 20.0).round() as u32 * 20;
        });
        ui.add_space(20.0);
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
    }
}
