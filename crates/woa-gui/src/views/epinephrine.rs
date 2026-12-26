use eframe::egui::{ScrollArea, TextEdit, Ui};
use woa_core::epinephrine::{Change, VkApps, WddmMode, tail};
use woa_core::plan;

use super::{target_picker, task_button, task_error};
use crate::state::{App, Driver, Task};
use crate::theme::{bold, button, check_row, code, facts, notice, palette, primary, section, signal, title, weak};

pub fn show(app: &mut App, ui: &mut Ui) {
    title(ui, "GPU ドライバー", "Akatsuki Epinephrine の状態を確認し、描画の方法を切り替えます。");
    target_picker(app, ui);
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if task_button(app, ui, Task::Driver, "状態を読む", app.driver.is_none()) {
            app.read_driver();
        }
    });
    task_error(app, ui, Task::Driver);
    let Some(driver) = app.driver.take() else {
        ui.add_space(10.0);
        weak(ui, "状態を読むと、緊急フォールバックやモードの切り替えができます。");
        return;
    };
    let change = page(app, ui, &driver);
    let proposal = change.map(|c| plan::driver_change(&driver.target, &driver.facts, &c));
    app.driver = Some(driver);
    if let Some(proposal) = proposal {
        app.propose(proposal);
    }
}

fn page(app: &mut App, ui: &mut Ui, driver: &Driver) -> Option<Change> {
    let state = &driver.state;
    let mut change = None;
    ui.add_space(8.0);
    check_row(ui, state.driver.status, &state.driver.title, &state.driver.detail);
    fallback(ui, driver, &mut change);
    mode(ui, driver, &mut change);
    apps(app, ui, driver, &mut change);

    section(ui, "ファームウェア");
    for item in &state.firmware {
        check_row(ui, item.status, &item.title, &item.detail);
    }
    section(ui, "UMD の DLL を読む権限");
    for item in &state.dll_access {
        check_row(ui, item.status, &item.title, &item.detail);
    }
    if state.dll_access.iter().any(|i| i.status == woa_core::doctor::Status::Fail)
        && button(ui, true, "権限を付ける計画を見る").clicked()
    {
        change = Some(Change::GrantDllAccess);
    }

    section(ui, "動作中の診断値（EpiDiag）");
    if state.diagnostics.is_empty() {
        weak(ui, "起動中の端末でだけ読めます。");
    }
    for item in &state.diagnostics {
        check_row(ui, item.status, &item.title, &item.detail);
    }
    if !state.packages.is_empty() && !driver.facts.offline {
        section(ui, "ドライバーの強制割り当て");
        weak(ui, "Windows が別のドライバーを選んでしまうときに使います。");
        for package in &state.packages {
            ui.horizontal_wrapped(|ui| {
                if button(ui, true, &format!("{} を割り当て", package.version)).clicked() {
                    change = Some(Change::ForceBind { inf: package.inf.clone() });
                }
                weak(ui, package.inf.as_str());
            });
        }
    }
    log(app, ui, driver);
    change
}

fn fallback(ui: &mut Ui, driver: &Driver, change: &mut Option<Change>) {
    let p = palette(ui);
    let state = &driver.state;
    ui.add_space(10.0);
    let color = if state.warp_only { p.good } else { p.warn };
    notice(ui, color, |ui| {
        if state.warp_only {
            ui.label(bold("WARP（CPU 描画）で動く設定です"));
            weak(ui, "GPU 描画に戻すには、下の「GPU で描画するアプリ」を設定してください。");
        } else {
            ui.label(bold("画面が乱れる、または映らないとき"));
            weak(
                ui,
                "すべてのアプリを WARP（CPU 描画）に切り替えます。今のアプリの一覧は設定ファイルに残るので、あとで戻せます。",
            );
            ui.add_space(4.0);
            if signal(ui, true, "WARP 緊急フォールバック", p.warn).clicked() {
                *change = Some(Change::WarpFallback);
            }
        }
    });
}

fn mode(ui: &mut Ui, driver: &Driver, change: &mut Option<Change>) {
    let state = &driver.state;
    section(ui, "WDDM モード");
    let current = state.configured_mode.map_or_else(|| "未設定".to_owned(), WddmMode::label);
    let mut rows = vec![("設定値", current), ("連続した起動失敗", format!("{} 回", state.strikes))];
    if let Some(started) = state.gpu_started {
        rows.push(("この起動での GPU", if started { "開始済み" } else { "未開始" }.into()));
    }
    facts(ui, "mode", rows);
    ui.horizontal_wrapped(|ui| {
        let full = state.configured_mode == Some(WddmMode::FullPersistent);
        let safe = state.configured_mode == Some(WddmMode::DisplayOnly);
        if button(ui, !full || state.strikes > 0, "フル WDDM（3）にする").clicked() {
            *change = Some(Change::FullWddm(true));
        }
        if button(ui, !safe, "表示専用（0）にする").clicked() {
            *change = Some(Change::FullWddm(false));
        }
    });
    ui.collapsing("すべての設定値", |ui| {
        facts(ui, "values", state.settings.iter().map(|(n, v)| (n.as_str(), v.clone())));
    });
}

fn apps(app: &mut App, ui: &mut Ui, driver: &Driver, change: &mut Option<Change>) {
    section(ui, "GPU で描画するアプリ（umd.cfg）");
    weak(ui, "「*」はすべてのアプリです。個別に選ぶときは、dwm.exe のような名前をカンマで区切ります。");
    for problem in &driver.state.cfg_problems {
        let color = palette(ui).bad;
        notice(ui, color, |ui| {
            ui.label(problem);
        });
    }
    ui.horizontal_wrapped(|ui| {
        let width = (ui.available_width() - 260.0).clamp(160.0, 460.0);
        ui.add(TextEdit::singleline(&mut app.apps_text).hint_text("* または dwm.exe,Taskmgr.exe").desired_width(width));
        if button(ui, app.apps_text.trim() != "*", "すべて").clicked() {
            app.apps_text = "*".into();
        }
        let wanted = VkApps::parse(&app.apps_text);
        if primary(ui, wanted != VkApps::None, "変更計画を見る").clicked() {
            *change = Some(Change::Apps(wanted));
        }
    });
    if let Some(text) = &driver.state.umd_cfg {
        ui.collapsing("今の umd.cfg", |ui| code(ui, &text.lines().collect::<Vec<_>>()));
    } else {
        weak(ui, "umd.cfg はまだありません。変更すると作られます。");
    }
}

fn log(app: &mut App, ui: &mut Ui, driver: &Driver) {
    section(ui, "ドライバーのログ");
    ui.horizontal_wrapped(|ui| {
        for (vk, name) in [(true, "umd_vk.log"), (false, "umd.log")] {
            if ui.selectable_label(app.show_vk_log == vk, name).clicked() {
                app.show_vk_log = vk;
            }
        }
        if task_button(app, ui, Task::Driver, "読み直す", false) {
            app.read_driver();
        }
    });
    let text = if app.show_vk_log { &driver.facts.umd_vk_log } else { &driver.facts.umd_log };
    match text.as_deref().map(|t| tail(t, 200)).filter(|l| !l.is_empty()) {
        Some(lines) => {
            ScrollArea::vertical()
                .id_salt("driver-log")
                .max_height(280.0)
                .stick_to_bottom(true)
                .show(ui, |ui| code(ui, &lines));
        }
        None => {
            weak(ui, "ログはまだありません。");
        }
    }
}
