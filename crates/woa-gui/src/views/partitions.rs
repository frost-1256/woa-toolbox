use eframe::egui::{self, Align, Color32, ComboBox, DragValue, Layout, Rect, Sense, Ui, vec2};
use egui_extras::{Column, TableBuilder};
use woa_core::backup::Backup;
use woa_core::device::DeviceMode;
use woa_core::gpt::{GptPair, diff, human_size};
use woa_core::wizard::InstallRequest;
use woa_core::{Result, guard, plan};

use super::{no_phone, path_row, target_picker, task_error};
use crate::state::{App, Field, TargetKind, Task};
use crate::theme::{badge, button, facts, notice, palette, primary, section, signal, title, weak};

pub fn show(app: &mut App, ui: &mut Ui) {
    title(
        ui,
        "パーティション",
        "GPT を確認し、バックアップと復元を行います。super やファームウェアの領域は常に保護されています。",
    );
    table(app, ui);
    save(app, ui);
    restore(app, ui);
    lineage(app, ui);
    windows(app, ui);
}

fn table(app: &mut App, ui: &mut Ui) {
    let p = palette(ui);
    let Some(info) = app.phone.take() else {
        if app.is_running(Task::Phone) {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                ui.label("GPT を読んでいます");
            });
        } else {
            weak(ui, format!("端末をリカバリにすると GPT を読みます（現在: {}）", no_phone(app)));
        }
        task_error(app, ui, Task::Phone);
        return;
    };
    let gpt = &info.gpt;
    ui.horizontal_wrapped(|ui| {
        badge(ui, &gpt.primary.layout().to_string(), p.text);
        badge(ui, "プライマリ CRC 正常", p.good);
        match &gpt.backup {
            Ok(_) if gpt.consistent() => badge(ui, "バックアップ CRC 正常", p.good),
            Ok(_) => badge(ui, "バックアップの内容が違う", p.bad),
            Err(_) => badge(ui, "バックアップが壊れている", p.bad),
        };
        weak(
            ui,
            format!(
                "{} / セクタ {} バイト / {} LBA",
                human_size(gpt.geometry.total_bytes),
                gpt.geometry.sector_size,
                gpt.geometry.total_lbas
            ),
        );
    });
    if let Err(error) = &gpt.backup {
        notice(ui, p.bad, |ui| {
            ui.label(error);
            ui.label("下の「GPT を書き戻す」で直せます。");
        });
    }
    ui.add_space(4.0);
    strip(ui, gpt);
    ui.add_space(4.0);
    rows(app, ui, gpt);
    weak(ui, format!("指紋 {}", gpt.primary.fingerprint()));
    app.phone = Some(info);
}

/// The disk as one bar, in proportion. Small partitions keep a visible width.
fn strip(ui: &mut Ui, gpt: &GptPair) {
    let p = palette(ui);
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let parts = &gpt.primary.partitions;
    let total: u64 = parts.iter().map(|x| x.size_lbas()).sum::<u64>().max(1);
    let free = area.width() - 3.0 * parts.len() as f32;
    let mut x = area.left();
    for (index, part) in parts.iter().enumerate() {
        let width = 2.0 + free * (part.size_lbas() as f64 / total as f64) as f32;
        let rect = Rect::from_min_size(egui::pos2(x, area.top()), vec2(width, area.height()));
        x += width + 1.0;
        let strong = matches!(part.name.as_str(), "win" | "userdata");
        let fill = if strong { p.text } else { p.weak.gamma_multiply(if index % 2 == 0 { 0.55 } else { 0.4 }) };
        ui.painter().rect_filled(rect, 2.0, fill);
        let label = format!("{}  {}", part.name, human_size(part.size_bytes(gpt.primary.sector_size)));
        let color = if strong { p.back } else { p.text };
        let galley = ui.painter().layout_no_wrap(label.clone(), egui::FontId::proportional(12.0), color);
        if galley.size().x + 12.0 < width {
            ui.painter().galley(rect.left_center() + vec2(8.0, -galley.size().y / 2.0), galley, color);
        }
        ui.interact(rect, ui.scope_id().with(("part", index)), Sense::hover()).on_hover_text(label);
    }
}

