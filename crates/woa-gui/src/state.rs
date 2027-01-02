//! Everything the views show, and the background work that fills it. The interface thread never waits.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use woa_core::backup::Backup;
use woa_core::device::{Device, DeviceMode, DevicePin, MassStorage, Phone, PinState, ProbeResult, probe};
use woa_core::doctor::{self, ConfigBackup, Report, Snapshot};
use woa_core::execute::{self, Executor, Outcome, Progress};
use woa_core::gpt::GptPair;
use woa_core::logging::{AuditLog, Level, Secret};
use woa_core::plan::OperationPlan;
use woa_core::runner::{CancelToken, CommandOutput, CommandRunner, CommandSpec, RealRunner, Sink};
use woa_core::settings::Settings;
use woa_core::sim::{SimHttp, SimPhone};
use woa_core::uefi::{Build, Builds, Entry, GitHub, Http, Library, RealHttp};
use woa_core::winrm::{PowerShell, Volumes, WinTarget, is_elevated, restart_elevated};
use woa_core::{Error, Result, epinephrine, settings};

const POLL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum View {
    Dashboard,
    Doctor,
    Epinephrine,
    Uefi,
    Partitions,
    Logs,
}

impl View {
    pub const ALL: [Self; 6] =
        [Self::Dashboard, Self::Doctor, Self::Epinephrine, Self::Uefi, Self::Partitions, Self::Logs];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "ホーム",
            Self::Doctor => "ドクター",
            Self::Epinephrine => "GPU ドライバー",
            Self::Uefi => "UEFI",
            Self::Partitions => "パーティション",
            Self::Logs => "ログと設定",
        }
    }
}

/// Background work. One of each kind runs at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Task {
    Probe,
    Phone,
    Volumes,
    Doctor,
    Driver,
    Builds,
    Download,
    Import,
    Pick,
    Elevate,
    Operation,
}

/// Where a chosen file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Image,
    Config,
    BackupFolder,
    BackupDir,
    UefiDir,
    LineageZip,
    Wim,
    Drivers,
    Unattend,
    Credential,
    Adb,
    Fastboot,
    LogExport,
}

enum Event {
    Probe(ProbeResult),
    Elevated(bool),
    Phone(String, Result<PhoneInfo>),
    Volumes(Result<Volumes>),
    Doctor(Result<Box<Diagnosis>>),
    Driver(Result<Box<Driver>>),
    Builds(Result<Builds>),
    Image(Task, Result<Entry>),
    Picked(Field, Option<PathBuf>),
    Restarted(Result<()>),
    Progress(Progress),
    Finished(String, Result<Outcome>),
    Crashed(Task),
}

pub struct PhoneInfo {
    pub product: String,
    pub gpt: GptPair,
    pub mass_storage: MassStorage,
}

pub struct Diagnosis {
    pub target: WinTarget,
    pub facts: Snapshot,
    pub report: Report,
}

pub struct Driver {
    pub target: WinTarget,
    pub facts: epinephrine::Facts,
    pub state: epinephrine::State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Offline,
    WinRm,
    Local,
}

/// Writes the commands of the simulated phone to the log, as the real runner does.
struct LoggedSim {
    sim: Arc<SimPhone>,
    log: Arc<AuditLog>,
}

impl CommandRunner for LoggedSim {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        self.log.push(Level::Command, &spec.preview());
        self.sim.run_streaming(spec, sink)
    }
}

/// The tools that background work uses.
#[derive(Clone)]
pub struct Core {
    pub runner: Arc<dyn CommandRunner>,
    /// Does not write to the log.
    quiet: Arc<dyn CommandRunner>,
    pub log: Arc<AuditLog>,
    http: Arc<dyn Http>,
    pub data_dir: PathBuf,
    pub backups: PathBuf,
    pub images: PathBuf,
    cancel: Option<CancelToken>,
    wait: Duration,
}

impl Core {
    pub fn real(log: Arc<AuditLog>, data_dir: PathBuf, settings: &Settings) -> Self {
        let make = || {
            RealRunner::new(log.clone())
                .with_program("adb", &settings.adb_path)
                .with_program("fastboot", &settings.fastboot_path)
        };
        let runner = make();
        Self {
            cancel: Some(runner.cancel_token()),
            runner: Arc::new(runner),
            quiet: Arc::new(make().quiet()),
            log,
            http: Arc::new(RealHttp::default()),
            backups: execute::backup_dir(&data_dir),
            images: execute::library_dir(&data_dir),
            data_dir,
            wait: Duration::from_secs(1),
        }
    }

