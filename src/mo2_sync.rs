use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const BACKUP_PREFIX: &str = "modlist.txt.sync-backup-";
const RESTORED_SUFFIX: &str = ".restored";
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub on: bool,
    pub name: String,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Diff {
    pub enable: Vec<String>,
    pub disable: Vec<String>,
    pub missing: Vec<String>,
    pub already: usize,
}

fn split_line(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim_end();
    if let Some(name) = trimmed.strip_prefix('+') {
        return Some((true, name));
    }
    trimmed.strip_prefix('-').map(|name| (false, name))
}

fn names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(split_line)
        .map(|(_, name)| name.to_string())
        .collect()
}

fn collect_entries(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(split_line)
        .filter(|(_, name)| !name.trim().is_empty())
        .map(|(on, name)| Entry {
            on,
            name: name.to_string(),
        })
        .collect()
}

pub fn parse_host_list(text: &str) -> Result<Vec<Entry>, String> {
    if text.len() > MAX_LIST_BYTES {
        return Err("the pasted list is too large, paste only the host's modlist.txt".to_string());
    }
    let entries = collect_entries(text);
    if entries.is_empty() {
        return Err(
            "no mod lines found: paste the host's modlist.txt (lines start with + or -)".to_string(),
        );
    }
    Ok(entries)
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn read_client(path: &Path) -> Result<(String, Vec<Entry>), String> {
    let text = read_text(path)?;
    let entries = collect_entries(&text);
    if entries.is_empty() {
        return Err(format!("{} has no mods", path.display()));
    }
    Ok((text, entries))
}

pub fn diff(host: &[Entry], client: &[Entry], installed: &dyn Fn(&str) -> bool) -> Diff {
    let mut wanted: HashMap<&str, bool> = HashMap::new();
    for entry in host {
        wanted.entry(entry.name.as_str()).or_insert(entry.on);
    }
    let mut out = Diff::default();
    let mut seen_client: HashSet<&str> = HashSet::new();
    for entry in client {
        if !seen_client.insert(entry.name.as_str()) {
            continue;
        }
        match wanted.get(entry.name.as_str()) {
            Some(true) if !entry.on => {
                if installed(&entry.name) {
                    out.enable.push(entry.name.clone());
                } else {
                    out.missing.push(entry.name.clone());
                }
            }
            Some(false) | None if entry.on => out.disable.push(entry.name.clone()),
            _ => out.already += 1,
        }
    }
    let mut counted: HashSet<&str> = HashSet::new();
    for entry in host {
        if entry.on
            && !seen_client.contains(entry.name.as_str())
            && counted.insert(entry.name.as_str())
        {
            out.missing.push(entry.name.clone());
        }
    }
    out
}

pub fn apply(text: &str, changes: &Diff) -> Result<String, String> {
    let enable: HashSet<&str> = changes.enable.iter().map(String::as_str).collect();
    let disable: HashSet<&str> = changes.disable.iter().map(String::as_str).collect();
    let before = names(text);
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        match split_line(line) {
            Some((_, name)) if enable.contains(name) => lines.push(format!("+{name}")),
            Some((_, name)) if disable.contains(name) => lines.push(format!("-{name}")),
            _ => lines.push(line.to_string()),
        }
    }
    let mut output = lines.join("\n");
    output.push('\n');
    if names(&output) != before {
        return Err("internal check failed: mod names or order would change, nothing was written".to_string());
    }
    Ok(output)
}

fn push_group(lines: &mut Vec<String>, title: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    lines.push(format!("{title}: {}", items.len()));
    for item in items {
        lines.push(format!("    {item}"));
    }
}

