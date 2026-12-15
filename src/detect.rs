#[cfg(not(windows))]
use crate::config::expand_path;
#[cfg(not(windows))]
use std::path::{Path, PathBuf};


#[cfg(not(windows))]
const PREFERRED_PROTON: &str = "/usr/share/steam/compatibilitytools.d/proton-cachyos-slr";

#[cfg(not(windows))]
const SYSTEM_COMPAT_TOOLS: [&str; 1] = ["/usr/share/steam/compatibilitytools.d"];
#[cfg(not(windows))]
const USER_COMPAT_TOOLS: [&str; 3] = [
    "$HOME/.steam/root/compatibilitytools.d",
    "$HOME/.steam/steam/compatibilitytools.d",
    "$HOME/.local/share/Steam/compatibilitytools.d",
];

















#[cfg(not(windows))]
fn compat_tool_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = SYSTEM_COMPAT_TOOLS
        .iter()
        .map(|raw| PathBuf::from(*raw))
        .chain(
            USER_COMPAT_TOOLS
                .iter()
                .map(|raw| expand_path(Path::new(raw))),
        )
        .filter(|dir| dir.is_dir())
        .collect();

    dirs.dedup();
    dirs
}

#[cfg(not(windows))]
fn proton_builds(messages: &mut Vec<String>) -> Vec<PathBuf> {
    let mut builds = Vec::new();

    for base in compat_tool_dirs() {
        match std::fs::read_dir(&base) {
            Ok(entries) => {
                let mut found: Vec<PathBuf> = entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect();
                found.sort();
                builds.extend(found);
            }
            Err(error) => messages.push(format!("[!] Could not read {}: {error}", base.display())),
        }
    }

    builds
}

#[cfg(not(windows))]
fn build_named(builds: &[PathBuf], needle: &str) -> Option<PathBuf> {
    builds
        .iter()
        .find(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_lowercase().contains(needle))
                .unwrap_or(false)
        })
        .cloned()
}

#[cfg(not(windows))]
pub fn detect_proton(messages: &mut Vec<String>) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }

    let preferred = PathBuf::from(PREFERRED_PROTON);
    if preferred.is_dir() {
        messages.push(format!(
            "[+] Proton: selected the preferred build at {}",
            preferred.display()
        ));
        return Some(preferred);
    }

    let builds = proton_builds(messages);
    if builds.is_empty() {
        messages
            .push("[!] No Proton build was found in any compatibility tools folder".to_string());
        return None;
    }

    for (needle, reason) in [
        ("cachyos", "an alternate CachyOS Proton build"),
        ("ge-proton", "a GE-Proton build"),
        ("proton", "a generic Proton build"),
    ] {
        if let Some(found) = build_named(&builds, needle) {
            messages.push(format!(
                "[+] Proton: selected {reason} at {}",
                found.display()
            ));
            return Some(found);
        }
    }

    let fallback = builds[0].clone();
    messages.push(format!(
        "[+] Proton: falling back to the first compatibility tool at {}",
        fallback.display()
    ));
    Some(fallback)
}

#[cfg(test)]
mod tests {







}