    /// Never starts a program and never opens a connection.
    pub fn demo(log: Arc<AuditLog>, data_dir: PathBuf, sim: Arc<SimPhone>) -> Self {
        Self {
            runner: Arc::new(LoggedSim { sim: sim.clone(), log: log.clone() }),
            quiet: sim,
            log,
            http: Arc::new(SimHttp::default()),
            backups: execute::backup_dir(&data_dir),
            images: execute::library_dir(&data_dir),
            data_dir,
            cancel: None,
            wait: Duration::from_millis(50),
        }
    }

    fn shell(&self) -> PowerShell {
        PowerShell::new(self.runner.clone())
    }

    fn folders(&mut self, s: &Settings) {
        self.images =
            if s.uefi_dir.trim().is_empty() { execute::library_dir(&self.data_dir) } else { s.uefi_dir.trim().into() };
        self.backups = if s.backup_dir.trim().is_empty() {
            execute::backup_dir(&self.data_dir)
        } else {
            s.backup_dir.trim().into()
        };
    }
    pub fn library(&self) -> Library {
        Library::new(self.images.clone())
    }
}

/// An operation that runs now.
pub struct Operation {
    pub title: String,
    pub progress: Progress,
    pub started: Instant,
}

/// Input fields of the two wizards.
#[derive(Default)]
pub struct WizardInput {
    pub lineage_zip: String,
    pub wim: String,
    pub index: u32,
    pub drivers: String,
    pub unattend: String,
    /// Only shown; the configuration itself is in [`App::config`].
    pub config: String,
}

pub struct App {
    pub core: Core,
    pub settings: Settings,
    saved: Settings,
    pub demo: bool,
    pub view: View,
    ctx: egui::Context,
    sender: Sender<Event>,
    events: Receiver<Event>,
    running: BTreeMap<Task, Instant>,
    errors: BTreeMap<Task, String>,
    last_poll: Option<Instant>,
    pub polling: bool,

    pub probe: ProbeResult,
    pin: DevicePin,
    pub pin_state: PinState,
    pub elevated: Option<bool>,
    pub phone: Option<PhoneInfo>,
    /// Serial and mode for which `phone` was read.
    phone_key: Option<(String, DeviceMode)>,

    pub target_kind: TargetKind,
    pub volumes: Option<Volumes>,
    pub doctor: Option<Diagnosis>,
    pub selected: BTreeSet<String>,
    pub config: Option<ConfigBackup>,
    pub driver: Option<Driver>,
    pub apps_text: String,
    pub show_vk_log: bool,

    pub images: Vec<Entry>,
    pub image: Option<String>,
    pub image_note: String,
    pub image_tags: String,
    pub builds: Option<Builds>,
    pub token: String,
    pub show_token: bool,
    auto_prompted: bool,
    unpin: bool,

    pub backups: Vec<Backup>,
    pub backup: Option<PathBuf>,
    pub to_save: BTreeSet<String>,
    pub wizard: WizardInput,

    pub log_filter: String,
    pub plan: Option<OperationPlan>,
    pub typed: String,
    pub operation: Option<Operation>,
    pub result: Option<(String, Result<Outcome>)>,
    /// A problem while making a plan, shown until it is closed.
    pub notice: Option<String>,
}

impl App {
    pub fn new(ctx: egui::Context, core: Core, settings: Settings, demo: bool) -> Self {
        let (sender, events) = channel();
        let token = if !demo && settings.github_token.is_empty() {
            settings::token_from_environment()
        } else {
            settings.github_token.clone()
        };
        let mut core = core;
        core.folders(&settings);
        core.log.register_secret(&token);
        let pin = DevicePin::new((!demo).then(|| settings.last_serial.clone()));
        let mut app = Self {
            core,
            saved: settings.clone(),
            settings,
            demo,
            view: View::Dashboard,
            ctx,
            sender,
            events,
            running: BTreeMap::new(),
            errors: BTreeMap::new(),
            last_poll: None,
            polling: true,
            probe: ProbeResult::default(),
            pin,
            pin_state: PinState::Empty,
            elevated: None,
            phone: None,
            phone_key: None,
            target_kind: TargetKind::Offline,
            volumes: None,
            doctor: None,
            selected: BTreeSet::new(),
            config: None,
            driver: None,
            apps_text: String::new(),
            show_vk_log: true,
            images: Vec::new(),
            image: None,
            image_note: String::new(),
            image_tags: String::new(),
            builds: None,
            auto_prompted: false,
            unpin: false,
            show_token: false,
            token: token.expose().to_owned(),
            backups: Vec::new(),
            backup: None,
            to_save: BTreeSet::new(),
            wizard: WizardInput { index: 1, ..WizardInput::default() },
            log_filter: String::new(),
            plan: None,
            typed: String::new(),
            operation: None,
            result: None,
            notice: None,
        };
        app.reload_images();
        app.reload_backups();
        app
    }

