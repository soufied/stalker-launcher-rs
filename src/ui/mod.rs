use crate::commands::install::{check_gamma, install_custom_mo2, GammaSetup};
use crate::commands::maintenance::{ini_value, merge_ini, windows_path};
use crate::commands::{AnomalyInstall, CheckAnomaly, CommandArgs, FullInstall, PurgeShaderCache};
use crate::fsutil;
use crate::config::{expand_path, AppConfig, ProxyConfig, SpacewarSettings, TraySettings, MODS_DIR_NAME};
use serde::{Deserialize, Serialize};
use crate::instances::{self, InstanceEntry, InstanceIndex, InstanceKind};
use crate::report::{DownloadProgress, LogLevel, Reporter, TaskEvent};
use crate::runtimes;
use crate::mo2_manage;
use crate::mo2_sync;
use std::collections::VecDeque;
use crate::runner::{JobControl, JobHandle};
use crate::tray::{TrayCommand, TrayHandle};
use eframe::egui::{self, Align2, Color32, FontId, Sense, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::io::Write;
use std::time::Duration;
use futures_util::StreamExt;

const CARD_SIZE: Vec2 = Vec2::new(160.0, 140.0);
const SIDEBAR_WIDTH: f32 = 220.0;
const LOG_CAPACITY: usize = 20_000;
const ACCENT: Color32 = Color32::from_rgb(196, 164, 84);
const ACCENT_DIM: Color32 = Color32::from_rgb(92, 80, 46);
const TEXT: Color32 = Color32::from_rgb(222, 220, 200);
const INFO_TEXT: Color32 = Color32::from_rgb(150, 166, 180);
const WARN: Color32 = Color32::from_rgb(230, 176, 64);
const ERROR: Color32 = Color32::from_rgb(226, 88, 82);
const EVENTS_PER_FRAME: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Instances,
    Instance,
    GlobalSettings,
    Logs,
}

#[derive(Debug, Clone, Copy)]
enum JobKind {
    InstallAnomaly,
    InstallGamma,
    InstallMo2,
    InstallCustomMo2,
    CheckGamma,
    CheckAnomaly,
    InstallRuntimes,
    ClearShaders,
}

impl JobKind {
    fn label(self) -> &'static str {
        match self {
            JobKind::InstallAnomaly => "Install Anomaly",
            JobKind::InstallGamma => "Install GAMMA",
            JobKind::InstallMo2 => "Install MO2",
            JobKind::InstallCustomMo2 => "Install MO2 (custom build)",
            JobKind::CheckGamma => "Check GAMMA",
            JobKind::CheckAnomaly => "Check Anomaly",
            JobKind::InstallRuntimes => "Install runtimes",
            JobKind::ClearShaders => "Clear shaders",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchTarget {
    Mo2,
    AnomalyLauncher,
    Game,
    ModdedGame,
    Stand,
}

impl LaunchTarget {
    fn label(self) -> &'static str {
        match self {
            LaunchTarget::Mo2 => "Mod Organizer 2",
            LaunchTarget::AnomalyLauncher => "Anomaly Launcher",
            LaunchTarget::Game => "Anomaly (DX11)",
            LaunchTarget::ModdedGame => "Modded game (MO2)",
            LaunchTarget::Stand => "RayLink co-op",
        }
    }
}

struct Preset {
    label: &'static str,
    kind: InstanceKind,
    name: &'static str,
    derived: bool,
    deadair: bool,
}

const PRESETS: [Preset; 5] = [
    Preset {
        label: "Anomaly (Clean)",
        kind: InstanceKind::Anomaly,
        name: "Anomaly",
        derived: false,
        deadair: false,
    },
    Preset {
        label: "Anomaly (MO2)",
        kind: InstanceKind::Custom,
        name: "",
        derived: false,
        deadair: false,
    },
    Preset {
        label: "Anomaly (GAMMA)",
        kind: InstanceKind::Gamma,
        name: "GAMMA",
        derived: false,
        deadair: false,
    },
    Preset {
        label: "Anomaly (GAMMA Ray-Link)",
        kind: InstanceKind::Gamma,
        name: "GAMMA Ray-Link",
        derived: true,
        deadair: false,
    },
    Preset {
        label: "Dead Air (MO2)",
        kind: InstanceKind::Custom,
        name: "Dead Air",
        derived: false,
        deadair: true,
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Severity {
    Info,
    Warn,
    Error,
}

impl Severity {
    fn tag(self) -> &'static str {
        match self {
            Severity::Info => "INFO ",
            Severity::Warn => "WARN ",
            Severity::Error => "ERROR",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Severity::Info => INFO_TEXT,
            Severity::Warn => WARN,
            Severity::Error => ERROR,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Severity::Error => 2,
            Severity::Warn => 1,
            Severity::Info => 0,
        }
    }
}

struct LogLine {
    severity: Severity,
    text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogSort {
    OldestFirst,
    NewestFirst,
    ErrorsFirst,
}

impl LogSort {
    fn label(self) -> &'static str {
        match self {
            LogSort::OldestFirst => "Oldest first",
            LogSort::NewestFirst => "Newest first",
            LogSort::ErrorsFirst => "Errors first",
        }
    }
}

struct LogFilter {
    show_info: bool,
    show_warn: bool,
    show_error: bool,
    sort: LogSort,
    search: String,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            show_info: true,
            show_warn: true,
            show_error: true,
            sort: LogSort::OldestFirst,
            search: String::new(),
        }
    }
}

enum LaunchEvent {
    Log(Severity, String),
    Spawned {
        instance_id: String,
        label: String,
        child: std::process::Child,
        prefix: Option<PathBuf>,
    },
    Failed(String),
}

struct RunningJob {
    label: String,
    handle: JoinHandle<()>,
    events: Receiver<TaskEvent>,
    control: JobHandle,
}

struct TrackedProcess {
    instance_id: String,
    label: String,
    pid: u32,
    child: std::process::Child,
    prefix: Option<PathBuf>,
}

#[derive(Default)]
struct JobProgress {
    overall: Option<(usize, usize, String)>,
    downloads: Vec<DownloadProgress>,
}

const GLOBAL_FILE_NAME: &str = "global.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Tweaks,
    Proxy,
    Tray,
    Steam,
    RayLink,
}

#[derive(Default, Serialize, Deserialize)]
struct TweakSettings {
    #[serde(default)]
    dll_overrides: String,
    #[serde(default)]
    extra_env: String,
}

fn default_hard_links() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RayLinkSettings {
    #[serde(default = "default_hard_links")]
    hard_links: bool,
}

impl Default for RayLinkSettings {
    fn default() -> Self {
        Self {
            hard_links: default_hard_links(),
        }
    }
}

const RAYLINK_COOP_REPO: &str = "stormie-labs/RayLink-Coop";
const STAND_EXE: &str = "AnomalyCoopDX11AVX.exe";
#[derive(Serialize, Deserialize)]
struct GlobalSettings {
    #[serde(default = "default_dark_mode")]
    dark_mode: bool,
    #[serde(default)]
    tweaks: TweakSettings,
    #[serde(default)]
    proxy: ProxyConfig,
    #[serde(default)]
    tray: TraySettings,
    #[serde(default)]
    steam: SpacewarSettings,
    #[serde(default)]
    raylink: RayLinkSettings,
}

fn default_dark_mode() -> bool {
    true
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            dark_mode: true,
            tweaks: TweakSettings::default(),
            proxy: ProxyConfig::default(),
            tray: TraySettings::default(),
            steam: SpacewarSettings::default(),
            raylink: RayLinkSettings::default(),
        }
    }
}

fn global_path() -> PathBuf {
    instances::data_root()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(GLOBAL_FILE_NAME)
}

fn load_global() -> GlobalSettings {
    std::fs::read_to_string(global_path())
        .ok()
        .and_then(|data| toml::from_str(&data).ok())
        .unwrap_or_default()
}

fn save_global(settings: &GlobalSettings) -> Result<(), String> {
    let path = global_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let data = toml::to_string_pretty(settings).map_err(|error| error.to_string())?;
    std::fs::write(&path, data).map_err(|error| error.to_string())
}

fn apply_theme(ctx: &egui::Context, dark: bool) {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    if dark {
        let base = Color32::from_rgb(18, 20, 18);
        let panel = Color32::from_rgb(24, 27, 23);
        let raised = Color32::from_rgb(36, 40, 34);
        let hover = Color32::from_rgb(50, 56, 46);
        let pressed = Color32::from_rgb(66, 72, 58);
        let edge = Color32::from_rgb(58, 64, 52);

        visuals.panel_fill = panel;
        visuals.window_fill = panel;
        visuals.window_stroke = Stroke::new(1.0_f32, ACCENT_DIM);
        visuals.extreme_bg_color = base;
        visuals.faint_bg_color = raised;
        visuals.hyperlink_color = ACCENT;
        visuals.warn_fg_color = WARN;
        visuals.error_fg_color = ERROR;
        visuals.selection.bg_fill = Color32::from_rgb(92, 78, 36);
        visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);

        visuals.widgets.noninteractive.bg_fill = panel;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, raised);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);

        visuals.widgets.inactive.bg_fill = raised;
        visuals.widgets.inactive.weak_bg_fill = raised;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, edge);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);

        visuals.widgets.hovered.bg_fill = hover;
        visuals.widgets.hovered.weak_bg_fill = hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, TEXT);

        visuals.widgets.active.bg_fill = pressed;
        visuals.widgets.active.weak_bg_fill = pressed;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, TEXT);

        visuals.widgets.open.bg_fill = hover;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_DIM);
    }

    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        style.spacing.button_padding = Vec2::new(14.0, 7.0);
        style.spacing.window_margin = egui::Margin::same(14.0);
        style.visuals.window_rounding = egui::Rounding::same(12.0);
        style.visuals.menu_rounding = egui::Rounding::same(10.0);
        style.visuals.widgets.noninteractive.rounding = egui::Rounding::same(8.0);
        style.visuals.widgets.inactive.rounding = egui::Rounding::same(8.0);
        style.visuals.widgets.hovered.rounding = egui::Rounding::same(8.0);
        style.visuals.widgets.active.rounding = egui::Rounding::same(8.0);
        style.visuals.widgets.open.rounding = egui::Rounding::same(8.0);
        style
            .text_styles
            .insert(egui::TextStyle::Heading, FontId::proportional(24.0));
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(15.0));
    });
}

#[derive(Default)]
struct InstanceForm {
    anomaly: String,
    gamma: String,
    cache: String,
    mo2_exe: String,
    launcher_exe: String,
    game_exe: String,
    wine_prefix: String,
    proton: String,
    umu_id: String,
    dll_overrides: String,
    use_umu: bool,
    use_gamemode: bool,
    extra_env: String,
    mo2_shortcut: String,
}

pub struct LauncherApp {
    index: InstanceIndex,
    view: View,
    create_open: bool,
    new_name: String,
    new_preset: usize,
    new_base: Option<String>,
    stand_ready: bool,
    mo2_lines: Vec<String>,
    sync_text: String,
    sync_report: Vec<String>,
    sync_checked: Option<String>,
    host_log_text: String,
    mo2_report_rx: Option<mpsc::Receiver<Vec<String>>>,
    sync_rx: Option<mpsc::Receiver<SyncOutcome>>,
    revert_rx: Option<mpsc::Receiver<RevertOutcome>>,
    proxy_check_rx: Option<mpsc::Receiver<crate::proxy_check::ProxyCheckReport>>,
    proxy_check_lines: Vec<String>,
    create_error: Option<String>,
    pending_delete: Option<String>,
    detail_id: Option<String>,
    form: InstanceForm,
    storage_text: String,
    running: Option<RunningJob>,
    progress: JobProgress,
    processes: Vec<TrackedProcess>,
    launches: Vec<mpsc::Receiver<LaunchEvent>>,
    global: GlobalSettings,
    settings_tab: SettingsTab,
    tray: Option<TrayHandle>,
    tray_rx: Receiver<TrayCommand>,
    window_visible: bool,
    tray_count: usize,
    quitting: bool,
    steam_path_text: String,
    detected_steam: Option<PathBuf>,
    logs: VecDeque<LogLine>,
    log_filter: LogFilter,
}

fn severity_of(level: LogLevel) -> Severity {
    match level {
        LogLevel::Info => Severity::Info,
        LogLevel::Warn => Severity::Warn,
        LogLevel::Error => Severity::Error,
    }
}

fn classify(text: &str) -> Severity {
    let trimmed = text.trim_start();
    if trimmed.starts_with("[!]") {
        Severity::Error
    } else if trimmed.starts_with("[-]") || trimmed.starts_with("[?]") || trimmed.starts_with('!') {
        Severity::Warn
    } else {
        Severity::Info
    }
}

fn push_entry(logs: &mut VecDeque<LogLine>, severity: Severity, text: impl Into<String>) {
    if logs.len() >= LOG_CAPACITY {
        logs.pop_front();
    }
    logs.push_back(LogLine {
        severity,
        text: text.into(),
    });
}

fn push_log(logs: &mut VecDeque<LogLine>, message: impl Into<String>) {
    let text = message.into();
    let severity = classify(&text);
    push_entry(logs, severity, text);
}

fn optional_path(text: &str) -> Option<PathBuf> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn parse_env_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                None
            } else {
                Some((key.to_string(), value.trim().to_string()))
            }
        })
        .collect()
}

