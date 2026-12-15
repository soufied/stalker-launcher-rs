

#[cfg(not(windows))]
use crate::runner::Waker;
use std::collections::{HashMap};
#[cfg(not(windows))]
use std::fs;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(not(windows))]
pub const GAME_NEEDLES: [&str; 6] = [
    "xrengine",
    "anomalydx",
    "anomalylauncher",
    "xrmpe",
    "xrplay",
    "reshade",
];
#[cfg(not(windows))]
pub const MO2_NEEDLES: [&str; 2] = ["modorganizer", "usvfs_proxy"];
#[cfg(not(windows))]
pub const RUNNER_NEEDLES: [&str; 3] = ["umu-run", "wineserver", "winedevice"];
#[cfg(not(windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProcessCategory {
    Game,
    ModOrganizer,
    RunnerWrapper,
}

#[cfg(not(windows))]
impl ProcessCategory {
    pub fn label(&self) -> &'static str {
        match self {
            ProcessCategory::Game => "Game",
            ProcessCategory::ModOrganizer => "Mod Organizer 2",
            ProcessCategory::RunnerWrapper => "Wine/Proton helper",
        }
    }

    fn classify(comm_lower: &str, basename_lower: &str) -> Option<Self> {
        let haystacks = [comm_lower, basename_lower];

        if GAME_NEEDLES
            .iter()
            .any(|needle| haystacks.iter().any(|value| value.contains(needle)))
        {
            return Some(ProcessCategory::Game);
        }

        if MO2_NEEDLES
            .iter()
            .any(|needle| haystacks.iter().any(|value| value.contains(needle)))
        {
            return Some(ProcessCategory::ModOrganizer);
        }

        if RUNNER_NEEDLES
            .iter()
            .any(|needle| haystacks.iter().any(|value| value.contains(needle)))
        {
            return Some(ProcessCategory::RunnerWrapper);
        }

        None
    }
}

#[cfg(not(windows))]
#[derive(Debug, Clone)]
pub struct AdoptedProcess {
    pub pid: u32,
    pub name: String,
    pub category: ProcessCategory,
    pub pgid: Option<u32>,
    pub memory_bytes: Option<u64>,
}

#[cfg(not(windows))]
#[derive(Debug, Default)]
pub struct ProcessRegistry {
    processes: Mutex<HashMap<u32, AdoptedProcess>>,
    steam_running: AtomicBool,
}

#[cfg(not(windows))]
pub type SharedProcessRegistry = Arc<ProcessRegistry>;

#[cfg(not(windows))]
impl ProcessRegistry {
    fn guard(&self) -> MutexGuard<'_, HashMap<u32, AdoptedProcess>> {
        match self.processes.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub fn snapshot(&self) -> Vec<AdoptedProcess> {
        let mut entries: Vec<AdoptedProcess> = self.guard().values().cloned().collect();
        entries.sort_by(|a, b| (a.category, a.pid).cmp(&(b.category, b.pid)));
        entries
    }

    pub fn count(&self) -> usize {
        self.guard().len()
    }

    fn replace(&self, processes: Vec<AdoptedProcess>, steam_running: bool) {
        let mut guard = self.guard();
        guard.clear();
        for process in processes {
            guard.insert(process.pid, process);
        }
        drop(guard);
        self.steam_running.store(steam_running, Ordering::SeqCst);
    }

    pub fn adopt_immediately(&self, pid: u32, name: String, category: ProcessCategory) {
        let mut guard = self.guard();
        guard.insert(
            pid,
            AdoptedProcess {
                pid,
                name,
                category,
                pgid: process_stat_fields(pid).map(|(pgrp, _)| pgrp),
                memory_bytes: process_memory_bytes(pid),
            },
        );
    }
}

#[cfg(target_os = "linux")]
fn process_stat_fields(pid: u32) -> Option<(u32, u64)> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = raw.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();

    let pgrp: u32 = fields.get(2).and_then(|value| value.parse().ok())?;
    let starttime: u64 = fields.get(19).and_then(|value| value.parse().ok())?;

    Some((pgrp, starttime))
}

#[cfg(not(windows))]
#[cfg(not(target_os = "linux"))]
fn process_stat_fields(_pid: u32) -> Option<(u32, u64)> {
    None
}

#[cfg(target_os = "linux")]
fn process_memory_bytes(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.trim().trim_end_matches("kB").trim().parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[cfg(not(windows))]
#[cfg(not(target_os = "linux"))]
fn process_memory_bytes(_pid: u32) -> Option<u64> {
    None
}
