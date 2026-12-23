//! `basaka import` CLI tests (dry-run listing and explicit apply on temp dirs).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const BASAKA_BIN: &str = env!("CARGO_BIN_EXE_basaka");
const TOKEN: &str = "placeholder-cli-import-token";

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "basaka-cli-test-{name}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_source(root: &Path) {
    std::fs::write(root.join("CLAUDE.md"), "global claude rules\n").unwrap();
    std::fs::create_dir_all(root.join("skills/pdf")).unwrap();
    std::fs::write(root.join("skills/pdf/SKILL.md"), "skill body").unwrap();
    let settings = serde_json::json!({
        "env": {
            "ANTHROPIC_AUTH_TOKEN": TOKEN,
            "ANTHROPIC_BASE_URL": "http://127.0.0.1:15721"
        },
        "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "user-hook"}]}]},
        "theme": "dark"
    });
    std::fs::write(
        root.join("settings.json"),
        serde_json::to_vec_pretty(&settings).unwrap(),
    )
    .unwrap();
}

#[test]
fn basaka_import_dry_run_then_apply() {
    let temp = TempDir::new("import");
    let home = temp.path().join("basaka-home");
    let user_config = temp.path().join("user-claude");
    let source = temp.path().join("source-claude");
    std::fs::create_dir_all(&user_config).unwrap();
    std::fs::create_dir_all(&source).unwrap();
    write_source(&source);

    let base_cmd = |args: &[&str]| {
        let mut cmd = Command::new(BASAKA_BIN);
        cmd.args(args)
            .env("BASAKA_HOME", &home)
            .env("CLAUDE_CONFIG_DIR", &user_config);
        cmd
    };

    // Dry run: lists items, writes nothing, never prints settings values.
    let output = base_cmd(&[
        "import",
        "--conversation",
        "conv_cli",
        "--source",
        source.to_str().unwrap(),
        "--json",
    ])
    .output()
    .unwrap();
    assert!(
        output.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(!stdout.contains(TOKEN));
    assert!(!stdout.contains("user-hook"));
    let plan: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(plan["items"].as_array().unwrap().len(), 3);
    assert_eq!(plan["settings_keys"], serde_json::json!(["theme"]));
    assert_eq!(
        plan["skipped_settings_keys"],
        serde_json::json!(["env", "hooks"])
    );
    let dest = home.join("conversations").join("conv_cli").join("claude");
    assert_eq!(plan["dest_dir"], dest.to_string_lossy().as_ref());
    assert!(!dest.exists(), "dry-run must not create destination files");

    // Human-readable dry run mentions selected items.
    let human = base_cmd(&[
        "import",
        "--conversation",
        "conv_cli",
        "--source",
        source.to_str().unwrap(),
    ])
    .output()
    .unwrap();
    assert!(human.status.success());
    let human_out = String::from_utf8_lossy(&human.stdout);
    assert!(human_out.contains("CLAUDE.md"));
    assert!(human_out.contains("skills/pdf/SKILL.md"));
    assert!(human_out.contains("dry-run"));
    assert!(!human_out.contains(TOKEN));

    // Explicit apply.
    let output = base_cmd(&[
        "import",
        "--conversation",
        "conv_cli",
        "--source",
        source.to_str().unwrap(),
        "--apply",
        "--json",
    ])
    .output()
    .unwrap();
    assert!(
        output.status.success(),
        "apply failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains(TOKEN));
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["applied"].as_array().unwrap().len(), 3);
    assert!(report["unchanged"].as_array().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(dest.join("CLAUDE.md")).unwrap(),
        "global claude rules\n"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("skills/pdf/SKILL.md")).unwrap(),
        "skill body"
    );
    let settings_text = std::fs::read_to_string(dest.join("settings.json")).unwrap();
    assert!(!settings_text.contains(TOKEN));
    assert!(!settings_text.contains("user-hook"));
    let settings: Value = serde_json::from_str(&settings_text).unwrap();
    assert_eq!(settings["theme"], "dark");
    assert!(settings.get("env").is_none());
    assert!(settings.get("hooks").is_none());

    // Second apply is idempotent (all unchanged).
    let output = base_cmd(&[
        "import",
        "--conversation",
        "conv_cli",
        "--source",
        source.to_str().unwrap(),
        "--apply",
        "--json",
    ])
    .output()
    .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["applied"].as_array().unwrap().is_empty());
    assert_eq!(report["unchanged"].as_array().unwrap().len(), 3);

    // Selection flags: settings only with hooks included.
    let output = base_cmd(&[
        "import",
        "--conversation",
        "conv_cli2",
        "--source",
        source.to_str().unwrap(),
        "--no-claude-md",
        "--no-skills",
        "--include-hooks",
        "--apply",
        "--json",
    ])
    .output()
    .unwrap();
    assert!(output.status.success());
    let dest2 = home.join("conversations").join("conv_cli2").join("claude");
    assert!(!dest2.join("CLAUDE.md").exists());
    let settings2: Value =
        serde_json::from_str(&std::fs::read_to_string(dest2.join("settings.json")).unwrap())
            .unwrap();
    assert!(settings2.get("hooks").is_some());
    assert!(settings2.get("env").is_none());
}

#[test]
fn basaka_import_requires_conversation_id() {
    let output = Command::new(BASAKA_BIN).args(["import"]).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--conversation"));
}
