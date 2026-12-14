use crate::report::Reporter;
use std::fs;
use std::path::{Path, PathBuf};

pub const CORE_MOD: &str = "Anomaly Coop - Core";
pub const GAMMA_MOD: &str = "Anomaly Coop - Gamma";
pub const ENGINE_MOD: &str = "Anomaly Coop - Engine";
const COOP_HIGHEST_FIRST: [&str; 2] = [GAMMA_MOD, CORE_MOD];
pub const DISABLED_IN_COOP: [&str; 3] = [
    "G.A.M.M.A. YACS no quit",
    "338- Soulslike Gamemode - Jabbers",
    "208- Ironman Roguelite (for easier ironman lovers) - Jabbers",
];
const PREFERRED_PROFILE: &str = "G.A.M.M.A";

fn profile_name(modlist: &Path) -> String {
    modlist
        .parent()
        .and_then(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn find_modlist(stand: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = fs::read_dir(stand.join("profiles"))
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("modlist.txt"))
        .filter(|path| path.is_file())
        .collect();
    candidates.sort();
    let preferred = candidates
        .iter()
        .find(|path| profile_name(path).eq_ignore_ascii_case(PREFERRED_PROFILE))
        .cloned();
    preferred.or_else(|| candidates.into_iter().next())
}

fn mod_name(line: &str) -> Option<&str> {
    line.strip_prefix('+').or_else(|| line.strip_prefix('-'))
}

fn is_coop_line(line: &str) -> bool {
    match mod_name(line) {
        Some(name) => name == CORE_MOD || name == GAMMA_MOD || name == ENGINE_MOD,
        None => false,
    }
}

fn disable_if_listed(line: &str) -> String {
    match line.strip_prefix('+') {
        Some(name) if DISABLED_IN_COOP.contains(&name) => format!("-{name}"),
        _ => line.to_string(),
    }
}

pub fn enable_coop_mods(stand: &Path, reporter: &Reporter) -> Result<(), String> {
    let Some(modlist) = find_modlist(stand) else {
        reporter.warn("[-] No profile with modlist.txt in the stand, Core and Gamma were not enabled");
        return Ok(());
    };
    let installed = |name: &str| stand.join("mods").join(name).is_dir();

    let mut enabled = Vec::new();
    for name in COOP_HIGHEST_FIRST {
        if installed(name) {
            enabled.push(format!("+{name}"));
        } else {
            reporter.warn(format!(
                "[-] \"{name}\" is not installed in the stand's mods, it was not enabled"
            ));
        }
    }
    if enabled.is_empty() {
        return Ok(());
    }

    let text = fs::read_to_string(&modlist).map_err(|error| format!("{}: {error}", modlist.display()))?;
    let mut header = Vec::new();
    let mut rest = Vec::new();
    let mut had_engine = false;
    for line in text.lines() {
        if line.starts_with('#') {
            header.push(line.to_string());
        } else if mod_name(line) == Some(ENGINE_MOD) {
            had_engine = true;
        } else if !is_coop_line(line) {
            rest.push(disable_if_listed(line));
        }
    }

    let backup = modlist.with_extension("txt.bak");
    fs::copy(&modlist, &backup).map_err(|error| format!("{}: {error}", backup.display()))?;

    let mut lines = header;
    lines.extend(enabled);
    lines.extend(rest);
    if had_engine {
        lines.push(format!("-{ENGINE_MOD}"));
    }
    let mut output = lines.join("\n");
    output.push('\n');
    fs::write(&modlist, output).map_err(|error| format!("{}: {error}", modlist.display()))?;

    reporter.info(format!(
        "  [stand] Core and Gamma enabled in profile \"{}\" (Gamma is the highest priority, Core is right below it)",
        profile_name(&modlist)
    ));
    Ok(())
}
