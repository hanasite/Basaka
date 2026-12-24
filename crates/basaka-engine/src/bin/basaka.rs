//! `basaka` CLI: user-facing utility commands.
//!
//! Implemented subcommand:
//! - `basaka import` copies selected user-global Claude items (CLAUDE.md,
//!   skills/, settings without hooks/env) into a conversation's isolated
//!   config dir. Dry-run by default; pass `--apply` to write.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use basaka_core::{BasakaError, Result};
use basaka_engine::{
    apply_import, basaka_home, config_dir_in, export_logs, plan_import, resolve_token_file,
    user_claude_config_dir, ImportAction, ImportOptions, ImportPlan,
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
     [--no-claude-md] [--no-skills] [--no-settings] [--include-hooks] [--json]\n       \
     basaka logs export --output <dir> [--json]\n       \
     basaka rpc <method> [--params <json>] [--addr host:port] [--token <t>] [--token-file <path>]\n       \
     basaka events [--since-seq N] [--limit M] [--follow] [--addr host:port] [--token <t>] [--token-file <path>]\n       \
     basaka --version"
}

struct LogsArgs {
    output: PathBuf,
    json: bool,
}

fn parse_logs_args(mut args: impl Iterator<Item = String>) -> Result<LogsArgs> {
    match args.next().as_deref() {
        Some("export") => {}
        Some("--help") | Some("-h") | None => {
            println!("usage: basaka logs export --output <dir> [--json]");
            std::process::exit(0);
        }
        Some(other) => {
            return Err(BasakaError::Internal(format!(
                "unknown logs subcommand: {other}"
            )))
        }
    }
    let mut output = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--output" | "-o" => {
                let value = args.next().ok_or_else(|| {
                    BasakaError::Internal("--output requires a directory path".into())
                })?;
                output = Some(PathBuf::from(value));
            }
            "--json" => json = true,
            "--help" | "-h" => {
                println!("usage: basaka logs export --output <dir> [--json]");
                std::process::exit(0);
            }
            other => {
                return Err(BasakaError::Internal(format!(
                    "unknown logs export argument: {other}"
                )))
            }
        }
    }
    let output = output
        .ok_or_else(|| BasakaError::Internal("--output is required for logs export".into()))?;
    Ok(LogsArgs { output, json })
}

fn run_logs(args: LogsArgs) -> Result<()> {
    let report = export_logs(&args.output)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "exported {} log file(s) to {}",
            report.files.len(),
            report.output_dir.display()
        );
        for file in &report.files {
            println!("  {file}");
        }
        println!("diagnostics: {}", report.diagnostics_path.display());
    }
    Ok(())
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


// ---------------------------------------------------------------------------
// Generic engine RPC / events CLI (agent-friendly)
// ---------------------------------------------------------------------------

const DEFAULT_ENGINE_ADDR: &str = "127.0.0.1:19876";

#[derive(Default)]
struct CommonArgs {
    addr: Option<String>,
    token: Option<String>,
    token_file: Option<String>,
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    args.next()
        .ok_or_else(|| BasakaError::Internal(format!("{flag} requires a value")))
}

