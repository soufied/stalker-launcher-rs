
use crate::commands::CommandArgs;
use crate::config::{AppConfig, DOWNLOADS_DIR_NAME, MODPACK_DIR_NAME, MODS_DIR_NAME};
use crate::error::{Result};
use crate::fsutil::{self};

use crate::report::{Reporter};
use crate::runner::{
    escape_ini_backslashes, linux_to_wine_path, repaired_wine_path, wine_path_needs_repair,
};

use std::fs;
use std::path::{Path, PathBuf};

const TEMP_PREFIXES: [&str; 2] = ["gamma-launcher-", "gamma_launcher-"];
const INCOMPLETE_SUFFIXES: [&str; 5] = [".part", ".tmp", ".temp", ".crdownload", ".download"];
const ARCHIVE_SUFFIXES: [&str; 3] = [".zip", ".7z", ".rar"];
const INI_FILE_NAME: &str = "ModOrganizer.ini";
const INI_BACKUP_NAME: &str = "ModOrganizer.ini.bak";

#[derive(Debug, Clone, Copy, Default)]
pub struct SpaceEstimate {
    pub downloads: u64,
    pub incomplete: u64,
    pub temp_cache: u64,
}

fn has_suffix(path: &Path, suffixes: &[&str]) -> bool {
    let name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => name.to_lowercase(),
        None => return false,
    };

    suffixes.iter().any(|suffix| name.ends_with(suffix))
}

fn has_temp_prefix(name: &str) -> bool {
    TEMP_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

pub(crate) fn windows_path(path: &Path) -> String {
    linux_to_wine_path(path)
}

pub(crate) fn ini_value(value: String) -> String {
    escape_ini_backslashes(&value)
}

fn ini_path_target(section: &str, key: &str, anomaly: &Path, gamma: &Path) -> Option<PathBuf> {
    if section.eq_ignore_ascii_case("General") && key.eq_ignore_ascii_case("gamePath") {
        return Some(anomaly.to_path_buf());
    }

    if section.eq_ignore_ascii_case("Settings") && key.eq_ignore_ascii_case("base_directory") {
        return Some(gamma.to_path_buf());
    }

    None
}

fn repair_ini_text(original: &str, anomaly: &Path, gamma: &Path) -> (String, Vec<String>) {
    let mut output: Vec<String> = Vec::new();
    let mut repairs: Vec<String> = Vec::new();
    let mut section = String::new();

    for line in original.lines() {
        let trimmed = line.trim();

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].to_string();
            output.push(line.to_string());
            continue;
        }

        let key = match ini_key(line) {
            Some(key) => key.to_string(),
            None => {
                output.push(line.to_string());
                continue;
            }
        };

        let value = match trimmed.split_once('=') {
            Some((_, value)) => value.trim().to_string(),
            None => {
                output.push(line.to_string());
                continue;
            }
        };

        let expected = match ini_path_target(&section, &key, anomaly, gamma) {
            Some(expected) => expected,
            None => {
                output.push(line.to_string());
                continue;
            }
        };

        if !wine_path_needs_repair(&value) {
            output.push(line.to_string());
            continue;
        }

        match repaired_wine_path(&value, &expected) {
            Some(fixed) => {
                repairs.push(format!("[{section}] {key}: {value} -> {fixed}"));
                output.push(format!("{key}={fixed}"));
            }
            None => output.push(line.to_string()),
        }
    }

    let mut text = output.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }

    (text, repairs)
}

pub fn sanitize_mod_organizer_ini(args: &CommandArgs, reporter: &Reporter) -> Result<usize> {
    let gamma = args.gamma_dir()?;
    let anomaly = args.anomaly_dir()?;
    let target = gamma.join(INI_FILE_NAME);

    if !target.is_file() {
        return Ok(0);
    }

    let original = fs::read_to_string(&target)?;
    let (repaired, changes) = repair_ini_text(&original, &anomaly, &gamma);

    if changes.is_empty() {
        return Ok(0);
    }

    reporter.warn(format!(
        "[!] {} corrupted Wine path(s) detected in {}",
        changes.len(),
        target.display()
    ));

    let backup = gamma.join(INI_BACKUP_NAME);
    fs::copy(&target, &backup)?;
    reporter.info(format!("[*] Previous file saved as {}", backup.display()));

    fsutil::prepare_file_target(&target)?;
    fs::write(&target, repaired)?;

    for change in &changes {
        reporter.info(format!("  - repaired {change}"));
    }

    reporter.info(
        "[+] Every repaired path now uses forward slashes, which Qt QSettings never treats as escape sequences",
    );

    Ok(changes.len())
}

fn ini_key(line: &str) -> Option<&str> {
    let trimmed = line.trim();

    if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
        return None;
    }

    trimmed.split_once('=').map(|(key, _)| key.trim())
}