fn rows(app: &mut App, ui: &mut Ui, gpt: &GptPair) {
    let p = palette(ui);
    let parts = &gpt.primary.partitions;
    let sector = gpt.primary.sector_size;
    let wide = ui.available_width() > 640.0;
    let mut table = TableBuilder::new(ui)
        .id_salt("gpt")
        .striped(true)
        .vscroll(false)
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(Column::exact(60.0))
        .column(Column::remainder().at_least(110.0))
        .column(Column::exact(100.0));
    if wide {
        table = table.column(Column::exact(120.0)).column(Column::exact(120.0));
    }
    table
        .column(Column::exact(90.0))
        .header(26.0, |mut row| {
            let mut names = vec!["保存", "名前", "大きさ"];
            if wide {
                names.extend(["先頭 LBA", "最終 LBA"]);
            }
            names.push("書き戻し");
            for name in names {
                row.col(|ui| {
                    weak(ui, name);
                });
            }
        })
        .body(|body| {
            body.rows(26.0, parts.len(), |mut row| {
                let part = &parts[row.index()];
                row.col(|ui| {
                    let mut on = app.to_save.contains(&part.name);
                    if ui.add(egui::Checkbox::without_text(&mut on)).changed() {
                        if on {
                            app.to_save.insert(part.name.clone());
                        } else {
                            app.to_save.remove(&part.name);
                        }
                    }
                });
                row.col(|ui| {
                    ui.label(&part.name);
                });
                row.col(|ui| {
                    ui.label(human_size(part.size_bytes(sector)));
                });
                if wide {
                    for lba in [part.first_lba, part.last_lba] {
                        row.col(|ui| {
                            ui.label(lba.to_string());
                        });
                    }
                }
                row.col(|ui| {
                    if guard::ensure_restorable(&part.name).is_ok() {
                        ui.label("できる");
                    } else {
                        ui.colored_label(p.weak, "保護");
                    }
                });
            });
        });
}

fn save(app: &mut App, ui: &mut Ui) {
    section(ui, "バックアップを作る");
    weak(ui, "GPT は毎回保存します。persist は端末固有のデータなので、作業を始める前に必ず保存してください。");
    let mut proposal = None;
    ui.horizontal_wrapped(|ui| {
        let ready = app.phone.is_some();
        if button(ui, ready, "persist を選ぶ").clicked() {
            app.to_save.insert("persist".into());
        }
        let count = app.to_save.len();
        let text = if count == 0 { "GPT だけを保存".to_owned() } else { format!("GPT と {count} 個を保存") };
        if primary(ui, ready, &text).clicked()
            && let (Some(device), Some(info)) = (app.device(), &app.phone)
        {
            let names: Vec<String> = app.to_save.iter().cloned().collect();
            proposal = Some(plan::partition_backup(device, &info.gpt, &names));
        }
    });
    if let Some(proposal) = proposal {
        app.propose(proposal);
    }
}

fn describe(backup: &Backup) -> String {
    let m = &backup.manifest;
    let names: Vec<&str> =
        m.files.iter().map(|f| f.partition_name.as_str()).filter(|n| !n.starts_with("gpt_")).collect();
    let content = if names.is_empty() { "GPT".to_owned() } else { format!("GPT、{}", names.join("、")) };
    format!("{}  {content}", m.created_at.chars().take(16).collect::<String>().replace('T', " "))
}

/// A list to choose a backup from.
fn backup_picker(app: &mut App, ui: &mut Ui, id: &str) {
    ui.horizontal_wrapped(|ui| {
        let current = app.selected_backup().map_or_else(|| "バックアップがありません".to_owned(), describe);
        let mut chosen = None;
        ComboBox::from_id_salt(id)
            .selected_text(current)
            .width(380.0_f32.min(ui.available_width() - 20.0))
            .truncate()
            .show_ui(ui, |ui| {
                for backup in &app.backups {
                    if ui.selectable_label(app.backup.as_ref() == Some(&backup.dir), describe(backup)).clicked() {
                        chosen = Some(backup.dir.clone());
                    }
                }
            });
        if chosen.is_some() {
            app.backup = chosen;
        }
        if button(ui, !app.is_running(Task::Pick), "別のフォルダ").clicked() {
            app.pick(Field::BackupFolder);
        }
    });
}