fn format_env_lines(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn path_text(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|value| value.display().to_string())
        .unwrap_or_default()
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn upsert_download(list: &mut Vec<DownloadProgress>, item: DownloadProgress) {
    match list.iter_mut().find(|existing| existing.id == item.id) {
        Some(existing) => *existing = item,
        None => list.push(item),
    }
}

fn find_file(roots: &[PathBuf], name: &str, max_depth: usize) -> Option<PathBuf> {
    for root in roots {
        let found = walkdir::WalkDir::new(root)
            .max_depth(max_depth)
            .into_iter()
            .filter_map(|entry| entry.ok())
            .find(|entry| {
                entry.file_type().is_file()
                    && entry.file_name().to_string_lossy().eq_ignore_ascii_case(name)
            })
            .map(|entry| entry.into_path());
        if found.is_some() {
            return found;
        }
    }
    None
}

#[cfg(windows)]
fn build_command(config: &AppConfig, exe: &Path, _game_id: &str, args: &[String]) -> Command {
    let mut command = Command::new(exe);
    command.args(args);
    command.current_dir(exe.parent().unwrap_or_else(|| Path::new(".")));
    if config.spacewar.steam_spacewar_mode {
        let nickname = crate::steam_identity::effective_nickname(config);
        for (key, value) in crate::steam_identity::spacewar_identity_env_vars(&nickname) {
            command.env(key, value);
        }
    }
    command
}

#[cfg(not(windows))]
fn build_command(config: &AppConfig, exe: &Path, game_id: &str, args: &[String]) -> Command {
    let runner = &config.runner;

    let mut command = if runner.use_gamemode {
        let mut wrapper = Command::new("gamemoderun");
        wrapper.arg(if runner.use_umu { "umu-run" } else { "wine" });
        wrapper
    } else if runner.use_umu {
        Command::new("umu-run")
    } else {
        Command::new("wine")
    };

    command.arg(exe);
    command.args(args);
    command.current_dir(exe.parent().unwrap_or_else(|| Path::new(".")));
    command.env("GAMEID", game_id);
    command.env("DXVK_HUD", "0");
    command.env("WINE_FULLSCREEN_FSR", "0");

    if let Some(prefix) = &runner.wine_prefix {
        command.env("WINEPREFIX", expand_path(prefix));
    }
    if let Some(proton) = &runner.proton_path {
        command.env("PROTONPATH", expand_path(proton));
    }
    let overrides = runtimes::merge_required_overrides(&runner.wine_dll_overrides);
    if !overrides.is_empty() {
        command.env("WINEDLLOVERRIDES", overrides);
    }
    for (key, value) in &runner.extra_env {
        command.env(key, value);
    }
    if config.spacewar.steam_spacewar_mode {
        let nickname = crate::steam_identity::effective_nickname(config);
        for (key, value) in crate::steam_identity::spacewar_identity_env_vars(&nickname) {
            command.env(key, value);
        }
    }

    command
}

impl LauncherApp {
    fn new(tray: Option<TrayHandle>, tray_rx: Receiver<TrayCommand>, window_visible: bool) -> Self {
        let index = instances::load_index();
        let storage_text = path_text(&index.storage_dir);
        let global = load_global();
        Self {
            index,
            view: View::Instances,
            create_open: false,
            new_name: String::new(),
            new_preset: 2,
            new_base: None,
            stand_ready: false,
            mo2_lines: Vec::new(),
            sync_text: String::new(),
            sync_report: Vec::new(),
            sync_checked: None,
            host_log_text: String::new(),
            mo2_report_rx: None,
            sync_rx: None,
            revert_rx: None,
            proxy_check_rx: None,
            proxy_check_lines: Vec::new(),
            create_error: None,
            pending_delete: None,
            detail_id: None,
            form: InstanceForm::default(),
            storage_text,
            running: None,
            progress: JobProgress::default(),
            processes: Vec::new(),
            launches: Vec::new(),
            steam_path_text: path_text(&global.steam.custom_steam_path),
            detected_steam: crate::steam_identity::detect_steam_install_path(),
            global,
            settings_tab: SettingsTab::General,
            tray,
            tray_rx,
            window_visible,
            tray_count: 0,
            quitting: false,
            logs: VecDeque::new(),
            log_filter: LogFilter::default(),
        }
    }

    fn log(&mut self, message: impl Into<String>) {
        push_log(&mut self.logs, message);
    }

    fn persist(&mut self) {
        if let Err(error) = instances::save_index(&self.index) {
            self.log(format!("[!] could not save instances: {error}"));
        }
    }

    fn load_config(&self, id: &str) -> AppConfig {
        let path = instances::config_path_for(&self.index, id);
        match AppConfig::read_file(&path) {
            Ok(config) => config,
            Err(_) => self.index.find(id).map(kind_defaults).unwrap_or_default(),
        }
    }

    fn resolve_base(&self, id: &str, mut config: AppConfig) -> AppConfig {
        let Some(base_id) = self.index.find(id).and_then(|entry| entry.base.clone()) else {
            return config;
        };
        let base = self.load_config(&base_id);
        config.anomaly_path = base.anomaly_path;
        config.gamma_path = base.gamma_path;
        config.cache_path = base.cache_path;
        let deadair = self.index.find(id).is_some_and(|entry| entry.deadair);
        config.runner.mo2_executable = if deadair { base.runner.mo2_executable } else { None };
        config.runner.launcher_executable = base.runner.launcher_executable;
        config.runner.game_executable = base.runner.game_executable;
        pin_stand_runner(&mut config, id);
        config
    }

    fn write_config(&self, id: &str, config: &AppConfig) -> Result<(), String> {
        let path = instances::config_path_for(&self.index, id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let data = toml::to_string_pretty(config).map_err(|error| error.to_string())?;
        std::fs::write(&path, data).map_err(|error| error.to_string())
    }

    fn apply_form(&self, mut config: AppConfig) -> AppConfig {
        let form = &self.form;
        config.anomaly_path = optional_path(&form.anomaly);
        config.gamma_path = optional_path(&form.gamma);
        config.cache_path = optional_path(&form.cache);

        config.runner.mo2_executable = optional_path(&form.mo2_exe);
        config.runner.launcher_executable = optional_path(&form.launcher_exe);
        config.runner.game_executable = optional_path(&form.game_exe);

        config.runner.wine_prefix = optional_path(&form.wine_prefix);
        config.runner.proton_path = optional_path(&form.proton);
        config.runner.umu_id = form.umu_id.trim().to_string();
        config.runner.wine_dll_overrides = form.dll_overrides.trim().to_string();
        config.runner.use_umu = form.use_umu;
        config.runner.use_gamemode = form.use_gamemode;
        config.runner.extra_env = parse_env_lines(&form.extra_env);
        config.runner.mo2_shortcut_title = form.mo2_shortcut.trim().to_string();
        config
    }

    fn with_global(&self, mut config: AppConfig) -> AppConfig {
        config.proxy = self.global.proxy.clone();
        config.spacewar = self.global.steam.clone();
        if config.runner.wine_dll_overrides.trim().is_empty() {
            config.runner.wine_dll_overrides = self.global.tweaks.dll_overrides.clone();
        }
        let mut env = parse_env_lines(&self.global.tweaks.extra_env);
        env.append(&mut config.runner.extra_env);
        config.runner.extra_env = env;
        config
    }

    fn create_with(
        &mut self,
        name: &str,
        kind: InstanceKind,
        base: Option<String>,
        deadair: bool,
    ) -> Result<(), String> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err("Enter a name for the instance.".to_string());
        }
        if self.index.name_taken(&name, None) {
            return Err("An instance with this name already exists.".to_string());
        }

        let id = self.index.add(&name, kind);
        if let Some(entry) = self.index.find_mut(&id) {
            entry.base = base;
            entry.deadair = deadair;
        }
        self.index.active = id.clone();
        instances::save_index(&self.index).map_err(|error| error.to_string())?;

        let mut defaults = self.index.find(&id).map(kind_defaults).unwrap_or_default();
        if deadair {
            defaults.anomaly_path = Some(deadair_game_dir(&id));
        }
        self.write_config(&id, &defaults)?;
        self.log(format!("[+] created instance '{name}'"));
        Ok(())
    }

    fn delete_instance(&mut self, id: &str) {
        let name = self
            .index
            .find(id)
            .map(|entry| entry.name.clone())
            .unwrap_or_default();

        if self.index.entries.iter().any(|entry| entry.base.as_deref() == Some(id)) {
            self.log(format!(
                "[!] '{name}' is the base of another instance; delete that instance first"
            ));
            return;
        }

        if let Err(error) = instances::remove_instance_files(&self.index, id) {
            self.log(format!("[!] could not remove settings for '{name}': {error}"));
            return;
        }

        self.index.remove(id);
        if self.detail_id.as_deref() == Some(id) {
            self.detail_id = None;
            self.view = View::Instances;
        }
        self.persist();
        self.log(format!("[+] deleted instance '{name}'"));
    }

    fn open_instance(&mut self, id: String) {
        let config = self.resolve_base(&id, self.load_config(&id));
        let runner = &config.runner;
        self.form = InstanceForm {
            anomaly: path_text(&config.anomaly_path),
            gamma: path_text(&config.gamma_path),
            cache: path_text(&config.cache_path),
            mo2_exe: path_text(&runner.mo2_executable),
            launcher_exe: path_text(&runner.launcher_executable),
            game_exe: path_text(&runner.game_executable),
            wine_prefix: path_text(&runner.wine_prefix),
            proton: path_text(&runner.proton_path),
            umu_id: runner.umu_id.clone(),
            dll_overrides: runner.wine_dll_overrides.clone(),
            use_umu: runner.use_umu,
            use_gamemode: runner.use_gamemode,
            extra_env: format_env_lines(&runner.extra_env),
            mo2_shortcut: runner.mo2_shortcut_title.clone(),
        };
        self.index.active = id.clone();
        self.stand_ready = self.stand_is_ready(&id);
        self.detail_id = Some(id);
        self.view = View::Instance;
        self.persist();
        self.refresh_mo2_report();
    }

    fn save_form(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        let mut config = self.apply_form(self.load_config(&id));
        pin_stand_runner(&mut config, &id);
        match self.write_config(&id, &config) {
            Ok(()) => self.log("[+] settings saved"),
            Err(error) => self.log(format!("[!] could not save settings: {error}")),
        }
    }

    fn launch(&mut self, target: LaunchTarget) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        self.spawn_target(&id, config, target);
    }

    fn shader_root(&self, id: &str, config: &AppConfig) -> Option<PathBuf> {
        let is_stand = self
            .index
            .find(id)
            .and_then(|entry| entry.base.clone())
            .is_some();
        if is_stand {
            stand_dir_for(config, id)
        } else {
            config.anomaly_path.as_deref().map(expand_path)
        }
    }

    fn refresh_mo2_report(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            self.mo2_lines.clear();
            self.mo2_report_rx = None;
            return;
        };
        let is_stand = self
            .index
            .find(&id)
            .is_some_and(|entry| entry.base.is_some() && !entry.deadair);
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        let shortcut = if is_stand {
            RAYLINK_SHORTCUT_TITLE.to_string()
        } else {
            config.runner.effective_mo2_shortcut_title().to_string()
        };
        let locations = mo2_locations(&config, is_stand);
        let (tx, rx) = mpsc::channel();
        self.mo2_report_rx = Some(rx);
        self.mo2_lines = vec!["[*] checking Mod Organizer 2...".to_string()];
        thread::spawn(move || {
            let lines = match locations {
                Some((root, game)) => {
                    mo2_manage::preflight(
                        &root.join("ModOrganizer.exe"),
                        &game,
                        Some(shortcut.as_str()),
                        is_stand,
                    )
                    .lines
                }
                None => vec!["[-] Mod Organizer 2 is not set up for this instance".to_string()],
            };
            let _ = tx.send(lines);
        });
    }

    fn fix_mo2_paths(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        if mo2_manage::mo2_running() {
            self.log("[!] Mod Organizer 2 is running, close it before changing its files");
            self.log_mo2_processes();
            return;
        }
        let is_stand = self
            .index
            .find(&id)
            .is_some_and(|entry| entry.base.is_some() && !entry.deadair);
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        let Some((root, game)) = mo2_locations(&config, is_stand) else {
            self.log("[!] Mod Organizer 2 is not set up for this instance");
            return;
        };
        match mo2_manage::fix_paths(&root, &game) {
            Ok(()) => self.log("[+] Mod Organizer 2 paths written, ModOrganizer.ini.bak was kept"),
            Err(error) => self.log(format!("[!] {error}")),
        }
    }

    fn enable_raylink_mods(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        if mo2_manage::mo2_running() {
            self.log("[!] Mod Organizer 2 is running, close it before changing its profile");
            self.log_mo2_processes();
            return;
        }
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        let Some(stand) = stand_dir_for(&config, &id) else {
            self.log("[!] could not find the RayLink stand folder");
            return;
        };
        for line in collect_detached(|reporter| crate::stand_profile::enable_coop_mods(&stand, reporter)) {
            self.log(line);
        }
    }

    fn run_sync(&mut self, apply: bool) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        if self.sync_rx.is_some() {
            self.log("[!] a sync is already in progress");
            return;
        }
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        let Some(stand) = stand_dir_for(&config, &id) else {
            self.log("[!] could not find the RayLink stand folder");
            return;
        };
        let Some(modlist) = crate::stand_profile::find_modlist(&stand) else {
            self.log("[!] no profile modlist.txt in the RayLink stand");
            return;
        };
        let text = self.sync_text.clone();
        let host_log = self.host_log_text.clone();
        let checked = self.sync_checked.clone();
        let (tx, rx) = mpsc::channel();
        self.sync_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(execute_sync(apply, text, host_log, checked, stand, modlist));
        });
    }

    fn run_revert(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        if self.revert_rx.is_some() {
            self.log("[!] a restore is already in progress");
            return;
        }
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        let Some(stand) = stand_dir_for(&config, &id) else {
            self.log("[!] could not find the RayLink stand folder");
            return;
        };
        let Some(modlist) = crate::stand_profile::find_modlist(&stand) else {
            self.log("[!] no profile modlist.txt in the RayLink stand");
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.revert_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(execute_revert(modlist));
        });
    }

    fn apply_sync_outcome(&mut self, outcome: SyncOutcome) {
        for line in outcome.logs {
            self.log(line);
        }
        let Some(result) = outcome.result else {
            return;
        };
        match result {
            Ok(lines) => {
                self.sync_report = lines;
                if outcome.apply {
                    self.sync_checked = None;
                    self.refresh_mo2_report();
                } else {
                    self.sync_checked = Some(outcome.checked_text);
                }
            }
            Err(error) => {
                self.sync_report = vec![format!("[!] {error}")];
                if !outcome.apply {
                    self.sync_checked = None;
                }
            }
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        let polled = self.mo2_report_rx.as_ref().map(|rx| rx.try_recv());
        match polled {
            None => {}
            Some(Ok(lines)) => {
                self.mo2_report_rx = None;
                self.mo2_lines = lines;
            }
            Some(Err(TryRecvError::Empty)) => ctx.request_repaint_after(Duration::from_millis(100)),
            Some(Err(TryRecvError::Disconnected)) => self.mo2_report_rx = None,
        }

        let polled = self.sync_rx.as_ref().map(|rx| rx.try_recv());
        match polled {
            None => {}
            Some(Ok(outcome)) => {
                self.sync_rx = None;
                self.apply_sync_outcome(outcome);
            }
            Some(Err(TryRecvError::Empty)) => ctx.request_repaint_after(Duration::from_millis(100)),
            Some(Err(TryRecvError::Disconnected)) => self.sync_rx = None,
        }

        let polled = self.revert_rx.as_ref().map(|rx| rx.try_recv());
        match polled {
            None => {}
            Some(Ok(outcome)) => {
                self.revert_rx = None;
                for line in &outcome.logs {
                    self.log(line.clone());
                }
                if let Some(Ok(_)) = outcome.result {
                    self.sync_report = outcome.logs;
                    self.sync_checked = None;
                    self.refresh_mo2_report();
                }
            }
            Some(Err(TryRecvError::Empty)) => ctx.request_repaint_after(Duration::from_millis(100)),
            Some(Err(TryRecvError::Disconnected)) => self.revert_rx = None,
        }
    }

    fn log_mo2_processes(&mut self) {
        for process in mo2_manage::mo2_processes() {
            self.log(format!("  [mo2] running: {process}"));
        }
    }

    fn log_preflight(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        for line in runtimes::preflight(&config, None) {
            self.log(line);
        }
    }

    fn launch_for(&mut self, id: &str, target: LaunchTarget) {
        let config = self.with_global(self.resolve_base(id, self.load_config(id)));
        self.spawn_target(id, config, target);
    }

    fn spawn_target(&mut self, id: &str, config: AppConfig, target: LaunchTarget) {
        let name = self
            .index
            .find(id)
            .map(|entry| entry.name.clone())
            .unwrap_or_default();
        let (tx, rx) = mpsc::channel::<LaunchEvent>();
        let id = id.to_string();
        thread::spawn(move || run_launch(config, id, name, target, tx));
        self.launches.push(rx);
    }

    fn poll_launches(&mut self, ctx: &egui::Context) {
        let mut index = 0;
        while index < self.launches.len() {
            let mut finished = false;
            loop {
                match self.launches[index].try_recv() {
                    Ok(LaunchEvent::Log(severity, text)) => {
                        push_entry(&mut self.logs, severity, text)
                    }
                    Ok(LaunchEvent::Spawned {
                        instance_id,
                        label,
                        child,
                        prefix,
                    }) => {
                        let pid = child.id();
                        push_entry(
                            &mut self.logs,
                            Severity::Info,
                            format!("[+] launched {label} (pid {pid})"),
                        );
                        self.processes.push(TrackedProcess {
                            instance_id,
                            label,
                            pid,
                            child,
                            prefix,
                        });
                    }
                    Ok(LaunchEvent::Failed(text)) => {
                        push_entry(&mut self.logs, Severity::Error, format!("[!] {text}"))
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
            if finished {
                self.launches.swap_remove(index);
            } else {
                index += 1;
            }
        }
        if !self.launches.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn terminate(process: &mut TrackedProcess) -> std::io::Result<()> {
        let result = process.child.kill();
        if !cfg!(windows) {
            if let Some(prefix) = &process.prefix {
                let prefix = prefix.clone();
                thread::spawn(move || {
                    let _ = Command::new("wineserver")
                        .arg("-k")
                        .env("WINEPREFIX", prefix)
                        .output();
                });
            }
        }
        result
    }

    fn kill_all(&mut self) {
        let mut failures = 0;
        for process in self.processes.iter_mut() {
            if Self::terminate(process).is_err() {
                failures += 1;
            }
        }
        let count = self.processes.len();
        self.log(format!("[*] stop requested for {count} process(es)"));
        if failures > 0 {
            self.log(format!("[!] {failures} process(es) could not be stopped"));
        }
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        self.window_visible = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.window_visible = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn quit(&mut self, ctx: &egui::Context, kill_processes: bool) {
        if kill_processes {
            self.kill_all();
        }
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn handle_tray(&mut self, command: TrayCommand, ctx: &egui::Context) {
        match command {
            TrayCommand::RestoreWindow => self.show_window(ctx),
            TrayCommand::HideWindow => self.hide_window(ctx),
            TrayCommand::LaunchGame => {
                let active = self.index.active.clone();
                if active.is_empty() {
                    self.log("[!] no active instance to launch");
                } else {
                    self.launch_for(&active, LaunchTarget::Game);
                }
            }
            TrayCommand::KillAll => self.kill_all(),
            TrayCommand::QuitKeepRunning => self.quit(ctx, false),
            TrayCommand::QuitEverything => self.quit(ctx, true),
        }
    }

    fn poll_processes(&mut self, ctx: &egui::Context) {
        let mut index = 0;
        while index < self.processes.len() {
            let outcome = self.processes[index].child.try_wait();
            match outcome {
                Ok(None) => index += 1,
                Ok(Some(status)) => {
                    let process = self.processes.remove(index);
                    push_log(
                        &mut self.logs,
                        format!("[*] {} exited ({status})", process.label),
                    );
                }
                Err(error) => {
                    let process = self.processes.remove(index);
                    push_log(
                        &mut self.logs,
                        format!("[!] lost track of {}: {error}", process.label),
                    );
                }
            }
        }

        if !self.processes.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn stop_process(&mut self, pid: u32) {
        let Some(process) = self.processes.iter_mut().find(|process| process.pid == pid) else {
            return;
        };
        let label = process.label.clone();
        let result = Self::terminate(process);
        match result {
            Ok(()) => self.log(format!("[*] stop requested: {label}")),
            Err(error) => self.log(format!("[!] could not stop {label}: {error}")),
        }
    }

    fn detect_executables(&mut self) {
        let anomaly_root = optional_path(&self.form.anomaly);
        let gamma_root = optional_path(&self.form.gamma);

        let mut search_roots: Vec<PathBuf> = [anomaly_root.clone(), gamma_root]
            .into_iter()
            .flatten()
            .collect();
        if let Some(parent) = anomaly_root.as_ref().and_then(|root| root.parent()) {
            search_roots.push(parent.to_path_buf());
        }

        if self.form.mo2_exe.trim().is_empty() {
            match find_file(&search_roots, "ModOrganizer.exe", 2) {
                Some(path) => {
                    self.form.mo2_exe = path.display().to_string();
                    self.log(format!("[+] found Mod Organizer 2: {}", path.display()));
                }
                None => self.log("[-] ModOrganizer.exe not found"),
            }
        }

        if self.form.launcher_exe.trim().is_empty() {
            if let Some(root) = &anomaly_root {
                match find_file(std::slice::from_ref(root), "AnomalyLauncher.exe", 1) {
                    Some(path) => {
                        self.form.launcher_exe = path.display().to_string();
                        self.log(format!("[+] found Anomaly Launcher: {}", path.display()));
                    }
                    None => self.log("[-] AnomalyLauncher.exe not found"),
                }
            }
        }

        if self.form.game_exe.trim().is_empty() {
            if let Some(root) = &anomaly_root {
                let bin = root.join("bin");
                let candidate = ["AnomalyDX11AVX.exe", "AnomalyDX11.exe"]
                    .iter()
                    .map(|name| bin.join(name))
                    .find(|path| path.is_file());
                match candidate {
                    Some(path) => {
                        self.form.game_exe = path.display().to_string();
                        self.log(format!("[+] found Anomaly game: {}", path.display()));
                    }
                    None => self.log("[-] Anomaly DX11 executable not found in bin/"),
                }
            }
        }
    }

    fn stand_is_ready(&self, id: &str) -> bool {
        let config = self.resolve_base(id, self.load_config(id));
        stand_dir_for(&config, id).is_some_and(|dir| {
            dir.join("ModOrganizer.exe").is_file() && dir.join("bin").join(STAND_EXE).is_file()
        })
    }

    fn start_stand_build(&mut self) {
        if self.running.is_some() {
            self.log("[!] another job is already running");
            return;
        }
        if mo2_manage::mo2_running() {
            self.log("[!] Mod Organizer 2 is running, close it before building the RayLink stand");
            self.log_mo2_processes();
            return;
        }
        let Some(id) = self.detail_id.clone() else {
            return;
        };

        let config = self.resolve_base(&id, self.apply_form(self.load_config(&id)));
        let Some(base_root) = config
            .anomaly_path
            .clone()
            .or_else(|| config.gamma_path.clone())
            .map(|path| expand_path(&path))
        else {
            self.log("[!] the base instance has no game folder");
            return;
        };
        let Some(stand_dir) = stand_dir_for(&config, &id) else {
            self.log("[!] could not choose a folder for the stand");
            return;
        };

        let plan = StandPlan {
            base_root,
            stand_dir,
            hard_links: self.global.raylink.hard_links,
            mods_source: config
                .gamma_path
                .as_ref()
                .map(|gamma| expand_path(gamma).join("mods"))
                .filter(|path| path.is_dir()),
            mo2_source: config
                .gamma_path
                .as_deref()
                .map(expand_path)
                .filter(|path| path.is_dir()),
        };

        let (tx, rx) = mpsc::channel::<TaskEvent>();
        let control = JobControl::running();
        let thread_control = control.clone();
        let handle = thread::spawn(move || {
            let reporter = Reporter::new(tx, thread_control);
            if let Err(error) = build_stand(&plan, &reporter) {
                reporter.error(format!("[!] stand build failed: {error}"));
            }
        });

        let label = "Build RayLink stand".to_string();
        self.log(format!("[+] started: {label}"));
        self.progress = JobProgress::default();
        self.running = Some(RunningJob {
            label,
            handle,
            events: rx,
            control,
        });
    }

    fn start_deadair_install(&mut self) {
        if self.running.is_some() {
            self.log("[!] another job is already running");
            return;
        }
        let Some(id) = self.detail_id.clone() else {
            return;
        };

        let config = self.with_global(self.apply_form(self.load_config(&id)));
        let Some(game_dir) = config.anomaly_path.clone().map(|path| expand_path(&path)) else {
            self.log("[!] Dead Air has no game folder set");
            return;
        };
        let cache_dir = instances::data_root()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("downloads")
            .join("deadair");

        let plan = DeadAirPlan {
            config,
            cache_dir,
            game_dir,
        };

        let (tx, rx) = mpsc::channel::<TaskEvent>();
        let control = JobControl::running();
        let thread_control = control.clone();
        let handle = thread::spawn(move || {
            let reporter = Reporter::new(tx, thread_control);
            if let Err(error) = install_dead_air(&plan, &reporter) {
                reporter.error(format!("[!] Dead Air install failed: {error}"));
            }
        });

        let label = "Install Dead Air".to_string();
        self.log(format!("[+] started: {label}"));
        self.progress = JobProgress::default();
        self.running = Some(RunningJob {
            label,
            handle,
            events: rx,
            control,
        });
    }

    fn start_job(&mut self, job: JobKind) {
        if self.running.is_some() {
            self.log("[!] another job is already running");
            return;
        }
        let Some(id) = self.detail_id.clone() else {
            return;
        };

        let config = self.with_global(self.resolve_base(&id, self.apply_form(self.load_config(&id))));
        let args = CommandArgs::from_config(&config);
        let thread_config = config.clone();
        let shader_root = self.shader_root(&id, &config);
        let (tx, rx) = mpsc::channel::<TaskEvent>();
        let control = JobControl::running();
        let thread_control = control.clone();

        let handle = thread::spawn(move || {
            let reporter = Reporter::new(tx, thread_control);
            let runtime = match tokio::runtime::Runtime::new() {
                Ok(runtime) => runtime,
                Err(error) => {
                    reporter.error(format!("[!] could not start async runtime: {error}"));
                    return;
                }
            };

            let outcome = match job {
                JobKind::InstallAnomaly => runtime.block_on(AnomalyInstall::run(&args, &reporter)),
                JobKind::InstallGamma => runtime
                    .block_on(FullInstall::run(&args, &reporter))
                    .and_then(|()| {
                        crate::commands::maintenance::sync_mod_organizer_ini(
                            &args,
                            &thread_config,
                            &reporter,
                        )
                    }),
                JobKind::InstallMo2 => {
                    runtime.block_on(GammaSetup::install_mo2_only(&args, &reporter))
                }
                JobKind::InstallCustomMo2 => runtime.block_on(install_custom_mo2(&args, &reporter)),
                JobKind::CheckGamma => runtime.block_on(check_gamma(&args, &reporter)),
                JobKind::InstallRuntimes => runtimes::install(&thread_config, &reporter),
                JobKind::ClearShaders => match &shader_root {
                    Some(root) => PurgeShaderCache::run(root, &reporter),
                    None => Err(crate::error::LauncherError::Other(
                        "the game folder is not configured".to_string(),
                    )),
                },
                JobKind::CheckAnomaly => args
                    .anomaly_dir()
                    .and_then(|dir| CheckAnomaly::run(&dir, &reporter)),
            };

            if let Err(error) = outcome {
                reporter.error(format!("[!] {error}"));
            }
        });

        let label = job.label().to_string();
        self.log(format!("[+] started: {label}"));
        self.progress = JobProgress::default();
        self.running = Some(RunningJob {
            label,
            handle,
            events: rx,
            control,
        });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = self.running.take() else {
            return;
        };

        let mut handled = 0usize;
        let mut budget_exhausted = false;
        loop {
            if handled >= EVENTS_PER_FRAME {
                budget_exhausted = true;
                break;
            }
            match job.events.try_recv() {
                Ok(TaskEvent::Log(entry)) => {
                    push_entry(&mut self.logs, severity_of(entry.level), entry.message)
                }
                Ok(TaskEvent::OverallProgress {
                    current,
                    total,
                    label,
                }) => self.progress.overall = Some((current, total, label)),
                Ok(TaskEvent::Progress(item)) => {
                    upsert_download(&mut self.progress.downloads, item)
                }
                Ok(TaskEvent::TaskFinished { id, error }) => {
                    self.progress.downloads.retain(|item| item.id != id);
                    if let Some(error) = error {
                        push_log(&mut self.logs, format!("[!] {error}"));
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
            handled += 1;
        }

        if budget_exhausted {
            self.running = Some(job);
            ctx.request_repaint();
            return;
        }

        if job.handle.is_finished() {
            let RunningJob { label, handle, .. } = job;
            let _ = handle.join();
            push_log(&mut self.logs, format!("[*] finished: {label}"));
            self.progress = JobProgress::default();
            if let Some(id) = self.detail_id.clone() {
                self.stand_ready = self.stand_is_ready(&id);
            }
        } else {
            self.running = Some(job);
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn change_storage(&mut self, target: Option<PathBuf>) {
        let previous = self.index.clone();
        self.index.storage_dir = target;
        let destination = self.index.storage_root();

        match instances::migrate_instance_files(&previous, &destination) {
            Ok(()) => {
                self.persist();
                self.log(format!(
                    "[+] instance settings stored in {}",
                    destination.display()
                ));
            }
            Err(error) => {
                self.index = previous;
                self.log(format!("[!] could not move instance settings: {error}"));
            }
        }
    }

    fn poll_tray(&mut self, ctx: &egui::Context) {
        let commands: Vec<TrayCommand> = self.tray_rx.try_iter().collect();
        for command in commands {
            self.handle_tray(command, ctx);
        }

        let count = self.processes.len();
        if count != self.tray_count {
            self.tray_count = count;
            if let Some(handle) = &self.tray {
                crate::tray::update_counts(handle, count);
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("STALKER LAUNCHER")
                    .size(19.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.label(format!("{} Instances", self.index.entries.len()));
        });
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);

        let entries = [
            (View::Instances, "Instances"),
            (View::GlobalSettings, "Global Settings"),
            (View::Logs, "Logs"),
        ];
        for (view, label) in entries {
            let selected = self.view == view
                || (view == View::Instances && self.view == View::Instance);
            if nav_item(ui, label, selected) {
                self.view = view;
            }
        }

        let mut stop: Option<u32> = None;
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(8.0);
            if self.processes.is_empty() {
                ui.weak("Nothing is running");
            }
            for process in self.processes.iter().rev() {
                ui.horizontal(|ui| {
                    if ui.small_button("Stop").clicked() {
                        stop = Some(process.pid);
                    }
                    ui.add(egui::Label::new(process.label.as_str()).truncate());
                });
            }
            ui.strong("Running");
            ui.separator();
        });
        if let Some(pid) = stop {
            self.stop_process(pid);
        }
    }

    fn progress_panel(&self, ctx: &egui::Context) {
        let busy = self.running.is_some();
        let has_overall = self.progress.overall.is_some();
        let has_downloads = !self.progress.downloads.is_empty();
        if !busy && !has_overall && !has_downloads {
            return;
        }

        let frame = egui::Frame::none()
            .fill(ctx.style().visuals.panel_fill)
            .inner_margin(egui::Margin::symmetric(16.0, 10.0));

        egui::TopBottomPanel::bottom("progress")
            .frame(frame)
            .show(ctx, |ui| {
                if let Some(job) = &self.running {
                    let state = job.control.state();
                    ui.horizontal(|ui| {
                        ui.strong(job.label.as_str());
                        ui.weak(state.label());
                        ui.add_space(16.0);

                        let paused = matches!(state, crate::runner::ControlState::Paused);
                        if paused {
                            if ui.button("Resume").clicked() {
                                job.control.resume();
                            }
                        } else if ui.button("Pause").clicked() {
                            job.control.pause();
                        }

                        let stoppable = matches!(
                            state,
                            crate::runner::ControlState::Running | crate::runner::ControlState::Paused
                        );
                        if ui
                            .add_enabled(stoppable, egui::Button::new("Stop"))
                            .clicked()
                        {
                            job.control.cancel();
                        }
                    });
                }

                if let Some((current, total, label)) = &self.progress.overall {
                    let fraction = if *total == 0 {
                        0.0
                    } else {
                        (*current as f32 / *total as f32).clamp(0.0, 1.0)
                    };
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .text(format!("{label} ({current}/{total})"))
                            .animate(true),
                    );
                }

                for item in &self.progress.downloads {
                    ui.horizontal(|ui| {
                        ui.label(item.label.as_str());
                        match item.total {
                            Some(total) if total > 0 => {
                                let fraction =
                                    (item.downloaded as f32 / total as f32).clamp(0.0, 1.0);
                                ui.add(
                                    egui::ProgressBar::new(fraction)
                                        .desired_width(300.0)
                                        .text(format!(
                                            "{} / {}",
                                            human_bytes(item.downloaded),
                                            human_bytes(total)
                                        )),
                                );
                            }
                            _ => {
                                ui.spinner();
                                ui.label(human_bytes(item.downloaded));
                            }
                        }
                        if let Some(speed) = item.speed_bps {
                            ui.weak(format!("{}/s", human_bytes(speed as u64)));
                        }
                    });
                }
            });
    }

    fn instances_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(24.0);

        if self.index.entries.is_empty() {
            ui.label("No instances yet. Create one to get started.");
        }

        let mut open: Option<String> = None;
        let mut delete_request: Option<String> = None;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(16.0);
            for entry in &self.index.entries {
                let selected = entry.id == self.index.active;
                let response = instance_card(ui, &entry.name, entry.kind.label(), selected);

                if response.clicked() {
                    open = Some(entry.id.clone());
                }
                response.context_menu(|ui| {
                    if ui.button("Delete").clicked() {
                        delete_request = Some(entry.id.clone());
                        ui.close_menu();
                    }
                });
            }
        });

        if let Some(id) = open {
            self.open_instance(id);
        }
        if let Some(id) = delete_request {
            self.pending_delete = Some(id);
        }

        ui.add_space(32.0);
        ui.vertical_centered(|ui| {
            if ui
                .add_sized([CARD_SIZE.x, 40.0], egui::Button::new("Create new..."))
                .clicked()
            {
                self.create_open = true;
            }
        });
    }

    fn instance_view(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.detail_id.clone() else {
            self.view = View::Instances;
            return;
        };
        let (name, kind) = match self.index.find(&id) {
            Some(entry) => (entry.name.clone(), entry.kind),
            None => {
                self.view = View::Instances;
                return;
            }
        };

        let busy = self.running.is_some();
        let generic = kind == InstanceKind::Custom;
        let folder_label = if generic { "Game folder" } else { "Anomaly folder" };
        let launcher_label = if generic { "Launcher (.exe)" } else { "Anomaly Launcher (.exe)" };
        let game_label = if generic { "Game (.exe)" } else { "Anomaly game (.exe)" };
        let base_label = self
            .index
            .find(&id)
            .and_then(|entry| entry.base.clone())
            .and_then(|base_id| self.index.find(&base_id).map(|entry| entry.name.clone()));
        let can_install = base_label.is_none();
        let deadair = self.index.find(&id).is_some_and(|entry| entry.deadair);
        let processes: Vec<(String, u32)> = self
            .processes
            .iter()
            .filter(|process| process.instance_id == id)
            .map(|process| (process.label.clone(), process.pid))
            .collect();
        let mut detect = false;
        let mut stop_pid: Option<u32> = None;
        let mut save_clicked = false;
        let mut start: Option<JobKind> = None;
        let mut build_stand = false;
        let mut install_deadair = false;
        let mut run_check = false;
        let mut check_mo2 = false;
        let mut fix_mo2 = false;
        let mut enable_coop = false;
        let mut sync_check = false;
        let mut sync_apply = false;
        let mut sync_revert = false;
        let mo2_lines = self.mo2_lines.clone();
        let sync_report = self.sync_report.clone();
        let mut launch: Option<LaunchTarget> = None;

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if ui.button("< Back").clicked() {
                self.view = View::Instances;
            }
            ui.heading(name.as_str());
            ui.label(kind.label());
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(8.0);
                if let Some(name) = &base_label {
                    ui.label(format!(
                        "Uses the install of \"{name}\". Paths are inherited from it."
                    ));
                }
                ui.add_enabled_ui(base_label.is_none(), |ui| {
                section_title(ui, "Paths");
                egui::Grid::new("paths")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        path_row(ui, folder_label, &mut self.form.anomaly);
                        if kind == InstanceKind::Gamma {
                            path_row(ui, "GAMMA folder", &mut self.form.gamma);
                        }
                        path_row(ui, "Download cache", &mut self.form.cache);
                    });

                ui.add_space(12.0);
                section_title(ui, "Executables");
                egui::Grid::new("executables")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        path_row_kind(ui, "Mod Organizer 2 (.exe)", &mut self.form.mo2_exe, PathKind::File);
                        path_row_kind(ui, launcher_label, &mut self.form.launcher_exe, PathKind::File);
                        path_row_kind(ui, game_label, &mut self.form.game_exe, PathKind::File);
                    });
                ui.add_space(4.0);
                if ui.button("Auto-detect").clicked() {
                    detect = true;
                }

                });
                if !cfg!(windows) {
                    ui.add_space(12.0);
                    section_title(ui, "Wine / Proton");
                    egui::Grid::new("wine")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            path_row(ui, "Wine prefix", &mut self.form.wine_prefix);
                            path_row(ui, "Proton path", &mut self.form.proton);
                            ui.label("UMU ID");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.form.umu_id)
                                    .desired_width(480.0),
                            );
                            ui.end_row();
                            ui.label("DLL overrides");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.form.dll_overrides)
                                    .desired_width(480.0),
                            );
                            ui.end_row();
                        });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.form.use_umu, "Launch through UMU (umu-run)");
                    ui.checkbox(&mut self.form.use_gamemode, "Use GameMode (gamemoderun)");
                    ui.add_space(4.0);
                    ui.label("Extra environment variables (KEY=VALUE, one per line)");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.form.extra_env)
                            .desired_width(480.0)
                            .desired_rows(4),
                    );
                }

                ui.add_space(12.0);
                if ui.button("Save settings").clicked() {
                    save_clicked = true;
                }

                ui.add_space(16.0);
                ui.separator();
                section_title(ui, "Launch");
                ui.horizontal(|ui| {
                    if ui.button("Mod Organizer 2").clicked() {
                        launch = Some(LaunchTarget::Mo2);
                    }
                    if ui.button("Anomaly Launcher").clicked() {
                        launch = Some(LaunchTarget::AnomalyLauncher);
                    }
                    if ui.button("Anomaly (DX11)").clicked() {
                        launch = Some(LaunchTarget::Game);
                    }
                    if ui.button("Modded Game (MO2)").clicked() {
                        launch = Some(LaunchTarget::ModdedGame);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("MO2 shortcut");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.form.mo2_shortcut)
                            .desired_width(260.0),
                    );
                });

                ui.add_space(16.0);
                ui.separator();
                section_title(ui, "Mod Organizer 2");
                if mo2_lines.is_empty() {
                    ui.weak("Nothing checked yet.");
                }
                for line in &mo2_lines {
                    ui.label(line.as_str());
                }
                ui.horizontal(|ui| {
                    if ui.button("Check MO2").clicked() {
                        check_mo2 = true;
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Fix MO2 paths"))
                        .clicked()
                    {
                        fix_mo2 = true;
                    }
                    if base_label.is_some()
                        && ui
                            .add_enabled(!busy, egui::Button::new("Enable RayLink mods"))
                            .clicked()
                    {
                        enable_coop = true;
                    }
                });

                ui.add_space(16.0);
                ui.separator();
                section_title(ui, "Running");
                if processes.is_empty() {
                    ui.weak("Nothing is running for this instance.");
                }
                for (label, pid) in &processes {
                    ui.horizontal(|ui| {
                        ui.label(format!("{label} (pid {pid})"));
                        if ui.button("Stop").clicked() {
                            stop_pid = Some(*pid);
                        }
                    });
                }

                ui.add_space(16.0);
                ui.separator();
                section_title(ui, "Install and check");
                ui.horizontal(|ui| {
                    if base_label.is_some() {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Build RayLink stand"))
                            .clicked()
                        {
                            build_stand = true;
                        }
                        if ui
                            .add_enabled(
                                !busy && self.stand_ready,
                                egui::Button::new("Launch RayLink"),
                            )
                            .clicked()
                        {
                            launch = Some(LaunchTarget::Stand);
                        }
                    } else if deadair {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Install Dead Air"))
                            .clicked()
                        {
                            install_deadair = true;
                        }
                    } else if kind == InstanceKind::Gamma {
                        if ui
                            .add_enabled(!busy && can_install, egui::Button::new("Install GAMMA"))
                            .clicked()
                        {
                            start = Some(JobKind::InstallGamma);
                        }
                        if ui
                            .add_enabled(!busy, egui::Button::new("Install MO2"))
                            .clicked()
                        {
                            start = Some(JobKind::InstallMo2);
                        }
                        if ui
                            .add_enabled(!busy, egui::Button::new("Check GAMMA"))
                            .clicked()
                        {
                            start = Some(JobKind::CheckGamma);
                        }
                    } else {
                        if ui
                            .add_enabled(!busy && can_install, egui::Button::new("Install Anomaly"))
                            .clicked()
                        {
                            start = Some(JobKind::InstallAnomaly);
                        }
                        if ui
                            .add_enabled(!busy && can_install, egui::Button::new("Check Anomaly"))
                            .clicked()
                        {
                            start = Some(JobKind::CheckAnomaly);
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Install runtimes"))
                        .clicked()
                    {
                        start = Some(JobKind::InstallRuntimes);
                    }
                    if ui.button("Check prefix").clicked() {
                        run_check = true;
                    }
                    if ui
                        .add_enabled(
                            !busy && processes.is_empty(),
                            egui::Button::new("Clear shaders"),
                        )
                        .clicked()
                    {
                        start = Some(JobKind::ClearShaders);
                    }
                });
                if kind == InstanceKind::Custom {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Install MO2 (custom build)"))
                            .clicked()
                        {
                            start = Some(JobKind::InstallCustomMo2);
                        }
                    });
                }
                ui.add_space(8.0);
                ui.weak("Progress and output are shown at the bottom and in Logs.");
                if base_label.is_some() {
                    ui.add_space(16.0);
                    ui.separator();
                    section_title(ui, "RayLink sync (for Clients: make your mods match the host)");
                    ui.weak("Paste the host's modlist.txt below. Check Sync compares it with your list. Sync Now turns mods on or off to match, after a backup. Mods are never removed. Revert Sync restores the last backup.");
                    ui.add_space(4.0);
                    ui.columns(3, |cols| {
                        cols[0].strong("Host modlist.txt");
                        egui::ScrollArea::vertical()
                            .id_salt("raylink_sync_modlist")
                            .max_height(150.0)
                            .auto_shrink([false, false])
                            .show(&mut cols[0], |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.sync_text)
                                        .desired_rows(8)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("Paste the host's modlist.txt here (lines start with + or -)"),
                                );
                            });
                        cols[1].strong("Host mismatch log (optional)");
                        egui::ScrollArea::vertical()
                            .id_salt("raylink_sync_host_log")
                            .max_height(150.0)
                            .auto_shrink([false, false])
                            .show(&mut cols[1], |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.host_log_text)
                                        .desired_rows(8)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("Paste the host's [coop] mismatch log here"),
                                );
                            });
                        cols[2].strong("Sync report");
                        egui::ScrollArea::vertical()
                            .id_salt("raylink_sync_report")
                            .max_height(150.0)
                            .auto_shrink([false, false])
                            .show(&mut cols[2], |ui| {
                                if sync_report.is_empty() {
                                    ui.weak("No report yet. Press Check Sync.");
                                } else {
                                    for line in &sync_report {
                                        ui.label(line.as_str());
                                    }
                                }
                            });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Check Sync")).clicked() {
                            sync_check = true;
                        }
                        if ui.add_enabled(!busy, egui::Button::new("Sync Now")).clicked() {
                            sync_apply = true;
                        }
                        if ui.add_enabled(!busy, egui::Button::new("Revert Sync")).clicked() {
                            sync_revert = true;
                        }
                    });
                }
                ui.add_space(48.0);
            });

        if detect {
            self.detect_executables();
        }
        if let Some(pid) = stop_pid {
            self.stop_process(pid);
        }
        if save_clicked {
            self.save_form();
        }
        if let Some(target) = launch {
            self.launch(target);
        }
        if run_check {
            self.log_preflight();
        }
        if fix_mo2 {
            self.fix_mo2_paths();
        }
        if enable_coop {
            self.enable_raylink_mods();
        }
        if sync_check {
            self.run_sync(false);
        }
        if sync_apply {
            self.run_sync(true);
        }
        if sync_revert {
            self.run_revert();
        }
        if check_mo2 || fix_mo2 || enable_coop {
            self.refresh_mo2_report();
        }
        if build_stand {
            self.start_stand_build();
        }
        if install_deadair {
            self.start_deadair_install();
        }
        if let Some(job) = start {
            self.start_job(job);
        }
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        ui.heading("Global Settings");
        ui.separator();
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            for (tab, label) in [
                (SettingsTab::General, "General"),
                (SettingsTab::Tweaks, "Tweaks"),
                (SettingsTab::Proxy, "Proxy"),
                (SettingsTab::Tray, "Tray"),
                (SettingsTab::Steam, "Steam"),
                (SettingsTab::RayLink, "RayLink"),
            ] {
                if tab == SettingsTab::Tweaks && cfg!(windows) {
                    continue;
                }
                let selected = self.settings_tab == tab;
                if ui
                    .add(egui::Button::new(label).selected(selected))
                    .clicked()
                {
                    self.settings_tab = tab;
                }
            }
        });
        ui.add_space(12.0);

        match self.settings_tab {
            SettingsTab::General => self.general_tab(ui),
            SettingsTab::Tweaks if !cfg!(windows) => self.tweaks_tab(ui),
            SettingsTab::Tweaks => self.general_tab(ui),
            SettingsTab::Proxy => self.proxy_tab(ui),
            SettingsTab::Tray => self.tray_tab(ui),
            SettingsTab::Steam => self.steam_tab(ui),
            SettingsTab::RayLink => self.raylink_tab(ui),
        }

        ui.add_space(16.0);
        if ui.button("Save global settings").clicked() {
            self.global.steam.custom_steam_path = optional_path(&self.steam_path_text);
            match save_global(&self.global) {
                Ok(()) => self.log("[+] global settings saved"),
                Err(error) => self.log(format!("[!] could not save global settings: {error}")),
            }
        }
    }

    fn general_tab(&mut self, ui: &mut egui::Ui) {
        if ui.checkbox(&mut self.global.dark_mode, "Dark theme").changed() {
            apply_theme(ui.ctx(), self.global.dark_mode);
        }

        ui.add_space(12.0);
        ui.label("Folder for instance settings files");
        let mut apply = false;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.storage_text).desired_width(420.0));
            if ui.button("Browse...").clicked() {
                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                    self.storage_text = path.display().to_string();
                }
            }
            if ui.button("Apply").clicked() {
                apply = true;
            }
            if ui.button("Default").clicked() {
                reset = true;
            }
        });
        ui.weak(format!("Current: {}", self.index.storage_root().display()));
        ui.weak("Existing settings are copied to the new folder. Nothing is overwritten.");

        if apply {
            let target = optional_path(&self.storage_text);
            self.change_storage(target);
        }
        if reset {
            self.storage_text.clear();
            self.change_storage(None);
        }
    }

    fn tweaks_tab(&mut self, ui: &mut egui::Ui) {
        ui.label("DLL overrides for every launch (used when an instance has none of its own)");
        ui.add(
            egui::TextEdit::singleline(&mut self.global.tweaks.dll_overrides)
                .desired_width(480.0),
        );
        ui.add_space(12.0);
        ui.label("Environment variables for every launch (KEY=VALUE, one per line)");
        ui.weak("Instance variables are applied after these and override them.");
        ui.add(
            egui::TextEdit::multiline(&mut self.global.tweaks.extra_env)
                .desired_width(480.0)
                .desired_rows(6),
        );
    }

    fn start_proxy_check(&mut self) {
        let config = self.global.proxy.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(crate::proxy_check::run(&config));
        });
        self.proxy_check_rx = Some(rx);
        self.proxy_check_lines = vec!["[*] Checking proxy...".to_string()];
    }

    fn poll_proxy_check(&mut self) {
        let Some(rx) = self.proxy_check_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(report) => {
                for line in &report.lines {
                    self.log(line.clone());
                }
                if !report.ok {
                    self.log("[!] Proxy check failed, see the Proxy tab for details");
                }
                self.proxy_check_lines = report.lines;
                self.proxy_check_rx = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.proxy_check_lines = vec!["[!] proxy check stopped unexpectedly".to_string()];
                self.proxy_check_rx = None;
            }
        }
    }

    fn proxy_tab(&mut self, ui: &mut egui::Ui) {
        self.poll_proxy_check();
        ui.checkbox(&mut self.global.proxy.enabled, "Use proxy for downloads");
        ui.add_space(8.0);
        egui::Grid::new("proxy")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Host");
                ui.add(
                    egui::TextEdit::singleline(&mut self.global.proxy.host).desired_width(300.0),
                );
                ui.end_row();

                ui.label("Port");
                ui.add(egui::DragValue::new(&mut self.global.proxy.port).range(1..=65535));
                ui.end_row();

                ui.label("Username");
                ui.add(
                    egui::TextEdit::singleline(&mut self.global.proxy.username)
                        .desired_width(300.0),
                );
                ui.end_row();

                ui.label("Password");
                ui.add(
                    egui::TextEdit::singleline(&mut self.global.proxy.password)
                        .password(true)
                        .desired_width(300.0),
                );
                ui.end_row();
            });

        ui.add_space(12.0);
        let checking = self.proxy_check_rx.is_some();
        let mut start_check = false;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!checking, egui::Button::new("Check Proxy"))
                .clicked()
            {
                start_check = true;
            }
            if checking {
                ui.spinner();
                ui.weak("Checking...");
                ui.ctx().request_repaint_after(Duration::from_millis(150));
            }
        });
        if start_check {
            self.start_proxy_check();
        }
        if !self.proxy_check_lines.is_empty() {
            ui.add_space(6.0);
            for line in &self.proxy_check_lines {
                ui.label(line.as_str());
            }
        }
    }

    fn steam_tab(&mut self, ui: &mut egui::Ui) {
        match &self.detected_steam {
            Some(path) => ui.weak(format!("Detected Steam: {}", path.display())),
            None => ui.weak("Steam was not detected on this system."),
        };
        ui.add_space(4.0);

        ui.checkbox(
            &mut self.global.steam.steam_spacewar_mode,
            "Spacewar identity (AppID 480)",
        );
        ui.weak("Launches the game with the Spacewar identity so Steam shows it as running.");
        ui.add_space(8.0);

        egui::Grid::new("steam")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Player nickname");
                ui.add(
                    egui::TextEdit::singleline(&mut self.global.steam.player_nickname)
                        .desired_width(300.0),
                );
                ui.end_row();

                ui.label("Steam install path");
                ui.add(egui::TextEdit::singleline(&mut self.steam_path_text).desired_width(480.0));
                ui.end_row();
            });
        ui.weak("Leave the Steam path empty to detect it automatically.");
        ui.add_space(8.0);

        ui.checkbox(
            &mut self.global.steam.force_nickname_override,
            "Force the nickname override",
        );
        ui.checkbox(
            &mut self.global.steam.steam_check_running,
            "Check whether Steam is already running before launch",
        );

        for message in crate::steam_identity::validate_nickname(&self.global.steam.player_nickname) {
            ui.colored_label(Color32::LIGHT_RED, message);
        }
    }

    fn raylink_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.global.raylink.hard_links,
            "Hard-link the other game files instead of copying them",
        );
        ui.add_space(8.0);
        ui.weak("The stand is built from G.A.M.M.A. bin, gamedata and db are real folders whose files are links.");
        ui.weak("mods is a real folder whose mods are links.");
        ui.weak("The RayLink Engine (bin and gamedata) is placed into the stand folder by the launcher.");
        ui.weak("Install the Core part (and GAMMA) in the stand's Mod Organizer 2 from downloads.");
        ui.weak("Writing a file in the stand removes its link and puts a real file in its place.");
        ui.add_space(4.0);
        ui.weak("appdata is copied once, so saves and settings stay separate. Rebuilding keeps it.");
        ui.add_space(4.0);
        ui.weak("Mod Organizer 2 files (profiles, overwrite, settings) are copied, so each setup keeps its own.");
        ui.add_space(4.0);
        ui.weak("On: the remaining game files are hard links (no extra space, same drive needed).");
        ui.weak("Off: they are copied as well.");
        ui.add_space(4.0);
        ui.weak("Rebuild the stand after changing this option.");
    }

    fn tray_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.global.tray.start_in_tray, "Start hidden in the tray");
        ui.add_space(8.0);
    }

    fn logs_view(&mut self, ui: &mut egui::Ui) {
        let show = (
            self.log_filter.show_info,
            self.log_filter.show_warn,
            self.log_filter.show_error,
        );
        let sort = self.log_filter.sort;

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.heading("Logs");
            ui.add_space(12.0);
            let count = |severity: Severity| {
                self.logs
                    .iter()
                    .filter(|line| line.severity == severity)
                    .count()
            };
            ui.colored_label(ERROR, format!("{} errors", count(Severity::Error)));
            ui.colored_label(WARN, format!("{} warnings", count(Severity::Warn)));
            ui.colored_label(INFO_TEXT, format!("{} info", count(Severity::Info)));
        });

        ui.horizontal(|ui| {
            ui.checkbox(&mut self.log_filter.show_info, "Info");
            ui.checkbox(&mut self.log_filter.show_warn, "Warnings");
            ui.checkbox(&mut self.log_filter.show_error, "Errors");
            ui.add_space(12.0);
            egui::ComboBox::from_id_salt("log_sort")
                .selected_text(self.log_filter.sort.label())
                .show_ui(ui, |ui| {
                    for option in [LogSort::OldestFirst, LogSort::NewestFirst, LogSort::ErrorsFirst] {
                        ui.selectable_value(&mut self.log_filter.sort, option, option.label());
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.log_filter.search)
                    .hint_text("Search")
                    .desired_width(240.0),
            );
            if ui.button("Clear").clicked() {
                self.logs.clear();
            }
        });
        ui.separator();

        let needle = self.log_filter.search.trim().to_lowercase();
        let mut rows: Vec<usize> = self
            .logs
            .iter()
            .enumerate()
            .filter(|(_, line)| match line.severity {
                Severity::Info => show.0,
                Severity::Warn => show.1,
                Severity::Error => show.2,
            })
            .filter(|(_, line)| needle.is_empty() || line.text.to_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect();

        match sort {
            LogSort::OldestFirst => {}
            LogSort::NewestFirst => rows.reverse(),
            LogSort::ErrorsFirst => {
                rows.sort_by_key(|&index| std::cmp::Reverse(self.logs[index].severity.rank()))
            }
        }

        if rows.is_empty() {
            ui.add_space(8.0);
            ui.weak("No log entries match the current filter.");
            return;
        }

        let row_height = ui.text_style_height(&egui::TextStyle::Monospace) + 6.0;
        let follow = sort == LogSort::OldestFirst;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(follow)
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for row in range {
                    let line = &self.logs[rows[row]];
                    let body = if line.severity == Severity::Info {
                        TEXT
                    } else {
                        line.severity.color()
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(line.severity.tag())
                                .monospace()
                                .strong()
                                .color(line.severity.color()),
                        );
                        ui.label(
                            egui::RichText::new(line.text.as_str())
                                .monospace()
                                .color(body),
                        );
                    });
                }
            });
    }

    fn create_window(&mut self, ctx: &egui::Context) {
        if !self.create_open {
            return;
        }

        let mut window_open = true;
        let mut submit = false;
        let mut picked: Option<usize> = None;
        let derived = PRESETS[self.new_preset].derived;

        let bases: Vec<(String, String)> = self
            .index
            .entries
            .iter()
            .filter(|entry| entry.kind == InstanceKind::Gamma && entry.base.is_none())
            .map(|entry| (entry.id.clone(), entry.name.clone()))
            .collect();

        egui::Window::new("Create new instance")
            .open(&mut window_open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.new_name);
                ui.add_space(8.0);

                egui::ComboBox::from_label("Type")
                    .selected_text(PRESETS[self.new_preset].label)
                    .show_ui(ui, |ui| {
                        for (index, preset) in PRESETS.iter().enumerate() {
                            if ui
                                .selectable_value(&mut self.new_preset, index, preset.label)
                                .clicked()
                            {
                                picked = Some(index);
                            }
                        }
                    });

                if derived {
                    ui.add_space(8.0);
                    if bases.is_empty() {
                        ui.colored_label(
                            Color32::LIGHT_RED,
                            "Create a GAMMA instance first. This preset reuses its install.",
                        );
                    } else {
                        let known = self
                            .new_base
                            .as_ref()
                            .is_some_and(|id| bases.iter().any(|(base_id, _)| base_id == id));
                        if !known {
                            self.new_base = Some(bases[0].0.clone());
                        }
                        let selected = self
                            .new_base
                            .as_ref()
                            .and_then(|id| bases.iter().find(|(base_id, _)| base_id == id))
                            .map(|(_, name)| name.clone())
                            .unwrap_or_default();
                        egui::ComboBox::from_label("Based on")
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                for (id, name) in &bases {
                                    ui.selectable_value(
                                        &mut self.new_base,
                                        Some(id.clone()),
                                        name.as_str(),
                                    );
                                }
                            });
                    }
                }

                if let Some(error) = &self.create_error {
                    ui.colored_label(Color32::LIGHT_RED, error.as_str());
                }
                ui.add_space(8.0);

                if ui.button("Create").clicked() {
                    submit = true;
                }
            });

        if !window_open {
            self.create_open = false;
        }

        if let Some(index) = picked {
            self.new_preset = index;
            let preset_name = PRESETS[index].name;
            let current = self.new_name.trim();
            let replaceable =
                current.is_empty() || PRESETS.iter().any(|preset| preset.name == current);
            if replaceable {
                self.new_name = preset_name.to_string();
            }
        }

        if submit {
            let preset = &PRESETS[self.new_preset];
            let name = self.new_name.clone();
            let base = if preset.derived {
                self.new_base.clone()
            } else {
                None
            };
            if preset.derived && base.is_none() {
                self.create_error = Some("Create a GAMMA instance first.".to_string());
            } else {
                match self.create_with(&name, preset.kind, base, preset.deadair) {
                    Ok(()) => {
                        self.create_open = false;
                        self.new_name.clear();
                        self.create_error = None;
                    }
                    Err(error) => self.create_error = Some(error),
                }
            }
        }
    }

    fn delete_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.pending_delete.clone() else {
            return;
        };
        let name = self
            .index
            .find(&id)
            .map(|entry| entry.name.clone())
            .unwrap_or_default();

        let mut window_open = true;
        let mut confirmed = false;
        let mut cancelled = false;

        egui::Window::new("Delete instance")
            .open(&mut window_open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!("Delete instance '{name}'?"));
                ui.label("Only its settings are removed. Game and MO2 folders are not touched.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        confirmed = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                });
            });

        if confirmed {
            self.delete_instance(&id);
            self.pending_delete = None;
        } else if cancelled || !window_open {
            self.pending_delete = None;
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_job(ctx);
        self.poll_processes(ctx);
        self.poll_launches(ctx);
        self.poll_background(ctx);
        let physical_height = ctx.screen_rect().height() * ctx.pixels_per_point();
        let target_zoom = (physical_height / 1080.0).clamp(0.8, 1.5);
        if (ctx.zoom_factor() - target_zoom).abs() > 0.02 {
            ctx.set_zoom_factor(target_zoom);
        }
        self.poll_tray(ctx);

        if ctx.input(|input| input.viewport().close_requested()) {
            self.quitting = true;
        }

        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(SIDEBAR_WIDTH)
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(15, 17, 14))
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| self.sidebar(ui));

        self.progress_panel(ctx);

        let view = self.view;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(24, 27, 23))
                    .inner_margin(egui::Margin::symmetric(28.0, 18.0)),
            )
            .show(ctx, |ui| match view {
            View::Instances => self.instances_view(ui),
            View::Instance => self.instance_view(ui),
            View::GlobalSettings => self.settings_view(ui),
            View::Logs => self.logs_view(ui),
        });

        self.create_window(ctx);
        self.delete_window(ctx);
    }
}