fn flush_pending(
    section: &str,
    desired: &[(&str, &str, String)],
    applied: &mut [bool],
    output: &mut Vec<String>,
) {
    if section.is_empty() {
        return;
    }

    let mut pending: Vec<String> = Vec::new();

    for (index, (wanted_section, key, value)) in desired.iter().enumerate() {
        if applied[index] || !wanted_section.eq_ignore_ascii_case(section) {
            continue;
        }
        applied[index] = true;
        pending.push(format!("{key}={value}"));
    }

    if pending.is_empty() {
        return;
    }

    while output
        .last()
        .map(|line| line.trim().is_empty())
        .unwrap_or(false)
    {
        output.pop();
    }

    output.extend(pending);
    output.push(String::new());
}

pub(crate) fn merge_ini(original: &str, desired: &[(&str, &str, String)]) -> String {
    let mut applied = vec![false; desired.len()];
    let mut output: Vec<String> = Vec::new();
    let mut section = String::new();

    for line in original.lines() {
        let trimmed = line.trim();

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            flush_pending(&section, desired, &mut applied, &mut output);
            section = trimmed[1..trimmed.len() - 1].to_string();
            output.push(line.to_string());
            continue;
        }

        let key = match ini_key(line) {
            Some(key) => key,
            None => {
                output.push(line.to_string());
                continue;
            }
        };

        let position = desired.iter().position(|(wanted_section, wanted_key, _)| {
            wanted_section.eq_ignore_ascii_case(&section) && wanted_key.eq_ignore_ascii_case(key)
        });

        match position {
            Some(index) if !applied[index] => {
                applied[index] = true;
                output.push(format!("{}={}", desired[index].1, desired[index].2));
            }
            Some(_) => {}
            None => output.push(line.to_string()),
        }
    }

    flush_pending(&section, desired, &mut applied, &mut output);

    for index in 0..desired.len() {
        if applied[index] {
            continue;
        }

        let missing_section = desired[index].0;

        if !output.is_empty() {
            output.push(String::new());
        }

        output.push(format!("[{missing_section}]"));

        for inner in index..desired.len() {
            if applied[inner] || desired[inner].0 != missing_section {
                continue;
            }
            applied[inner] = true;
            output.push(format!("{}={}", desired[inner].1, desired[inner].2));
        }

        output.push(String::new());
    }

    while output
        .last()
        .map(|line| line.trim().is_empty())
        .unwrap_or(false)
    {
        output.pop();
    }

    let mut text = output.join("\n");
    text.push('\n');
    text
}

pub fn sync_mod_organizer_ini(
    args: &CommandArgs,
    config: &AppConfig,
    reporter: &Reporter,
) -> Result<()> {
    let gamma = args.gamma_dir()?;
    let anomaly = args.anomaly_dir()?;
    let target = gamma.join(INI_FILE_NAME);

    reporter.info(format!("[+] Synchronising {}", target.display()));

    let desired = vec![
        (
            "General",
            "gameName",
            ini_value("Stalker Anomaly".to_string()),
        ),
        (
            "General",
            "gamePath",
            ini_value(format!("@ByteArray({})", windows_path(&anomaly))),
        ),
        (
            "General",
            "selected_profile",
            ini_value(format!("@ByteArray({MODPACK_DIR_NAME})")),
        ),
        ("General", "first_start", "false".to_string()),
        (
            "General",
            "version",
            config.mo_version.trim_start_matches('v').to_string(),
        ),
        (
            "Settings",
            "base_directory",
            ini_value(windows_path(&gamma)),
        ),
        (
            "Settings",
            "download_directory",
            ini_value(format!("%BASE_DIR%/{DOWNLOADS_DIR_NAME}")),
        ),
        (
            "Settings",
            "mod_directory",
            ini_value(format!("%BASE_DIR%/{MODS_DIR_NAME}")),
        ),
        (
            "Settings",
            "profiles_directory",
            ini_value("%BASE_DIR%/profiles".to_string()),
        ),
        (
            "Settings",
            "overwrite_directory",
            ini_value("%BASE_DIR%/overwrite".to_string()),
        ),
    ];

    let original = match fs::read_to_string(&target) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            reporter.info("[*] No ModOrganizer.ini exists yet, writing a fresh one");
            String::new()
        }
        Err(error) => return Err(error.into()),
    };

    if !original.is_empty() {
        let backup = gamma.join(INI_BACKUP_NAME);
        fs::copy(&target, &backup)?;
        reporter.info(format!("[*] Previous file saved as {}", backup.display()));
    }

    fsutil::prepare_file_target(&target)?;
    fs::write(&target, merge_ini(&original, &desired))?;

    for (section, key, value) in &desired {
        reporter.info(format!("  - [{section}] {key} = {value}"));
    }

    reporter.info("[+] Mod Organizer 2 now points at the configured Anomaly and GAMMA folders");
    Ok(())
}

