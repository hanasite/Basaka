//! `basaka import`: copy selected user-global Claude items into a
//! conversation's isolated Basaka config dir.
//!
//! Supported items: user `CLAUDE.md`, the `skills/` directory, and
//! `settings.json`. Settings `env` is never imported (provider env is read
//! dynamically at launch and must not be persisted here); `hooks` is skipped
//! unless explicitly requested. Plans list selected files/keys only and never
//! contain settings values, so tokens cannot leak into reports or logs.

use std::fs;
use std::path::{Path, PathBuf};

use basaka_core::{BasakaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const CLAUDE_MD_FILE: &str = "CLAUDE.md";
pub const SKILLS_DIR: &str = "skills";
pub const SETTINGS_FILE: &str = "settings.json";
pub const ENV_KEY: &str = "env";
pub const HOOKS_KEY: &str = "hooks";

fn default_true() -> bool {
    true
}

/// Selection of user-global items to import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ImportOptions {
    #[serde(default = "default_true")]
    pub include_claude_md: bool,
    #[serde(default = "default_true")]
    pub include_skills: bool,
    #[serde(default = "default_true")]
    pub include_settings: bool,
    /// Copy the user settings `hooks` key too. `env` is always skipped.
    #[serde(default)]
    pub include_hooks: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            include_claude_md: true,
            include_skills: true,
            include_settings: true,
            include_hooks: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportItemKind {
    ClaudeMd,
    Skill,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportAction {
    Create,
    Overwrite,
    Unchanged,
}

/// One planned import entry. Contains paths, sizes, and settings key names
/// only; never file contents or settings values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportItem {
    pub kind: ImportItemKind,
    pub relative_path: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub action: ImportAction,
    pub bytes: u64,
}

/// Dry-run import plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPlan {
    pub source_dir: PathBuf,
    pub dest_dir: PathBuf,
    pub options: ImportOptions,
    pub items: Vec<ImportItem>,
    /// Settings keys that would be merged.
    pub settings_keys: Vec<String>,
    /// Settings keys deliberately skipped (`env`, and `hooks` unless included).
    pub skipped_settings_keys: Vec<String>,
    /// Selected items not present in the source dir.
    pub missing: Vec<String>,
    pub warnings: Vec<String>,
}

/// Result of applying a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub source_dir: PathBuf,
    pub dest_dir: PathBuf,
    pub applied: Vec<ImportItem>,
    pub unchanged: Vec<ImportItem>,
    pub missing: Vec<String>,
    pub warnings: Vec<String>,
}

fn forward_rel(base: &Path, path: &Path) -> Result<String> {
    let rel = path
        .strip_prefix(base)
        .map_err(|_| BasakaError::Internal("import path escaped source dir".into()))?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            std::path::Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| BasakaError::Internal("import path is not UTF-8".into()))?;
                parts.push(text.to_string());
            }
            _ => {
                return Err(BasakaError::Internal(
                    "unexpected import path component".into(),
                ))
            }
        }
    }
    Ok(parts.join("/"))
}

