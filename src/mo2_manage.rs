use crate::commands::maintenance::{ini_value, merge_ini, windows_path};
use crate::stand_profile::{CORE_MOD, DISABLED_IN_COOP, ENGINE_MOD, GAMMA_MOD};
use std::fs;
use std::path::{Path, PathBuf};

pub struct Check {
    pub lines: Vec<String>,
    pub blocking: bool,
}

fn decode(value: &str) -> String {
    let trimmed = value.trim();
    let inner = trimmed
        .strip_prefix("@ByteArray(")
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or(trimmed);
    inner.trim().trim_matches('"').to_string()
}

fn normalize_path(text: &str) -> String {
    decode(text)
        .replace("\\\\", "\\")
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn ini_get(ini: &str, section: &str, key: &str) -> Option<String> {
    let header = format!("[{section}]");
    let mut in_section = false;
    for raw in ini.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line.eq_ignore_ascii_case(&header);
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case(key) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub fn shortcut_titles(ini: &str) -> Vec<String> {
    let mut titles: Vec<String> = Vec::new();
    let mut in_section = false;
    for raw in ini.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line.eq_ignore_ascii_case("[customExecutables]");
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim().to_ascii_lowercase().ends_with("\\title") {
                let title = decode(value);
                if !title.is_empty() && !titles.contains(&title) {
                    titles.push(title);
                }
            }
        }
    }
    titles
}

fn active_modlist(root: &Path, ini: &str) -> Option<PathBuf> {
    let profile = crate::mo2::parse_selected_profile(ini)?;
    let path = root.join("profiles").join(profile).join("modlist.txt");
    path.is_file().then_some(path)
}

pub fn modlist_lines(text: &str, expect_coop: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let mut enabled = 0usize;
    let mut position = 0usize;
    let mut gamma: Option<(usize, bool)> = None;
    let mut core: Option<(usize, bool)> = None;
    let mut engine_on = false;
    let mut wrongly_on: Vec<String> = Vec::new();
    for line in text.lines() {
        let (on, name) = match line.chars().next() {
            Some('+') => (true, &line[1..]),
            Some('-') => (false, &line[1..]),
            _ => continue,
        };
        if on {
            enabled += 1;
        }
        if name == GAMMA_MOD {
            gamma = Some((position, on));
        }
        if name == CORE_MOD {
            core = Some((position, on));
        }
        if name == ENGINE_MOD && on {
            engine_on = true;
        }
        if on && DISABLED_IN_COOP.contains(&name) {
            wrongly_on.push(name.to_string());
        }
        position += 1;
    }
    lines.push(format!("[*] {enabled} mod(s) enabled in the profile"));
    if expect_coop {
        match core {
            Some((_, true)) => lines.push("[*] Anomaly Coop - Core is enabled".to_string()),
            Some((_, false)) => lines.push("[-] Anomaly Coop - Core is disabled in the profile".to_string()),
            None => lines.push("[-] Anomaly Coop - Core is not in the profile".to_string()),
        }
        match gamma {
            Some((_, true)) => lines.push("[*] Anomaly Coop - Gamma is enabled".to_string()),
            Some((_, false)) => lines.push("[-] Anomaly Coop - Gamma is disabled in the profile".to_string()),
            None => lines.push("[-] Anomaly Coop - Gamma is not in the profile".to_string()),
        }
        if let (Some((gamma_at, true)), Some((core_at, true))) = (gamma, core) {
            if gamma_at > core_at {
                lines.push(
                    "[-] Core is above Gamma: Gamma must be the highest priority (first line of modlist.txt, bottom row in MO2)"
                        .to_string(),
                );
            }
        }
        if engine_on {
            lines.push(
                "[-] Anomaly Coop - Engine is enabled: the launcher already places its files into the stand, disable it"
                    .to_string(),
            );
        }
        for name in wrongly_on {
            lines.push(format!("[-] \"{name}\" is enabled, co-op needs it off"));
        }
    }
    lines
}