struct SyncOutcome {
    apply: bool,
    checked_text: String,
    result: Option<Result<Vec<String>, String>>,
    logs: Vec<String>,
}

struct RevertOutcome {
    logs: Vec<String>,
    result: Option<Result<PathBuf, String>>,
}

fn mo2_process_lines() -> Vec<String> {
    mo2_manage::mo2_processes()
        .into_iter()
        .map(|process| format!("  [mo2] running: {process}"))
        .collect()
}

fn execute_sync(
    apply: bool,
    text: String,
    host_log: String,
    checked: Option<String>,
    stand: PathBuf,
    modlist: PathBuf,
) -> SyncOutcome {
    let mut logs = Vec::new();
    if apply {
        if mo2_manage::mo2_running() {
            logs.push("[!] Mod Organizer 2 is running, close it before syncing".to_string());
            logs.extend(mo2_process_lines());
            return SyncOutcome {
                apply,
                checked_text: text,
                result: None,
                logs,
            };
        }
        if checked.as_deref() != Some(text.as_str()) {
            logs.push("[!] press Check Sync first with this exact list, then Sync Now".to_string());
            return SyncOutcome {
                apply,
                checked_text: text,
                result: None,
                logs,
            };
        }
    }
    let stand_root = stand.clone();
    let installed = move |name: &str| stand_root.join("mods").join(name).is_dir();
    let result = if apply {
        mo2_sync::sync_now(&modlist, &text, &installed)
    } else {
        mo2_sync::check_sync(&modlist, &text, &installed).map(|mut lines| {
            lines.extend(crate::coop_check::report(&stand, &modlist, &host_log));
            lines
        })
    };
    match &result {
        Ok(lines) => logs.extend(lines.iter().cloned()),
        Err(error) => logs.push(format!("[!] {error}")),
    }
    SyncOutcome {
        apply,
        checked_text: text,
        result: Some(result),
        logs,
    }
}

