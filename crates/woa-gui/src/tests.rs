//! The whole interface without a window: egui lays the views out, and clicks are sent as events.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2, vec2};
use woa_core::device::DeviceMode;
use woa_core::doctor::Status;
use woa_core::logging::AuditLog;
use woa_core::settings::Settings;
use woa_core::sim::{SERIAL, SimPhone};

use crate::state::{App, Core, TargetKind, View};
use crate::{theme, views};

const WIDE: Vec2 = vec2(1180.0, 4000.0);

struct Bench {
    ctx: egui::Context,
    app: App,
    sim: Arc<SimPhone>,
    dir: tempfile::TempDir,
    size: Vec2,
    time: f64,
    texts: Vec<(String, Rect)>,
}

impl Bench {
    fn new(sim: SimPhone) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx, true);
        let dir = tempfile::tempdir().unwrap();
        let sim = Arc::new(sim);
        let core = Core::demo(Arc::new(AuditLog::new()), dir.path().to_owned(), sim.clone());
        let app = App::new(ctx.clone(), core, Settings::default(), true);
        Self { ctx, app, sim, dir, size: WIDE, time: 0.0, texts: Vec::new() }
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        self.app.update();
        let app = &mut self.app;
        let mut output = self.ctx.run_ui(input, |ui| views::show(app, ui));
        // There is no screen to draw the font texture on.
        output.textures_delta.clear();
        self.texts.clear();
        for shape in output.shapes {
            collect(&shape.shape, shape.clip_rect, &mut self.texts);
        }
        // egui paints this over widgets that share an id: clicks would go to the wrong one.
        assert!(!self.shows("use of widget ID"), "{:?}:\n{}", self.app.view, self.text());
    }

    /// Runs frames until `done`, while background threads work.
    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        loop {
            self.frame(Vec::new());
            if done(self) {
                // Once more, so that the picture shows the new state.
                self.frame(Vec::new());
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "timed out: {what}\n{}", self.text());
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    fn text(&self) -> String {
        self.texts.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join("\n")
    }

    fn shows(&self, text: &str) -> bool {
        self.texts.iter().any(|(t, _)| t.contains(text))
    }

    /// Presses the mouse on a text. The last match is the topmost one: dialogs are drawn last.
    fn click(&mut self, text: &str) {
        // The layout of a new view settles in its second frame.
        self.frame(Vec::new());
        let at = self
            .texts
            .iter()
            .rfind(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("no text {text:?} in\n{}", self.text()))
            .1
            .center();
        self.frame(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            }]);
        }
        self.frame(Vec::new());
    }

    fn ready(mut self) -> Self {
        self.wait("the phone", |b| b.app.phone.is_some());
        self
    }

    fn diagnose(&mut self) {
        self.app.view = View::Doctor;
        self.frame(Vec::new());
        self.click("診断する");
        self.wait("the doctor", |b| b.app.doctor.is_some());
    }

    fn applied(&self) -> bool {
        self.sim.calls().iter().any(|c| c.contains("apply.ps1"))
    }

    fn wrote(&self) -> bool {
        self.sim.calls().iter().any(|c| c.contains("of=/dev/block"))
    }
}

fn collect(shape: &Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
    match shape {
        Shape::Text(text) => {
            let rect = text.galley.rect.translate(text.pos.to_vec2());
            if clip.intersects(rect) {
                out.push((text.galley.text().to_owned(), rect));
            }
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, out)),
        _ => {}
    }
}

#[test]
fn every_view_works_before_and_after_data_arrives() {
    for sim in [SimPhone::woa().with_typical_problems(), SimPhone::stock(), SimPhone::woa().online()] {
        let mut b = Bench::new(sim);
        for loaded in [false, true] {
            if loaded {
                b.wait("the phone", |b| b.app.phone.is_some());
                b.app.run_doctor();
                b.app.read_driver();
                b.app.load_builds();
                b.app.find_volumes();
                b.wait("everything", |b| {
                    b.app.doctor.is_some()
                        && b.app.driver.is_some()
                        && b.app.builds.is_some()
                        && b.app.volumes.is_some()
                });
            }
            for size in [WIDE, vec2(1000.0, 700.0), vec2(420.0, 480.0)] {
                b.size = size;
                for view in View::ALL {
                    b.app.view = view;
                    b.frame(Vec::new());
                    b.frame(Vec::new());
                    assert!(b.shows(view.label()), "{view:?} at {size}");
                }
            }
        }
        assert!(b.app.notice.is_none());
    }
}