fn report(host: &[Entry], client: &[Entry], changes: &Diff) -> Vec<String> {
    let host_on = host.iter().filter(|entry| entry.on).count();
    let client_on = client.iter().filter(|entry| entry.on).count();
    let mut lines = vec![format!(
        "[*] Host list: {host_on} of {} mod(s) enabled. Your list: {client_on} of {} enabled.",
        host.len(),
        client.len()
    )];
    push_group(
        &mut lines,
        "[-] Enable on your side",
        &changes.enable,
    );
    push_group(
        &mut lines,
        "[-] Disable on your side (disabled on the host, nothing is deleted)",
        &changes.disable,
    );
    push_group(
        &mut lines,
        "[!] Enabled on the host but not available here (install it in MO2 first)",
        &changes.missing,
    );
    if changes.enable.is_empty() && changes.disable.is_empty() {
        lines.push("[*] Your enabled mods already match the host".to_string());
    }
    lines.push(format!("[*] Already matching: {}", changes.already));
    lines
}

pub fn check_sync(
    modlist: &Path,
    host_text: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let host = parse_host_list(host_text)?;
    let (_, client) = read_client(modlist)?;
    let changes = diff(&host, &client, installed);
    Ok(report(&host, &client, &changes))
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let temp = path.with_file_name("modlist.txt.tmp");
    fs::write(&temp, text).map_err(|error| format!("{}: {error}", temp.display()))?;
    fs::rename(&temp, path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(())
}

pub fn make_backup(modlist: &Path) -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let dir = modlist.parent().ok_or("the modlist has no folder")?;
    let mut counter = 0u32;
    let target = loop {
        let name = if counter == 0 {
            format!("{BACKUP_PREFIX}{stamp}")
        } else {
            format!("{BACKUP_PREFIX}{stamp}-{counter}")
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            break candidate;
        }
        counter += 1;
    };
    fs::copy(modlist, &target).map_err(|error| format!("{}: {error}", target.display()))?;
    Ok(target)
}

pub fn sync_now(
    modlist: &Path,
    host_text: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let host = parse_host_list(host_text)?;
    let (client_text, client) = read_client(modlist)?;
    let changes = diff(&host, &client, installed);
    if changes.enable.is_empty() && changes.disable.is_empty() {
        let mut lines = report(&host, &client, &changes);
        lines.push("[*] Nothing to change, no backup was made".to_string());
        return Ok(lines);
    }
    let backup = make_backup(modlist)?;
    let updated = apply(&client_text, &changes)?;
    write_atomic(modlist, &updated)?;
    let (_, after) = read_client(modlist)?;
    let remaining = diff(&host, &after, installed);
    let mut lines = report(&host, &client, &changes);
    lines.push(format!("[+] Backup of your list: {}", backup.display()));
    lines.push(format!(
        "[+] Written: {} enabled, {} disabled",
        changes.enable.len(),
        changes.disable.len()
    ));
    if remaining.enable.is_empty() && remaining.disable.is_empty() {
        lines.push("[*] Verified: enabled states now match the host".to_string());
    } else {
        lines.push("[-] Verification: some states still differ, check the list".to_string());
    }
    Ok(lines)
}

fn is_backup(path: &Path) -> bool {
    path.file_name()
        .map(|name| {
            let name = name.to_string_lossy();
            name.starts_with(BACKUP_PREFIX) && !name.ends_with(RESTORED_SUFFIX)
        })
        .unwrap_or(false)
}

pub fn revert(modlist: &Path) -> Result<PathBuf, String> {
    let dir = modlist.parent().ok_or("the modlist has no folder")?;
    let backup = fs::read_dir(dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| is_backup(path))
        .max_by_key(|path| fs::metadata(path).and_then(|meta| meta.modified()).ok())
        .ok_or("no sync backup found to restore")?;
    let text = read_text(&backup)?;
    write_atomic(modlist, &text)?;
    let file_name = backup
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let restored = backup.with_file_name(format!("{file_name}{RESTORED_SUFFIX}"));
    fs::rename(&backup, &restored).map_err(|error| format!("{}: {error}", backup.display()))?;
    Ok(backup)
}
