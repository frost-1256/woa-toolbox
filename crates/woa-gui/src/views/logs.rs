use eframe::egui::{Checkbox, Color32, ScrollArea, TextEdit, Ui};
use woa_core::logging::Level;

use super::path_row;
use crate::state::{App, Field, Task};
use crate::theme::{button, palette, section, set_dark, title, weak};

pub fn show(app: &mut App, ui: &mut Ui) {
    title(ui, "ログと設定", "実行したコマンドと結果をすべて記録します。トークンや資格情報は記録しません。");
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
        weak(ui, "まだ記録がありません。");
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
    ScrollArea::vertical().id_salt("log").max_height(420.0).auto_shrink([false, true]).stick_to_bottom(true).show(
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
        ui.label("接続先");
        ui.add(
            TextEdit::singleline(&mut app.settings.winrm_computer).hint_text("IP アドレスか名前").desired_width(200.0),
        );
    });
    path_row(app, ui, "資格情報の XML（Export-Clixml で作ったファイル）", "", Field::Credential, |a| {
        &mut a.settings.winrm_credential_xml
    });
    weak(ui, "保存するのはファイルの場所だけです。中身は PowerShell だけが読みます。");

    section(ui, "GitHub トークン");
    ui.add(TextEdit::singleline(&mut app.token).password(true).hint_text("github_pat_…").desired_width(360.0));
    weak(
        ui,
        "このアプリを閉じると消えます。毎回入れたくないときは、環境変数 WOA_GITHUB_TOKEN に設定してください。権限は Actions の読み取りだけで十分です。",
    );

    section(ui, "adb と fastboot");
    path_row(app, ui, "adb", "空なら PATH から探します", Field::Adb, |a| &mut a.settings.adb_path);
    path_row(app, ui, "fastboot", "空なら PATH から探します", Field::Fastboot, |a| {
        &mut a.settings.fastboot_path
    });

    section(ui, "表示");
    if ui.add(Checkbox::new(&mut app.settings.dark_theme, "暗い配色")).changed() {
        set_dark(ui.ctx(), app.settings.dark_theme);
    }
}
