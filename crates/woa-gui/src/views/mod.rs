//! The window around the views, and the dialogs that are above all of them.

mod dashboard;
mod doctor;
mod epinephrine;
mod logs;
mod partitions;
mod uefi;

use std::time::Duration;

use eframe::egui::{
    self, Align, Button, CentralPanel, Frame, Id, Layout, Margin, Modal, Panel, ProgressBar, ScrollArea, TextEdit, Ui,
    vec2,
};
use woa_core::device::PinState;
use woa_core::gpt::human_size;
use woa_core::plan::Risk;

use crate::state::{App, Field, TargetKind, Task, View};
use crate::theme::{badge, bold, button, code, notice, palette, primary, signal, weak};

/// Below this width the navigation moves to the top: a phone in portrait.
const NARROW: f32 = 760.0;

pub fn show(app: &mut App, ui: &mut Ui) {
    let p = palette(ui);
    let bar = Frame::new().fill(p.side);
    if ui.available_width() < NARROW {
        Panel::top("nav").frame(bar.inner_margin(Margin::symmetric(12, 8))).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for view in View::ALL {
                    nav_item(app, ui, view, None);
                }
            });
        });
    } else {
        Panel::left("nav").exact_size(190.0).resizable(false).frame(bar.inner_margin(Margin::symmetric(12, 18))).show(
            ui,
            |ui| {
                ui.label(bold("WoA Toolbox").size(17.0));
                weak(ui, "Nothing Phone (1)");
                ui.add_space(16.0);
                for view in View::ALL {
                    nav_item(app, ui, view, Some(166.0));
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    weak(ui, format!("v{}", env!("CARGO_PKG_VERSION")));
                    if app.demo {
                        badge(ui, "デモ", p.warn).on_hover_text("模擬の端末です。本物の端末や PC には何もしません");
                    }
                });
            },
        );
    }
    let margin = if ui.available_width() < NARROW { 16 } else { 28 };
    CentralPanel::default().frame(Frame::new().fill(p.back)).show(ui, |ui| {
        ScrollArea::vertical().id_salt(app.view).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::symmetric(margin, 22)).show(ui, |ui| {
                // Long lines are hard to read on a wide screen.
                ui.set_width(ui.available_width().min(1080.0));
                match app.view {
                    View::Dashboard => dashboard::show(app, ui),
                    View::Doctor => doctor::show(app, ui),
                    View::Epinephrine => epinephrine::show(app, ui),
                    View::Uefi => uefi::show(app, ui),
                    View::Partitions => partitions::show(app, ui),
                    View::Logs => logs::show(app, ui),
                }
                ui.add_space(30.0);
            });
        });
    });
    dialogs(app, ui.ctx());
}

fn nav_item(app: &mut App, ui: &mut Ui, view: View, width: Option<f32>) {
    let selected = app.view == view;
    let text = if selected { bold(view.label()) } else { egui::RichText::new(view.label()) };
    let mut item = Button::selectable(selected, text);
    if let Some(width) = width {
        item = item.min_size(vec2(width, 34.0)).right_text("");
    }
    if ui.add(item).clicked() {
        app.view = view;
    }
}

// ------------------------------------------------------------------------------------------- dialogs

fn dialogs(app: &mut App, ctx: &egui::Context) {
    if app.operation.is_some() {
        running(app, ctx);
    } else if app.plan.is_some() {
        plan(app, ctx);
    } else if app.result.is_some() {
        result(app, ctx);
    }
    if app.notice.is_some() {
        problem(app, ctx);
    }
}

fn dialog<R>(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> (R, bool) {
    let room = ctx.content_rect().width() - 32.0;
    let response = Modal::new(Id::unique(id)).show(ctx, |ui| {
        ui.set_width(width.min(room - 36.0));
        Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, add).inner
    });
    let close = response.should_close();
    (response.inner, close)
}