pub fn mo2_processes() -> Vec<String> {
    #[cfg(unix)]
    {
        let Ok(entries) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for entry in entries.filter_map(|entry| entry.ok()) {
            let pid = entry.file_name().to_string_lossy().to_string();
            if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let args: Vec<String> = raw
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).to_string())
                .collect();
            let is_mo2 = args.iter().any(|arg| {
                arg.replace('\\', "/")
                    .rsplit('/')
                    .next()
                    .map(|file| file.eq_ignore_ascii_case("ModOrganizer.exe"))
                    .unwrap_or(false)
            });
            if is_mo2 {
                let command: String = args.join(" ").chars().take(160).collect();
                found.push(format!("pid {pid}: {command}"));
            }
        }
        found
    }
    #[cfg(not(unix))]
    {
        Vec::new()
    }
}

pub fn mo2_running() -> bool {
    !mo2_processes().is_empty()
}

pub fn preflight(exe: &Path, game: &Path, shortcut: Option<&str>, expect_coop: bool) -> Check {
    let mut lines = Vec::new();
    let mut blocking = false;
    if !exe.is_file() {
        lines.push(format!("[!] Mod Organizer 2 not found: {}", exe.display()));
        return Check {
            lines,
            blocking: true,
        };
    }
    let root = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let ini_file = root.join("ModOrganizer.ini");
    let ini = match fs::read_to_string(&ini_file) {
        Ok(text) => text,
        Err(error) => {
            lines.push(format!("[!] Cannot read {}: {error}", ini_file.display()));
            return Check {
                lines,
                blocking: true,
            };
        }
    };

    let root_win = normalize_path(&windows_path(&root));
    let game_win = normalize_path(&windows_path(game));
    match ini_get(&ini, "Settings", "base_directory") {
        Some(value) if normalize_path(&value) == root_win => {
            lines.push("[*] base_directory matches the instance folder".to_string());
        }
        Some(value) => lines.push(format!(
            "[-] base_directory is {}, expected {} (press Fix MO2 paths)",
            decode(&value),
            windows_path(&root)
        )),
        None => lines.push("[-] base_directory is not set in ModOrganizer.ini (press Fix MO2 paths)".to_string()),
    }
    match ini_get(&ini, "General", "gamePath") {
        Some(value) if normalize_path(&value) == game_win || normalize_path(&value) == root_win => {
            lines.push("[*] gamePath matches the game folder".to_string());
        }
        Some(value) => lines.push(format!(
            "[-] gamePath is {}, expected {} (press Fix MO2 paths)",
            decode(&value),
            windows_path(game)
        )),
        None => lines.push("[-] gamePath is not set in ModOrganizer.ini (press Fix MO2 paths)".to_string()),
    }

    let titles = shortcut_titles(&ini);
    if let Some(title) = shortcut {
        if titles.iter().any(|known| known == title) {
            lines.push(format!("[*] shortcut \"{title}\" is configured"));
        } else {
            blocking = true;
            lines.push(format!(
                "[!] shortcut \"{title}\" is not configured in Mod Organizer 2, it would start nothing"
            ));
        }
    }

    match active_modlist(&root, &ini) {
        Some(path) => match fs::read_to_string(&path) {
            Ok(text) => lines.extend(modlist_lines(&text, expect_coop)),
            Err(error) => lines.push(format!("[-] Cannot read {}: {error}", path.display())),
        },
        None => lines.push("[-] No active profile with modlist.txt was found".to_string()),
    }

    let processes = mo2_processes();
    if !processes.is_empty() {
        lines.push("[-] Mod Organizer 2 process(es) found, close MO2 or stop the stale Wine process:".to_string());
        for process in processes {
            lines.push(format!("    {process}"));
        }
    }
    Check { lines, blocking }
}

pub fn fix_paths(root: &Path, game: &Path) -> Result<(), String> {
    let ini_file = root.join("ModOrganizer.ini");
    let original = fs::read_to_string(&ini_file).map_err(|error| format!("{}: {error}", ini_file.display()))?;
    let text = merge_ini(
        &original,
        &[
            (
                "General",
                "gamePath",
                ini_value(format!("@ByteArray({})", windows_path(game))),
            ),
            ("Settings", "base_directory", ini_value(windows_path(root))),
            (
                "Settings",
                "download_directory",
                ini_value(windows_path(&root.join("downloads"))),
            ),
        ],
    );
    let backup = ini_file.with_extension("ini.bak");
    fs::copy(&ini_file, &backup).map_err(|error| format!("{}: {error}", backup.display()))?;
    fs::write(&ini_file, text).map_err(|error| format!("{}: {error}", ini_file.display()))?;
    Ok(())
}
