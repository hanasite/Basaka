//! `basaka-engine` CLI: open a repository (optional) and serve the loopback
//! HTTP RPC service. Prints one JSON line with the listening address.

use std::io::Write;
use std::path::PathBuf;

use basaka_core::{BasakaError, Result};
use basaka_engine::{load_or_create_token, resolve_token_file, start_server, RepoService};
use serde_json::json;

struct Cli {
    repo: Option<PathBuf>,
    port: u16,
    token_file: Option<PathBuf>,
}

fn parse_args() -> Result<Cli> {
    let mut repo = None;
    let mut port = 0u16;
    let mut token_file = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--repo" => {
                let value = args
                    .next()
                    .ok_or_else(|| BasakaError::Internal("--repo requires a path".into()))?;
                repo = Some(PathBuf::from(value));
            }
            "--port" => {
                let value = args
                    .next()
                    .ok_or_else(|| BasakaError::Internal("--port requires a number".into()))?;
                port = value.parse::<u16>().map_err(|_| {
                    BasakaError::Internal(format!("invalid --port value: {value}"))
                })?;
            }
            "--token-file" => {
                let value = args.next().ok_or_else(|| {
                    BasakaError::Internal("--token-file requires a path".into())
                })?;
                token_file = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                println!(
                    "usage: basaka-engine [--repo <path>] [--port <port>] [--token-file <path>]"
                );
                std::process::exit(0);
            }
            other => {
                return Err(BasakaError::Internal(format!(
                    "unknown argument: {other}"
                )))
            }
        }
    }
    Ok(Cli {
        repo,
        port,
        token_file,
    })
}

async fn run() -> Result<()> {
    let cli = parse_args()?;
    let token_path = resolve_token_file(cli.token_file.as_deref())?;
    let token = load_or_create_token(&token_path)?;

    let service = match &cli.repo {
        Some(path) => Some(RepoService::open(path).await?),
        None => None,
    };
    // Best-effort background reconciliation; the periodic scan is the safety
    // net for external git operations.
    let _watcher = service
        .as_ref()
        .and_then(|service| basaka_engine::start_watcher(service).ok());
    let _reconcile = service
        .as_ref()
        .map(|service| service.spawn_default_reconciliation());

    let server = start_server(service, cli.port, token).await?;
    let addr = server.addr();
    let line = json!({
        "address": addr.to_string(),
        "port": addr.port(),
    });
    println!("{line}");
    std::io::stdout().flush().ok();

    // Graceful stop on Ctrl-C (Windows and Unix). [pending verification]
    // SIGTERM on Unix is not separately handled in v0.1.
    let _ = tokio::signal::ctrl_c().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("basaka-engine: {err}");
        std::process::exit(1);
    }
}