/// The preview of a plan. This is the only place that can start one.
fn plan(app: &mut App, ctx: &egui::Context) {
    let height = ctx.content_rect().height();
    let mut start = false;
    let mut cancel = false;
    // Counts the remaining time down.
    ctx.request_repaint_after(Duration::from_secs(1));
    let Some(plan) = &app.plan else { return };
    let typed = &mut app.typed;
    let ((), close) = dialog(ctx, "plan", 720.0, |ui| {
        let p = palette(ui);
        let color = match plan.risk {
            Risk::Low => p.good,
            Risk::Medium => p.warn,
            Risk::High => p.bad,
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(bold(&plan.title).size(18.0));
            badge(ui, &format!("リスク {}", plan.risk.label()), color);
        });
        let binding = &plan.binding;
        let mut target = Vec::new();
        if let Some(serial) = &binding.serial {
            target.push(format!("端末 {serial}"));
        }
        if let Some(mode) = binding.mode {
            target.push(mode.to_string());
        }
        if let Some(windows) = &binding.windows {
            target.push(windows.clone());
        }
        if let Some(gpt) = &binding.gpt_fingerprint {
            target.push(format!("GPT {}", &gpt[..gpt.len().min(12)]));
        }
        weak(ui, format!("対象: {}", target.join(" / ")));
        ui.add_space(4.0);
        ScrollArea::vertical().max_height((height - 300.0).max(160.0)).show(ui, |ui| {
            if !plan.warnings.is_empty() {
                notice(ui, color, |ui| {
                    for warning in &plan.warnings {
                        ui.label(warning);
                    }
                });
                ui.add_space(6.0);
            }
            for (number, step) in (1..).zip(&plan.steps) {
                ui.label(bold(format!("{number}. {}", step.title)));
                if !step.commands.is_empty() {
                    code(ui, &step.commands);
                }
                ui.add_space(4.0);
            }
            if !plan.changes.is_empty() {
                ui.label(bold("パーティションの変化"));
                egui::Grid::new("changes").num_columns(3).spacing([18.0, 6.0]).show(ui, |ui| {
                    for change in &plan.changes {
                        ui.label(&change.name);
                        ui.label(change.kind.label());
                        ui.monospace(&change.detail);
                        ui.end_row();
                    }
                });
            }
        });
        ui.separator();
        let left = plan.remaining().as_secs();
        let mut ready = left > 0;
        if let Some(wanted) = &plan.confirm_text {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("実行するには「{wanted}」と入力してください"));
                ui.add(TextEdit::singleline(typed).desired_width(140.0));
            });
            ready &= typed.trim() == wanted;
        }
        ui.horizontal_wrapped(|ui| {
            start = if plan.risk == Risk::High {
                signal(ui, ready, "確認して実行", p.bad).clicked()
            } else {
                primary(ui, ready, "確認して実行").clicked()
            };
            cancel = button(ui, true, "キャンセル").clicked();
            if left == 0 {
                ui.colored_label(p.bad, "期限切れです。もう一度計画を作ってください");
            } else {
                weak(ui, format!("この計画はあと {}:{:02} 有効です", left / 60, left % 60));
            }
        });
    });
    if start {
        app.accept();
    } else if cancel || close {
        app.plan = None;
    }
}

fn running(app: &App, ctx: &egui::Context) {
    let Some(operation) = &app.operation else { return };
    dialog(ctx, "running", 480.0, |ui| {
        ui.label(bold(&operation.title).size(18.0));
        let progress = &operation.progress;
        ui.label(&progress.message);
        if let Some((done, total)) = progress.amount.filter(|(_, total)| *total > 0) {
            let text = if total > 4096 {
                format!("{} / {}", human_size(done), human_size(total))
            } else {
                format!("{done} / {total}")
            };
            ui.add(ProgressBar::new(done as f32 / total as f32).desired_height(8.0).corner_radius(4));
            weak(ui, text);
        } else {
            ui.add(egui::Spinner::new());
        }
        let seconds = operation.started.elapsed().as_secs();
        ui.horizontal_wrapped(|ui| {
            weak(ui, format!("経過 {}:{:02}。終わるまでケーブルを抜かないでください", seconds / 60, seconds % 60));
            if app.can_cancel()
                && button(ui, true, "読み出しを中止")
                    .on_hover_text("読み出しだけを止めます。始まった書き込みは、途中で止めずに最後まで行います")
                    .clicked()
            {
                app.cancel();
            }
        });
    });
}