    // ---------------------------------------------------------------------------------- background work

    fn spawn(&mut self, task: Task, work: impl FnOnce(&Core, &Sender<Event>) -> Event + Send + 'static) {
        if self.running.contains_key(&task) {
            return;
        }
        self.running.insert(task, Instant::now());
        self.errors.remove(&task);
        let (core, sender, ctx) = (self.core.clone(), self.sender.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let event = catch_unwind(AssertUnwindSafe(|| work(&core, &sender))).unwrap_or(Event::Crashed(task));
            // Fails only when the window is already closed.
            let _ = sender.send(event);
            ctx.request_repaint();
        });
    }

    pub fn is_running(&self, task: Task) -> bool {
        self.running.contains_key(&task)
    }

    /// Any work that a screenshot has to wait for.
    pub fn is_busy(&self) -> bool {
        !self.running.is_empty()
    }

    pub fn error(&self, task: Task) -> Option<&str> {
        self.errors.get(&task).map(String::as_str)
    }

    fn finish<T>(&mut self, task: Task, result: Result<T>) -> Option<T> {
        self.running.remove(&task);
        match result {
            Ok(value) => {
                self.errors.remove(&task);
                Some(value)
            }
            Err(e) => {
                self.core.log.error(e.to_string());
                self.errors.insert(task, e.to_string());
                None
            }
        }
    }

    /// Takes in finished work and starts the next status check. Called once per frame.
    pub fn update(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.receive(event);
        }
        if !self.settings.auto_gadget {
            self.auto_prompted = false;
        }
        if self.settings.auto_gadget
            && !self.auto_prompted
            && self.plan.is_none()
            && self.operation.is_none()
            && self.result.is_none()
            && self.notice.is_none()
            && !self.is_running(Task::Phone)
            && !self.is_running(Task::Probe)
            && self.phone.as_ref().is_some_and(|i| i.mass_storage == MassStorage::Off)
            && let Some(device) = self.device().filter(|d| d.mode == DeviceMode::Recovery)
        {
            let plan = woa_core::plan::mass_storage(device);
            self.auto_prompted = true;
            self.propose(plan);
        }
        let due = self.last_poll.is_none_or(|at| at.elapsed() >= POLL);
        if due && self.polling && self.operation.is_none() && !self.is_running(Task::Probe) {
            self.last_poll = Some(Instant::now());
            let first = self.elevated.is_none();
            self.spawn(Task::Probe, move |core, sender| {
                if first {
                    let _ = sender.send(Event::Elevated(is_elevated(core.quiet.as_ref())));
                }
                Event::Probe(probe(core.quiet.as_ref()))
            });
        }
        self.ctx.request_repaint_after(if self.operation.is_some() { Duration::from_millis(200) } else { POLL });
        if self.settings != self.saved {
            // Text fields change with every key: write once the user pauses.
            if !self.ctx.egui_wants_keyboard_input() {
                self.save_settings();
            }
        }
    }

    pub fn save_settings(&mut self) {
        if self.settings != self.saved && !self.demo {
            match self.settings.save(&self.core.data_dir) {
                Ok(()) => self.core.log.info("設定を保存しました"),
                Err(e) => {
                    self.notice = Some(format!("設定を保存できません: {e}"));
                    self.settings.github_token = self.saved.github_token.clone();
                    return;
                }
            }
        }
        if (&self.settings.adb_path, &self.settings.fastboot_path) != (&self.saved.adb_path, &self.saved.fastboot_path)
            && !self.demo
        {
            self.core = Core::real(self.core.log.clone(), self.core.data_dir.clone(), &self.settings);
        }
        self.core.folders(&self.settings);
        if self.settings.uefi_dir != self.saved.uefi_dir {
            self.reload_images();
        }
        if self.settings.backup_dir != self.saved.backup_dir {
            self.reload_backups();
        }
        self.saved = self.settings.clone();
    }

    fn receive(&mut self, event: Event) {
        match event {
            Event::Probe(result) => {
                self.running.remove(&Task::Probe);
                let previous = self.phone_key.clone();
                self.pin_state = if self.unpin && !result.devices.is_empty() {
                    PinState::Choose(result.devices.clone())
                } else {
                    self.pin.update(&result.devices)
                };
                self.probe = result;
                if previous.is_some() && previous != self.device().map(|d| (d.serial.clone(), d.mode)) {
                    self.auto_prompted = false;
                }
                self.follow_phone();
            }
            Event::Elevated(elevated) => self.elevated = Some(elevated),
            Event::Phone(serial, result) => {
                let info = self.finish(Task::Phone, result);
                // The user may have chosen another phone meanwhile.
                if self.device().is_none_or(|d| d.serial != serial || d.mode != DeviceMode::Recovery) {
                    self.read_phone();
                    return;
                }
                self.phone = info;
                if self.phone.as_ref().is_some_and(|i| matches!(i.mass_storage, MassStorage::On(_))) {
                    self.find_volumes();
                }
                if let Some(info) = &self.phone {
                    self.to_save.retain(|n| info.gpt.primary.partition(n).is_some());
                }
            }
            Event::Volumes(result) => {
                if let Some(volumes) = self.finish(Task::Volumes, result) {
                    let (win, esp) = volumes.suggestion();
                    if let Some(d) = &volumes.gadget {
                        if self.phone.as_ref().is_none_or(|i| !d.matches(&i.gpt)) {
                            self.volumes = None;
                            return;
                        }
                        if self.target_kind == TargetKind::Offline
                            && (win.map(|l| format!("{l}:")).unwrap_or_default() != self.settings.win_drive
                                || esp.map(|l| format!("{l}:")).unwrap_or_default() != self.settings.esp_drive)
                        {
                            self.driver = None;
                            self.doctor = None;
                        }
                        self.settings.win_drive.clear();
                        self.settings.esp_drive.clear();
                    }
                    if let Some(win) = win {
                        self.settings.win_drive = format!("{win}:");
                    }
                    if let Some(esp) = esp {
                        self.settings.esp_drive = format!("{esp}:");
                    }
                    self.volumes = Some(volumes);
                }
            }
            Event::Doctor(result) => {
                self.doctor = self.finish(Task::Doctor, result).map(|d| *d);
                self.selected = self.doctor.iter().flat_map(|d| d.report.recommended()).collect();
                self.drop_impossible_repairs();
            }
            Event::Driver(result) => {
                self.driver = self.finish(Task::Driver, result).map(|d| *d);
                if let Some(driver) = &self.driver {
                    let cfg = epinephrine::UmdConfig::parse(driver.state.umd_cfg.as_deref().unwrap_or_default());
                    let apps = if cfg.is_warp_only() { cfg.stashed_apps() } else { Some(cfg.apps()) };
                    self.apps_text = apps.and_then(|a| a.render().ok()).unwrap_or_default();
                }
            }
            Event::Builds(result) => {
                if let Some(builds) = self.finish(Task::Builds, result) {
                    self.builds = Some(builds);
                }
            }
            Event::Image(task, result) => {
                if let Some(entry) = self.finish(task, result) {
                    self.reload_images();
                    self.select_image(&entry.info.sha256);
                }
            }
            Event::Picked(field, path) => {
                self.running.remove(&Task::Pick);
                if let Some(path) = path {
                    self.picked(field, &path);
                }
            }
            Event::Restarted(result) => {
                if self.finish(Task::Elevate, result).is_some() {
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Event::Progress(progress) => {
                if let Some(operation) = &mut self.operation {
                    operation.progress = progress;
                }
            }
            Event::Finished(title, result) => {
                self.running.remove(&Task::Operation);
                self.operation = None;
                self.result = Some((title, result));
                self.refresh();
            }
            Event::Crashed(task) => {
                self.running.remove(&task);
                let text = "内部エラーで処理が止まりました。ログを確認してください".to_owned();
                self.core.log.error(&text);
                if task == Task::Operation {
                    let title = self.operation.take().map(|o| o.title).unwrap_or_default();
                    self.result = Some((title, Err(Error::Io(text))));
                } else {
                    self.errors.insert(task, text);
                }
            }
        }
    }

    // -------------------------------------------------------------------------------------------- phone

    pub fn device(&self) -> Option<&Device> {
        match &self.pin_state {
            PinState::Connected(device) => Some(device),
            _ => None,
        }
    }

    pub fn mode(&self) -> Option<DeviceMode> {
        self.device().map(|d| d.mode)
    }

    pub fn select_device(&mut self, serial: &str) {
        self.unpin = false;
        self.pin.select(serial);
        self.pin_state = self.pin.update(&self.probe.devices);
        self.phone_key = None;
        self.auto_prompted = false;
        self.follow_phone();
    }

    pub fn forget_device(&mut self) {
        self.unpin = true;
        self.pin.clear();
        self.volumes = None;
        self.settings.last_serial.clear();
        self.pin_state = PinState::Empty;
        self.phone = None;
        self.phone_key = None;
        self.last_poll = None;
    }

    /// Reads the partition table once whenever the phone shows up in the recovery.
    fn follow_phone(&mut self) {
        let key = self.device().map(|d| (d.serial.clone(), d.mode));
        if key == self.phone_key {
            if self.settings.auto_gadget && self.phone.is_none() && self.mode() == Some(DeviceMode::Recovery) {
                self.read_phone();
            }
            return;
        }
        self.phone = None;
        self.volumes = None;
        self.errors.remove(&Task::Phone);
        if let Some((serial, mode)) = &key {
            self.settings.last_serial.clone_from(serial);
            if *mode == DeviceMode::Recovery {
                self.read_phone();
            }
        }
        self.phone_key = key;
    }

    pub fn rescan(&mut self) {
        self.last_poll = None;
        self.phone_key = None;
        self.phone = None;
        self.volumes = None;
    }
    pub fn read_phone(&mut self) {
        let Some(serial) = self.device().filter(|d| d.mode == DeviceMode::Recovery).map(|d| d.serial.clone()) else {
            return;
        };
        self.spawn(Task::Phone, move |core, _| {
            let read = || {
                let phone = Phone::new(core.runner.clone(), &serial)?;
                Ok(PhoneInfo { product: phone.product()?, gpt: phone.gpt()?, mass_storage: phone.mass_storage()? })
            };
            let result = read();
            Event::Phone(serial, result)
        });
    }

    // ------------------------------------------------------------------------------------------ Windows

    pub fn target(&self) -> Result<WinTarget> {
        match self.target_kind {
            TargetKind::Offline => WinTarget::offline(&self.settings.win_drive, Some(&self.settings.esp_drive)),
            TargetKind::Local => Ok(WinTarget::Local),
            TargetKind::WinRm => {
                let xml = self.settings.winrm_credential_xml.trim();
                WinTarget::winrm(&self.settings.winrm_computer, (!xml.is_empty()).then(|| xml.into()))
            }
        }
    }

    /// Offline hives and local writes need administrator rights.
    pub fn needs_elevation(&self) -> bool {
        self.elevated == Some(false) && self.target_kind != TargetKind::WinRm
    }

    pub fn find_volumes(&mut self) {
        self.spawn(Task::Volumes, |core, _| Event::Volumes(Volumes::read(&core.shell())));
    }

    pub fn run_doctor(&mut self) {
        match self.target() {
            Ok(target) => self.spawn(Task::Doctor, move |core, _| {
                Event::Doctor(
                    doctor::diagnose(&core.shell(), &target)
                        .map(|(facts, report)| Box::new(Diagnosis { target, facts, report })),
                )
            }),
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    pub fn read_driver(&mut self) {
        match self.target() {
            Ok(target) => self.spawn(Task::Driver, move |core, _| {
                Event::Driver(epinephrine::collect(&core.shell(), &target).map(|facts| {
                    let state = epinephrine::evaluate(&facts, &target);
                    Box::new(Driver { target, facts, state })
                }))
            }),
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    /// The file of the configuration backup that a repair still lacks.
    pub fn missing_file(&self, id: &str) -> Option<&str> {
        let file = self.doctor.as_ref()?.report.check(id)?.repair.as_ref()?.needs_backup.as_deref()?;
        let there = self.config.as_ref().is_some_and(|c| c.files.contains_key(file));
        (!there).then_some(file)
    }

    fn drop_impossible_repairs(&mut self) {
        let blocked: Vec<String> = self.selected.iter().filter(|id| self.missing_file(id).is_some()).cloned().collect();
        for id in blocked {
            self.selected.remove(&id);
        }
    }

    pub fn use_config(&mut self, dir: &Path) {
        match ConfigBackup::load(dir) {
            Ok(config) => {
                self.config = Some(config);
                if let Some(doctor) = &self.doctor {
                    self.selected.extend(doctor.report.recommended());
                }
                self.drop_impossible_repairs();
            }
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    pub fn restart_elevated(&mut self) {
        self.spawn(Task::Elevate, |core, _| Event::Restarted(restart_elevated(&core.shell())));
    }

    // --------------------------------------------------------------------------------------------- UEFI

    pub fn reload_images(&mut self) {
        match self.core.library().list() {
            Ok(images) => self.images = images,
            Err(e) => self.notice = Some(e.to_string()),
        }
        if self.image.is_none() {
            let first = self.images.first().map(|e| e.info.sha256.clone());
            if let Some(sha256) = first {
                self.select_image(&sha256);
            }
        }
    }

    pub fn selected_image(&self) -> Option<&Entry> {
        let sha256 = self.image.as_ref()?;
        self.images.iter().find(|e| &e.info.sha256 == sha256)
    }

    pub fn select_image(&mut self, sha256: &str) {
        self.image = Some(sha256.to_owned());
        if let Some(entry) = self.selected_image() {
            let (note, tags) = (entry.note.clone(), entry.tags.join(", "));
            self.image_note = note;
            self.image_tags = tags;
        }
    }

    pub fn annotate_image(&mut self) {
        let Some(sha256) = self.image.clone() else { return };
        let tags =
            self.image_tags.split([',', '、']).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect();
        if let Err(e) = self.core.library().annotate(&sha256, &self.image_note, tags) {
            self.notice = Some(e.to_string());
        }
        self.reload_images();
    }

    pub fn store_token(&mut self) {
        self.settings.github_token = self.secret();
        self.show_token = false;
        self.save_settings();
    }
    fn secret(&self) -> Secret {
        let secret = Secret::new(self.token.as_str());
        self.core.log.register_secret(&secret);
        secret
    }

    pub fn load_builds(&mut self) {
        let token = self.secret();
        self.spawn(Task::Builds, move |core, _| Event::Builds(GitHub::new(core.http.as_ref(), token).builds()));
    }

    pub fn download(&mut self, build: Build) {
        let token = self.secret();
        self.spawn(Task::Download, move |core, _| {
            let get = || {
                core.log.info(format!("ダウンロード: {} #{}", woa_core::uefi::REPOSITORY, build.run_number));
                let image = GitHub::new(core.http.as_ref(), token).download(&build)?;
                let mut tags = Vec::new();
                if build.irm_fix == Some(true) {
                    tags.push(woa_core::uefi::IRM_TAG.to_owned());
                }
                if build.recommended_fix == Some(true) {
                    tags.push(woa_core::uefi::V38_TAG.to_owned());
                }
                let source = format!("{} #{} ({})", woa_core::uefi::REPOSITORY, build.run_number, build.branch);
                core.library().add(&build.image_name(), &image, tags, Some(source))
            };
            Event::Image(Task::Download, get())
        });
    }

    // ------------------------------------------------------------------------------------------ backups

    pub fn reload_backups(&mut self) {
        self.backups = Backup::find_all(&self.core.backups);
        if self.selected_backup().is_none() {
            self.backup = self.backups.first().map(|b| b.dir.clone());
        }
    }

    pub fn selected_backup(&self) -> Option<&Backup> {
        let dir = self.backup.as_ref()?;
        self.backups.iter().find(|b| &b.dir == dir)
    }

    // --------------------------------------------------------------------------------------------- files

    pub fn pick(&mut self, field: Field) {
        self.spawn(Task::Pick, move |_, _| {
            let dialog = rfd::FileDialog::new();
            let path = match field {
                Field::Image => dialog.add_filter("ブートイメージ", &["img"]).pick_file(),
                Field::LineageZip => dialog.add_filter("LineageOS", &["zip"]).pick_file(),
                Field::Wim => dialog.add_filter("Windows イメージ", &["wim", "esd"]).pick_file(),
                Field::Unattend | Field::Credential => dialog.add_filter("XML", &["xml"]).pick_file(),
                Field::Adb | Field::Fastboot => dialog.pick_file(),
                Field::BackupDir | Field::UefiDir | Field::Config | Field::BackupFolder | Field::Drivers => {
                    dialog.pick_folder()
                }
                Field::LogExport => dialog.set_file_name("woa-toolbox.log").save_file(),
            };
            Event::Picked(field, path)
        });
    }

    fn picked(&mut self, field: Field, path: &Path) {
        let text = path.display().to_string();
        match field {
            Field::Image => {
                let path = path.to_owned();
                self.spawn(Task::Import, move |core, _| Event::Image(Task::Import, core.library().import(&path)));
            }
            Field::Config => self.use_config(path),
            Field::BackupFolder => match Backup::load(path) {
                Ok(backup) => {
                    self.backup = Some(backup.dir.clone());
                    if self.selected_backup().is_none() {
                        self.backups.insert(0, backup);
                    }
                }
                Err(e) => self.notice = Some(e.to_string()),
            },
            Field::LineageZip => self.wizard.lineage_zip = text,
            Field::Wim => self.wizard.wim = text,
            Field::Drivers => self.wizard.drivers = text,
            Field::Unattend => self.wizard.unattend = text,
            Field::BackupDir => self.settings.backup_dir = text,
            Field::UefiDir => self.settings.uefi_dir = text,
            Field::Credential => self.settings.winrm_credential_xml = text,
            Field::Adb => self.settings.adb_path = text,
            Field::Fastboot => self.settings.fastboot_path = text,
            Field::LogExport => {
                if let Err(e) = std::fs::write(path, self.core.log.export(&self.private_values())) {
                    self.notice = Some(format!("ログを書き出せません: {e}"));
                }
            }
        }
    }

    /// Values that identify the user's devices. They are masked in exported logs.
    fn private_values(&self) -> Vec<String> {
        let mut values: Vec<String> = self.probe.devices.iter().map(|d| d.serial.clone()).collect();
        values.extend(self.pin.serial().map(str::to_owned));
        values.push(self.settings.winrm_computer.clone());
        values.retain(|v| !v.is_empty());
        values
    }

    // --------------------------------------------------------------------------------------------- plans

    /// Shows a new plan, or why it could not be made.
    pub fn propose(&mut self, plan: Result<OperationPlan>) {
        match plan {
            Ok(plan) => {
                self.typed.clear();
                self.plan = Some(plan);
            }
            Err(e) => {
                self.core.log.warn(e.to_string());
                self.notice = Some(e.to_string());
            }
        }
    }

    /// The user accepted the plan on the screen.
    pub fn accept(&mut self) {
        let Some(plan) = self.plan.take() else { return };
        let confirmed = match plan.confirm(&self.typed) {
            Ok(confirmed) => confirmed,
            Err(e) => {
                self.notice = Some(e.to_string());
                return;
            }
        };
        if let Some(cancel) = &self.core.cancel {
            cancel.reset();
        }
        let title = confirmed.title().to_owned();
        self.operation =
            Some(Operation {
                title: title.clone(), progress: Progress::note("始めています"), started: Instant::now()
            });
        let ctx = self.ctx.clone();
        self.spawn(Task::Operation, move |core, sender| {
            let executor = Executor::new(core.runner.clone(), core.log.clone(), &core.data_dir)
                .with_folders(core.backups.clone(), core.images.clone())
                .with_poll_interval(core.wait);
            let result = executor.run(confirmed, &mut |progress| {
                let _ = sender.send(Event::Progress(progress));
                ctx.request_repaint();
            });
            Event::Finished(title, result)
        });
    }

    /// Stops reads. Commands that write always finish.
    pub fn cancel(&self) {
        if let Some(cancel) = &self.core.cancel {
            cancel.cancel();
        }
    }

    pub fn can_cancel(&self) -> bool {
        self.core.cancel.is_some()
    }

    /// Reads again what an operation may have changed.
    fn refresh(&mut self) {
        self.reload_backups();
        self.last_poll = None;
        self.phone_key = None;
        if self.volumes.is_some() && (!self.polling || self.device().is_none()) {
            self.find_volumes();
        }
        if self.doctor.is_some() {
            self.run_doctor();
        }
        if self.driver.is_some() {
            self.read_driver();
        }
    }
}
