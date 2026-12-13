use crate::config::{expand_path, AppConfig, CONFIG_FILE_NAME};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const INDEX_FILE_NAME: &str = "instances.toml";
const INSTANCES_DIR_NAME: &str = "instances";
const DEFAULT_INSTANCE_ID: &str = "default";
const INSTALLED_PREFIX: &str = "/usr";
const USER_DIR_NAME: &str = "stalker-launcher-rs";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceKind {
    #[default]
    Gamma,
    Anomaly,
    Custom,
}

impl InstanceKind {
    pub fn label(&self) -> &'static str {
        match self {
            InstanceKind::Gamma => "GAMMA",
            InstanceKind::Anomaly => "Anomaly",
            InstanceKind::Custom => "Custom build",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: InstanceKind,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub deadair: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceIndex {
    pub active: String,
    #[serde(default)]
    pub storage_dir: Option<PathBuf>,
    #[serde(default, rename = "instance")]
    pub entries: Vec<InstanceEntry>,
}

impl InstanceIndex {
    fn legacy(root: &Path) -> Self {
        let config = std::fs::read_to_string(root.join(CONFIG_FILE_NAME))
            .ok()
            .and_then(|data| toml::from_str::<AppConfig>(&data).ok());

        let Some(config) = config else {
            return Self {
                active: String::new(),
                storage_dir: None,
                entries: Vec::new(),
            };
        };

        let kind = if config.gamma_path.is_some() {
            InstanceKind::Gamma
        } else {
            InstanceKind::Anomaly
        };

        Self {
            active: DEFAULT_INSTANCE_ID.to_string(),
            storage_dir: None,
            entries: vec![InstanceEntry {
                id: DEFAULT_INSTANCE_ID.to_string(),
                name: kind.label().to_string(),
                kind,
                base: None,
                deadair: false,
            }],
        }
    }

    fn normalize(&mut self) {
        if !self.entries.iter().any(|entry| entry.id == self.active) {
            self.active = self
                .entries
                .first()
                .map(|entry| entry.id.clone())
                .unwrap_or_default();
        }
    }

    pub fn storage_root(&self) -> PathBuf {
        match &self.storage_dir {
            Some(dir) => expand_path(dir),
            None => data_root().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    pub fn find(&self, id: &str) -> Option<&InstanceEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut InstanceEntry> {
        self.entries.iter_mut().find(|entry| entry.id == id)
    }

    pub fn active_entry(&self) -> Option<&InstanceEntry> {
        self.find(&self.active)
    }

    pub fn add(&mut self, name: &str, kind: InstanceKind) -> String {
        let id = unique_id(name, &self.entries);
        self.entries.push(InstanceEntry {
            id: id.clone(),
            name: name.trim().to_string(),
            kind,
            base: None,
            deadair: false,
        });
        id
    }

    pub fn remove(&mut self, id: &str) {
        self.entries.retain(|entry| entry.id != id);
        self.normalize();
    }

    pub fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let wanted = name.trim();
        self.entries.iter().any(|entry| {
            Some(entry.id.as_str()) != except && entry.name.trim().eq_ignore_ascii_case(wanted)
        })
    }
}

pub fn data_root() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("could not determine the running executable path")?;
    if exe.starts_with(INSTALLED_PREFIX) {
        let base =
            dirs::config_dir().context("could not determine the user configuration directory")?;
        return Ok(base.join(USER_DIR_NAME));
    }
    exe.parent()
        .map(Path::to_path_buf)
        .context("the running executable has no parent directory")
}

fn index_path(root: &Path) -> PathBuf {
    root.join(INDEX_FILE_NAME)
}

fn read_index(root: &Path) -> Option<InstanceIndex> {
    let data = std::fs::read_to_string(index_path(root)).ok()?;
    let mut index: InstanceIndex = toml::from_str(&data).ok()?;
    index.normalize();
    Some(index)
}

fn write_index(root: &Path, index: &InstanceIndex) -> Result<()> {
    std::fs::create_dir_all(root)?;
    let data = toml::to_string_pretty(index).context("failed to serialize instances.toml")?;
    std::fs::write(index_path(root), data)?;
    Ok(())
}

pub fn load_index() -> InstanceIndex {
    let Ok(root) = data_root() else {
        return InstanceIndex::legacy(Path::new("."));
    };
    if let Some(index) = read_index(&root) {
        return index;
    }
    let index = InstanceIndex::legacy(&root);
    let _ = write_index(&root, &index);
    index
}

pub fn save_index(index: &InstanceIndex) -> Result<()> {
    write_index(&data_root()?, index)
}

pub fn config_path_in(storage: &Path, id: &str) -> PathBuf {
    if id == DEFAULT_INSTANCE_ID {
        storage.join(CONFIG_FILE_NAME)
    } else {
        storage
            .join(INSTANCES_DIR_NAME)
            .join(id)
            .join(CONFIG_FILE_NAME)
    }
}

pub fn config_path_for(index: &InstanceIndex, id: &str) -> PathBuf {
    config_path_in(&index.storage_root(), id)
}

pub fn active_config_path() -> Result<PathBuf> {
    let index = load_index();
    Ok(config_path_for(&index, &index.active))
}

pub fn migrate_instance_files(from: &InstanceIndex, to_root: &Path) -> Result<()> {
    let source_root = from.storage_root();
    for entry in &from.entries {
        let source = config_path_in(&source_root, &entry.id);
        let target = config_path_in(to_root, &entry.id);
        if !source.exists() || target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&source, &target)
            .with_context(|| format!("could not copy {}", source.display()))?;
    }
    Ok(())
}

pub fn remove_instance_files(index: &InstanceIndex, id: &str) -> Result<()> {
    let root = index.storage_root();
    if id == DEFAULT_INSTANCE_ID {
        let legacy = root.join(CONFIG_FILE_NAME);
        if legacy.exists() {
            std::fs::remove_file(legacy)?;
        }
    }
    let directory = root.join(INSTANCES_DIR_NAME).join(id);
    if directory.exists() {
        std::fs::remove_dir_all(directory)?;
    }
    Ok(())
}

pub fn default_prefix_for(id: &str) -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("wineprefixes")
        .join(id)
}