fn execute_revert(modlist: PathBuf) -> RevertOutcome {
    if mo2_manage::mo2_running() {
        let mut logs =
            vec!["[!] Mod Organizer 2 is running, close it before restoring your list".to_string()];
        logs.extend(mo2_process_lines());
        return RevertOutcome { logs, result: None };
    }
    let result = mo2_sync::revert(&modlist);
    let logs = match &result {
        Ok(backup) => vec![format!(
            "[+] Your list was restored from {} (that backup is now marked .restored)",
            backup.display()
        )],
        Err(error) => vec![format!("[!] {error}")],
    };
    RevertOutcome {
        logs,
        result: Some(result),
    }
}

fn mo2_locations(config: &AppConfig, is_stand: bool) -> Option<(PathBuf, PathBuf)> {
    let exe = config.runner.mo2_executable.as_deref().map(expand_path)?;
    let root = exe.parent()?.to_path_buf();
    let game = if is_stand {
        root.clone()
    } else {
        config.expanded_anomaly_dir().unwrap_or_else(|| root.clone())
    };
    Some((root, game))
}

fn collect_detached(action: impl FnOnce(&Reporter) -> std::result::Result<(), String>) -> Vec<String> {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let reporter = Reporter::detached(tx);
    if let Err(error) = action(&reporter) {
        reporter.error(format!("[!] {error}"));
    }
    drop(reporter);
    rx.try_iter()
        .filter_map(|event| match event {
            TaskEvent::Log(entry) => Some(entry.message),
            _ => None,
        })
        .collect()
}

