use eframe::egui::{self, Label, Ui, vec2};
use woa_core::doctor::{Check, Group, Status};
use woa_core::plan;

use super::{target_picker, task_button, task_error};
use crate::state::{App, Field, Task};
use crate::theme::{bold, button, palette, primary, section, status_badge, title, weak};

pub fn show(app: &mut App, ui: &mut Ui) {
    title(ui, "ドクター", "端末の Windows を 29 項目で診断し、既知の問題を直します。診断だけでは何も変更しません。");
    target_picker(app, ui);
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if task_button(app, ui, Task::Doctor, "診断する", app.doctor.is_none()) {
            app.run_doctor();
        }
        summary(app, ui);
    });
    task_error(app, ui, Task::Doctor);
    checks(app, ui);
    repair_bar(app, ui);
    configuration(app, ui);
}

fn summary(app: &App, ui: &mut Ui) {
    let Some(doctor) = &app.doctor else { return };
    let p = palette(ui);
    for status in [Status::Fail, Status::Warn, Status::Pass, Status::Skip] {
        let count = doctor.report.count(status);
        let color = if count == 0 { p.weak } else { p.status(status) };
        ui.add_space(12.0);
        ui.label(bold(format!("{} {count}", status.label())).size(16.0).color(color));
    }
}

fn checks(app: &mut App, ui: &mut Ui) {
    let Some(doctor) = app.doctor.take() else { return };
    for group in Group::ALL {
        let rows: Vec<&Check> = doctor.report.checks.iter().filter(|c| c.group == group).collect();
        // Only a running phone has hardware to look at; offline this would be a list of skipped lines.
        if rows.iter().all(|c| c.status == Status::Skip) {
            continue;
        }
        section(ui, &group.to_string());
        for check in rows {
            row(app, ui, check);
        }
    }
    app.doctor = Some(doctor);
}

fn row(app: &mut App, ui: &mut Ui, check: &Check) {
    let narrow = ui.available_width() < 620.0;
    let missing = check
        .repair
        .as_ref()
        .and_then(|r| r.needs_backup)
        .filter(|file| app.config.as_ref().is_none_or(|c| !c.files.contains_key(*file)));
    ui.horizontal_top(|ui| {
        // The column of check boxes keeps its width, so that all badges line up.
        let (cell, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
        if check.repair.is_some() {
            let mut on = app.selected.contains(&check.id);
            let answer = ui
                .place(cell, |ui: &mut Ui| {
                    ui.spacing_mut().interact_size.y = 20.0;
                    ui.add_enabled(missing.is_none(), egui::Checkbox::without_text(&mut on))
                })
                .on_disabled_hover_text("先に構成バックアップを選んでください");
            if answer.changed() {
                if on {
                    app.selected.insert(check.id.clone());
                } else {
                    app.selected.remove(&check.id);
                }
            }
        }
        status_badge(ui, check.status);
        let explain = |ui: &mut Ui| {
            weak(ui, check.detail.as_str());
            if let Some(repair) = &check.repair {
                ui.add(Label::new(format!("修復: {}", repair.summary)).wrap());
                if let Some(file) = missing {
                    let color = palette(ui).warn;
                    ui.add(
                        Label::new(egui::RichText::new(format!("構成バックアップの {file} が必要です")).color(color))
                            .wrap(),
                    );
                }
            }
        };
        if narrow {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(&check.title);
                explain(ui);
            });
        } else {
            ui.allocate_ui_with_layout(vec2(200.0, 20.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.set_width(200.0);
                ui.add(Label::new(&check.title).wrap());
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                explain(ui);
            });
        }
    });
}

fn repair_bar(app: &mut App, ui: &mut Ui) {
    let Some(doctor) = &app.doctor else { return };
    ui.add_space(14.0);
    let repairable = doctor.report.checks.iter().any(|c| c.repair.is_some());
    if !repairable {
        ui.label(bold("自動で直す項目はありません。"));
        return;
    }
    let mut proposal = None;
    ui.horizontal_wrapped(|ui| {
        let count = app.selected.len();
        let text = if count == 0 {
            "直す項目を選んでください".to_owned()
        } else {
            format!("選んだ {count} 項目の修復計画を見る")
        };
        if primary(ui, count > 0, &text).clicked() {
            let selected: Vec<String> = app.selected.iter().cloned().collect();
            proposal =
                Some(plan::repair(&doctor.target, &doctor.facts, &doctor.report, &selected, app.config.as_ref()));
        }
        weak(ui, "変更の前に、内容を一覧で確認できます。");
    });
    if let Some(proposal) = proposal {
        app.propose(proposal);
    }
}

fn configuration(app: &mut App, ui: &mut Ui) {
    section(ui, "Wi-Fi とレジストリの構成バックアップ");
    weak(
        ui,
        "PILC、WPSS、SSDD、QcTrEE のキーは、Windows を再インストールすると失われます。Wi-Fi が動いているうちに保存しておいてください。",
    );
    let mut proposal = None;
    let mut pick = false;
    ui.horizontal_wrapped(|ui| {
        if button(ui, true, "構成を保存").clicked() {
            proposal = Some(app.target().map(|t| plan::config_backup(&t)));
        }
        pick = button(ui, !app.is_running(Task::Pick), "保存済みの構成を選ぶ").clicked();
        let ready = app.config.is_some() && app.doctor.is_some();
        let restore =
            button(ui, ready, "構成をすべて書き戻す").on_disabled_hover_text("構成を選び、診断してから使えます");
        if restore.clicked()
            && let (Some(config), Some(doctor)) = (&app.config, &app.doctor)
        {
            proposal = Some(plan::config_restore(&doctor.target, &doctor.facts, config));
        }
    });
    if let Some(config) = &app.config {
        let names: Vec<&str> = config.files.keys().map(String::as_str).collect();
        weak(ui, format!("選択中: {}（{}）", config.dir.display(), names.join("、")));
    }
    if pick {
        app.pick(Field::Config);
    }
    if let Some(proposal) = proposal {
        app.propose(proposal);
    }
}