fn unique_id(name: &str, existing: &[InstanceEntry]) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    let mut candidate = format!("{}-{stamp}", slugify(name));
    while existing.iter().any(|entry| entry.id == candidate) {
        candidate.push('x');
    }
    candidate
}

fn slugify(name: &str) -> String {
    let mapped: String = name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    let joined = mapped
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if joined.is_empty() {
        "instance".to_string()
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index() -> InstanceIndex {
        InstanceIndex {
            active: DEFAULT_INSTANCE_ID.to_string(),
            storage_dir: None,
            entries: vec![InstanceEntry {
                id: DEFAULT_INSTANCE_ID.to_string(),
                name: "GAMMA".to_string(),
                kind: InstanceKind::Gamma,
                base: None,
                deadair: false,
            }],
        }
    }

    #[test]
    fn slugify_keeps_only_safe_characters() {
        assert_eq!(
            slugify("  Anomaly 1.5.3 / Vanilla!  "),
            "anomaly-1-5-3-vanilla"
        );
        assert_eq!(slugify("!!!"), "instance");
    }

    #[test]
    fn added_instances_get_unique_ids_and_trimmed_names() {
        let mut index = sample_index();
        let first = index.add("  Vanilla  ", InstanceKind::Anomaly);
        let second = index.add("Vanilla", InstanceKind::Anomaly);
        assert_ne!(first, second);
        assert_eq!(
            index.find(&first).map(|entry| entry.name.as_str()),
            Some("Vanilla")
        );
        assert_eq!(index.entries.len(), 3);
    }

    #[test]
    fn name_taken_is_case_insensitive_and_honours_exceptions() {
        let index = sample_index();
        assert!(index.name_taken("gamma", None));
        assert!(!index.name_taken("gamma", Some(DEFAULT_INSTANCE_ID)));
        assert!(!index.name_taken("Other", None));
    }

    #[test]
    fn removing_an_instance_drops_only_its_entry() {
        let mut index = sample_index();
        let id = index.add("Custom", InstanceKind::Custom);
        index.remove(&id);
        assert!(index.find(&id).is_none());
        assert_eq!(index.entries.len(), 1);
    }

    #[test]
    fn normalize_falls_back_to_first_entry_when_active_is_missing() {
        let mut index = sample_index();
        index.active = "ghost".to_string();
        index.normalize();
        assert_eq!(index.active, DEFAULT_INSTANCE_ID);
    }

    #[test]
    fn default_instance_keeps_the_legacy_config_file() {
        let root = PathBuf::from("/tmp/launcher-root");
        assert_eq!(
            config_path_in(&root, DEFAULT_INSTANCE_ID),
            root.join(CONFIG_FILE_NAME)
        );
        assert_eq!(
            config_path_in(&root, "custom-1"),
            root.join(INSTANCES_DIR_NAME)
                .join("custom-1")
                .join(CONFIG_FILE_NAME)
        );
    }

    #[test]
    fn templates_clear_install_paths_and_isolate_the_prefix() {
        let mut source = AppConfig::default();
        source.gamma_path = Some(PathBuf::from("/games/gamma"));
        source.anomaly_path = Some(PathBuf::from("/games/anomaly"));
        source.runner.mo2_executable = Some(PathBuf::from("/games/mo2/ModOrganizer.exe"));
        let template = source.as_template("clone-42");
        assert!(template.gamma_path.is_none());
        assert!(template.anomaly_path.is_none());
        assert!(template.runner.mo2_executable.is_none());
        assert_eq!(
            template.runner.wine_prefix,
            Some(default_prefix_for("clone-42"))
        );
    }
}