fn run_launch(
    config: AppConfig,
    id: String,
    name: String,
    target: LaunchTarget,
    tx: mpsc::Sender<LaunchEvent>,
) {
    for message in steam_preflight(&config) {
        let severity = classify(&message);
        let _ = tx.send(LaunchEvent::Log(severity, message));
    }

    let (exe, game_id, label, args): (Option<PathBuf>, &str, &str, Vec<String>) = match target {
        LaunchTarget::Mo2 => (
            config.runner.mo2_executable.clone(),
            "stalker-anomaly-mo2",
            "Mod Organizer 2",
            Vec::new(),
        ),
        LaunchTarget::AnomalyLauncher => (
            config.runner.launcher_executable.clone(),
            "stalker-anomaly-launcher",
            "Anomaly Launcher",
            Vec::new(),
        ),
        LaunchTarget::Game => (
            config.runner.game_executable.clone(),
            "stalker-anomaly",
            "Anomaly (DX11)",
            Vec::new(),
        ),
        LaunchTarget::Stand => (
            stand_dir_for(&config, &id).map(|dir| dir.join("ModOrganizer.exe")),
            "raylink-coop",
            "RayLink co-op",
            vec![format!("moshortcut://:{RAYLINK_SHORTCUT_TITLE}")],
        ),
        LaunchTarget::ModdedGame => (
            config.runner.mo2_executable.clone(),
            "stalker-anomaly-mo2",
            "Modded game (MO2)",
            vec![format!(
                "moshortcut://:{}",
                config.runner.effective_mo2_shortcut_title()
            )],
        ),
    };

    let Some(exe) = exe else {
        let _ = tx.send(LaunchEvent::Failed(format!(
            "{label}: executable path is not set"
        )));
        return;
    };

    let prefix = if cfg!(windows) {
        None
    } else {
        config
            .runner
            .wine_prefix
            .as_ref()
            .map(|path| expand_path(path))
    };

    for line in runtimes::preflight(&config, Some(exe.as_path())) {
        let severity = classify(&line);
        let _ = tx.send(LaunchEvent::Log(severity, line));
    }
    if matches!(target, LaunchTarget::Mo2 | LaunchTarget::ModdedGame | LaunchTarget::Stand) {
        let is_stand = target == LaunchTarget::Stand;
        let shortcut: Option<String> = match target {
            LaunchTarget::ModdedGame => Some(config.runner.effective_mo2_shortcut_title().to_string()),
            LaunchTarget::Stand => Some(RAYLINK_SHORTCUT_TITLE.to_string()),
            _ => None,
        };
        let Some((_, game)) = mo2_locations(&config, is_stand) else {
            let _ = tx.send(LaunchEvent::Failed(format!(
                "{}: Mod Organizer 2 is not set up for this instance",
                target.label()
            )));
            return;
        };
        let check = mo2_manage::preflight(&exe, &game, shortcut.as_deref(), is_stand);
        for line in check.lines {
            let severity = classify(&line);
            let _ = tx.send(LaunchEvent::Log(severity, line));
        }
        if check.blocking {
            let _ = tx.send(LaunchEvent::Failed(format!(
                "{}: Mod Organizer 2 cannot start it, see the messages above",
                target.label()
            )));
            return;
        }
    }
    let mut command = build_command(&config, &exe, game_id, &args);
    match command.spawn() {
        Ok(child) => {
            let _ = tx.send(LaunchEvent::Spawned {
                instance_id: id,
                label: format!("{name}: {label}"),
                child,
                prefix,
            });
        }
        Err(error) => {
            let _ = tx.send(LaunchEvent::Failed(format!(
                "could not launch {label}: {error}"
            )));
        }
    }
}