fn resolve_engine_addr(addr: Option<String>) -> Result<String> {
    let raw = addr
        .or_else(|| {
            std::env::var("BASAKA_ENGINE_ADDR")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_ENGINE_ADDR.to_string());
    let addr = raw.trim().to_string();
    let (host, port) = addr.rsplit_once(':').ok_or_else(|| {
        BasakaError::Internal(format!("invalid engine address (expected host:port): {addr}"))
    })?;
    let host_lower = host.to_ascii_lowercase();
    if host_lower != "127.0.0.1" && host_lower != "localhost" {
        return Err(BasakaError::Internal(format!(
            "refusing non-loopback engine address: {addr}"
        )));
    }
    if port.parse::<u16>().is_err() {
        return Err(BasakaError::Internal(format!(
            "invalid port in engine address: {addr}"
        )));
    }
    Ok(format!("{host}:{port}"))
}

fn resolve_engine_token(common: &CommonArgs) -> Result<String> {
    if let Some(token) = &common.token {
        return Ok(token.trim().to_string());
    }
    if let Ok(env_token) = std::env::var("BASAKA_ENGINE_TOKEN") {
        let trimmed = env_token.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let path = match &common.token_file {
        Some(path) => PathBuf::from(path),
        None => match std::env::var("BASAKA_TOKEN_FILE") {
            Ok(raw) if !raw.trim().is_empty() => PathBuf::from(raw.trim()),
            _ => resolve_token_file(None)?,
        },
    };
    let text = std::fs::read_to_string(&path).map_err(|err| {
        BasakaError::Internal(format!("cannot read token file {}: {err}", path.display()))
    })?;
    let token = text.trim().to_string();
    if token.is_empty() {
        return Err(BasakaError::Internal(format!(
            "token file is empty: {}",
            path.display()
        )));
    }
    Ok(token)
}

struct HttpResponse {
    status: u16,
    body: String,
}

fn find_crlf(raw: &[u8]) -> Option<usize> {
    raw.windows(2).position(|pair| pair == b"\r\n")
}

fn decode_chunked(raw: &[u8]) -> String {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(pos) = find_crlf(rest) {
        let size_line = String::from_utf8_lossy(&rest[..pos]);
        let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
        let after = &rest[pos + 2..];
        if size == 0 || after.len() < size {
            break;
        }
        out.extend_from_slice(&after[..size]);
        rest = after[size..].strip_prefix(b"\r\n").unwrap_or(&after[size..]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn http_request(
    addr: &str,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> Result<HttpResponse> {
    let mut stream = TcpStream::connect(addr)
        .map_err(|err| BasakaError::Internal(format!("connect to engine at {addr}: {err}")))?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n"
    );
    if let Some(body) = body {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream
        .write_all(request.as_bytes())
        .map_err(|err| BasakaError::Internal(format!("write request to engine: {err}")))?;
    stream
        .flush()
        .map_err(|err| BasakaError::Internal(format!("flush request to engine: {err}")))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|err| BasakaError::Internal(format!("read response from engine: {err}")))?;
    let head_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| BasakaError::Internal("malformed HTTP response from engine".into()))?;
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let raw_body = &raw[head_end + 4..];
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let chunked = head
        .lines()
        .any(|line| line.to_ascii_lowercase().contains("transfer-encoding: chunked"));
    let body = if chunked {
        decode_chunked(raw_body)
    } else {
        String::from_utf8_lossy(raw_body).into_owned()
    };
    Ok(HttpResponse { status, body })
}

/// Print an engine error envelope to stderr and exit 1.
fn exit_with_engine_error(body: &str) -> ! {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if value.get("ok").and_then(|ok| ok.as_bool()) == Some(false) {
            println_err_json(&value);
            std::process::exit(1);
        }
    }
    let message = body.trim();
    let envelope = serde_json::json!({
        "ok": false,
        "code": "ENGINE_ERROR",
        "message": if message.is_empty() { "engine returned an error" } else { message },
    });
    println_err_json(&envelope);
    std::process::exit(1);
}

fn println_err_json(value: &serde_json::Value) {
    let text = serde_json::to_string(value)
        .unwrap_or_else(|_| "{\"ok\":false,\"code\":\"ENGINE_ERROR\"}".to_string());
    eprintln!("{text}");
}

struct RpcArgs {
    method: String,
    params: Option<String>,
    common: CommonArgs,
}

fn parse_rpc_args(mut args: impl Iterator<Item = String>) -> Result<RpcArgs> {
    let mut method: Option<String> = None;
    let mut params = None;
    let mut common = CommonArgs::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--params" | "-p" => params = Some(next_value(&mut args, "--params")?),
            "--addr" => common.addr = Some(next_value(&mut args, "--addr")?),
            "--token" => common.token = Some(next_value(&mut args, "--token")?),
            "--token-file" => common.token_file = Some(next_value(&mut args, "--token-file")?),
            "--help" | "-h" => {
                println!("usage: basaka rpc <method> [--params <json>] [--addr host:port] [--token <t>] [--token-file <path>]");
                std::process::exit(0);
            }
            other if other.starts_with('-') => {
                return Err(BasakaError::Internal(format!(
                    "unknown rpc argument: {other}"
                )))
            }
            other => {
                if method.is_some() {
                    return Err(BasakaError::Internal(format!(
                        "unexpected argument: {other}"
                    )));
                }
                method = Some(other.to_string());
            }
        }
    }
    let method =
        method.ok_or_else(|| BasakaError::Internal(format!("rpc requires <method>\n{}", usage())))?;
    Ok(RpcArgs {
        method,
        params,
        common,
    })
}

fn run_rpc(args: RpcArgs) -> Result<()> {
    let params_text = args.params.unwrap_or_else(|| "{}".to_string());
    let params: serde_json::Value = serde_json::from_str(&params_text)
        .map_err(|err| BasakaError::Internal(format!("invalid --params JSON: {err}")))?;
    let addr = resolve_engine_addr(args.common.addr.clone())?;
    let token = resolve_engine_token(&args.common)?;
    let body = serde_json::json!({ "method": args.method, "params": params }).to_string();
    let response = http_request(&addr, "POST", "/rpc", &token, Some(&body))?;
    let parsed: serde_json::Value = serde_json::from_str(&response.body)
        .map_err(|_| BasakaError::Internal(format!("invalid JSON response: {}", response.body)))?;
    if parsed.get("ok").and_then(|ok| ok.as_bool()) == Some(true) {
        let result = parsed.get("result").cloned().unwrap_or(serde_json::Value::Null);
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if response.status != 200 || parsed.get("ok").and_then(|ok| ok.as_bool()) == Some(false) {
        exit_with_engine_error(&response.body);
    }
    Ok(())
}

struct EventsArgs {
    since_seq: i64,
    limit: usize,
    follow: bool,
    common: CommonArgs,
}

fn parse_events_args(mut args: impl Iterator<Item = String>) -> Result<EventsArgs> {
    let mut since_seq = 0i64;
    let mut limit = 100usize;
    let mut follow = false;
    let mut common = CommonArgs::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--since-seq" => {
                let value = next_value(&mut args, "--since-seq")?;
                since_seq = value
                    .parse::<i64>()
                    .map_err(|_| BasakaError::Internal(format!("invalid --since-seq: {value}")))?;
            }
            "--limit" => {
                let value = next_value(&mut args, "--limit")?;
                limit = value
                    .parse::<usize>()
                    .map_err(|_| BasakaError::Internal(format!("invalid --limit: {value}")))?;
            }
            "--follow" | "-f" => follow = true,
            "--addr" => common.addr = Some(next_value(&mut args, "--addr")?),
            "--token" => common.token = Some(next_value(&mut args, "--token")?),
            "--token-file" => common.token_file = Some(next_value(&mut args, "--token-file")?),
            "--help" | "-h" => {
                println!("usage: basaka events [--since-seq N] [--limit M] [--follow] [--addr host:port] [--token <t>] [--token-file <path>]");
                std::process::exit(0);
            }
            other => {
                return Err(BasakaError::Internal(format!(
                    "unknown events argument: {other}"
                )))
            }
        }
    }
    if limit == 0 {
        return Err(BasakaError::Internal("--limit must be greater than 0".into()));
    }
    Ok(EventsArgs {
        since_seq,
        limit,
        follow,
        common,
    })
}

