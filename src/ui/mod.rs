use crate::commands::{AnomalyInstall, CheckAnomaly, CommandArgs, FullInstall};
use crate::config::{expand_path, AppConfig, ProxyConfig, SpacewarSettings, TraySettings};
use serde::{Deserialize, Serialize};
use crate::instances::{self, InstanceEntry, InstanceIndex, InstanceKind};
use crate::report::{DownloadProgress, Reporter, TaskEvent};
use crate::tray::{TrayCommand, TrayHandle};
use eframe::egui::{self, Align2, Color32, FontId, Sense, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const CARD_SIZE: Vec2 = Vec2::new(160.0, 140.0);
const SIDEBAR_WIDTH: f32 = 220.0;
const LOG_CAPACITY: usize = 1000;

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
    CheckAnomaly,
}

impl JobKind {
    fn label(self) -> &'static str {
        match self {
            JobKind::InstallAnomaly => "Install Anomaly",
            JobKind::InstallGamma => "Install GAMMA",
            JobKind::CheckAnomaly => "Check Anomaly",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum LaunchTarget {
    Mo2,
    AnomalyLauncher,
    Game,
    ModdedGame,
    Stand,
}

struct Preset {
    label: &'static str,
    kind: InstanceKind,
    name: &'static str,
    derived: bool,
}

const PRESETS: [Preset; 4] = [
    Preset {
        label: "Anomaly",
        kind: InstanceKind::Anomaly,
        name: "Anomaly",
        derived: false,
    },
    Preset {
        label: "GAMMA",
        kind: InstanceKind::Gamma,
        name: "GAMMA",
        derived: false,
    },
    Preset {
        label: "Custom build",
        kind: InstanceKind::Custom,
        name: "",
        derived: false,
    },
    Preset {
        label: "GAMMA Ray-Link",
        kind: InstanceKind::Gamma,
        name: "GAMMA Ray-Link",
        derived: true,
    },
];

struct RunningJob {
    label: String,
    handle: JoinHandle<()>,
    events: Receiver<TaskEvent>,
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

#[derive(Serialize, Deserialize)]
fn default_engine_url() -> String {
    "https://github.com/stormie-labs/RayLink-Engine/releases/download/b73/AnomalyCoopDX11AVX.exe"
        .to_string()
}

fn default_coop_url() -> String {
    "https://github.com/stormie-labs/RayLink-Coop/releases/download/b73/anomaly-coop-0.73.0.zip"
        .to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RayLinkSettings {
    #[serde(default = "default_engine_url")]
    engine_url: String,
    #[serde(default = "default_coop_url")]
    coop_url: String,
    #[serde(default = "default_hard_links")]
    hard_links: bool,
}

fn default_hard_links() -> bool {
    true
}

impl Default for RayLinkSettings {
    fn default() -> Self {
        Self {
            engine_url: default_engine_url(),
            coop_url: default_coop_url(),
            hard_links: default_hard_links(),
        }
    }
}

const STAND_EXE: &str = "AnomalyCoopDX11AVX.exe";
const LINKED_DIRS: [&str; 3] = ["bin", "gamedata", "db"];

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

fn visuals_for(dark: bool) -> egui::Visuals {
    if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    }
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
    create_error: Option<String>,
    pending_delete: Option<String>,
    detail_id: Option<String>,
    form: InstanceForm,
    storage_text: String,
    running: Option<RunningJob>,
    progress: JobProgress,
    processes: Vec<TrackedProcess>,
    global: GlobalSettings,
    settings_tab: SettingsTab,
    tray: Option<TrayHandle>,
    tray_rx: Receiver<TrayCommand>,
    window_visible: bool,
    tray_count: usize,
    quitting: bool,
    steam_path_text: String,
    detected_steam: Option<PathBuf>,
    logs: Vec<String>,
}

fn push_log(logs: &mut Vec<String>, message: impl Into<String>) {
    if logs.len() >= LOG_CAPACITY {
        logs.remove(0);
    }
    logs.push(message.into());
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
    if !runner.wine_dll_overrides.trim().is_empty() {
        command.env("WINEDLLOVERRIDES", runner.wine_dll_overrides.trim());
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
            new_preset: 1,
            new_base: None,
            stand_ready: false,
            create_error: None,
            pending_delete: None,
            detail_id: None,
            form: InstanceForm::default(),
            storage_text,
            running: None,
            progress: JobProgress::default(),
            processes: Vec::new(),
            steam_path_text: path_text(&global.steam.custom_steam_path),
            detected_steam: crate::steam_identity::detect_steam_install_path(),
            global,
            settings_tab: SettingsTab::General,
            tray,
            tray_rx,
            window_visible,
            tray_count: 0,
            quitting: false,
            logs: Vec::new(),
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
        config.runner.mo2_executable = base.runner.mo2_executable;
        config.runner.launcher_executable = base.runner.launcher_executable;
        config.runner.game_executable = base.runner.game_executable;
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

    fn create_with(&mut self, name: &str, kind: InstanceKind, base: Option<String>) -> Result<(), String> {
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
        }
        self.index.active = id.clone();
        instances::save_index(&self.index).map_err(|error| error.to_string())?;

        let defaults = self.index.find(&id).map(kind_defaults).unwrap_or_default();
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
    }

    fn save_form(&mut self) {
        let Some(id) = self.detail_id.clone() else {
            return;
        };
        let config = self.apply_form(self.load_config(&id));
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

    fn launch_for(&mut self, id: &str, target: LaunchTarget) {
        let config = self.with_global(self.resolve_base(id, self.load_config(id)));
        self.spawn_target(id, config, target);
    }

    fn spawn_target(&mut self, id: &str, config: AppConfig, target: LaunchTarget) {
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
                stand_dir_for(&config, id).map(|dir| dir.join(STAND_EXE)),
                "raylink-coop",
                "RayLink co-op",
                Vec::new(),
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
            self.log(format!("[!] {label}: executable path is not set"));
            return;
        };

        let prefix = if cfg!(windows) {
            None
        } else {
            config.runner.wine_prefix.as_ref().map(|path| expand_path(path))
        };

        for message in steam_preflight(&config) {
            push_log(&mut self.logs, message);
        }
        let mut command = build_command(&config, &exe, game_id, &args);
        match command.spawn() {
            Ok(child) => {
                let pid = child.id();
                let instance_name = self
                    .index
                    .find(id)
                    .map(|entry| entry.name.clone())
                    .unwrap_or_default();
                self.processes.push(TrackedProcess {
                    instance_id: id.to_string(),
                    label: format!("{instance_name}: {label}"),
                    pid,
                    child,
                    prefix,
                });
                self.log(format!("[+] launched {label} (pid {pid})"));
            }
            Err(error) => self.log(format!("[!] could not launch {label}: {error}")),
        }
    }

    fn terminate(process: &mut TrackedProcess) -> std::io::Result<()> {
        let result = process.child.kill();
        if !cfg!(windows) {
            if let Some(prefix) = &process.prefix {
                let _ = Command::new("wineserver")
                    .arg("-k")
                    .env("WINEPREFIX", prefix)
                    .output();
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
        stand_dir_for(&config, id).is_some_and(|dir| dir.join(STAND_EXE).is_file())
    }

    fn start_stand_build(&mut self) {
        if self.running.is_some() {
            self.log("[!] another job is already running");
            return;
        }
        let Some(id) = self.detail_id.clone() else {
            return;
        };

        let config = self.resolve_base(&id, self.apply_form(self.load_config(&id)));
        let Some(base_root) = config
            .gamma_path
            .clone()
            .or_else(|| config.anomaly_path.clone())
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
            engine_url: self.global.raylink.engine_url.trim().to_string(),
            coop_url: self.global.raylink.coop_url.trim().to_string(),
            hard_links: self.global.raylink.hard_links,
        };

        let (tx, rx) = mpsc::channel::<TaskEvent>();
        let handle = thread::spawn(move || {
            let reporter = Reporter::detached(tx);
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
        let (tx, rx) = mpsc::channel::<TaskEvent>();

        let handle = thread::spawn(move || {
            let reporter = Reporter::detached(tx);
            let runtime = match tokio::runtime::Runtime::new() {
                Ok(runtime) => runtime,
                Err(error) => {
                    reporter.error(format!("[!] could not start async runtime: {error}"));
                    return;
                }
            };

            let outcome = match job {
                JobKind::InstallAnomaly => runtime.block_on(AnomalyInstall::run(&args, &reporter)),
                JobKind::InstallGamma => runtime.block_on(FullInstall::run(&args, &reporter)),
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
        });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = self.running.take() else {
            return;
        };

        let mut disconnected = false;
        loop {
            match job.events.try_recv() {
                Ok(TaskEvent::Log(entry)) => push_log(&mut self.logs, entry.message),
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
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        if disconnected || job.handle.is_finished() {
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
            ui.heading("STALKER Launcher");
            ui.label(format!("{} Instances", self.index.entries.len()));
            if !self.processes.is_empty() {
                ui.label(format!("{} running", self.processes.len()));
            }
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
            let width = ui.available_width();
            if ui
                .add_sized([width, 32.0], egui::Button::new(label).selected(selected))
                .clicked()
            {
                self.view = view;
            }
        }
    }

    fn progress_panel(&self, ctx: &egui::Context) {
        let busy = self.running.is_some();
        let has_overall = self.progress.overall.is_some();
        let has_downloads = !self.progress.downloads.is_empty();
        if !busy && !has_overall && !has_downloads {
            return;
        }

        egui::TopBottomPanel::bottom("progress").show(ctx, |ui| {
            if let Some(job) = &self.running {
                ui.label(format!("Running: {}", job.label));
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
        let base_label = self
            .index
            .find(&id)
            .and_then(|entry| entry.base.clone())
            .and_then(|base_id| self.index.find(&base_id).map(|entry| entry.name.clone()));
        let can_install = base_label.is_none();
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
                ui.strong("Paths");
                egui::Grid::new("paths")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        path_row(ui, "Anomaly folder", &mut self.form.anomaly);
                        if kind == InstanceKind::Gamma {
                            path_row(ui, "GAMMA folder", &mut self.form.gamma);
                        }
                        path_row(ui, "Download cache", &mut self.form.cache);
                    });

                ui.add_space(12.0);
                ui.strong("Executables");
                egui::Grid::new("executables")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        path_row(ui, "Mod Organizer 2 (.exe)", &mut self.form.mo2_exe);
                        path_row(ui, "Anomaly Launcher (.exe)", &mut self.form.launcher_exe);
                        path_row(ui, "Anomaly game (.exe)", &mut self.form.game_exe);
                    });
                ui.add_space(4.0);
                if ui.button("Auto-detect").clicked() {
                    detect = true;
                }

                });
                if !cfg!(windows) {
                    ui.add_space(12.0);
                    ui.strong("Wine / Proton");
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
                ui.strong("Launch");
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
                ui.strong("Running");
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
                ui.strong("Install and check");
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
                    } else if kind == InstanceKind::Gamma {
                        if ui
                            .add_enabled(!busy && can_install, egui::Button::new("Install GAMMA"))
                            .clicked()
                        {
                            start = Some(JobKind::InstallGamma);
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
                ui.weak("Progress and output are shown at the bottom and in Logs.");
                ui.add_space(16.0);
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
        if build_stand {
            self.start_stand_build();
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
            ui.ctx().set_visuals(visuals_for(self.global.dark_mode));
        }

        ui.add_space(12.0);
        ui.label("Folder for instance settings files");
        let mut apply = false;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.storage_text).desired_width(420.0));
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

    fn proxy_tab(&mut self, ui: &mut egui::Ui) {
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
        ui.label("Direct download links of the engine and the co-op build. Update them when a new build is out.");
        ui.add_space(8.0);
        egui::Grid::new("raylink")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Engine (.exe)");
                ui.add(egui::TextEdit::singleline(&mut self.global.raylink.engine_url).desired_width(480.0));
                ui.end_row();
                ui.label("Co-op (.zip)");
                ui.add(egui::TextEdit::singleline(&mut self.global.raylink.coop_url).desired_width(480.0));
                ui.end_row();
            });
        ui.add_space(12.0);
        ui.checkbox(&mut self.global.raylink.hard_links, "Use hard links for the game folders");
        ui.weak("On (recommended): bin, gamedata and db are shared with the base GAMMA install through");
        ui.weak("hard links. The stand takes almost no extra disk space, but it must be on the same drive,");
        ui.weak("and if the game writes into these folders, the base GAMMA changes too.");
        ui.add_space(4.0);
        ui.weak("Off: every file is copied. The stand is fully independent from the base GAMMA,");
        ui.weak("but it takes as much disk space as the whole GAMMA install.");
        ui.add_space(4.0);
        ui.weak("Rebuild the stand after changing this option.");
    }

    fn tray_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.global.tray.start_in_tray, "Start hidden in the tray");
        ui.checkbox(
            &mut self.global.tray.minimize_to_tray,
            "Minimize to the tray instead of the taskbar",
        );
        ui.add_space(8.0);
        ui.weak("The tray icon is not connected to the window yet. These values are stored for later.");
    }

    fn logs_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.heading("Logs");
            if ui.button("Clear").clicked() {
                self.logs.clear();
            }
        });
        ui.separator();

        if self.logs.is_empty() {
            ui.label("No log entries yet.");
            return;
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.logs {
                    ui.monospace(line.as_str());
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
                match self.create_with(&name, preset.kind, base) {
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
        self.poll_tray(ctx);

        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if close_requested
            && !self.quitting
            && self.global.tray.minimize_to_tray
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.window_visible = false;
        }

        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(SIDEBAR_WIDTH)
            .show(ctx, |ui| self.sidebar(ui));

        self.progress_panel(ctx);

        let view = self.view;
        egui::CentralPanel::default().show(ctx, |ui| match view {
            View::Instances => self.instances_view(ui),
            View::Instance => self.instance_view(ui),
            View::GlobalSettings => self.settings_view(ui),
            View::Logs => self.logs_view(ui),
        });

        self.create_window(ctx);
        self.delete_window(ctx);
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
    engine_url: String,
    coop_url: String,
    hard_links: bool,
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

async fn download(client: &reqwest::Client, url: &str) -> Result<(String, Vec<u8>), String> {
    let name = url
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("download")
        .to_string();
    let bytes = client
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("{name}: {error}"))?
        .bytes()
        .await
        .map_err(|error| format!("{name}: {error}"))?;
    Ok((name, bytes.to_vec()))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        std::fs::remove_file(path).map_err(|error| error.to_string())?;
    }
    std::fs::write(path, bytes).map_err(|error| error.to_string())
}

fn extract_zip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|error| error.to_string())?;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| error.to_string())?;
        let Some(relative) = file.enclosed_name() else {
            continue;
        };
        let target = dest.join(relative);
        if file.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut data = Vec::new();
        std::io::copy(&mut file, &mut data).map_err(|error| error.to_string())?;
        write_file(&target, &data)?;
    }
    Ok(())
}

