use eframe::egui::{self, TextEdit, Ui};
use woa_core::device::DeviceMode;
use woa_core::gpt::human_size;
use woa_core::plan;

use super::{no_phone, task_button, task_error};
use crate::state::{App, Field, Task};
use crate::theme::{badge, button, facts, palette, primary, section, title, weak};

pub fn show(app: &mut App, ui: &mut Ui) {
    title(ui, "UEFI", "イメージ管理・RAM 起動（端末への書き込みなし）");
    library(app, ui);
    selected(app, ui);
    builds(app, ui);
}

fn library(app: &mut App, ui: &mut Ui) {
    section(ui, "ライブラリ");
    if app.images.is_empty() {
        weak(ui, "イメージ未登録");
    }
    let mut chosen = None;
    for entry in &app.images {
        ui.horizontal_wrapped(|ui| {
            let on = app.image.as_deref() == Some(entry.info.sha256.as_str());
            if ui.radio(on, &entry.file).clicked() {
                chosen = Some(entry.info.sha256.clone());
            }
            irm_badge(ui, entry.has_irm_fix().then_some(true));
            weak(ui, human_size(entry.info.size));
            if !entry.note.is_empty() {
                weak(ui, entry.note.as_str());
            }
        });
    }
    if let Some(sha256) = chosen {
        app.select_image(&sha256);
    }
    let busy = app.is_running(Task::Pick) || app.is_running(Task::Import);
    if button(ui, !busy, "ファイルを追加").clicked() {
        app.pick(Field::Image);
    }
    task_error(app, ui, Task::Import);
}

fn irm_badge(ui: &mut Ui, fixed: Option<bool>) {
    let p = palette(ui);
    match fixed {
        Some(true) => badge(ui, "IRM 修正入り", p.good),
        Some(false) => badge(ui, "IRM 修正なし", p.bad),
        None => badge(ui, "IRM 修正は未確認", p.warn),
    }
    .on_hover_text("IRM 修正が無い UEFI では、8 コアで動かすとバグチェック 0x101 が起きます");
}

fn selected(app: &mut App, ui: &mut Ui) {
    let Some(entry) = app.selected_image().cloned() else { return };
    section(ui, "選択中のイメージ");
    let mut rows = vec![
        ("ファイル", entry.file.clone()),
        ("SHA-256", entry.info.sha256.clone()),
        ("追加日時", entry.added_at.chars().take(16).collect::<String>().replace('T', " ")),
    ];
    rows.extend(entry.source.clone().map(|s| ("入手元", s)));
    facts(ui, "image", rows);
    ui.horizontal_wrapped(|ui| {
        ui.label("メモ");
        ui.add(TextEdit::singleline(&mut app.image_note).desired_width(260.0));
        ui.label("タグ");
        ui.add(TextEdit::singleline(&mut app.image_tags).desired_width(160.0));
        let changed = app.image_note.trim() != entry.note || app.image_tags != entry.tags.join(", ");
        if button(ui, changed, "保存").clicked() {
            app.annotate_image();
        }
    });
    ui.add_space(4.0);
    let mut proposal = None;
    ui.horizontal_wrapped(|ui| {
        let device = app.device().filter(|d| d.mode == DeviceMode::Fastboot).cloned();
        if primary(ui, device.is_some(), "RAM 起動の確認").clicked()
            && let Some(device) = &device
        {
            let library = app.core.library();
            proposal = Some(
                library.verified_path(&entry.info.sha256).and_then(|path| plan::fastboot_boot(device, &entry, &path)),
            );
        }
        if device.is_none() {
            weak(ui, format!("端末を fastboot にすると使えます（現在: {}）", no_phone(app)));
        }
    });
    if let Some(proposal) = proposal {
        app.propose(proposal);
    }
}

fn builds(app: &mut App, ui: &mut Ui) {
    section(ui, "GitHub Actions（frost-1256/Mu-Silicium）");
    ui.horizontal_wrapped(|ui| {
        if task_button(app, ui, Task::Builds, "ビルド一覧を取得", app.builds.is_none()) {
            app.load_builds();
        }
        if app.is_running(Task::Download) {
            ui.add(egui::Spinner::new());
            weak(ui, "ダウンロードしています");
        }
    });
    super::logs::token(app, ui);
    task_error(app, ui, Task::Builds);
    task_error(app, ui, Task::Download);
    let Some(list) = &app.builds else { return };
    if let Some(warning) = list.warning() {
        let color = palette(ui).warn;
        ui.colored_label(color, warning);
    }
    let best = list.recommended().map(|b| b.run_number);
    let free = !app.is_running(Task::Download) && !app.token.is_empty();
    let mut wanted = None;
    for build in &list.builds {
        ui.horizontal_wrapped(|ui| {
            let is_best = best == Some(build.run_number);
            let clicked =
                if is_best { primary(ui, free, "ダウンロード") } else { button(ui, free, "ダウンロード") }.clicked();
            if clicked {
                wanted = Some(build.clone());
            }
            ui.label(format!("#{} {}", build.run_number, build.branch));
            irm_badge(ui, build.irm_fix);
            weak(
                ui,
                format!(
                    "{} · {} · {}",
                    &build.commit[..8],
                    build.created_at.get(..10).unwrap_or_default(),
                    human_size(build.size)
                ),
            );
        });
    }
    if let Some(build) = wanted {
        app.download(build);
    }
}