fn run_events(args: EventsArgs) -> Result<()> {
    let addr = resolve_engine_addr(args.common.addr.clone())?;
    let token = resolve_engine_token(&args.common)?;
    let mut since_seq = args.since_seq;
    loop {
        let path = format!("/events?since_seq={since_seq}&limit={}", args.limit);
        let response = http_request(&addr, "GET", &path, &token, None)?;
        if response.status != 200 {
            exit_with_engine_error(&response.body);
        }
        let parsed: serde_json::Value = serde_json::from_str(&response.body)
            .map_err(|_| BasakaError::Internal(format!("invalid JSON response: {}", response.body)))?;
        let Some(events) = parsed.as_array() else {
            exit_with_engine_error(&response.body);
        };
        let mut last_seq = since_seq;
        for event in events {
            if let Some(seq) = event.get("seq").and_then(|seq| seq.as_i64()) {
                if seq > last_seq {
                    last_seq = seq;
                }
            }
            println!("{}", serde_json::to_string(event)?);
        }
        since_seq = last_seq;
        let count = events.len();
        if !args.follow {
            break;
        }
        if count < args.limit {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("import") => parse_import_args(args.into_iter().skip(1)).and_then(run_import),
        Some("logs") => parse_logs_args(args.into_iter().skip(1)).and_then(run_logs),
        Some("rpc") => parse_rpc_args(args.into_iter().skip(1)).and_then(run_rpc),
        Some("events") => parse_events_args(args.into_iter().skip(1)).and_then(run_events),
        Some("--version") | Some("-V") => {
            println!("basaka {}", env!("CARGO_PKG_VERSION"));
            return;
        }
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
