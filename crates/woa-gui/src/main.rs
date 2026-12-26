//! WoA Toolbox: maintenance of Windows on ARM on the Nothing Phone (1).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod shots;
mod state;
mod theme;
mod views;

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use woa_core::logging::AuditLog;
use woa_core::settings::{Settings, data_dir};
use woa_core::sim::SimPhone;

use shots::Shots;
use state::{App, Core};

const HELP: &str = "woa-toolbox-gui [--demo] [--screenshot <folder>]

  --demo                 Uses a simulated phone. Runs no program and opens no connection.
  --screenshot <folder>  Saves a picture of every view and exits. Implies --demo.";

struct Window {
    app: App,
    shots: Option<Shots>,
}

impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.update();
        if let Some(shots) = &mut self.shots {
            shots.step(&mut self.app, ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        views::show(&mut self.app, ui);
    }

    fn on_exit(&mut self) {
        self.app.save_settings();
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }
}

fn main() -> eframe::Result {
    let mut demo = false;
    let mut folder: Option<PathBuf> = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--demo") => demo = true,
            Some("--screenshot") => folder = args.next().map(Into::into),
            _ => {
                eprintln!("{HELP}");
                return Ok(());
            }
        }
    }
    demo |= folder.is_some();

    let log = Arc::new(AuditLog::new());
    let (core, settings) = if demo {
        // A folder of its own, so that demo backups never mix with real ones.
        let dir = std::env::temp_dir().join(format!("woa-toolbox-demo-{}", std::process::id()));
        let sim = Arc::new(SimPhone::woa().with_typical_problems());
        (Core::demo(log, dir, sim), Settings::default())
    } else {
        let dir = data_dir();
        if let Err(e) = log.attach_file(&dir.join("logs")) {
            log.error(format!("ログファイルを作れません: {e}"));
        }
        let settings = Settings::load(&dir).unwrap_or_else(|e| {
            log.error(format!("設定を読めないため既定値を使います: {e}"));
            Settings::default()
        });
        (Core::real(log, dir, &settings), settings)
    };
    let demo_dir = demo.then(|| core.data_dir.clone());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("WoA Toolbox")
            .with_inner_size([1180.0, 820.0])
            .with_min_inner_size([420.0, 480.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "woa-toolbox",
        options,
        Box::new(move |cc| {
            if theme::install(&cc.egui_ctx, settings.dark_theme).is_none() {
                core.log.error("No Japanese font was found. Install Noto Sans CJK or set WOA_TOOLBOX_FONT.");
            }
            Ok(Box::new(Window {
                app: App::new(cc.egui_ctx.clone(), core, settings, demo),
                shots: folder.map(Shots::new),
            }))
        }),
    );
    if let Some(dir) = demo_dir {
        // Made by this process; its name contains the process id.
        let _ = std::fs::remove_dir_all(dir);
    }
    result
}

#[cfg(test)]
mod tests;