fn steam_preflight(config: &AppConfig) -> Vec<String> {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let reporter = Reporter::detached(tx);

    if config.spacewar.steam_spacewar_mode {
        if let Err(error) = crate::steam_identity::sync_all(config, &reporter) {
            reporter.error(format!("[!] Steam identity sync failed: {error}"));
        }
    }
    if config.spacewar.steam_check_running {
        let _ = crate::steam_identity::is_steam_running_now_verbose(&reporter);
    }

    drop(reporter);
    rx.try_iter()
        .filter_map(|event| match event {
            TaskEvent::Log(entry) => Some(entry.message),
            _ => None,
        })
        .collect()
}

struct StandPlan {
    base_root: PathBuf,
    stand_dir: PathBuf,
    hard_links: bool,
    mods_source: Option<PathBuf>,
    mo2_source: Option<PathBuf>,
}

fn pin_stand_runner(config: &mut AppConfig, id: &str) {
    if let Some(stand_mo2) = stand_dir_for(config, id)
        .map(|dir| dir.join("ModOrganizer.exe"))
        .filter(|path| path.is_file())
    {
        config.runner.mo2_executable = Some(stand_mo2);
        config.runner.mo2_shortcut_title = RAYLINK_SHORTCUT_TITLE.to_string();
    }
}

fn stand_dir_for(config: &AppConfig, id: &str) -> Option<PathBuf> {
    let root = config
        .gamma_path
        .as_deref()
        .or(config.anomaly_path.as_deref())
        .map(expand_path)?;
    let parent = root.parent()?;
    Some(parent.join(format!("{id}_stand")))
}

