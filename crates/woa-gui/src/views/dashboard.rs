use eframe::egui::{self, Ui};
use woa_core::device::{Device, DeviceMode, MassStorage, PinState, RebootTarget};
use woa_core::plan;

use super::{no_phone, task_error};
use crate::state::{App, TargetKind, Task, View};
use crate::theme::{badge, bold, button, facts, link, notice, palette, primary, section, title, weak};

enum Act {
    Select(String),
    Forget,
    Refresh,
    Reboot(Device, RebootTarget),
    MassStorage(Device),
    Open(View),
}

pub fn show(app: &mut App, ui: &mut Ui) {
    title(ui, "ホーム", "端末の状態と、よく使う操作です。");
    let mut act = None;
    phone(app, ui, &mut act);
    actions(app, ui, &mut act);
    environment(app, ui);
    safety(ui);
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
            ui.horizontal_wrapped(|ui| {
                ui.label(bold(device.mode.to_string()).size(28.0));
                let known =
                    !matches!(device.mode, DeviceMode::Unauthorized | DeviceMode::Offline | DeviceMode::Unknown);
                badge(ui, if known { "接続中" } else { "要確認" }, if known { p.good } else { p.warn });
            });
            if device.mode == DeviceMode::Unauthorized {
                weak(ui, "端末の画面で「USB デバッグを許可」を選んでください");
            }
            let product = app.phone.as_ref().map(|i| i.product.clone()).or_else(|| device.product.clone());
            let mut rows = vec![("シリアル", device.serial.clone())];
            rows.extend(product.map(|p| ("製品", p)));
            if let Some(info) = &app.phone {
                rows.push((
                    "Mass Storage",
                    match &info.mass_storage {
                        MassStorage::On(disk) => format!("有効（{disk}）"),
                        MassStorage::Off => "無効".into(),
                    },
                ));
            }
            facts(ui, "phone", rows);
            if let Some(info) = &app.phone {
                ui.horizontal_wrapped(|ui| {
                    weak(ui, "GPT");
                    badge(ui, &info.gpt.primary.layout().to_string(), p.text);
                    if info.gpt.consistent() {
                        badge(ui, "CRC 正常", p.good);
                    } else {
                        badge(ui, "写しが不一致", p.bad);
                    }
                    if link(ui, "詳しく見る").clicked() {
                        *act = Some(Act::Open(View::Partitions));
                    }
                });
            } else if app.is_running(Task::Phone) {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    weak(ui, "GPT を読んでいます");
                });
            }
            task_error(app, ui, Task::Phone);
        }
        PinState::Choose(devices) => {
            ui.label(bold("どの端末を使いますか？").size(20.0));
            for device in devices {
                ui.horizontal(|ui| {
                    if button(ui, true, "これを使う").clicked() {
                        *act = Some(Act::Select(device.serial.clone()));
                    }
                    ui.label(&device.serial);
                    weak(ui, device.mode.to_string());
                });
            }
        }
        PinState::Empty | PinState::Absent(_) => {
            ui.label(bold(no_phone(app)).size(20.0));
            weak(ui, "USB でつなぐと自動で見つけます。再起動の間も、同じ端末が戻るまで待ちます。");
        }
    }
    if app.pin_state != PinState::Empty && link(ui, "端末の選択を解除").clicked() {
        *act = Some(Act::Forget);
    }
}

fn actions(app: &App, ui: &mut Ui, act: &mut Option<Act>) {
    section(ui, "次の操作");
    let Some(device) = app.device() else {
        ui.horizontal_wrapped(|ui| {
            weak(ui, "端末をつながなくても、WinRM 経由の診断と UEFI イメージの準備はできます。");
        });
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
            if primary(ui, true, "PC にディスクを接続")
                .on_hover_text("リカバリの Mass Storage を有効にします")
                .clicked()
            {
                *act = Some(Act::MassStorage(device.clone()));
            }
            if button(ui, true, "バックアップ").clicked() {
                *act = Some(Act::Open(View::Partitions));
            }
            if button(ui, true, "fastboot で再起動").clicked() {
                *act = reboot(RebootTarget::Bootloader);
            }
            if button(ui, true, "リカバリを再起動").clicked() {
                *act = reboot(RebootTarget::Recovery);
            }
            if button(ui, true, "読み直す").clicked() {
                *act = Some(Act::Refresh);
            }
        }
        DeviceMode::Fastboot => {
            if primary(ui, true, "UEFI を RAM から起動").clicked() {
                *act = Some(Act::Open(View::Uefi));
            }
            if button(ui, true, "リカバリで再起動").clicked() {
                *act = reboot(RebootTarget::Recovery);
            }
            if button(ui, true, "通常起動").clicked() {
                *act = reboot(RebootTarget::System);
            }
        }
        DeviceMode::Android => {
            if primary(ui, true, "リカバリで再起動").clicked() {
                *act = reboot(RebootTarget::Recovery);
            }
            if button(ui, true, "fastboot で再起動").clicked() {
                *act = reboot(RebootTarget::Bootloader);
            }
        }
        _ => {
            weak(ui, "この状態でできる操作はありません。");
        }
    });
}

fn environment(app: &App, ui: &mut Ui) {
    section(ui, "つながり");
    let tool = |ok: bool| if ok { "使えます" } else { "見つかりません" };
    let windows = match (&app.doctor, app.target_kind) {
        (Some(d), _) => format!("{} — 診断済み", d.target.label()),
        (None, TargetKind::WinRm) => format!("WinRM（{}） — 未確認", app.settings.winrm_computer),
        (None, _) => "未確認".into(),
    };
    let admin = match app.elevated {
        Some(true) => "あり",
        Some(false) => "なし（オフラインの診断と修復には必要です）",
        None => "確認中",
    };
    facts(
        ui,
        "environment",
        [
            ("adb", tool(app.probe.adb_available).to_owned()),
            ("fastboot", tool(app.probe.fastboot_available).to_owned()),
            ("端末の Windows", windows),
            ("管理者の権限", admin.to_owned()),
        ],
    );
}

fn safety(ui: &mut Ui) {
    section(ui, "2026-12-26 時点の要点");
    let color = palette(ui).warn;
    notice(ui, color, |ui| {
        for (head, text) in [
            (
                "0x101 は解決済み。",
                "原因は UEFI の IRM スタブでした。修正入りの UEFI なら 8 コアで動き、numproc の制限は不要です。",
            ),
            (
                "UEFI は RAM からだけ起動します。",
                "端末のブート領域には書き込みません。super と abl などのファームウェアは、このアプリからは変更できません。",
            ),
            (
                "spacewar-apply.ps1 は使わないでください。",
                "値を書く前にレジストリキーを作り直すため、中の値とサブキーが消えます。修復はドクターから行ってください。",
            ),
            (
                "画面が出ないときは WARP に戻せます。",
                "「GPU ドライバー」の緊急フォールバックは、オフラインでも使えます。",
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(bold(head));
                ui.label(text);
            });
        }
    });
}