fn collect_skill_files(skills_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(base, &path, out)?;
            } else if file_type.is_file() {
                let rel = forward_rel(base, &path)?;
                out.push((rel, path));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(skills_dir, skills_dir, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn file_action(source: &Path, destination: &Path) -> Result<ImportAction> {
    let src_bytes = fs::read(source)?;
    match fs::read(destination) {
        Ok(dest_bytes) if dest_bytes == src_bytes => Ok(ImportAction::Unchanged),
        Ok(_) => Ok(ImportAction::Overwrite),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(ImportAction::Create),
        Err(err) => Err(err.into()),
    }
}

struct FilteredSettings {
    imported: Map<String, Value>,
    imported_keys: Vec<String>,
    skipped_keys: Vec<String>,
}

struct MergedSettings {
    merged: Value,
    imported_keys: Vec<String>,
    skipped_keys: Vec<String>,
}

/// Splits user settings into imported keys and skipped keys.
/// `env` is always skipped; `hooks` is skipped unless `options.include_hooks`.
fn filter_settings(settings: &Value, options: &ImportOptions) -> Result<FilteredSettings> {
    let Some(obj) = settings.as_object() else {
        return Err(BasakaError::Internal(
            "user settings.json is not a JSON object".into(),
        ));
    };
    let mut imported = Map::new();
    let mut imported_keys = Vec::new();
    let mut skipped_keys = Vec::new();
    let mut keys: Vec<&String> = obj.keys().collect();
    keys.sort();
    for key in keys {
        if key == ENV_KEY {
            skipped_keys.push(key.clone());
            continue;
        }
        if key == HOOKS_KEY && !options.include_hooks {
            skipped_keys.push(key.clone());
            continue;
        }
        imported.insert(key.clone(), obj[key].clone());
        imported_keys.push(key.clone());
    }
    Ok(FilteredSettings {
        imported,
        imported_keys,
        skipped_keys,
    })
}

fn read_json_object_or_empty(path: &Path) -> Result<Map<String, Value>> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let value: Value = serde_json::from_str(&raw)?;
            value
                .as_object()
                .cloned()
                .ok_or_else(|| BasakaError::Internal("settings.json is not a JSON object".into()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(err) => Err(err.into()),
    }
}

fn merged_settings(
    source: &Path,
    destination: &Path,
    options: &ImportOptions,
) -> Result<MergedSettings> {
    let source_raw = fs::read_to_string(source)?;
    let source_value: Value = serde_json::from_str(&source_raw)?;
    let filtered = filter_settings(&source_value, options)?;
    let mut existing = read_json_object_or_empty(destination)?;
    for (key, value) in filtered.imported {
        existing.insert(key, value);
    }
    Ok(MergedSettings {
        merged: Value::Object(existing),
        imported_keys: filtered.imported_keys,
        skipped_keys: filtered.skipped_keys,
    })
}

/// Builds a dry-run plan without creating or modifying any file.
pub fn plan_import(
    source_dir: &Path,
    dest_dir: &Path,
    options: &ImportOptions,
) -> Result<ImportPlan> {
    if !source_dir.is_dir() {
        return Err(BasakaError::Internal(format!(
            "import source dir does not exist: {}",
            source_dir.display()
        )));
    }
    let mut items = Vec::new();
    let mut missing = Vec::new();
    let mut warnings = Vec::new();
    let mut settings_keys = Vec::new();
    let mut skipped_settings_keys = Vec::new();

    if options.include_claude_md {
        let source = source_dir.join(CLAUDE_MD_FILE);
        if source.is_file() {
            let destination = dest_dir.join(CLAUDE_MD_FILE);
            let bytes = fs::metadata(&source)?.len();
            let action = file_action(&source, &destination)?;
            items.push(ImportItem {
                kind: ImportItemKind::ClaudeMd,
                relative_path: CLAUDE_MD_FILE.to_string(),
                source,
                destination,
                action,
                bytes,
            });
        } else {
            missing.push(CLAUDE_MD_FILE.to_string());
        }
    }

    if options.include_skills {
        let skills_dir = source_dir.join(SKILLS_DIR);
        if skills_dir.is_dir() {
            for (rel, source) in collect_skill_files(&skills_dir)? {
                let destination = dest_dir
                    .join(SKILLS_DIR)
                    .join(rel.split('/').collect::<PathBuf>());
                let bytes = fs::metadata(&source)?.len();
                let action = file_action(&source, &destination)?;
                items.push(ImportItem {
                    kind: ImportItemKind::Skill,
                    relative_path: format!("{SKILLS_DIR}/{rel}"),
                    source,
                    destination,
                    action,
                    bytes,
                });
            }
        } else {
            missing.push(SKILLS_DIR.to_string());
        }
    }

    if options.include_settings {
        let source = source_dir.join(SETTINGS_FILE);
        if source.is_file() {
            let destination = dest_dir.join(SETTINGS_FILE);
            let merged = merged_settings(&source, &destination, options)?;
            let settings_value = merged.merged;
            settings_keys = merged.imported_keys;
            for key in &merged.skipped_keys {
                if key == ENV_KEY {
                    warnings.push(
                        "settings.env is handled dynamically at launch and was not imported"
                            .to_string(),
                    );
                } else {
                    warnings.push(format!(
                        "settings.{key} skipped; pass include_hooks to copy hooks"
                    ));
                }
            }
            skipped_settings_keys = merged.skipped_keys;
            let bytes = serde_json::to_vec_pretty(&settings_value)?.len() as u64;
            let action = match fs::read_to_string(&destination) {
                Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                    Ok(existing) if existing == settings_value => ImportAction::Unchanged,
                    _ => ImportAction::Overwrite,
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => ImportAction::Create,
                Err(err) => return Err(err.into()),
            };
            items.push(ImportItem {
                kind: ImportItemKind::Settings,
                relative_path: SETTINGS_FILE.to_string(),
                source,
                destination,
                action,
                bytes,
            });
        } else {
            missing.push(SETTINGS_FILE.to_string());
        }
    }

    Ok(ImportPlan {
        source_dir: source_dir.to_path_buf(),
        dest_dir: dest_dir.to_path_buf(),
        options: options.clone(),
        items,
        settings_keys,
        skipped_settings_keys,
        missing,
        warnings,
    })
}

/// Applies a plan. Only `Create`/`Overwrite` items are written; settings are
/// re-merged from the source using the plan options.
pub fn apply_import(plan: &ImportPlan) -> Result<ImportReport> {
    fs::create_dir_all(&plan.dest_dir)?;
    let mut applied = Vec::new();
    let mut unchanged = Vec::new();
    for item in &plan.items {
        let rel = item
            .destination
            .strip_prefix(&plan.dest_dir)
            .map_err(|_| BasakaError::Internal("import destination escaped dest dir".into()))?;
        if rel.as_os_str().is_empty() {
            return Err(BasakaError::Internal(
                "import destination is the config dir itself".into(),
            ));
        }
        if item.action == ImportAction::Unchanged {
            unchanged.push(item.clone());
            continue;
        }
        if let Some(parent) = item.destination.parent() {
            fs::create_dir_all(parent)?;
        }
        match item.kind {
            ImportItemKind::Settings => {
                let merged = merged_settings(&item.source, &item.destination, &plan.options)?;
                let bytes = serde_json::to_vec_pretty(&merged.merged)?;
                fs::write(&item.destination, bytes)?;
            }
            ImportItemKind::ClaudeMd | ImportItemKind::Skill => {
                let bytes = fs::read(&item.source)?;
                fs::write(&item.destination, bytes)?;
            }
        }
        applied.push(item.clone());
    }
    Ok(ImportReport {
        source_dir: plan.source_dir.clone(),
        dest_dir: plan.dest_dir.clone(),
        applied,
        unchanged,
        missing: plan.missing.clone(),
        warnings: plan.warnings.clone(),
    })
}

/// Convenience: plan and optionally apply in one call.
pub fn import_items(
    source_dir: &Path,
    dest_dir: &Path,
    options: &ImportOptions,
    apply: bool,
) -> Result<ImportPlan> {
    let plan = plan_import(source_dir, dest_dir, options)?;
    if apply {
        apply_import(&plan)?;
    }
    Ok(plan)
}

/// Resolves the default user global Claude config dir (used by the CLI).
pub fn default_import_source_dir() -> Result<PathBuf> {
    crate::config::user_claude_config_dir()
}

/// Resolves the destination isolated config dir for a conversation id.
pub fn import_dest_dir_in(home: &Path, conversation_id: &str) -> Result<PathBuf> {
    crate::config::config_dir_in(home, conversation_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "basaka-import-{name}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const TOKEN: &str = "placeholder-import-token";

    fn write_source(root: &Path) {
        fs::write(root.join("CLAUDE.md"), "user global instructions\n").unwrap();
        fs::create_dir_all(root.join("skills/pdf")).unwrap();
        fs::write(root.join("skills/pdf/SKILL.md"), "---\nname: pdf\n---\n").unwrap();
        fs::write(root.join("skills/notes.txt"), "notes").unwrap();
        let settings = serde_json::json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": TOKEN,
                "ANTHROPIC_BASE_URL": "http://127.0.0.1:15721"
            },
            "hooks": {
                "Stop": [{"hooks": [{"type": "command", "command": "user-hook"}]}]
            },
            "theme": "dark",
            "permissions": {"allow": ["Read"]}
        });
        fs::write(
            root.join("settings.json"),
            serde_json::to_vec_pretty(&settings).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn plan_lists_items_without_writing_or_leaking_values() {
        let temp = TempDir::new("plan");
        let source = temp.path().join("user-claude");
        let dest = temp.path().join("conv-claude");
        fs::create_dir_all(&source).unwrap();
        write_source(&source);
        let plan = plan_import(&source, &dest, &ImportOptions::default()).unwrap();
        assert!(!dest.exists());
        let kinds: Vec<ImportItemKind> = plan.items.iter().map(|item| item.kind).collect();
        assert_eq!(
            kinds
                .iter()
                .filter(|k| **k == ImportItemKind::ClaudeMd)
                .count(),
            1
        );
        assert_eq!(
            kinds
                .iter()
                .filter(|k| **k == ImportItemKind::Skill)
                .count(),
            2
        );
        assert_eq!(
            kinds
                .iter()
                .filter(|k| **k == ImportItemKind::Settings)
                .count(),
            1
        );
        assert!(plan
            .items
            .iter()
            .all(|item| item.action == ImportAction::Create));
        assert_eq!(plan.settings_keys, vec!["permissions", "theme"]);
        assert_eq!(plan.skipped_settings_keys, vec!["env", "hooks"]);
        assert!(plan.missing.is_empty());
        assert_eq!(plan.warnings.len(), 2);
        let debug = format!("{plan:?}");
        let json = serde_json::to_string(&plan).unwrap();
        assert!(!debug.contains(TOKEN));
        assert!(!json.contains(TOKEN));
        assert!(!json.contains("user global instructions"));
        assert!(!json.contains("user-hook"));
    }

    #[test]
    fn apply_copies_selected_items_and_excludes_env_and_hooks() {
        let temp = TempDir::new("apply");
        let source = temp.path().join("user-claude");
        let dest = temp.path().join("conv-claude");
        fs::create_dir_all(&source).unwrap();
        write_source(&source);
        let plan = plan_import(&source, &dest, &ImportOptions::default()).unwrap();
        let report = apply_import(&plan).unwrap();
        assert_eq!(report.applied.len(), 4);
        assert!(report.unchanged.is_empty());
        assert_eq!(
            fs::read_to_string(dest.join("CLAUDE.md")).unwrap(),
            "user global instructions\n"
        );
        assert_eq!(
            fs::read_to_string(dest.join("skills/pdf/SKILL.md")).unwrap(),
            "---\nname: pdf\n---\n"
        );
        let dest_settings: Value =
            serde_json::from_str(&fs::read_to_string(dest.join("settings.json")).unwrap()).unwrap();
        assert_eq!(dest_settings["theme"], "dark");
        assert_eq!(dest_settings["permissions"]["allow"][0], "Read");
        assert!(dest_settings.get("env").is_none());
        assert!(dest_settings.get("hooks").is_none());
        let dest_text = fs::read_to_string(dest.join("settings.json")).unwrap();
        assert!(!dest_text.contains(TOKEN));
        assert!(!dest_text.contains("user-hook"));

        // Second plan sees everything unchanged.
        let again = plan_import(&source, &dest, &ImportOptions::default()).unwrap();
        assert!(again
            .items
            .iter()
            .all(|item| item.action == ImportAction::Unchanged));
        let report2 = apply_import(&again).unwrap();
        assert!(report2.applied.is_empty());
        assert_eq!(report2.unchanged.len(), 4);
    }

    #[test]
    fn apply_preserves_existing_dest_settings_env_and_overwrites_user_keys() {
        let temp = TempDir::new("merge");
        let source = temp.path().join("user-claude");
        let dest = temp.path().join("conv-claude");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        write_source(&source);
        fs::write(
            dest.join("settings.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "env": {"ANTHROPIC_AUTH_TOKEN": "local-kept"},
                "theme": "light",
                "existing": true
            }))
            .unwrap(),
        )
        .unwrap();
        let plan = plan_import(&source, &dest, &ImportOptions::default()).unwrap();
        let settings_item = plan
            .items
            .iter()
            .find(|item| item.kind == ImportItemKind::Settings)
            .unwrap();
        assert_eq!(settings_item.action, ImportAction::Overwrite);
        apply_import(&plan).unwrap();
        let merged: Value =
            serde_json::from_str(&fs::read_to_string(dest.join("settings.json")).unwrap()).unwrap();
        assert_eq!(merged["env"]["ANTHROPIC_AUTH_TOKEN"], "local-kept");
        assert_eq!(merged["theme"], "dark");
        assert_eq!(merged["existing"], true);
        assert_eq!(merged["permissions"]["allow"][0], "Read");
    }

    #[test]
    fn include_hooks_and_selection_flags_work() {
        let temp = TempDir::new("hooks");
        let source = temp.path().join("user-claude");
        let dest = temp.path().join("conv-claude");
        fs::create_dir_all(&source).unwrap();
        write_source(&source);
        let options = ImportOptions {
            include_claude_md: false,
            include_skills: false,
            include_settings: true,
            include_hooks: true,
        };
        let plan = plan_import(&source, &dest, &options).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.settings_keys, vec!["hooks", "permissions", "theme"]);
        assert_eq!(plan.skipped_settings_keys, vec!["env"]);
        apply_import(&plan).unwrap();
        let dest_settings: Value =
            serde_json::from_str(&fs::read_to_string(dest.join("settings.json")).unwrap()).unwrap();
        assert!(dest_settings.get("hooks").is_some());
        assert!(dest_settings.get("env").is_none());
        assert!(!dest.join("CLAUDE.md").exists());
        assert!(!dest.join("skills").exists());
    }

    #[test]
    fn missing_source_items_are_reported_not_errors() {
        let temp = TempDir::new("missing");
        let source = temp.path().join("empty-user-claude");
        let dest = temp.path().join("conv-claude");
        fs::create_dir_all(&source).unwrap();
        let plan = plan_import(&source, &dest, &ImportOptions::default()).unwrap();
        assert!(plan.items.is_empty());
        assert_eq!(plan.missing, vec!["CLAUDE.md", "skills", "settings.json"]);
        let report = apply_import(&plan).unwrap();
        assert!(report.applied.is_empty());
        assert!(dest.is_dir());

        let err = plan_import(
            &temp.path().join("no-such-dir"),
            &dest,
            &ImportOptions::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("does not exist"));
    }
}
