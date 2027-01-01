use eframe::egui::{self, Ui};
use woa_core::device::{Device, DeviceMode, MassStorage, PinState, RebootTarget};
use woa_core::plan;

use super::{no_phone, task_error};
use crate::state::{App, TargetKind, Task, View};
use crate::theme::{badge, bold, button, facts, link, palette, primary, section, weak};

enum Act {
    Select(String),
    Forget,
    Refresh,
    Reboot(Device, RebootTarget),
    MassStorage(Device),
    Open(View),
}

pub fn show(app: &mut App, ui: &mut Ui) {
    ui.heading("ホーム");
    let mut act = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(bold("端末一覧"));
        if button(ui, !app.is_running(Task::Probe), "再検出").clicked() {
            app.rescan();
        }
        if let PinState::Absent(_) = app.pin_state
            && button(ui, true, "選択解除").clicked()
        {
            act = Some(Act::Forget);
        }
    });
    let narrow = ui.available_width() < 500.;
    egui::Grid::new("devices").spacing([8., 6.]).min_row_height(30.).show(ui, |ui| {
        for d in &app.probe.devices {
            let selected = app.device().is_some_and(|a| a.serial == d.serial);
            if narrow {
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(&d.serial).extend());
                    weak(ui, d.mode.to_string());
                });
            } else {
                ui.add(egui::Label::new(&d.serial).extend());
                ui.add(egui::Label::new(d.mode.to_string()).extend());
            }
            let product = if selected { app.phone.as_ref().map(|i| i.product.as_str()) } else { None };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(product.or(d.product.as_deref()).unwrap_or("—")).color(palette(ui).weak),
                )
                .extend(),
            );
            if selected {
                badge(ui, "選択中", palette(ui).good);
            } else {
                ui.label("");
            }
            if button(ui, true, if selected { "選択解除" } else { "選択" }).clicked() {
                act = Some(if selected { Act::Forget } else { Act::Select(d.serial.clone()) });
            }
            ui.end_row();
        }
    });
    phone(app, ui, &mut act);
    section(ui, "USB Gadget (Mass Storage)");
    ui.horizontal_wrapped(|ui| {
        let p = palette(ui);
        let status = app.phone.as_ref().map(|i| &i.mass_storage);
        match status {
            Some(MassStorage::On(path)) => {
                badge(ui, "ON", p.good);
                weak(ui, path);
            }
            Some(MassStorage::Off) => {
                badge(ui, "OFF", p.warn);
            }
            None => {
                badge(ui, "不明", p.weak);
            }
        }
        if primary(
            ui,
            app.mode() == Some(DeviceMode::Recovery) && !matches!(status, Some(MassStorage::On(_))),
            "USB Gadget (Mass Storage) を有効化",
        )
        .clicked()
            && let Some(d) = app.device()
        {
            act = Some(Act::MassStorage(d.clone()));
        }
    });
    ui.horizontal(|ui| {
        let (rect, switch) = ui.allocate_exact_size(egui::vec2(34., 18.), egui::Sense::click());
        let label = ui.add(
            egui::Label::new("Recovery で USB Gadget (Mass Storage) を自動有効化").sense(egui::Sense::click()).wrap(),
        );
        if switch.union(label).on_hover_text("OFF の場合に確認画面を自動表示").clicked() {
            app.settings.auto_gadget = !app.settings.auto_gadget;
            app.save_settings();
        }
        let p = palette(ui);
        let on = app.settings.auto_gadget;
        ui.painter().rect_filled(rect, 9., if on { p.good } else { p.weak });
        ui.painter().circle_filled(
            egui::pos2(if on { rect.right() - 9. } else { rect.left() + 9. }, rect.center().y),
            7.,
            p.back,
        );
    });
    if matches!(app.phone.as_ref().map(|i| &i.mass_storage), Some(MassStorage::On(_))) {
        if super::task_button(app, ui, Task::Volumes, "ディスクを再検出", false) {
            app.find_volumes();
        }
        super::disk_controls(app, ui);
    }
    actions(app, ui, &mut act);
    environment(app, ui);

    match act {
        Some(Act::Select(serial)) => app.select_device(&serial),
        Some(Act::Forget) => app.forget_device(),
        Some(Act::Refresh) => app.read_phone(),
        Some(Act::Reboot(device, target)) => app.propose(plan::reboot(&device, target)),
        Some(Act::MassStorage(device)) => app.propose(plan::mass_storage(&device)),
        Some(Act::Open(view)) => app.view = view,
        None => {}
    }
}