async fn latest_asset(
    client: &reqwest::Client,
    repo: &str,
    extension: &str,
    prefer: &str,
) -> Result<(String, String), String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let release: serde_json::Value = client
        .get(&url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("{repo}: {error}"))?
        .json()
        .await
        .map_err(|error| format!("{repo}: {error}"))?;

    let tag = release["tag_name"].as_str().unwrap_or("latest").to_string();
    let assets = release["assets"]
        .as_array()
        .ok_or_else(|| format!("{repo} has no release assets"))?;

    let candidates: Vec<(String, String)> = assets
        .iter()
        .filter_map(|asset| {
            let name = asset["name"].as_str()?;
            let url = asset["browser_download_url"].as_str()?;
            if name.to_ascii_lowercase().ends_with(extension) {
                Some((name.to_string(), url.to_string()))
            } else {
                None
            }
        })
        .collect();

    let wanted = prefer.to_ascii_lowercase();
    let chosen = candidates
        .iter()
        .find(|(name, _)| name.to_ascii_lowercase().contains(&wanted))
        .or(candidates.first())
        .ok_or_else(|| format!("no {extension} file in the latest release of {repo} ({tag})"))?;

    Ok((tag, chosen.1.clone()))
}

async fn download(
    client: &reqwest::Client,
    url: &str,
    reporter: &Reporter,
) -> Result<(String, Vec<u8>), String> {
    let name = url
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("download")
        .to_string();

    let response = client
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("{name}: {error}"))?;
    let total = response.content_length();
    let mut stream = response.bytes_stream();

    let mut data: Vec<u8> = Vec::new();
    let mut last_report = std::time::Instant::now();
    reporter.progress(&name, &name, 0, total);
    while let Some(chunk) = stream.next().await {
        reporter.checkpoint().map_err(|error| error.to_string())?;
        let chunk = chunk.map_err(|error| format!("{name}: {error}"))?;
        data.extend_from_slice(&chunk);
        if last_report.elapsed() >= Duration::from_millis(250) {
            reporter.progress(&name, &name, data.len() as u64, total);
            last_report = std::time::Instant::now();
        }
    }
    reporter.progress(&name, &name, data.len() as u64, total);
    reporter.task_finished(&name, None);
    Ok((name, data))
}

fn is_link(path: &Path) -> bool {
    path.symlink_metadata()
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn unlink(path: &Path) -> Result<(), String> {
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    let result = if meta.file_type().is_dir() {
        std::fs::remove_dir_all(path)
    } else if meta.file_type().is_symlink() && cfg!(windows) && path.is_dir() {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    };
    result.map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn link_path(source: &Path, link: &Path, is_dir: bool) -> Result<(), String> {
    if link.symlink_metadata().is_ok() {
        unlink(link)?;
    }
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(source, link);
    #[cfg(windows)]
    let result = if is_dir {
        std::os::windows::fs::symlink_dir(source, link)
    } else {
        std::os::windows::fs::symlink_file(source, link)
    };
    result.map_err(|error| format!("could not link {}: {error}", link.display()))
}

fn mirror_links(source: &Path, dest: &Path) -> Result<(), String> {
    if is_link(dest) {
        unlink(dest)?;
    }
    std::fs::create_dir_all(dest).map_err(|error| error.to_string())?;
    let entries =
        std::fs::read_dir(source).map_err(|error| format!("{}: {error}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if entry.file_type().map_err(|error| error.to_string())?.is_dir() {
            mirror_links(&from, &to)?;
        } else {
            link_path(&from, &to, false)?;
        }
    }
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.symlink_metadata().is_ok() {
        unlink(path)?;
    }
    std::fs::write(path, bytes).map_err(|error| error.to_string())
}

fn mirror_mods(source: Option<&Path>, stand_mods: &Path) -> Result<usize, String> {
    if stand_mods
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        unlink(stand_mods)?;
    }
    std::fs::create_dir_all(stand_mods).map_err(|error| error.to_string())?;
    let Some(source) = source else {
        return Ok(0);
    };
    let entries =
        std::fs::read_dir(source).map_err(|error| format!("{}: {error}", source.display()))?;
    let mut linked = 0usize;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let target = stand_mods.join(entry.file_name());
        if target
            .symlink_metadata()
            .is_ok_and(|meta| !meta.file_type().is_symlink())
        {
            continue;
        }
        link_path(&entry.path(), &target, kind.is_dir())?;
        linked += 1;
    }
    Ok(linked)
}

fn custom_executables_state(text: &str) -> (usize, bool) {
    let mut in_section = false;
    let mut size = 0usize;
    let mut registered = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line.eq_ignore_ascii_case("[customExecutables]");
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.eq_ignore_ascii_case("size") {
            size = value.parse().unwrap_or(0);
        } else if key.to_ascii_lowercase().ends_with("\\title") {
            let decoded = value
                .strip_prefix("@ByteArray(")
                .and_then(|inner| inner.strip_suffix(')'))
                .unwrap_or(value)
                .trim_matches('"');
            if decoded == RAYLINK_SHORTCUT_TITLE {
                registered = true;
            }
        }
    }
    (size, registered)
}

fn write_into_stand(stand: &Path, relative: &Path, data: &[u8]) -> Result<(), String> {
    let mut current = stand.to_path_buf();
    if let Some(parent) = relative.parent() {
        for part in parent.components() {
            current.push(part);
            if is_link(&current) {
                return Err(format!("refusing to write through link {}", current.display()));
            }
        }
        std::fs::create_dir_all(stand.join(parent)).map_err(|error| error.to_string())?;
    }
    write_file(&stand.join(relative), data)
}

fn install_coop_mod(
    bytes: &[u8],
    part: &str,
    mod_name: &str,
    mods_dir: &Path,
    reporter: &Reporter,
) -> Result<(), String> {
    let target = mods_dir.join(mod_name);
    std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
    let files = extract_part(bytes, part, &target)?;
    reporter.info(format!(
        "  [stand] {mod_name}: {files} file(s) installed into mods from \"{part}\""
    ));
    Ok(())
}

fn extract_part(bytes: &[u8], part: &str, stand: &Path) -> Result<usize, String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|error| error.to_string())?;
    let mut written = 0usize;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| error.to_string())?;
        let Some(relative) = file.enclosed_name() else {
            continue;
        };
        let parts: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().to_string())
            .collect();
        let inner = match parts.split_first() {
            Some((top, rest)) if top.eq_ignore_ascii_case(part) => rest,
            _ => continue,
        };
        if inner.is_empty() || file.is_dir() {
            continue;
        }
        let target: PathBuf = inner.iter().collect();
        let mut data = Vec::new();
        std::io::copy(&mut file, &mut data).map_err(|error| error.to_string())?;
        write_into_stand(stand, &target, &data)?;
        written += 1;
    }
    Ok(written)
}

fn register_stand_shortcut(stand: &Path, reporter: &Reporter) -> Result<(), String> {
    let ini_path = stand.join(MO2_INI);
    let original = fsutil::read_text(&ini_path).map_err(|error| error.to_string())?;
    let (size, registered) = custom_executables_state(&original);
    if registered {
        reporter.info(format!(
            "  [stand] \"{RAYLINK_SHORTCUT_TITLE}\" is already set up in Mod Organizer 2"
        ));
        return Ok(());
    }
    let index = size + 1;
    let title_key = format!("{index}\\title");
    let binary_key = format!("{index}\\binary");
    let working_key = format!("{index}\\workingDirectory");
    let custom_key = format!("{index}\\custom");
    let binary = windows_path(&stand.join("bin").join(STAND_EXE));
    let working = windows_path(stand);
    let desired: Vec<(&str, &str, String)> = vec![
        ("customExecutables", "size", index.to_string()),
        (
            "customExecutables",
            title_key.as_str(),
            RAYLINK_SHORTCUT_TITLE.to_string(),
        ),
        (
            "customExecutables",
            binary_key.as_str(),
            ini_value(format!("@ByteArray({binary})")),
        ),
        (
            "customExecutables",
            working_key.as_str(),
            ini_value(format!("@ByteArray({working})")),
        ),
        ("customExecutables", custom_key.as_str(), "true".to_string()),
    ];
    let text = merge_ini(&original, &desired);
    write_file(&ini_path, text.as_bytes())?;
    reporter.info(format!(
        "  [stand] added \"{RAYLINK_SHORTCUT_TITLE}\" to Mod Organizer 2"
    ));
    Ok(())
}

const LINKED_GAME_DIRS: [&str; 3] = ["bin", "gamedata", "db"];
const ENGINE_PART_DIR: &str = "Anomaly Coop - Engine";
const COOP_CORE_PART: &str = "Anomaly Coop - Core";
const COOP_GAMMA_PART: &str = "Anomaly Coop - GAMMA";
const RAYLINK_SHORTCUT_TITLE: &str = "RayLink Co-op";
const SKIPPED_BASE_ENTRIES: [&str; 6] = [
    "mods",
    "downloads",
    "logs",
    "crashDumps",
    "webcache",
    "nxmhandler.ini",
];
const COPIED_GAME_DIRS: [&str; 1] = ["appdata"];
const MO2_DIRS: [&str; 15] = [
    "dlls",
    "explorer++",
    "imageformats",
    "licenses",
    "loot",
    "platforms",
    "plugins",
    "qml",
    "resources",
    "styles",
    "stylesheets",
    "translations",
    "tutorials",
    "profiles",
    "overwrite",
];
const MO2_FILES: [&str; 11] = [
    "ModOrganizer.exe",
    "helper.exe",
    "nxmhandler.exe",
    "QtWebEngineProcess.exe",
    "uibase.dll",
    "usvfs_proxy_x64.exe",
    "usvfs_proxy_x86.exe",
    "usvfs_x64.dll",
    "usvfs_x86.dll",
    "libcrypto-3-x64.dll",
    "libssl-3-x64.dll",
];
const MO2_INI: &str = "ModOrganizer.ini";

fn mirror_file(
    from: &Path,
    to: &Path,
    use_links: bool,
    counts: &mut (usize, usize),
    reporter: &Reporter,
) -> Result<(), String> {
    reporter.checkpoint().map_err(|error| error.to_string())?;
    if to.symlink_metadata().is_ok() {
        unlink(to)?;
    }
    if use_links && std::fs::hard_link(from, to).is_ok() {
        counts.0 += 1;
    } else {
        std::fs::copy(from, to).map_err(|error| format!("{}: {error}", from.display()))?;
        counts.1 += 1;
    }
    Ok(())
}

fn mirror_dir(
    from: &Path,
    to: &Path,
    use_links: bool,
    counts: &mut (usize, usize),
    reporter: &Reporter,
) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|error| error.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_dir() {
            mirror_dir(&source, &target, use_links, counts, reporter)?;
        } else if kind.is_file() {
            mirror_file(&source, &target, use_links, counts, reporter)?;
        }
    }
    Ok(())
}

fn is_skipped_base_entry(name: &str, skip_mo2: bool) -> bool {
    name.starts_with('.')
        || SKIPPED_BASE_ENTRIES
            .iter()
            .any(|item| name.eq_ignore_ascii_case(item))
        || name.eq_ignore_ascii_case("nxmhandler.log")
        || (skip_mo2
            && (name.eq_ignore_ascii_case(MO2_INI)
                || MO2_DIRS.iter().any(|item| name.eq_ignore_ascii_case(item))
                || MO2_FILES.iter().any(|item| name.eq_ignore_ascii_case(item))))
}

fn mirror_base(
    base: &Path,
    stand: &Path,
    hard_links: bool,
    skip_mo2: bool,
    reporter: &Reporter,
) -> Result<(), String> {
    std::fs::create_dir_all(stand).map_err(|error| error.to_string())?;
    let mut counts = (0usize, 0usize);
    let mut linked = 0usize;
    for entry in std::fs::read_dir(base).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy().to_string();
        if is_skipped_base_entry(&name_text, skip_mo2) {
            continue;
        }
        let from = entry.path();
        let to = stand.join(&name);
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_dir() {
            if COPIED_GAME_DIRS
                .iter()
                .any(|dir| name_text.eq_ignore_ascii_case(dir))
            {
                if !to.exists() {
                    mirror_dir(&from, &to, false, &mut counts, reporter)?;
                }
            } else if LINKED_GAME_DIRS
                .iter()
                .any(|dir| name_text.eq_ignore_ascii_case(dir))
            {
                mirror_links(&from, &to)?;
                linked += 1;
            } else {
                mirror_dir(&from, &to, hard_links, &mut counts, reporter)?;
            }
        } else if kind.is_file() {
            mirror_file(&from, &to, hard_links, &mut counts, reporter)?;
        }
    }
    reporter.info(format!(
        "  [stand] {linked} folder(s) built from links, {} file(s) hard-linked, {} copied",
        counts.0, counts.1
    ));
    Ok(())
}

fn mirror_mo2(gamma: &Path, stand: &Path, reporter: &Reporter) -> Result<(), String> {
    let mut copied = 0usize;
    for dir in MO2_DIRS {
        let from = gamma.join(dir);
        let to = stand.join(dir);
        if from.is_dir() && !to.exists() {
            fsutil::copy_tree(&from, &to).map_err(|error| error.to_string())?;
            copied += 1;
        }
    }
    for file in MO2_FILES {
        let from = gamma.join(file);
        if from.is_file() {
            let to = stand.join(file);
            if to.symlink_metadata().is_ok() {
                unlink(&to)?;
            }
            std::fs::copy(&from, &to).map_err(|error| format!("{}: {error}", from.display()))?;
            copied += 1;
        }
    }
    let ini_source = gamma.join(MO2_INI);
    let ini_target = stand.join(MO2_INI);
    if ini_source.is_file() {
        let original_path = if ini_target.is_file() {
            &ini_target
        } else {
            &ini_source
        };
        let original = fsutil::read_text(original_path).map_err(|error| error.to_string())?;
        let text = merge_ini(
            &original,
            &[
                ("General", "gamePath", ini_value(format!("@ByteArray({})", windows_path(stand)))),
                ("Settings", "base_directory", ini_value(windows_path(stand))),
                (
                    "Settings",
                    "download_directory",
                    ini_value(windows_path(&stand.join("downloads"))),
                ),
            ],
        );
        write_file(&ini_target, text.as_bytes())?;
        copied += 1;
    }
    reporter.info(format!(
        "  [stand] Mod Organizer 2: {copied} item(s) copied, its profiles and settings are separate from the base install"
    ));
    Ok(())
}

