//! Voice page: devices, volumes, processing, transmit mode and network buffer.

use super::{KeyTarget, LABEL_W, section_title, setting_row, toggle_row};
use crate::ui::app::App;
use crate::ui::theme::*;
use crate::ui::{util, widgets as w};
use audio_turbo_core::hotkey::key_name;
use audio_turbo_core::{Threshold, TransmitMode};
use eframe::egui::{self, Align, Layout, RichText, Ui, vec2};

impl App {
    pub(super) fn voice_page(&mut self, ui: &mut Ui) {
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
        if devices
            .active_input
            .as_deref()
            .is_some_and(util::is_bluetooth_hands_free)
        {
            ui.label(RichText::new(self.i18n.t("voice.bluetooth_warning")).color(RED));
        }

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
                w::slider(ui, &mut in_gain, 0.0, 5.0)
            });
        });
        self.settings.input_gain = in_gain;
        let mut out_gain = self.settings.output_gain;
        setting_row(ui, self.i18n.t("voice.output_volume"), None, |ui| {
            ui.label(format!("{:>3.0}%", out_gain * 100.0));
            ui.allocate_ui(vec2(240.0, 26.0), |ui| {
                w::slider(ui, &mut out_gain, 0.0, 5.0)
            });
        });
        self.settings.output_gain = out_gain;
        let (t, s) = (&self.i18n, &mut self.settings);
        toggle_row(
            ui,
            t.t("voice.auto_volume"),
            Some(t.t("voice.auto_volume_desc")),
            &mut s.auto_volume,
        );
        toggle_row(
            ui,
            t.t("voice.enhance"),
            Some(t.t("voice.enhance_desc")),
            &mut s.voice_enhance,
        );
        toggle_row(
            ui,
            t.t("voice.echo_cancel"),
            Some(t.t("voice.echo_cancel_desc")),
            &mut s.echo_cancel,
        );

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
                key.map_or_else(|| self.i18n.t("voice.key.none").to_owned(), key_name)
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
        let (t, s) = (&self.i18n, &mut self.settings);
        toggle_row(ui, t.t("voice.beep"), None, &mut s.beep_on_toggle);
        toggle_row(ui, t.t("voice.call_sounds"), None, &mut s.call_sounds);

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
                        w::slider(ui, &mut hold, 100.0, 1000.0)
                    });
                },
            );
            self.settings.gate_hold_ms = (hold / 10.0).round() as u32 * 10;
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
            self.settings.jitter_ms = (jitter / 10.0).round() as u32 * 10;
        });
        ui.add_space(20.0);
    }
}