fn restore(app: &mut App, ui: &mut Ui) {
    section(ui, "書き戻す");
    backup_picker(app, ui, "restore");
    let Some(backup) = app.selected_backup().cloned() else { return };
    facts(
        ui,
        "backup",
        [
            ("フォルダ", backup.dir.display().to_string()),
            ("端末", backup.manifest.device_serial.clone()),
            ("GPT の指紋", backup.manifest.layout_fingerprint.chars().take(16).collect()),
        ],
    );
    let mut proposal: Option<Result<plan::OperationPlan>> = None;
    if let (Some(device), Some(info)) = (app.device(), &app.phone) {
        // The table of the backup against the one on the phone, before anything is planned.
        if backup.manifest.has_gpt()
            && let Ok(saved) = backup.table(info.gpt.geometry)
        {
            let changes = diff(&info.gpt.primary, &saved.primary);
            if changes.is_empty() {
                weak(ui, "このバックアップの GPT は、端末と同じ内容です。");
            } else {
                let names: Vec<String> = changes.iter().map(|c| format!("{}（{}）", c.name, c.kind.label())).collect();
                weak(ui, format!("端末の GPT との違い: {}", names.join("、")));
            }
        }
        let red = palette(ui).bad;
        ui.horizontal_wrapped(|ui| {
            if backup.manifest.has_gpt() && signal(ui, true, "GPT を書き戻す", red).clicked() {
                proposal = Some(plan::restore_table(device, &info.gpt, &backup));
            }
            for file in backup.manifest.restorable() {
                if signal(ui, true, &format!("{} を書き戻す", file.partition_name), red).clicked() {
                    proposal = Some(plan::restore_partition(device, &info.gpt, &backup, &file.partition_name));
                }
            }
        });
    } else {
        weak(ui, "端末をリカバリにすると書き戻せます。");
    }
    if let Some(proposal) = proposal {
        app.propose(proposal);
    }
}

fn lineage(app: &mut App, ui: &mut Ui) {
    section(ui, "LineageOS に戻す");
    ui.collapsing("LineageOS に戻す手順", |ui| {
        weak(ui, "Android 構成の GPT を書き戻し、リカバリに LineageOS を送ります。Windows と中のデータは消えます。");
        weak(ui, "Android 構成のときに作ったバックアップ");
        backup_picker(app, ui, "lineage");
        path_row(app, ui, "LineageOS の zip", "lineage-…-Spacewar.zip", Field::LineageZip, |a| {
            &mut a.wizard.lineage_zip
        });
        let ready =
            app.phone.is_some() && app.mode() == Some(DeviceMode::Recovery) && !app.wizard.lineage_zip.is_empty();
        let red = palette(ui).bad;
        let mut proposal = None;
        if signal(ui, ready, "計画を見る", red)
            .on_disabled_hover_text("端末をリカバリにして、zip を選んでください")
            .clicked()
            && let (Some(device), Some(info), Some(backup)) = (app.device(), &app.phone, app.selected_backup())
        {
            proposal = Some(plan::return_to_android(
                device,
                &info.gpt,
                backup,
                std::path::Path::new(app.wizard.lineage_zip.trim()),
            ));
        }
        if let Some(proposal) = proposal {
            app.propose(proposal);
        }
    });
}

fn windows(app: &mut App, ui: &mut Ui) {
    section(ui, "Windows をインストール");
    ui.collapsing("インストールの手順", |ui| {
        weak(
            ui,
            "ARM64 の install.wim を空の win ボリュームに展開し、起動の設定と既知の問題の対処までまとめて行います。",
        );
        if app.target_kind == TargetKind::Offline {
            target_picker(app, ui);
        } else if button(ui, true, "PC につないだディスクを使う").clicked() {
            app.target_kind = TargetKind::Offline;
        }
        path_row(app, ui, "install.wim", "D:\\sources\\install.wim", Field::Wim, |a| &mut a.wizard.wim);
        ui.horizontal(|ui| {
            ui.label("イメージ番号");
            ui.add(DragValue::new(&mut app.wizard.index).range(1..=99));
        });
        path_row(app, ui, "ドライバーのフォルダ（任意）", "", Field::Drivers, |a| &mut a.wizard.drivers);
        path_row(app, ui, "unattend.xml（任意）", "", Field::Unattend, |a| &mut a.wizard.unattend);
        path_row(app, ui, "Wi-Fi の構成バックアップ（推奨）", "ドクターで保存したフォルダ", Field::Config, config_text);
        let ready = !app.wizard.wim.is_empty() && !app.needs_elevation();
        let red: Color32 = palette(ui).bad;
        if signal(ui, ready, "計画を見る", red)
            .on_disabled_hover_text("install.wim の指定と、管理者の権限が必要です")
            .clicked()
        {
            let proposal = install_request(app).and_then(|r| plan::install_windows(&r));
            app.propose(proposal);
        }
    });
}

/// Shows the folder of the chosen configuration. Typing here has no effect; the dialog sets it.
fn config_text(app: &mut App) -> &mut String {
    app.wizard.config = app.config.as_ref().map(|c| c.dir.display().to_string()).unwrap_or_default();
    &mut app.wizard.config
}

fn install_request(app: &App) -> Result<InstallRequest> {
    let input = &app.wizard;
    let path = |text: &str| (!text.trim().is_empty()).then(|| text.trim().into());
    let mut request =
        InstallRequest::new(&app.settings.win_drive, &app.settings.esp_drive, input.wim.trim(), input.index)?;
    request.drivers = path(&input.drivers);
    request.unattend = path(&input.unattend);
    request.config = app.config.clone();
    Ok(request)
}