fn build_stand(plan: &StandPlan, reporter: &Reporter) -> Result<(), String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let client = reqwest::Client::builder()
        .user_agent("stalker-launcher-rs")
        .build()
        .map_err(|error| error.to_string())?;

    reporter.info("[+] looking up the latest RayLink release");
    let (coop_tag, coop_url) = runtime.block_on(latest_asset(
        &client,
        RAYLINK_COOP_REPO,
        ".zip",
        "coop",
    ))?;
    reporter.info(format!("[+] co-op {coop_tag}"));

    reporter.checkpoint().map_err(|error| error.to_string())?;
    let (coop_name, coop_bytes) = runtime.block_on(download(&client, &coop_url, reporter))?;
    reporter.info(format!("[+] downloaded {coop_name}"));

    reporter.info(format!("[+] building stand in {}", plan.stand_dir.display()));
    mirror_base(
        &plan.base_root,
        &plan.stand_dir,
        plan.hard_links,
        plan.mo2_source.is_some(),
        reporter,
    )?;

    let mods_dir = plan.stand_dir.join(MODS_DIR_NAME);
    let linked_mods = mirror_mods(plan.mods_source.as_deref(), &mods_dir)?;
    reporter.info(format!(
        "  [stand] {linked_mods} mod(s) linked from GAMMA into mods"
    ));

    if let Some(gamma) = &plan.mo2_source {
        mirror_mo2(gamma, &plan.stand_dir, reporter)?;
    }

    install_coop_mod(&coop_bytes, COOP_CORE_PART, crate::stand_profile::CORE_MOD, &mods_dir, reporter)?;
    install_coop_mod(&coop_bytes, COOP_GAMMA_PART, crate::stand_profile::GAMMA_MOD, &mods_dir, reporter)?;

    let engine_files = extract_part(&coop_bytes, ENGINE_PART_DIR, &plan.stand_dir)?;
    reporter.info(format!(
        "  [stand] {ENGINE_PART_DIR}: {engine_files} file(s) placed into bin and gamedata of the stand"
    ));

    let downloads = plan.stand_dir.join("downloads");
    std::fs::create_dir_all(&downloads).map_err(|error| error.to_string())?;
    write_file(&downloads.join(&coop_name), &coop_bytes)?;
    reporter.info(format!(
        "  [stand] {coop_name} is in downloads. Install the Core part (and GAMMA on G.A.M.M.A.) in Mod Organizer 2 of the stand"
    ));

    if !plan.stand_dir.join("ModOrganizer.exe").is_file() {
        return Err("ModOrganizer.exe is missing after the install".to_string());
    }
    crate::stand_profile::enable_coop_mods(&plan.stand_dir, reporter)?;
    register_stand_shortcut(&plan.stand_dir, reporter)?;
    reporter.info("[*] RayLink stand is ready");
    Ok(())
}

const DEAD_AIR_FILES: [&str; 5] = [
    "1kR80emNU63PlP08tYcq9SsXoJf25zo2m",
    "1ws0gFhCJcVWtyNjfRUY0JPIi9Bj04mR-",
    "1vuo_KV05E9y3D5kUybhZKeSjtK54Xeko",
    "1Wfom0mOVYw8BbrKRQ1hVa8wA2NT2rJ-C",
    "1bugLzrW7vTlYrPpp7sc5TH1quiefzxvC",
];
const DEAD_AIR_NAMES: [&str; 5] = [
    "setup.exe",
    "setup-1.bin",
    "setup-2.bin",
    "setup-3.bin",
    "Dead Air 0.98b Bugfixes (31.05.2023).7z",
];

struct DeadAirPlan {
    config: AppConfig,
    cache_dir: PathBuf,
    game_dir: PathBuf,
}

fn deadair_game_dir(id: &str) -> PathBuf {
    instances::data_root()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("games")
        .join(id)
}

fn drive_url(id: &str) -> String {
    format!("https://drive.usercontent.google.com/download?id={id}&export=download&authuser=0&confirm=t")
}

async fn download_to(
    client: &reqwest::Client,
    url: &str,
    target: &Path,
    reporter: &Reporter,
) -> Result<(), String> {
    if target.metadata().map(|meta| meta.len() > 0).unwrap_or(false) {
        reporter.info(format!("  [dead air] cached: {}", target.display()));
        return Ok(());
    }

    let response = client
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| error.to_string())?;

    let is_html = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if is_html {
        return Err("Google Drive returned a web page instead of the file (quota or confirmation)".to_string());
    }

    let mut partial = target.as_os_str().to_owned();
    partial.push(".part");
    let partial = PathBuf::from(partial);

    let mut file = std::fs::File::create(&partial).map_err(|error| error.to_string())?;
    let total = response.content_length();
    let label = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("download")
        .to_string();
    let mut stream = response.bytes_stream();
    let mut written: u64 = 0;
    let mut last_report = std::time::Instant::now();
    reporter.progress(&label, &label, 0, total);
    while let Some(chunk) = stream.next().await {
        reporter.checkpoint_async().await.map_err(|error| error.to_string())?;
        let chunk = chunk.map_err(|error| error.to_string())?;
        file.write_all(&chunk).map_err(|error| error.to_string())?;
        written += chunk.len() as u64;
        if last_report.elapsed() >= Duration::from_millis(250) {
            reporter.progress(&label, &label, written, total);
            last_report = std::time::Instant::now();
        }
    }
    reporter.progress(&label, &label, written, total);
    reporter.task_finished(&label, None);
    drop(file);
    std::fs::rename(&partial, target).map_err(|error| error.to_string())?;
    Ok(())
}

fn installer_path(path: &Path) -> String {
    if cfg!(windows) {
        path.display().to_string()
    } else {
        format!("Z:{}", path.display().to_string().replace('/', "\\"))
    }
}

fn installer_args(setup_bytes: &[u8], game_dir: &Path) -> Result<Vec<String>, String> {
    let dir = installer_path(game_dir);
    if setup_bytes.windows(10).any(|window| window == b"Inno Setup") {
        return Ok(vec![
            "/VERYSILENT".to_string(),
            "/SUPPRESSMSGBOXES".to_string(),
            "/NORESTART".to_string(),
            "/SP-".to_string(),
            format!("/DIR={dir}"),
        ]);
    }
    if setup_bytes.windows(8).any(|window| window == b"Nullsoft") {
        return Ok(vec!["/S".to_string(), format!("/D={dir}")]);
    }
    Err("unknown installer type, run setup.exe manually into the game folder".to_string())
}

fn merge_dir(source: &Path, destination: &Path, reporter: &Reporter) -> Result<usize, String> {
    let mut updated = 0usize;
    for entry in std::fs::read_dir(source).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let target = destination.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| error.to_string())?;

        if kind.is_dir() {
            if target.is_file() {
                return Err(format!("{} is a file here, cannot merge a folder into it", target.display()));
            }
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            updated += merge_dir(&entry.path(), &target, reporter)?;
        } else if kind.is_file() {
            if target.is_dir() {
                return Err(format!("{} is a folder here, cannot replace it with a file", target.display()));
            }
            if target.exists() {
                std::fs::remove_file(&target).map_err(|error| error.to_string())?;
            }
            std::fs::copy(entry.path(), &target).map_err(|error| error.to_string())?;
            updated += 1;
        }
    }
    Ok(updated)
}

fn install_dead_air(plan: &DeadAirPlan, reporter: &Reporter) -> Result<(), String> {
    std::fs::create_dir_all(&plan.cache_dir).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&plan.game_dir).map_err(|error| error.to_string())?;

    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let client = reqwest::Client::builder()
        .user_agent("stalker-launcher-rs")
        .build()
        .map_err(|error| error.to_string())?;

    for (file_id, name) in DEAD_AIR_FILES.iter().zip(DEAD_AIR_NAMES.iter()) {
        reporter.checkpoint().map_err(|error| error.to_string())?;
        reporter.info(format!("[+] downloading {name}"));
        let target = plan.cache_dir.join(name);
        runtime.block_on(download_to(&client, &drive_url(file_id), &target, reporter))?;
    }
    drop(runtime);

    let setup = plan.cache_dir.join(DEAD_AIR_NAMES[0]);
    let setup_bytes = std::fs::read(&setup).map_err(|error| error.to_string())?;
    let args = installer_args(&setup_bytes, &plan.game_dir)?;

    reporter.info("[+] running the installer silently");
    let status = build_command(&plan.config, &setup, "deadair-setup", &args)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!("installer finished with {status}"));
    }

    let archive = plan.cache_dir.join(DEAD_AIR_NAMES[4]);
    let extract_dir = plan.cache_dir.join("fix-extract");
    if extract_dir.exists() {
        std::fs::remove_dir_all(&extract_dir).map_err(|error| error.to_string())?;
    }
    std::fs::create_dir_all(&extract_dir).map_err(|error| error.to_string())?;
    sevenz_rust2::decompress_file(&archive, &extract_dir).map_err(|error| error.to_string())?;

    let updated = merge_dir(&extract_dir, &plan.game_dir, reporter)?;
    reporter.info(format!(
        "[*] Dead Air installed and fixes applied: {updated} file(s) updated in {}",
        plan.game_dir.display()
    ));
    Ok(())
}

fn slug(text: &str, separator: char) -> String {
    let mut out = String::new();
    for ch in text.trim().chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with(separator) {
            out.push(separator);
        }
    }
    while out.ends_with(separator) {
        out.pop();
    }
    out
}

fn runner_defaults(kind: InstanceKind, name: &str) -> (String, String) {
    let name_slug = slug(name, '_');
    let prefix_dir = match kind {
        InstanceKind::Gamma if name_slug == "gamma" => "stalker_anomaly_gamma".to_string(),
        InstanceKind::Anomaly if name_slug == "anomaly" => "stalker_anomaly".to_string(),
        _ if name_slug.is_empty() => "stalker_instance".to_string(),
        _ => format!("stalker_{name_slug}"),
    };
    let umu_id = prefix_dir.replace('_', "-");
    (prefix_dir, umu_id)
}

fn kind_defaults(entry: &InstanceEntry) -> AppConfig {
    let mut config = AppConfig::default();
    let (prefix_dir, umu_id) = runner_defaults(entry.kind, &entry.name);
    if !cfg!(windows) {
        config.runner.wine_prefix = Some(instances::default_prefix_for(&prefix_dir));
    }
    config.runner.umu_id = umu_id;
    config
}

#[derive(Clone, Copy)]
enum PathKind {
    Folder,
    File,
}

fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String) {
    path_row_kind(ui, label, value, PathKind::Folder);
}

fn path_row_kind(ui: &mut egui::Ui, label: &str, value: &mut String, kind: PathKind) {
    ui.label(label);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(value).desired_width(420.0));
        if ui.button("Browse...").clicked() {
            let picked = match kind {
                PathKind::Folder => rfd::FileDialog::new().pick_folder(),
                PathKind::File => rfd::FileDialog::new().pick_file(),
            };
            if let Some(path) = picked {
                *value = path.display().to_string();
            }
        }
    });
    ui.end_row();
}

fn nav_item(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let size = egui::vec2(ui.available_width(), 38.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();

    let background = if selected {
        Color32::from_rgb(56, 48, 26)
    } else if hovered {
        Color32::from_rgb(33, 37, 30)
    } else {
        Color32::TRANSPARENT
    };
    let color = if selected {
        ACCENT
    } else if hovered {
        TEXT
    } else {
        INFO_TEXT
    };

    let painter = ui.painter();
    painter.rect_filled(rect, 8.0, background);
    if selected {
        let bar = egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(0.0, 8.0),
            egui::vec2(3.0, rect.height() - 16.0),
        );
        painter.rect_filled(bar, 2.0, ACCENT);
    }
    painter.text(
        rect.left_center() + egui::vec2(16.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(15.0),
        color,
    );

    response.clicked()
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(title)
            .size(17.0)
            .strong()
            .color(ACCENT),
    );
    ui.separator();
    ui.add_space(4.0);
}

fn instance_card(ui: &mut egui::Ui, name: &str, kind: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(CARD_SIZE, Sense::click());
    let hovered = response.hovered();

    let accent = if kind.contains("GAMMA") {
        Color32::from_rgb(214, 150, 70)
    } else if kind.contains("Custom") {
        Color32::from_rgb(120, 150, 170)
    } else {
        ACCENT
    };
    let fill = if hovered {
        Color32::from_rgb(40, 45, 36)
    } else {
        Color32::from_rgb(31, 35, 29)
    };
    let edge = if selected {
        accent
    } else {
        Color32::from_rgb(50, 56, 46)
    };

    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, fill);
    painter.rect_stroke(rect, 12.0_f32, Stroke::new(if selected { 2.0_f32 } else { 1.0_f32 }, edge));

    let strip = egui::Rect::from_min_size(
        rect.min + egui::vec2(18.0, 0.0),
        egui::vec2(rect.width() - 36.0, 3.0),
    );
    painter.rect_filled(strip, 2.0, accent);

    painter.text(
        rect.center() - egui::vec2(0.0, 10.0),
        Align2::CENTER_CENTER,
        name,
        FontId::proportional(18.0),
        TEXT,
    );
    painter.text(
        rect.center() + egui::vec2(0.0, 14.0),
        Align2::CENTER_CENTER,
        kind,
        FontId::proportional(12.0),
        accent,
    );

    response
}

pub fn run() -> eframe::Result<()> {
    let global = load_global();

    let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
    let tray_handle = match crate::tray::spawn(tray_tx) {
        Ok(handle) => Some(handle),
        Err(error) => {
            eprintln!("[!] system tray unavailable: {error}");
            None
        }
    };

    let start_hidden = global.tray.start_in_tray && tray_handle.is_some();
    let window_visible = !start_hidden;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 720.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title("STALKER Launcher")
            .with_visible(window_visible),
        ..Default::default()
    };

    eframe::run_native(
        "STALKER Launcher",
        options,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx, global.dark_mode);
            Ok(Box::new(LauncherApp::new(
                tray_handle,
                tray_rx,
                window_visible,
            )))
        }),
    )
}
