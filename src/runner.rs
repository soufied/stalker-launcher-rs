use crate::config::{expand_path, AppConfig};
use crate::error::{LauncherError, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

const PAUSE_POLL_INTERVAL: Duration = Duration::from_millis(80);
const WINE_DRIVE: &str = "Z:";




#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlState {
    Idle,
    Running,
    Paused,
    Cancelling,
}

impl ControlState {
    pub fn label(&self) -> &'static str {
        match self {
            ControlState::Idle => "Idle",
            ControlState::Running => "Running",
            ControlState::Paused => "Paused by User",
            ControlState::Cancelling => "Cancelling",
        }
    }

}

#[derive(Debug)]
pub struct JobControl {
    running: AtomicBool,
    paused: AtomicBool,
    cancelled: AtomicBool,
    gate: Mutex<bool>,
    resumed: Condvar,
}

pub type JobHandle = Arc<JobControl>;

impl Default for JobControl {
    fn default() -> Self {
        Self {
            running: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            gate: Mutex::new(false),
            resumed: Condvar::new(),
        }
    }
}

impl JobControl {
    pub fn idle() -> JobHandle {
        Arc::new(Self::default())
    }

    pub fn running() -> JobHandle {
        let control = Self::default();
        control.running.store(true, Ordering::SeqCst);
        Arc::new(control)
    }

    fn gate(&self) -> MutexGuard<'_, bool> {
        match self.gate.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub fn state(&self) -> ControlState {
        if !self.running.load(Ordering::SeqCst) {
            return ControlState::Idle;
        }
        if self.cancelled.load(Ordering::SeqCst) {
            return ControlState::Cancelling;
        }
        if self.paused.load(Ordering::SeqCst) {
            return ControlState::Paused;
        }
        ControlState::Running
    }

    pub fn pause(&self) {
        if self.cancelled.load(Ordering::SeqCst) || !self.running.load(Ordering::SeqCst) {
            return;
        }
        let mut gate = self.gate();
        *gate = true;
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        {
            let mut gate = self.gate();
            *gate = false;
            self.paused.store(false, Ordering::SeqCst);
        }
        self.resumed.notify_all();
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        {
            let mut gate = self.gate();
            *gate = false;
            self.paused.store(false, Ordering::SeqCst);
        }
        self.resumed.notify_all();
    }


    #[cfg(test)]
    pub fn finish(&self) {
        self.running.store(false, Ordering::SeqCst);
        {
            let mut gate = self.gate();
            *gate = false;
            self.paused.store(false, Ordering::SeqCst);
        }
        self.resumed.notify_all();
    }

    pub fn checkpoint(&self) -> Result<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(LauncherError::Cancelled);
        }
        let mut gate = self.gate();
        while *gate && !self.cancelled.load(Ordering::SeqCst) {
            gate = match self.resumed.wait(gate) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
        drop(gate);
        if self.cancelled.load(Ordering::SeqCst) {
            Err(LauncherError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub async fn checkpoint_async(&self) -> Result<()> {
        loop {
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(LauncherError::Cancelled);
            }
            if !self.paused.load(Ordering::SeqCst) {
                return Ok(());
            }
            tokio::time::sleep(PAUSE_POLL_INTERVAL).await;
        }
    }

    pub async fn sleep_for(&self, duration: Duration) -> Result<()> {
        let mut remaining = duration;
        while !remaining.is_zero() {
            self.checkpoint_async().await?;
            let slice = remaining.min(PAUSE_POLL_INTERVAL);
            tokio::time::sleep(slice).await;
            remaining = remaining.saturating_sub(slice);
        }
        self.checkpoint_async().await
    }
}

fn normalized_wine_body(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    }
}

pub fn linux_to_wine_path(path: &Path) -> String {
    format!("{WINE_DRIVE}{}", normalized_wine_body(path))
}

pub fn escape_ini_backslashes(value: &str) -> String {
    value.replace('\\', "\\\\")
}

pub fn wine_path_body(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let inner = match trimmed.strip_prefix("@ByteArray(") {
        Some(rest) => rest.strip_suffix(')')?,
        None => trimmed,
    };
    let mut characters = inner.char_indices();
    let (_, drive) = characters.next()?;
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let (colon_index, colon) = characters.next()?;
    if colon != ':' {
        return None;
    }
    Some(&inner[colon_index + 1..])
}

pub fn wine_path_needs_repair(value: &str) -> bool {
    match wine_path_body(value) {
        Some(body) => !body.starts_with('/') && !body.starts_with("\\\\"),
        None => false,
    }
}

pub fn repaired_wine_path(value: &str, expected: &Path) -> Option<String> {
    if !wine_path_needs_repair(value) {
        return None;
    }
    let repaired = linux_to_wine_path(expected);
    if value.trim().starts_with("@ByteArray(") {
        Some(format!("@ByteArray({repaired})"))
    } else {
        Some(repaired)
    }
}






#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchTarget {
    ModOrganizer,
    Launcher,
    Game,
}

impl LaunchTarget {

    pub fn label(&self) -> &'static str {
        match self {
            LaunchTarget::ModOrganizer => "Mod Organizer 2",
            LaunchTarget::Launcher => "Anomaly Launcher",
            LaunchTarget::Game => "Anomaly",
        }
    }

    pub fn executable_target(&self) -> LaunchTarget {
        match self {
            other => *other,
        }
    }
}

fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|candidate| candidate.is_file())
        .cloned()
}