fn result(app: &mut App, ctx: &egui::Context) {
    let Some((title, result)) = &app.result else { return };
    let (closed, outside) = dialog(ctx, "result", 560.0, |ui| {
        let p = palette(ui);
        ui.horizontal_wrapped(|ui| {
            ui.label(bold(title).size(18.0));
            match result {
                Ok(_) => badge(ui, "完了", p.good),
                Err(_) => badge(ui, "失敗", p.bad),
            };
        });
        match result {
            Ok(outcome) => {
                for line in &outcome.lines {
                    ui.add(egui::Label::new(line).wrap());
                }
            }
            Err(e) => notice(ui, p.bad, |ui| {
                ui.label(e.to_string());
            }),
        }
        ui.add_space(6.0);
        primary(ui, true, "閉じる").clicked()
    });
    if closed || outside {
        app.result = None;
    }
}

fn problem(app: &mut App, ctx: &egui::Context) {
    let Some(text) = &app.notice else { return };
    let (closed, outside) = dialog(ctx, "problem", 480.0, |ui| {
        ui.label(bold("実行できません").size(18.0));
        ui.add(egui::Label::new(text).wrap());
        ui.add_space(6.0);
        primary(ui, true, "閉じる").clicked()
    });
    if closed || outside {
        app.notice = None;
    }
}

// --------------------------------------------------------------------------------- shared by the views

/// The last error of a background task.
fn task_error(app: &App, ui: &mut Ui, task: Task) {
    if let Some(error) = app.error(task) {
        let color = palette(ui).bad;
        notice(ui, color, |ui| {
            ui.label(error);
        });
    }
}

/// A button that shows a spinner while its task runs.
fn task_button(app: &App, ui: &mut Ui, task: Task, text: &str, main: bool) -> bool {
    let running = app.is_running(task);
    let clicked = if main { primary(ui, !running, text) } else { button(ui, !running, text) }.clicked();
    if running {
        ui.add(egui::Spinner::new());
    }
    clicked
}

/// An input for a path with a button for the file dialog.
fn path_row(
    app: &mut App,
    ui: &mut Ui,
    label: &str,
    hint: &'static str,
    field: Field,
    value: fn(&mut App) -> &mut String,
) {
    let stacked = ui.available_width() < 500.;
    if stacked {
        weak(ui, label);
    }
    ui.horizontal(|ui| {
        if !stacked {
            ui.allocate_ui(egui::vec2(128., 30.), |ui| {
                ui.set_width(128.);
                weak(ui, label);
            });
        }
        let width = (ui.available_width() - 90.0).clamp(120.0, 520.0);
        ui.add(TextEdit::singleline(value(app)).hint_text(hint).desired_width(width));
        if button(ui, !app.is_running(Task::Pick), "選ぶ").clicked() {
            app.pick(field);
        }
    });
}

/// Which Windows the doctor and the driver page work on.
fn target_picker(app: &mut App, ui: &mut Ui) {
    let p = palette(ui);
    ui.horizontal_wrapped(|ui| {
        for (kind, label, about) in [
            (TargetKind::Offline, "オフライン", "Recovery USB Gadget"),
            (TargetKind::WinRm, "WinRM", "ネットワーク経由の Windows"),
            (TargetKind::Local, "この端末", "このアプリを端末の Windows で動かしているとき"),
        ] {
            if ui.selectable_label(app.target_kind == kind, label).on_hover_text(about).clicked()
                && app.target_kind != kind
            {
                app.target_kind = kind;
                app.doctor = None;
                app.driver = None;
            }
        }
        ui.separator();
        match app.target_kind {
            TargetKind::Offline => {
                for (label, value) in [("Windows", &mut app.settings.win_drive), ("ESP", &mut app.settings.esp_drive)] {
                    ui.label(label);
                    ui.add(TextEdit::singleline(value).desired_width(40.0).char_limit(3));
                }
                if task_button(app, ui, Task::Volumes, "ディスク検出", false) {
                    app.find_volumes();
                }
            }
            TargetKind::WinRm => {
                ui.add(
                    TextEdit::singleline(&mut app.settings.winrm_computer)
                        .hint_text("IP アドレスか名前")
                        .desired_width(170.0),
                );
                let ready = !app.settings.winrm_credential_xml.is_empty();
                weak(ui, if ready { "資格情報: 設定済み" } else { "資格情報: 未設定（ログと設定）" });
            }
            TargetKind::Local => {}
        }
    });
    if app.target_kind == TargetKind::Offline {
        disk_controls(app, ui);
    }
    if app.needs_elevation() {
        ui.add_space(4.0);
        notice(ui, p.warn, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("レジストリ操作には管理者権限が必要です");
                if task_button(app, ui, Task::Elevate, "管理者として再起動", false) {
                    app.restart_elevated();
                }
            });
        });
        task_error(app, ui, Task::Elevate);
    }
}