#[derive(Debug, Clone, Copy, Default)]
struct PermissionReport {
    directories: usize,
    files: usize,
    changed: usize,
    rejected: usize,
    skipped: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_keys_are_updated_in_place() {
        let original = "[General]\ngameName=Stalker Anomaly\ngamePath=@ByteArray(Z:\\old)\n";
        let desired = vec![("General", "gamePath", "@ByteArray(Z:\\new)".to_string())];

        let merged = merge_ini(original, &desired);

        assert!(merged.contains("gamePath=@ByteArray(Z:\\new)"));
        assert!(!merged.contains("Z:\\old"));
        assert!(merged.contains("gameName=Stalker Anomaly"));
    }

    #[test]
    fn missing_sections_are_appended_once() {
        let original = "[General]\ngameName=Stalker Anomaly\n";
        let desired = vec![
            ("Settings", "base_directory", "Z:\\gamma".to_string()),
            ("Settings", "mod_directory", "%BASE_DIR%/mods".to_string()),
        ];

        let merged = merge_ini(original, &desired);

        assert_eq!(merged.matches("[Settings]").count(), 1);
        assert!(merged.contains("base_directory=Z:\\gamma"));
        assert!(merged.contains("mod_directory=%BASE_DIR%/mods"));
    }

    #[test]
    fn unrelated_keys_and_comments_survive() {
        let original = "; keep me\n[General]\nstyle=dark\n\n[Settings]\nnexus_api_key=secret\n";
        let desired = vec![("Settings", "mod_directory", "%BASE_DIR%/mods".to_string())];

        let merged = merge_ini(original, &desired);

        assert!(merged.contains("; keep me"));
        assert!(merged.contains("style=dark"));
        assert!(merged.contains("nexus_api_key=secret"));
    }

    #[test]
    fn duplicate_keys_collapse_into_one() {
        let original = "[Settings]\nmod_directory=old\nmod_directory=older\n";
        let desired = vec![("Settings", "mod_directory", "new".to_string())];

        let merged = merge_ini(original, &desired);

        assert_eq!(merged.matches("mod_directory=").count(), 1);
        assert!(merged.contains("mod_directory=new"));
    }

    #[test]
    fn unix_paths_become_forward_slash_wine_paths() {
        assert_eq!(
            windows_path(Path::new("/mnt/yo/Games/GAMMA")),
            "Z:/mnt/yo/Games/GAMMA"
        );
    }

    #[test]
    fn corrupted_base_directories_are_repaired() {
        let original = "[General]\ngamePath=@ByteArray(Z:\\mnt\\yo\\Anomaly)\n\n[Settings]\nbase_directory=Z:ntoamesTALKER_Gamma\nnexus_api_key=secret\n";
        let (repaired, changes) = repair_ini_text(
            original,
            Path::new("/mnt/yo/Anomaly"),
            Path::new("/mnt/yo/Games/STALKER_Gamma/S.T.A.L.K.E.R. - Gamma"),
        );

        assert_eq!(changes.len(), 2);
        assert!(repaired.contains("gamePath=@ByteArray(Z:/mnt/yo/Anomaly)"));
        assert!(repaired
            .contains("base_directory=Z:/mnt/yo/Games/STALKER_Gamma/S.T.A.L.K.E.R. - Gamma"));
        assert!(repaired.contains("nexus_api_key=secret"));
    }

    #[test]
    fn healthy_files_are_left_alone() {
        let original =
            "[Settings]\nbase_directory=Z:/mnt/yo/Games\nmod_directory=%BASE_DIR%/mods\n";
        let (_, changes) = repair_ini_text(original, Path::new("/a"), Path::new("/mnt/yo/Games"));

        assert!(changes.is_empty());
    }

    #[test]
    fn interrupted_downloads_are_recognised_by_suffix() {
        assert!(has_suffix(
            Path::new("/a/mod.zip.part"),
            &INCOMPLETE_SUFFIXES
        ));
        assert!(has_suffix(
            Path::new("/a/mod.CRDOWNLOAD"),
            &INCOMPLETE_SUFFIXES
        ));
        assert!(!has_suffix(Path::new("/a/mod.zip"), &INCOMPLETE_SUFFIXES));
        assert!(has_suffix(Path::new("/a/mod.7Z"), &ARCHIVE_SUFFIXES));
    }

    #[test]
    fn only_launcher_staging_directories_are_matched() {
        assert!(has_temp_prefix("gamma-launcher-modinstall-abcd"));
        assert!(!has_temp_prefix("systemd-private-abcd"));
    }
}