fn resolve_executable(config: &AppConfig, target: LaunchTarget) -> Result<PathBuf> {
    let target = target.executable_target();
    let configured = match target {
        LaunchTarget::ModOrganizer => config.runner.mo2_executable.as_deref(),
        LaunchTarget::Launcher => config.runner.launcher_executable.as_deref(),
        LaunchTarget::Game => config.runner.game_executable.as_deref(),
    };
    if let Some(path) = configured.map(expand_path) {
        if path.is_file() {
            return Ok(path);
        }
        return Err(LauncherError::RunnerConfig(format!(
            "the configured executable for {} does not exist: {}",
            target.label(),
            path.display()
        )));
    }
    let gamma = config.expanded_gamma_dir();
    let anomaly = config.expanded_anomaly_dir();
    let candidates = match target {
        LaunchTarget::ModOrganizer => match gamma {
            Some(gamma) => vec![
                gamma.join("ModOrganizer.exe"),
                gamma.join("Mod Organizer.exe"),
            ],
            None => Vec::new(),
        },
        LaunchTarget::Launcher => match anomaly {
            Some(anomaly) => vec![
                anomaly.join("AnomalyLauncher.exe"),
                anomaly.join("Anomaly Launcher.exe"),
                anomaly.join("bin").join("AnomalyLauncher.exe"),
            ],
            None => Vec::new(),
        },
        LaunchTarget::Game => match anomaly {
            Some(anomaly) => vec![
                anomaly.join("bin").join("AnomalyDX11AVX.exe"),
                anomaly.join("bin").join("AnomalyDX11.exe"),
                anomaly.join("bin").join("AnomalyDX10AVX.exe"),
                anomaly.join("bin").join("AnomalyDX9AVX.exe"),
            ],
            None => Vec::new(),
        },
    };
    if candidates.is_empty() {
        return Err(LauncherError::RunnerConfig(format!(
            "no directory is configured to locate {}",
            target.label()
        )));
    }
    first_existing(&candidates).ok_or_else(|| {
        LauncherError::RunnerConfig(format!(
            "could not find an executable for {}, set one explicitly in the runner settings",
            target.label()
        ))
    })
}

pub fn resolve_status(config: &AppConfig, target: LaunchTarget) -> Option<PathBuf> {
    resolve_executable(config, target).ok()
}





pub fn resolved_executable_directories(config: &AppConfig) -> Vec<PathBuf> {
    [
        LaunchTarget::ModOrganizer,
        LaunchTarget::Launcher,
        LaunchTarget::Game,
    ]
    .into_iter()
    .filter_map(|target| resolve_status(config, target))
    .filter_map(|executable| executable.parent().map(Path::to_path_buf))
    .collect()
}
















#[cfg(test)]
mod tests {
    use super::*;



    #[test]
    fn absolute_paths_become_forward_slash_drive_paths() {
        assert_eq!(
            linux_to_wine_path(Path::new(
                "/mnt/yo/Games/STALKER_Gamma/S.T.A.L.K.E.R. - Gamma"
            )),
            "Z:/mnt/yo/Games/STALKER_Gamma/S.T.A.L.K.E.R. - Gamma"
        );
    }

    #[test]
    fn corrupted_and_single_escaped_paths_are_detected() {
        assert!(wine_path_needs_repair("Z:ntoamesTALKER_Gamma"));
        assert!(wine_path_needs_repair("@ByteArray(Z:\\mnt\\yo)"));
        assert!(!wine_path_needs_repair("Z:/mnt/yo/Games"));
        assert!(!wine_path_needs_repair("Z:\\\\mnt\\\\yo"));
        assert!(!wine_path_needs_repair("%BASE_DIR%/mods"));
        assert!(!wine_path_needs_repair("Stalker Anomaly"));
    }

    #[test]
    fn repairs_keep_the_byte_array_wrapper() {
        let repaired = repaired_wine_path("@ByteArray(Z:ntoames)", Path::new("/mnt/yo/Games"));
        assert_eq!(repaired.as_deref(), Some("@ByteArray(Z:/mnt/yo/Games)"));
        assert!(repaired_wine_path("Z:/mnt/yo", Path::new("/mnt/yo")).is_none());
    }

    #[test]
    fn escaping_doubles_every_backslash() {
        assert_eq!(escape_ini_backslashes("Z:\\mnt\\yo"), "Z:\\\\mnt\\\\yo");
    }

    #[test]
    fn a_fresh_control_is_idle_then_tracks_pause_and_cancel() {
        let control = JobControl::running();
        assert_eq!(control.state(), ControlState::Running);
        control.pause();
        assert_eq!(control.state(), ControlState::Paused);
        control.resume();
        assert_eq!(control.state(), ControlState::Running);
        assert!(control.checkpoint().is_ok());
        control.cancel();
        assert_eq!(control.state(), ControlState::Cancelling);
        assert!(control.checkpoint().is_err());
        control.finish();
        assert_eq!(control.state(), ControlState::Idle);
    }

    #[test]
    fn an_idle_control_never_pauses() {
        let control = JobControl::idle();
        control.pause();
        assert_eq!(control.state(), ControlState::Idle);
        assert!(control.checkpoint().is_ok());
    }










    #[test]
    fn shortcut_title_defaults_and_falls_back_when_blank() {
        let mut config = AppConfig::default();
        assert_eq!(
            config.runner.effective_mo2_shortcut_title(),
            "Anomaly (DX11-AVX)"
        );
        config.runner.mo2_shortcut_title = "   ".to_string();
        assert_eq!(
            config.runner.effective_mo2_shortcut_title(),
            "Anomaly (DX11-AVX)"
        );
        config.runner.mo2_shortcut_title = "  My Shortcut  ".to_string();
        assert_eq!(config.runner.effective_mo2_shortcut_title(), "My Shortcut");
    }





}