fn no_phone(app: &App) -> String {
    match &app.pin_state {
        PinState::Empty if !app.probe.adb_available && !app.probe.fastboot_available => {
            "adb と fastboot が見つかりません。「ログと設定」で場所を指定してください".into()
        }
        PinState::Empty => "端末未接続".into(),
        PinState::Absent(serial) => format!("{serial} の再接続待ち"),
        PinState::Choose(_) => "ホームで端末を選択".into(),
        PinState::Connected(device) => device.mode.to_string(),
    }
}

fn disk_controls(app: &mut App, ui: &mut Ui) {
    task_error(app, ui, Task::Volumes);
    let Some(volumes) = &app.volumes else { return };
    let Some(d) = &volumes.gadget else {
        if let (Some(win), Some(esp)) = volumes.suggestion() {
            weak(ui, format!("WIN {win}:   ESP {esp}:"));
            return;
        }
        if volumes.gadget_disks == 0 && volumes.offline_gadget_disks > 0 {
            if volumes.offline_gadget_disks == 1 {
                let mut online = false;
                let mut elevate = false;
                ui.horizontal_wrapped(|ui| {
                    ui.label("USB Gadget はオフラインです");
                    match app.elevated {
                        Some(true) => {
                            if button(ui, !app.is_running(Task::Volumes), "ディスクをオンライン化").clicked()
                            {
                                online = true;
                            }
                        }
                        Some(false) => {
                            weak(ui, "オンライン化には管理者権限が必要です");
                            if task_button(app, ui, Task::Elevate, "管理者として再起動", false) {
                                elevate = true;
                            }
                        }
                        None => {}
                    }
                });
                let plan = online.then(|| woa_core::plan::online_gadget(app.device(), volumes));
                if let Some(plan) = plan {
                    app.propose(plan);
                } else if elevate {
                    app.restart_elevated();
                }
            } else {
                weak(ui, "オフラインの USB Gadget が複数接続されています");
            }
            return;
        }
        weak(
            ui,
            match volumes.gadget_disks {
                0 => "USB Gadget 未検出",
                1 => "WIN / ESP を識別できません",
                _ => "USB Gadget が複数接続されています",
            },
        );
        return;
    };
    let (Some(phone), Some(device)) = (&app.phone, app.device()) else {
        weak(ui, "Recovery 端末を選択してください");
        return;
    };
    if !d.matches(&phone.gpt) {
        weak(ui, "GPT 不一致");
        return;
    }
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        let letter = |l: Option<char>| l.map_or("未割当".to_owned(), |l| format!("{l}:"));
        ui.label(format!("WIN {}   ESP {}", letter(d.letters[0]), letter(d.letters[1])));
        let ready = app.elevated == Some(true) && !app.is_running(Task::Volumes);
        if d.letters.contains(&None) && button(ui, ready, "WIN / ESP をマウント").clicked() {
            action = Some(true);
        }
        if d.letters.iter().any(Option::is_some) && button(ui, ready, "マウント解除").clicked() {
            action = Some(false);
        }
        if app.elevated == Some(false) {
            weak(ui, "管理者権限が必要です");
        }
    });
    if let Some(mount) = action {
        app.propose(woa_core::plan::gadget_letters(device, &phone.gpt, volumes, mount));
    }
}
