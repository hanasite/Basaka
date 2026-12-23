//! `basaka` CLI: user-facing utility commands.
//!
//! Implemented subcommand:
//! - `basaka import` copies selected user-global Claude items (CLAUDE.md,
//!   skills/, settings without hooks/env) into a conversation's isolated
//!   config dir. Dry-run by default; pass `--apply` to write.

use std::path::PathBuf;

use basaka_core::{BasakaError, Result};
use basaka_engine::{
    apply_import, basaka_home, config_dir_in, plan_import, user_claude_config_dir, ImportAction,
    ImportOptions, ImportPlan,
};

struct ImportArgs {
    conversation: String,
    source: Option<PathBuf>,
    options: ImportOptions,
    apply: bool,
    json: bool,
}

fn usage() -> &'static str {
    "usage: basaka import --conversation <id> [--source <dir>] [--apply] \
     [--no-claude-md] [--no-skills] [--no-settings] [--include-hooks] [--json]"
}

fn parse_import_args(args: impl Iterator<Item = String>) -> Result<ImportArgs> {
    let mut conversation = None;
    let mut source = None;
    let mut options = ImportOptions::default();
    let mut apply = false;
    let mut json = false;
    let mut iter = args.peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--conversation" | "-c" => {
                let value = iter.next().ok_or_else(|| {
                    BasakaError::Internal("--conversation requires a conversation id".into())
                })?;
                conversation = Some(value);
            }
            "--source" => {
                let value = iter.next().ok_or_else(|| {
                    BasakaError::Internal("--source requires a directory path".into())
                })?;
                source = Some(PathBuf::from(value));
            }
            "--apply" => apply = true,
            "--no-claude-md" => options.include_claude_md = false,
            "--no-skills" => options.include_skills = false,
            "--no-settings" => options.include_settings = false,
            "--include-hooks" => options.include_hooks = true,
            "--json" => json = true,
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other => {
                return Err(BasakaError::Internal(format!(
                    "unknown import argument: {other}"
                )))
            }
        }
    }
    let conversation = conversation
        .ok_or_else(|| BasakaError::Internal(format!("--conversation is required\n{}", usage())))?;
    Ok(ImportArgs {
        conversation,
        source,
        options,
        apply,
        json,
    })
}

fn print_plan(plan: &ImportPlan) {
    println!(
        "import plan: {} -> {}",
        plan.source_dir.display(),
        plan.dest_dir.display()
    );
    if plan.items.is_empty() {
        println!("  (no items selected or found)");
    }
    for item in &plan.items {
        let action = match item.action {
            ImportAction::Create => "create",
            ImportAction::Overwrite => "overwrite",
            ImportAction::Unchanged => "unchanged",
        };
        println!(
            "  {action:<9} {:<10} {} ({} bytes)",
            format!("{:?}", item.kind).to_lowercase(),
            item.relative_path,
            item.bytes
        );
    }
    if !plan.settings_keys.is_empty() {
        println!("  settings keys: {}", plan.settings_keys.join(", "));
    }
    if !plan.skipped_settings_keys.is_empty() {
        println!(
            "  skipped settings keys: {}",
            plan.skipped_settings_keys.join(", ")
        );
    }
    for missing in &plan.missing {
        println!("  missing in source: {missing}");
    }
    for warning in &plan.warnings {
        println!("  note: {warning}");
    }
    if !plan
        .items
        .iter()
        .any(|item| item.action != ImportAction::Unchanged)
    {
        println!("everything is up to date");
    } else {
        println!("dry-run: pass --apply to write files");
    }
}

fn run_import(args: ImportArgs) -> Result<()> {
    let home = basaka_home()?;
    let dest_dir = config_dir_in(&home, &args.conversation)?;
    let source_dir = match args.source {
        Some(dir) => dir,
        None => user_claude_config_dir()?,
    };
    let plan = plan_import(&source_dir, &dest_dir, &args.options)?;
    if args.apply {
        let report = apply_import(&plan)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "applied {} file(s), {} unchanged, dest {}",
                report.applied.len(),
                report.unchanged.len(),
                report.dest_dir.display()
            );
            for item in &report.applied {
                println!("  wrote {}", item.relative_path);
            }
        }
    } else if args.json {
        println!("{}", serde_json::to_string_pretty(&plan)?);
    } else {
        print_plan(&plan);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("import") => parse_import_args(args.into_iter().skip(1)).and_then(run_import),
        Some("--help") | Some("-h") | None => {
            println!("{}", usage());
            return;
        }
        Some(other) => Err(BasakaError::Internal(format!(
            "unknown subcommand: {other}\n{}",
            usage()
        ))),
    };
    if let Err(err) = result {
        eprintln!("basaka: {err}");
        std::process::exit(1);
    }
}
