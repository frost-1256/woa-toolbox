//! `--screenshot`: walks through the views with the simulated phone and saves pictures of them.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, ScreenshotCallback, ViewportCommand, vec2};
use woa_core::plan;

use crate::state::{App, TargetKind, View};
use crate::theme;

/// Name, what to prepare, narrow window, light colours.
type Scene = (&'static str, fn(&mut App), bool, bool);

const SCENES: [Scene; 14] = [
    ("01-dashboard", |a| a.view = View::Dashboard, false, false),
    ("02-doctor", |a| open(a, View::Doctor), false, false),
    ("03-driver", |a| open(a, View::Epinephrine), false, false),
    ("04-uefi", |a| open(a, View::Uefi), false, false),
    ("05-partitions", |a| open(a, View::Partitions), false, false),
    ("06-logs", |a| open(a, View::Logs), false, false),
    ("07-plan-repair", repair_plan, false, false),
    ("08-plan-storage", storage_plan, false, false),
    ("09-dashboard-light", |a| open(a, View::Dashboard), false, true),
    ("10-doctor-light", |a| open(a, View::Doctor), false, true),
    ("11-uefi-light", |a| open(a, View::Uefi), false, true),
    ("12-doctor-narrow", |a| open(a, View::Doctor), true, false),
    ("13-partitions-narrow", |a| open(a, View::Partitions), true, false),
    ("14-plan-narrow", repair_plan, true, true),
];

fn open(app: &mut App, view: View) {
    app.plan = None;
    app.view = view;
}

fn repair_plan(app: &mut App) {
    app.view = View::Doctor;
    let Some(doctor) = &app.doctor else { return };
    let selected: Vec<String> = app.selected.iter().cloned().collect();
    let plan = plan::repair(&doctor.target, &doctor.facts, &doctor.report, &selected, None);
    app.propose(plan);
}

fn storage_plan(app: &mut App) {
    app.view = View::Dashboard;
    if let Some(device) = app.device().cloned() {
        app.propose(plan::mass_storage(&device));
    }
}

pub struct Shots {
    folder: PathBuf,
    scene: usize,
    prepared: Option<Instant>,
    taken: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    asked: bool,
    loaded: bool,
}

impl Shots {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, scene: 0, prepared: None, taken: Arc::default(), asked: false, loaded: false }
    }

    pub fn step(&mut self, app: &mut App, ctx: &egui::Context) {
        ctx.request_repaint();
        if !self.loaded {
            if app.phone.is_none() {
                return;
            }
            app.polling = false;
            app.target_kind = TargetKind::Offline;
            app.token = "demo".into();
            app.run_doctor();
            app.read_driver();
            app.find_volumes();
            app.load_builds();
            let image = woa_core::uefi::example_image(86);
            let tags = vec![woa_core::uefi::IRM_TAG.to_owned()];
            if app.core.library().add("Mu-spacewar-run86-200bed84.img", &image, tags, Some("demo".into())).is_ok() {
                app.reload_images();
            }
            self.loaded = true;
            return;
        }
        if app.is_busy() {
            return;
        }
        let Some((name, prepare, narrow, light)) = SCENES.get(self.scene) else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        };
        let Some(prepared) = self.prepared else {
            theme::set_dark(ctx, !light);
            let size = if *narrow { vec2(480.0, 900.0) } else { vec2(1180.0, 820.0) };
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            prepare(app);
            self.prepared = Some(Instant::now());
            return;
        };
        // The window needs a moment to change its size, and dialogs fade in.
        if prepared.elapsed() < Duration::from_millis(700) {
            return;
        }
        if !self.asked {
            self.asked = true;
            let taken = self.taken.clone();
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(ScreenshotCallback::new(move |image| {
                if let Ok(mut slot) = taken.lock() {
                    *slot = Some(image);
                }
            })));
            return;
        }
        let Some(image) = self.taken.lock().ok().and_then(|mut slot| slot.take()) else { return };
        let bytes: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
        let [width, height] = image.resolution();
        let path = self.folder.join(format!("{name}.png"));
        let saved = std::fs::create_dir_all(&self.folder).map_err(|e| e.to_string()).and_then(|()| {
            image::save_buffer(&path, &bytes, width as u32, height as u32, image::ColorType::Rgba8)
                .map_err(|e| e.to_string())
        });
        if let Err(e) = saved {
            eprintln!("{}: {e}", path.display());
        }
        self.scene += 1;
        self.prepared = None;
        self.asked = false;
    }
}