/// Text that runs out of the window cannot be read.
#[test]
fn nothing_leaves_the_window_on_a_phone_screen() {
    let mut b = Bench::new(SimPhone::woa().with_typical_problems()).ready();
    b.app.run_doctor();
    b.app.read_driver();
    b.app.load_builds();
    b.wait("everything", |b| b.app.doctor.is_some() && b.app.driver.is_some() && b.app.builds.is_some());
    for width in [420.0, 480.0, 800.0, 1180.0] {
        b.size = vec2(width, 6000.0);
        for view in View::ALL {
            b.app.view = view;
            b.frame(Vec::new());
            b.frame(Vec::new());
            for (text, rect) in &b.texts {
                assert!(rect.right() <= width + 1.0, "{view:?} at {width}: {text:?} ends at {}", rect.right());
            }
        }
    }
}

#[test]
fn navigation_by_mouse() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    for view in View::ALL {
        b.click(view.label());
        assert_eq!(b.app.view, view);
    }
}

#[test]
fn a_repair_needs_preview_and_confirmation() {
    let mut b = Bench::new(SimPhone::woa().with_typical_problems()).ready();
    b.diagnose();
    let failed = b.app.doctor.as_ref().unwrap().report.count(Status::Fail);
    assert!(failed >= 5);
    let count = b.app.selected.len();
    let button = format!("修復計画を確認（{count} 項目）");
    b.click(&button);
    assert!(b.app.plan.is_some() && b.shows("numproc") && b.shows("リスク 中"), "{}", b.text());
    assert!(!b.applied(), "the preview changes nothing");

    b.click("キャンセル");
    assert!(b.app.plan.is_none() && !b.applied());

    b.click(&button);
    b.click("確認して実行");
    b.wait("the repair", |b| b.app.result.is_some());
    assert!(b.applied() && b.shows("完了"), "{}", b.text());
    b.click("閉じる");
    // The diagnosis runs again by itself. Only the keys that need a saved configuration are left.
    b.wait("the second diagnosis", |b| {
        b.app.doctor.as_ref().is_some_and(|d| d.report.count(Status::Fail) + d.report.count(Status::Warn) == 1)
    });
    assert!(b.shows("構成バックアップの pilc_qcom06e0.reg が必要です"), "{}", b.text());
}

#[test]
fn a_high_risk_plan_starts_only_after_typing() {
    let stock = Bench::new(SimPhone::stock()).ready();
    let mut b = Bench::new(SimPhone::woa()).ready();
    // A backup from the time before Windows.
    let device = stock.app.device().unwrap().clone();
    let plan = woa_core::plan::partition_backup(&device, &stock.app.phone.as_ref().unwrap().gpt, &[]).unwrap();
    woa_core::execute::Executor::new(stock.sim.clone(), Arc::new(AuditLog::new()), b.dir.path())
        .run(plan.confirm("").unwrap(), &mut |_| {})
        .unwrap();
    b.app.reload_backups();
    b.app.view = View::Partitions;
    b.frame(Vec::new());
    b.click("GPT を書き戻す");
    assert!(b.shows("実行するには「GPT」と入力してください") && b.shows("リスク 高"), "{}", b.text());
    b.click("確認して実行");
    assert!(b.app.plan.is_some() && b.app.operation.is_none(), "the button is off");
    b.app.typed = "gpt".into();
    b.frame(Vec::new());
    b.click("確認して実行");
    assert!(b.app.plan.is_some() && !b.wrote());
    b.app.typed = "GPT".into();
    b.frame(Vec::new());
    b.click("確認して実行");
    b.wait("the restore", |b| b.app.result.is_some());
    assert!(b.wrote() && b.shows("完了"), "{}", b.text());
    b.click("閉じる");
    b.wait("the new table", |b| {
        b.app.phone.as_ref().is_some_and(|p| p.gpt.primary.layout() == woa_core::gpt::Layout::Stock)
    });
}

#[test]
fn a_failed_operation_says_so() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    b.app.view = View::Partitions;
    b.frame(Vec::new());
    b.click("GPT だけを保存");
    b.sim.set_mode(Some(DeviceMode::Android));
    b.click("確認して実行");
    b.wait("the failure", |b| b.app.result.is_some());
    assert!(b.shows("失敗") && b.shows("計画を作り直してください"), "{}", b.text());
}

#[test]
fn warp_fallback_with_two_clicks() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    b.app.view = View::Epinephrine;
    b.frame(Vec::new());
    b.click("状態を取得");
    b.wait("the driver", |b| b.app.driver.is_some());
    b.click("WARP 緊急フォールバック");
    b.click("確認して実行");
    b.wait("the change", |b| b.app.result.is_some());
    b.click("閉じる");
    b.wait("the new state", |b| b.app.driver.as_ref().is_some_and(|d| d.state.warp_only));
    assert_eq!(b.app.apps_text, "*", "the old list is offered again");
    assert!(b.shows("WARP（CPU 描画）で動く設定です"));
}

