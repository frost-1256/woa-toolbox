use eframe::egui::{Checkbox, Color32, ScrollArea, TextEdit, Ui};
use woa_core::logging::Level;

use super::path_row;
use crate::state::{App, Field, Task};
use crate::theme::{button, palette, section, set_dark, title, weak};

pub fn show(app: &mut App, ui: &mut Ui) {
    title(ui, "ログと設定", "実行履歴・接続設定");
    log(app, ui);
    settings(app, ui);
}

fn log(app: &mut App, ui: &mut Ui) {
    let p = palette(ui);
    ui.horizontal_wrapped(|ui| {
        ui.add(TextEdit::singleline(&mut app.log_filter).hint_text("絞り込み").desired_width(200.0));
        if button(ui, !app.is_running(Task::Pick), "書き出す")
            .on_hover_text("端末のシリアルと WinRM の接続先は伏せて保存します")
            .clicked()
        {
            app.pick(Field::LogExport);
        }
        if let Some(path) = app.core.log.file_path() {
            weak(ui, format!("保存先: {}", path.display()));
        }
    });
    let filter = app.log_filter.to_lowercase();
    let entries: Vec<_> = app
        .core
        .log
        .entries()
        .into_iter()
        .filter(|e| filter.is_empty() || e.text.to_lowercase().contains(&filter))
        .collect();
    if entries.is_empty() {
        weak(ui, "ログなし");
        return;
    }
    let color = |level: Level| -> Color32 {
        match level {
            Level::Warn => p.warn,
            Level::Error => p.bad,
            Level::Output => p.weak,
            Level::Info | Level::Command => p.text,
        }
    };
    // Long sessions: only the newest part is laid out.
    let newest = &entries[entries.len().saturating_sub(400)..];
    ScrollArea::vertical().id_salt("log").max_height(200.0).auto_shrink([false, true]).stick_to_bottom(true).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            for entry in newest {
                ui.horizontal_top(|ui| {
                    ui.monospace(eframe::egui::RichText::new(entry.clock()).color(p.weak));
                    let text =
                        if entry.level == Level::Command { format!("> {}", entry.text) } else { entry.text.clone() };
                    let text = eframe::egui::RichText::new(text).monospace().color(color(entry.level));
                    ui.add(eframe::egui::Label::new(text).wrap());
                });
            }
        },
    );
}

fn settings(app: &mut App, ui: &mut Ui) {
    section(ui, "WinRM");
    ui.horizontal_wrapped(|ui| {
        if ui.available_width() >= 500. {
            ui.allocate_ui(eframe::egui::vec2(128., 30.), |ui| {
                ui.set_width(128.);
                weak(ui, "接続先");
            });
        } else {
            weak(ui, "接続先");
        }
        ui.add(
            TextEdit::singleline(&mut app.settings.winrm_computer)
                .hint_text("IP アドレス / ホスト名")
                .desired_width((ui.available_width() - 90.).clamp(160., 520.)),
        );
    });
    path_row(app, ui, "資格情報 XML", "", Field::Credential, |a| &mut a.settings.winrm_credential_xml);
    if button(ui, !app.is_running(Task::Doctor), "WinRM 接続を診断").clicked() {
        app.target_kind = crate::state::TargetKind::WinRm;
        app.doctor = None;
        app.driver = None;
        app.view = crate::state::View::Doctor;
        app.run_doctor();
    }
    section(ui, "保存先");
    path_row(app, ui, "バックアップ", "既定の backups フォルダー", Field::BackupDir, |a| {
        &mut a.settings.backup_dir
    });
    path_row(app, ui, "UEFI", "既定の uefi フォルダー", Field::UefiDir, |a| &mut a.settings.uefi_dir);
    if button(ui, true, "保存先を更新").clicked() {
        app.save_settings();
        app.reload_backups();
        app.reload_images();
    }
    section(ui, "GitHub トークン");
    token(app, ui);
    section(ui, "adb と fastboot");
    path_row(app, ui, "adb", "未指定時は PATH を使用", Field::Adb, |a| &mut a.settings.adb_path);
    path_row(app, ui, "fastboot", "未指定時は PATH を使用", Field::Fastboot, |a| &mut a.settings.fastboot_path);

    section(ui, "表示");
    if ui.add(Checkbox::new(&mut app.settings.dark_theme, "ダークモード")).changed() {
        set_dark(ui.ctx(), app.settings.dark_theme);
    }
}

pub(super) fn token(app: &mut App, ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.add(
            TextEdit::singleline(&mut app.token)
                .password(!app.show_token)
                .hint_text("GitHub PAT ・ Actions 読み取り")
                .desired_width(260.),
        );
        if button(ui, true, if app.show_token { "隠す" } else { "表示" }).clicked() {
            app.show_token = !app.show_token;
        }
        let stored = &app.settings.github_token;
        let saved = !stored.is_empty() && stored.expose() == app.token.trim();
        let clear = !stored.is_empty() || !app.token.is_empty();
        if button(ui, !saved && !app.token.trim().is_empty(), "保存")
            .on_hover_text("settings.json に平文で保存")
            .clicked()
        {
            app.store_token();
        }
        if button(ui, clear, "クリア").clicked() {
            app.token.clear();
            app.store_token();
        }
        weak(
            ui,
            if saved {
                "保存済み"
            } else if app.token.is_empty() {
                "未入力"
            } else {
                "未保存"
            },
        );
    });
}
