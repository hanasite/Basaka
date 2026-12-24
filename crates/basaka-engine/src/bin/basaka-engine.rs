//! `basaka-engine` CLI: open a repository (optional) and serve the loopback
//! HTTP RPC service. Prints one JSON line with the listening address.

use std::io::Write;
use std::path::PathBuf;

use basaka_core::agent::IsolationMode;
use basaka_core::{BasakaError, Result};
use basaka_engine::{
    load_or_create_token, resolve_token_file, start_server, RepoService, BASAKA_ISOLATION_ENV,
};
use serde_json::json;

struct Cli {
    repo: Option<PathBuf>,
    port: u16,
    token_file: Option<PathBuf>,
    isolation: Option<IsolationMode>,
}

fn parse_isolation(raw: &str) -> Result<IsolationMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "isolated" | "a" => Ok(IsolationMode::Isolated),
        "shared" | "b" => Ok(IsolationMode::Shared),
        other => Err(BasakaError::Internal(format!(
            "invalid --isolation value: {other} (expected isolated|shared)"
        ))),
    }
}

fn parse_args() -> Result<Cli> {
    let mut repo = None;
    let mut port = 0u16;
    let mut token_file = None;
    let mut isolation = None;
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
                port = value
                    .parse::<u16>()
                    .map_err(|_| BasakaError::Internal(format!("invalid --port value: {value}")))?;
            }
            "--token-file" => {
                let value = args
                    .next()
                    .ok_or_else(|| BasakaError::Internal("--token-file requires a path".into()))?;
                token_file = Some(PathBuf::from(value));
            }
            "--isolation" => {
                let value = args.next().ok_or_else(|| {
                    BasakaError::Internal("--isolation requires isolated|shared".into())
                })?;
                isolation = Some(parse_isolation(&value)?);
            }
            "--version" | "-V" => {
                println!("basaka-engine {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!(
                    "usage: basaka-engine [--repo <path>] [--port <port>] [--token-file <path>] [--isolation isolated|shared]"
                );
                std::process::exit(0);
            }
            other => return Err(BasakaError::Internal(format!("unknown argument: {other}"))),
        }
    }
    Ok(Cli {
        repo,
        port,
        token_file,
        isolation,
    })
}

async fn run() -> Result<()> {
    let cli = parse_args()?;
    if let Some(isolation) = cli.isolation {
        let value = match isolation {
            IsolationMode::Isolated => "isolated",
            IsolationMode::Shared => "shared",
        };
        std::env::set_var(BASAKA_ISOLATION_ENV, value);
    }
    let token_path = resolve_token_file(cli.token_file.as_deref())?;
    let token = load_or_create_token(&token_path)?;

    let service = match &cli.repo {
        Some(path) => Some(RepoService::open(path).await?),
        None => None,
    };
    // The server owns the background watcher and periodic reconciliation
    // lifecycle (started on open, replaced on repo switch, stopped on drop).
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