#[test]
fn download_and_ram_boot() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    b.app.view = View::Uefi;
    b.frame(Vec::new());
    b.click("ビルド一覧を取得");
    b.wait("the builds", |b| b.app.builds.is_some());
    assert!(b.shows("main には IRM 修正（0x101 対策）入りのビルドがまだありません"), "{}", b.text());
    b.click("ダウンロード");
    assert!(b.app.images.is_empty(), "no download without a token");
    b.app.token = "token-for-test".into();
    let build = b.app.builds.as_ref().unwrap().recommended().unwrap().clone();
    b.app.download(build);
    b.wait("the image", |b| !b.app.images.is_empty());
    assert!(b.app.images[0].has_irm_fix());
    b.sim.set_mode(Some(DeviceMode::Fastboot));
    b.app.select_device(SERIAL);
    b.wait("fastboot", |b| b.app.mode() == Some(DeviceMode::Fastboot));
    b.click("RAM 起動の確認");
    b.click("確認して実行");
    b.wait("the start", |b| b.app.result.is_some());
    assert!(b.shows("RAM から起動しました"), "{}", b.text());
    let log = b.app.core.log.export(&[]);
    assert!(!log.contains("token-for-test"));
}

#[test]
fn several_phones_are_never_mixed_up() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    b.sim.set_mode(None);
    b.app.forget_device();
    b.wait("the phone to leave", |b| b.app.probe.devices.is_empty());
    assert!(b.shows("端末未接続") && b.app.phone.is_none(), "{}", b.text());
}

#[test]
fn a_bad_target_is_explained_and_runs_nothing() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    let before = b.sim.calls().iter().filter(|c| c.contains("powershell")).count();
    b.app.settings.win_drive = format!("{}:", woa_core::guard::host_system_drive());
    b.app.view = View::Doctor;
    b.frame(Vec::new());
    b.click("診断する");
    assert!(b.shows("この PC のシステムドライブです"), "{}", b.text());
    b.click("閉じる");
    b.app.target_kind = TargetKind::WinRm;
    b.frame(Vec::new());
    b.click("診断する");
    assert!(b.app.notice.is_some());
    assert_eq!(b.sim.calls().iter().filter(|c| c.contains("powershell")).count(), before);
}

#[test]
fn home_gadget_requires_confirmation_and_does_not_repeat() {
    let mut b = Bench::new(SimPhone::woa()).ready();
    assert!(b.shows("端末一覧") && b.shows("再検出") && b.shows("選択中") && b.shows("OFF"));
    b.size = vec2(1180., 820.);
    b.click("Recovery で USB Gadget (Mass Storage) を自動有効化");
    b.wait("gadget preview", |b| b.app.plan.is_some());
    assert!(b.app.operation.is_none());
    for _ in 0..5 {
        b.frame(vec![]);
    }
    b.click("キャンセル");
    b.frame(vec![]);
    assert!(b.app.plan.is_none());
    b.click("選択解除");
    assert!(b.app.device().is_none());
    b.click("選択");
    b.wait("reselect", |b| b.app.plan.is_some());
    for _ in 0..5 {
        b.frame(vec![]);
    }
    b.click("確認して実行");
    b.wait("enabled", |b| {
        b.app.phone.as_ref().is_some_and(|i| matches!(i.mass_storage, woa_core::device::MassStorage::On(_)))
    });
    assert!(b.app.plan.is_none());
    b.click("閉じる");
    b.wait("partial mount", |b| b.shows("WIN / ESP をマウント"));
    b.click("WIN / ESP をマウント");
    assert!(b.app.plan.is_some());
    b.click("確認して実行");
    b.wait("mounted", |b| b.app.settings.esp_drive == "Y:" && b.app.result.is_some());
    b.click("閉じる");
    b.click("マウント解除");
    b.click("確認して実行");
    b.wait("unmounted", |b| b.app.settings.win_drive.is_empty() && b.app.settings.esp_drive.is_empty());
}
#[test]
fn letters_require_unique_matching_device() {
    use woa_core::{
        plan,
        winrm::{GadgetDisk, Volumes},
    };
    let b = Bench::new(SimPhone::woa()).ready();
    let pair = &b.app.phone.as_ref().unwrap().gpt;
    let table = &pair.primary;
    let disk = GadgetDisk {
        disk: table.header.disk_guid.clone(),
        win: table.partition("win").unwrap().unique_guid.clone(),
        esp: table.partition("esp").unwrap().unique_guid.clone(),
        letters: [Some('R'), None],
        free: vec!['Y'],
    };
    let mut v = Volumes { gadget_disks: 1, gadget: Some(disk), ..Default::default() };
    let make = |v: &Volumes, mount| plan::gadget_letters(b.app.device().unwrap(), pair, v, mount);
    let p = make(&v, true).unwrap();
    assert_eq!(p.steps.len(), 1);
    assert!(p.steps[0].title.contains("ESP"));
    assert_eq!(make(&v, false).unwrap().steps.len(), 1);
    v.gadget_disks = 2;
    assert!(make(&v, true).is_err());
    v.gadget_disks = 1;
    v.gadget.as_mut().unwrap().free.clear();
    assert!(make(&v, true).is_err());
    v.gadget.as_mut().unwrap().win.clear();
    assert!(make(&v, false).is_err());
}

