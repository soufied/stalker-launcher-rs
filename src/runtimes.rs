use crate::config::{expand_path, AppConfig};
use crate::error::{LauncherError, Result};
use crate::fsutil;
use crate::report::Reporter;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::io::{BufRead, BufReader};
#[cfg(not(windows))]
use std::process::{Command, Stdio};

#[cfg(not(windows))]
pub const RUNTIME_VERBS: [&str; 5] = [
    "vcrun2022",
    "d3dcompiler_47",
    "d3dx9",
    "d3dx10",
    "d3dx11_43",
];

pub struct RuntimeFile {
    pub verb: &'static str,
    pub file: &'static str,
}

pub const RUNTIME_FILES: [RuntimeFile; 8] = [
    RuntimeFile {
        verb: "vcrun2022",
        file: "concrt140.dll",
    },
    RuntimeFile {
        verb: "vcrun2022",
        file: "msvcp140.dll",
    },
    RuntimeFile {
        verb: "vcrun2022",
        file: "vcruntime140.dll",
    },
    RuntimeFile {
        verb: "vcrun2022",
        file: "vcruntime140_1.dll",
    },
    RuntimeFile {
        verb: "d3dcompiler_47",
        file: "d3dcompiler_47.dll",
    },
    RuntimeFile {
        verb: "d3dx9",
        file: "d3dx9_43.dll",
    },
    RuntimeFile {
        verb: "d3dx10",
        file: "d3dx10_43.dll",
    },
    RuntimeFile {
        verb: "d3dx11_43",
        file: "d3dx11_43.dll",
    },
];

#[cfg(not(windows))]
pub const NATIVE_RUNTIME_OVERRIDES: &str =
    "concrt140=n,b;msvcp140=n,b;vcruntime140=n,b;vcruntime140_1=n,b";

pub fn system32(prefix: &Path) -> PathBuf {
    prefix.join("drive_c").join("windows").join("system32")
}

pub fn wine_binary(proton: &Path) -> Option<PathBuf> {
    [
        "files/bin/wine",
        "files/bin/wine64",
        "dist/bin/wine",
        "dist/bin/wine64",
    ]
    .iter()
    .map(|relative| proton.join(relative))
    .find(|path| path.is_file())
}

#[cfg(not(windows))]
fn override_key(entry: &str) -> &str {
    entry.split('=').next().unwrap_or(entry).trim()
}

#[cfg(not(windows))]
pub fn merge_required_overrides(current: &str) -> String {
    let mut entries: Vec<String> = current
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect();
    for required in NATIVE_RUNTIME_OVERRIDES.split(';') {
        let key = override_key(required);
        if !entries.iter().any(|entry| override_key(entry) == key) {
            entries.push(required.to_string());
        }
    }
    entries.join(";")
}

pub fn preflight(config: &AppConfig, executable: Option<&Path>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(path) = executable {
        if path.is_file() {
            lines.push(format!("[*] Executable found: {}", path.display()));
        } else {
            lines.push(format!("[!] Executable not found: {}", path.display()));
        }
    }
    if cfg!(windows) {
        lines.push("[*] Windows host: Wine checks are skipped".to_string());
        return lines;
    }
    lines.extend(tool_lines(config));
    lines.extend(prefix_lines(config));
    lines
}

fn tool_lines(config: &AppConfig) -> Vec<String> {
    let mut lines = Vec::new();
    let launcher = if config.runner.use_umu {
        "umu-run"
    } else {
        "wine"
    };
    if fsutil::tool_available(launcher) {
        lines.push(format!("[*] {launcher} found in PATH"));
    } else {
        lines.push(format!("[!] {launcher} not found in PATH, the game cannot start"));
    }
    if config.runner.use_gamemode && !fsutil::tool_available("gamemoderun") {
        lines.push("[-] gamemoderun not found in PATH, the game will start without GameMode".to_string());
    }
    match config.runner.proton_path.as_deref().map(expand_path) {
        None => lines.push("[-] Proton path is not set".to_string()),
        Some(proton) => match wine_binary(&proton) {
            Some(wine) => lines.push(format!("[*] Proton wine: {}", wine.display())),
            None => lines.push(format!(
                "[-] No wine binary found under Proton {}",
                proton.display()
            )),
        },
    }
    if !fsutil::tool_available("winetricks") {
        lines.push("[-] winetricks not found in PATH, Install runtimes is unavailable".to_string());
    }
    lines
}

fn prefix_lines(config: &AppConfig) -> Vec<String> {
    let Some(prefix) = config.runner.wine_prefix.as_deref().map(expand_path) else {
        return vec!["[!] Wine prefix is not set for this instance".to_string()];
    };
    if !prefix.join("drive_c").is_dir() {
        return vec![format!(
            "[!] Wine prefix is not initialized: {} (run Install runtimes to create it)",
            prefix.display()
        )];
    }
    let mut lines = vec![format!("[*] Wine prefix: {}", prefix.display())];
    let directory = system32(&prefix);
    for item in RUNTIME_FILES.iter() {
        if directory.join(item.file).is_file() {
            lines.push(format!("[*] {} present", item.file));
        } else {
            lines.push(format!(
                "[-] {} missing (winetricks {}), use Install runtimes on this instance",
                item.file, item.verb
            ));
        }
    }
    lines
}

#[cfg(not(windows))]
pub fn install(config: &AppConfig, reporter: &Reporter) -> Result<()> {
    let prefix = config
        .runner
        .wine_prefix
        .as_deref()
        .map(expand_path)
        .ok_or_else(|| LauncherError::RunnerConfig("Wine prefix is not set".to_string()))?;
    let proton = config
        .runner
        .proton_path
        .as_deref()
        .map(expand_path)
        .ok_or_else(|| LauncherError::RunnerConfig("Proton path is not set".to_string()))?;
    let wine = wine_binary(&proton).ok_or_else(|| {
        LauncherError::RunnerConfig(format!(
            "no wine binary found under Proton {}",
            proton.display()
        ))
    })?;
    if !fsutil::tool_available("winetricks") {
        return Err(LauncherError::RunnerConfig(
            "winetricks is not installed, run: sudo pacman -S winetricks".to_string(),
        ));
    }
    std::fs::create_dir_all(&prefix)?;
    reporter.info(format!(
        "[+] Installing runtimes into {}: {}",
        prefix.display(),
        RUNTIME_VERBS.join(", ")
    ));
    reporter.info(format!("[*] Wine: {}", wine.display()));

    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("exec winetricks -q \"$@\" 2>&1")
        .arg("winetricks")
        .args(RUNTIME_VERBS)
        .env("WINEPREFIX", &prefix)
        .env("WINE", &wine)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(server) = wine
        .parent()
        .map(|dir| dir.join("wineserver"))
        .filter(|path| path.is_file())
    {
        command.env("WINESERVER", server);
    }

    let mut child = command.spawn().map_err(|error| LauncherError::CommandFailed {
        command: "winetricks".to_string(),
        message: error.to_string(),
    })?;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            let line = line?;
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                reporter.info(format!("  [winetricks] {trimmed}"));
            }
        }
    }
    let status = child.wait()?;
    if status.success() {
        reporter.info("[*] Runtime libraries installed. The launch check will confirm them".to_string());
        Ok(())
    } else {
        Err(LauncherError::CommandFailed {
            command: "winetricks".to_string(),
            message: format!("exited with {status}"),
        })
    }
}

#[cfg(windows)]
pub fn install(_config: &AppConfig, _reporter: &Reporter) -> Result<()> {
    Err(LauncherError::RunnerConfig(
        "runtime installation is only available on Linux".to_string(),
    ))
}