fn mirror_base(
    base: &Path,
    stand: &Path,
    hard_links: bool,
    reporter: &Reporter,
) -> Result<(), String> {
    std::fs::create_dir_all(stand).map_err(|error| error.to_string())?;
    let mut linked = 0usize;
    let mut copied = 0usize;

    for entry in walkdir::WalkDir::new(base).min_depth(1) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                reporter.warn(format!("  [stand] skipped: {error}"));
                continue;
            }
        };
        let Ok(relative) = entry.path().strip_prefix(base) else {
            continue;
        };
        let target = stand.join(relative);

        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }

        if target.exists() {
            std::fs::remove_file(&target).map_err(|error| error.to_string())?;
        }

        let shared = relative
            .components()
            .next()
            .and_then(|first| first.as_os_str().to_str())
            .is_some_and(|first| LINKED_DIRS.iter().any(|dir| dir.eq_ignore_ascii_case(first)));

        if shared && hard_links && std::fs::hard_link(entry.path(), &target).is_ok() {
            linked += 1;
        } else {
            std::fs::copy(entry.path(), &target).map_err(|error| error.to_string())?;
            copied += 1;
        }
    }

    reporter.info(format!("  [stand] {linked} file(s) linked, {copied} copied"));
    Ok(())
}

fn build_stand(plan: &StandPlan, reporter: &Reporter) -> Result<(), String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let client = reqwest::Client::builder()
        .user_agent("stalker-launcher-rs")
        .build()
        .map_err(|error| error.to_string())?;

    reporter.info("[+] downloading the engine");
    let (engine_name, engine_bytes) = runtime.block_on(download(&client, &plan.engine_url))?;
    reporter.info("[+] downloading the co-op build");
    let (coop_name, coop_bytes) = runtime.block_on(download(&client, &plan.coop_url))?;
    reporter.info(format!("[+] downloaded {engine_name} and {coop_name}"));

    reporter.info(format!("[+] building stand in {}", plan.stand_dir.display()));
    mirror_base(&plan.base_root, &plan.stand_dir, plan.hard_links, reporter)?;

    if engine_name.to_ascii_lowercase().ends_with(".zip") {
        extract_zip(&engine_bytes, &plan.stand_dir)?;
    } else {
        write_file(&plan.stand_dir.join(STAND_EXE), &engine_bytes)?;
    }
    extract_zip(&coop_bytes, &plan.stand_dir)?;

    if !plan.stand_dir.join(STAND_EXE).is_file() {
        return Err(format!("{STAND_EXE} is missing after the install"));
    }
    reporter.info("[*] RayLink stand is ready");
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

fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(480.0));
    ui.end_row();
}

fn instance_card(ui: &mut egui::Ui, name: &str, kind: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(CARD_SIZE, Sense::click());
    let style = ui.style().clone();
    let visuals = style.interact(&response);

    let (stroke_width, stroke_color) = if selected {
        (4.0_f32, ui.visuals().selection.stroke.color)
    } else {
        (2.0_f32, visuals.fg_stroke.color)
    };

    let painter = ui.painter();
    painter.rect(
        rect,
        6.0,
        visuals.weak_bg_fill,
        Stroke::new(stroke_width, stroke_color),
    );
    painter.text(
        rect.center() - Vec2::new(0.0, 12.0),
        Align2::CENTER_CENTER,
        name,
        FontId::proportional(18.0),
        visuals.fg_stroke.color,
    );
    painter.text(
        rect.center() + Vec2::new(0.0, 14.0),
        Align2::CENTER_CENTER,
        kind,
        FontId::proportional(13.0),
        ui.visuals().weak_text_color(),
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
            cc.egui_ctx.set_visuals(visuals_for(global.dark_mode));
            Ok(Box::new(LauncherApp::new(
                tray_handle,
                tray_rx,
                window_visible,
            )))
        }),
    )
}
