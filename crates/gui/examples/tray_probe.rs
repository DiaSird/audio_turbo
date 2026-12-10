//! Temporary experiment: can a hidden eframe window be shown again from
//! outside `update`?
#![allow(clippy::unwrap_used, clippy::print_stdout)]
use eframe::egui;
use std::time::{Duration, Instant};

struct Probe {
    t0: Instant,
    hidden: bool,
    last_log: f32,
}

impl eframe::App for Probe {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let t = self.t0.elapsed().as_secs_f32();
        if t - self.last_log > 0.25 {
            println!("update at {t:.2}s");
            self.last_log = t;
        }
        if t > 1.0 && !self.hidden {
            self.hidden = true;
            println!("hiding at {t:.2}s");
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                println!("thread: show");
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.request_repaint();
            });
        }
        if t > 5.0 {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.label("probe");
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

fn main() -> eframe::Result {
    eframe::run_native(
        "probe",
        eframe::NativeOptions::default(),
        Box::new(|_| {
            Ok(Box::new(Probe {
                t0: Instant::now(),
                hidden: false,
                last_log: -1.0,
            }))
        }),
    )
}