fn phone(app: &App, ui: &mut Ui, act: &mut Option<Act>) {
    let p = palette(ui);
    match &app.pin_state {
        PinState::Connected(device) => {
            if device.mode == DeviceMode::Unauthorized {
                weak(ui, "端末で USB デバッグを許可してください");
            }
            if let Some(info) = &app.phone {
                ui.horizontal_wrapped(|ui| {
                    weak(ui, "GPT");
                    badge(ui, &info.gpt.primary.layout().to_string(), p.text);
                    if info.gpt.consistent() {
                        badge(ui, "CRC 正常", p.good);
                    } else {
                        badge(ui, "GPT バックアップ不一致", p.bad);
                    }
                    if link(ui, "詳細").clicked() {
                        *act = Some(Act::Open(View::Partitions));
                    }
                });
            } else if app.is_running(Task::Phone) {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    weak(ui, "GPT 読み込み中");
                });
            }
            task_error(app, ui, Task::Phone);
        }
        _ => {
            weak(ui, no_phone(app));
        }
    }
}

fn actions(app: &App, ui: &mut Ui, act: &mut Option<Act>) {
    section(ui, "端末操作");
    let Some(device) = app.device() else {
        ui.horizontal_wrapped(|ui| {
            for view in [View::Doctor, View::Uefi] {
                if button(ui, true, &format!("{}を開く", view.label())).clicked() {
                    *act = Some(Act::Open(view));
                }
            }
        });
        return;
    };
    let reboot = |target| Some(Act::Reboot(device.clone(), target));
    ui.horizontal_wrapped(|ui| match device.mode {
        DeviceMode::Recovery => {
            if button(ui, true, "バックアップ").clicked() {
                *act = Some(Act::Open(View::Partitions));
            }
            if button(ui, true, "fastboot へ再起動").clicked() {
                *act = reboot(RebootTarget::Bootloader);
            }
            if button(ui, true, "Recovery を再起動").clicked() {
                *act = reboot(RebootTarget::Recovery);
            }
            if button(ui, true, "再読み込み").clicked() {
                *act = Some(Act::Refresh);
            }
        }
        DeviceMode::Fastboot => {
            if primary(ui, true, "UEFI を RAM から起動").clicked() {
                *act = Some(Act::Open(View::Uefi));
            }
            if button(ui, true, "Recovery へ再起動").clicked() {
                *act = reboot(RebootTarget::Recovery);
            }
            if button(ui, true, "通常起動").clicked() {
                *act = reboot(RebootTarget::System);
            }
        }
        DeviceMode::Android => {
            if primary(ui, true, "Recovery へ再起動").clicked() {
                *act = reboot(RebootTarget::Recovery);
            }
            if button(ui, true, "fastboot へ再起動").clicked() {
                *act = reboot(RebootTarget::Bootloader);
            }
        }
        _ => {
            weak(ui, "この状態でできる操作はありません。");
        }
    });
}

fn environment(app: &mut App, ui: &mut Ui) {
    section(ui, "接続・環境");
    let tool = |ok: bool| if ok { "利用可能" } else { "未検出" };
    let windows = match (&app.doctor, app.target_kind) {
        (Some(d), _) => format!("{} — 診断済み", d.target.label()),
        (None, TargetKind::WinRm) => format!("WinRM（{}） — 未確認", app.settings.winrm_computer),
        (None, _) => "未確認".into(),
    };
    let admin = match app.elevated {
        Some(true) => "あり",
        Some(false) => "なし（オフライン操作に必要）",
        None => "確認中",
    };
    facts(
        ui,
        "environment",
        [
            ("adb", tool(app.probe.adb_available).to_owned()),
            ("fastboot", tool(app.probe.fastboot_available).to_owned()),
            ("端末の Windows", windows),
            ("管理者権限", admin.to_owned()),
        ],
    );
    if app.elevated == Some(false) {
        let shown_in_disk = matches!(app.phone.as_ref().map(|i| &i.mass_storage), Some(MassStorage::On(_)))
            && app
                .volumes
                .as_ref()
                .is_some_and(|v| v.gadget.is_none() && v.gadget_disks == 0 && v.offline_gadget_disks == 1);
        if !shown_in_disk {
            ui.add_space(4.0);
            if super::task_button(app, ui, Task::Elevate, "管理者として再起動", false) {
                app.restart_elevated();
            }
        }
        task_error(app, ui, Task::Elevate);
    }
}