#[test]
fn offline_gadget_elevated_can_be_brought_online_and_refreshes_controls() {
    let sim = SimPhone::woa();
    sim.set_mass_storage(true);
    sim.set_offline_gadget(1, Some(2));
    let mut b = Bench::new(sim).ready();
    b.wait("offline volumes", |b| b.app.volumes.as_ref().is_some_and(|v| v.offline_gadget_disks == 1));
    assert!(b.shows("USB Gadget はオフラインです"), "{}", b.text());
    assert!(b.shows("ディスクをオンライン化"), "{}", b.text());
    assert!(!b.shows("USB Gadget 未検出"), "{}", b.text());

    b.click("ディスクをオンライン化");
    assert!(b.app.plan.is_some());
    assert!(b.shows("Set-Disk -Number 2 -IsOffline $false"), "{}", b.text());
    assert!(b.shows("リスク 中"), "{}", b.text());

    b.click("確認して実行");
    b.wait("online result", |b| b.app.result.is_some());
    assert!(b.shows("完了"), "{}", b.text());
    b.click("閉じる");
    b.wait("online mount controls", |b| b.shows("WIN / ESP をマウント"));
    assert!(!b.shows("USB Gadget はオフラインです"), "{}", b.text());
}

#[test]
fn offline_gadget_non_elevated_and_multiple_offline_states() {
    let sim = SimPhone::woa();
    sim.set_mass_storage(true);
    sim.set_offline_gadget(1, Some(2));
    sim.set_elevated(false);
    let mut b = Bench::new(sim).ready();
    b.wait("offline non-elevated", |b| {
        b.app.elevated == Some(false) && b.app.volumes.as_ref().is_some_and(|v| v.offline_gadget_disks == 1)
    });
    assert!(b.shows("USB Gadget はオフラインです"), "{}", b.text());
    assert!(b.shows("オンライン化には管理者権限が必要です"), "{}", b.text());
    assert!(!b.shows("ディスクをオンライン化"), "{}", b.text());
    assert!(!b.shows("USB Gadget 未検出"), "{}", b.text());
    // Home tab must show a single elevation button (no duplicate between disk_controls and environment).
    let elevate_buttons = b.texts.iter().filter(|(t, _)| t == "管理者として再起動").count();
    assert_eq!(elevate_buttons, 1, "expected 1 elevate button on Home:\n{}", b.text());

    // Narrow phone screen layout must not overflow in Home or Doctor view.
    for view in [View::Dashboard, View::Doctor] {
        b.app.view = view;
        b.size = vec2(420.0, 6000.0);
        b.frame(Vec::new());
        b.frame(Vec::new());
        for (text, rect) in &b.texts {
            assert!(rect.right() <= 421.0, "{view:?} overflow: {text:?} ends at {}", rect.right());
        }
    }

    // Clicking elevate invokes elevate.ps1.
    b.app.view = View::Dashboard;
    b.size = WIDE;
    b.frame(Vec::new());
    b.click("管理者として再起動");
    b.wait("elevate script", |b| b.sim.calls().iter().any(|c| c.contains("elevate.ps1")));

    // Multiple offline gadgets show the dedicated message and no online button.
    b.sim.set_offline_gadget(2, None);
    b.app.find_volumes();
    b.wait("multiple offline", |b| b.app.volumes.as_ref().is_some_and(|v| v.offline_gadget_disks == 2));
    assert!(b.shows("オフラインの USB Gadget が複数接続されています"), "{}", b.text());
    assert!(!b.shows("ディスクをオンライン化"), "{}", b.text());
    assert!(!b.shows("USB Gadget 未検出"), "{}", b.text());
}
