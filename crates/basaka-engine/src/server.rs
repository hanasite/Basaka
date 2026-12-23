//! Minimal loopback HTTP service for the engine (axum).
//!
//! Security model: bind 127.0.0.1 only, require `Authorization: Bearer
//! <token>`, validate `Host` and reject browser `Origin` headers that are not
//! the loopback origin of this server.
//!
//! Endpoints:
//! - `POST /rpc` with `{"method": "...", "params": {...}}`
//! - `GET /events?since_seq=N&limit=M` returning a JSON array of events

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::header::{AUTHORIZATION, HOST, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use basaka_core::merge::MergeStrategy;
use basaka_core::worktree::{ScanTrigger, WorktreeBranch, WorktreeCreateSpec};
use basaka_core::{BasakaError, Result};
use basaka_git::DiffScope;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::service::RepoService;

pub const DEFAULT_EVENT_LIMIT: usize = 100;
pub const MAX_EVENT_LIMIT: usize = 1000;

struct AppState {
    service: RwLock<Option<RepoService>>,
    token: String,
    port: u16,
}

/// Handle to a running server. Dropping without `shutdown` aborts the task.
pub struct RunningServer {
    addr: SocketAddr,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Start the local server on 127.0.0.1:`port` (0 = ephemeral).
pub async fn start_server(
    initial: Option<RepoService>,
    port: u16,
    token: String,
) -> Result<RunningServer> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(BasakaError::Io)?;
    let addr = listener.local_addr().map_err(BasakaError::Io)?;
    let state = Arc::new(AppState {
        service: RwLock::new(initial),
        token,
        port: addr.port(),
    });
    let app = Router::new()
        .route("/rpc", post(rpc_handler))
        .route("/events", get(events_handler))
        .with_state(state);

    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });
    Ok(RunningServer {
        addr,
        shutdown: Some(tx),
        task: Some(task),
    })
}

/// Resolve the token file path: explicit argument, then `BASAKA_TOKEN_FILE`,
/// then `~/.basaka/engine.token`.
///
/// [pending verification] default file permissions are 0600 on Unix; on
/// Windows the file inherits the user profile ACLs.
pub fn resolve_token_file(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    if let Ok(raw) = std::env::var("BASAKA_TOKEN_FILE") {
        if !raw.trim().is_empty() {
            return Ok(PathBuf::from(raw));
        }
    }
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .ok_or_else(|| BasakaError::Internal("cannot determine home directory".into()))?;
    Ok(PathBuf::from(home).join(".basaka").join("engine.token"))
}

/// Read an existing token file or create one with a fresh random token.
pub fn load_or_create_token(path: &Path) -> Result<String> {
    if path.exists() {
        return read_token(path);
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(format!("{token}\n").as_bytes())?;
            file.flush()?;
            restrict_token_permissions(path)?;
            Ok(token)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => read_token(path),
        Err(err) => Err(BasakaError::Io(err)),
    }
}

fn read_token(path: &Path) -> Result<String> {
    let token = std::fs::read_to_string(path)?.trim().to_string();
    if token.is_empty() {
        return Err(BasakaError::Internal(format!(
            "token file is empty: {}",
            path.display()
        )));
    }
    Ok(token)
}

#[cfg(unix)]
fn restrict_token_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_token_permissions(_path: &Path) -> Result<()> {
    // [pending verification] Windows ACLs are inherited from the user profile.
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max = a.len().max(b.len());
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

fn host_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(raw) = headers.get(HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let host = raw.trim().to_ascii_lowercase();
    let (name, port_part) = match host.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') => (name.to_string(), Some(port.to_string())),
        _ => (host.clone(), None),
    };
    if name != "127.0.0.1" && name != "localhost" {
        return false;
    }
    match port_part {
        Some(port_str) => port_str.parse::<u16>().ok() == Some(port),
        None => true,
    }
}

fn origin_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let origin = origin.trim();
    let loopback = format!("http://127.0.0.1:{port}");
    let localhost = format!("http://localhost:{port}");
    origin.eq_ignore_ascii_case(&loopback) || origin.eq_ignore_ascii_case(&localhost)
}

fn token_ok(headers: &HeaderMap, expected: &str) -> bool {
    let Some(value) = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(token) = value.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected.as_bytes())
}

fn forbidden(message: &str) -> Response {
    rpc_error(StatusCode::FORBIDDEN, "FORBIDDEN", message)
}

fn unauthorized() -> Response {
    rpc_error(
        StatusCode::UNAUTHORIZED,
        "UNAUTHORIZED",
        "missing or invalid bearer token",
    )
}

fn rpc_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "ok": false,
            "error": { "code": code, "message": message }
        })),
    )
        .into_response()
}

fn authorize(state: &AppState, headers: &HeaderMap) -> std::result::Result<(), Response> {
    if !host_allowed(headers, state.port) {
        return Err(forbidden("Host header is not a loopback address for this server"));
    }
    if !origin_allowed(headers, state.port) {
        return Err(forbidden("Origin header is not allowed"));
    }
    if !token_ok(headers, &state.token) {
        return Err(unauthorized());
    }
    Ok(())
}

#[derive(Deserialize, Default)]
struct EmptyParams {}

#[derive(Deserialize)]
struct RpcRequest {
    method: String,
    #[serde(default)]
    params: Value,
}

struct RpcCallError {
    status: StatusCode,
    code: String,
    message: String,
}

impl RpcCallError {
    fn bad(code: &str, message: impl Into<String>) -> Self {
        RpcCallError {
            status: StatusCode::BAD_REQUEST,
            code: code.to_string(),
            message: message.into(),
        }
    }

    fn basaka(err: BasakaError) -> Self {
        RpcCallError {
            status: StatusCode::OK,
            code: err.code().to_string(),
            message: err.to_string(),
        }
    }
}

fn parse_params<T: DeserializeOwned>(params: Value) -> std::result::Result<T, RpcCallError> {
    let value = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(value)
        .map_err(|err| RpcCallError::bad("INVALID_PARAMS", format!("invalid params: {err}")))
}

fn to_value<T: serde::Serialize>(value: &T) -> std::result::Result<Value, RpcCallError> {
    serde_json::to_value(value).map_err(|err| RpcCallError::basaka(err.into()))
}

async fn require_service(
    state: &Arc<AppState>,
) -> std::result::Result<RepoService, RpcCallError> {
    state
        .service
        .read()
        .await
        .clone()
        .ok_or_else(|| RpcCallError::bad("NO_REPOSITORY", "no repository open; call repo.open"))
}

async fn rpc_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let request: RpcRequest = match serde_json::from_str(&body) {
        Ok(request) => request,
        Err(err) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                "INVALID_REQUEST",
                &format!("invalid JSON request: {err}"),
            )
        }
    };
    match dispatch(&state, &request.method, request.params).await {
        Ok(result) => (StatusCode::OK, Json(json!({ "ok": true, "result": result })))
            .into_response(),
        Err(err) => rpc_error(err.status, &err.code, &err.message),
    }
}

async fn dispatch(
    state: &Arc<AppState>,
    method: &str,
    params: Value,
) -> std::result::Result<Value, RpcCallError> {
    match method {
        "repo.open" => {
            #[derive(Deserialize)]
            struct Params {
                path: String,
            }
            let params = parse_params::<Params>(params)?;
            // Reuse the active service when the same repository is opened
            // again so we do not create a second store connection/watcher.
            let active = state.service.read().await.clone();
            if let Some(service) = active {
                let probe_path = params.path.clone();
                let probe = tokio::task::spawn_blocking(move || basaka_git::open(&probe_path))
                    .await
                    .map_err(|err| {
                        RpcCallError::basaka(BasakaError::Internal(format!(
                            "blocking task failed: {err}"
                        )))
                    })?
                    .map_err(RpcCallError::basaka)?;
                if probe.id() == service.repo_id() {
                    return Ok(json!({
                        "repo_id": service.repo_id(),
                        "repository": service.repo_info(),
                        "latest_seq": service.store().latest_seq().map_err(|e| RpcCallError::basaka(e))?,
                    }));
                }
            }
            let service = RepoService::open(&params.path)
                .await
                .map_err(RpcCallError::basaka)?;
            let result = json!({
                "repo_id": service.repo_id(),
                "repository": service.repo_info(),
                "latest_seq": service.store().latest_seq().map_err(|e| RpcCallError::basaka(e))?,
            });
            *state.service.write().await = Some(service);
            Ok(result)
        }
        "repo.scan" => {
            parse_params::<EmptyParams>(params)?;
            let service = require_service(state).await?;
            let report = service
                .scan_now(ScanTrigger::Manual)
                .await
                .map_err(RpcCallError::basaka)?;
            let latest_seq = service
                .store()
                .latest_seq()
                .map_err(RpcCallError::basaka)?;
            Ok(json!({
                "trigger": report.trigger,
                "changed_count": report.changed_count,
                "events": report.events,
                "latest_seq": latest_seq,
            }))
        }
        "graph.page" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                tips: Option<Vec<String>>,
                #[serde(default = "default_graph_limit")]
                limit: usize,
                #[serde(default)]
                skip: usize,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let commits = service
                .graph_page(params.tips.as_deref(), params.limit, params.skip)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&commits)
        }
        "refs.list" => {
            parse_params::<EmptyParams>(params)?;
            let service = require_service(state).await?;
            let refs = service.refs_list().await.map_err(RpcCallError::basaka)?;
            to_value(&refs)
        }
        "worktree.list" => {
            parse_params::<EmptyParams>(params)?;
            let service = require_service(state).await?;
            let worktrees = service
                .worktree_list()
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&worktrees)
        }
        "worktree.create" => {
            #[derive(Deserialize)]
            struct Params {
                path: String,
                #[serde(default)]
                branch: Option<WorktreeBranch>,
                #[serde(default)]
                start_ref: Option<String>,
            }
            let params = parse_params::<Params>(params)?;
            let branch = params
                .branch
                .ok_or_else(|| RpcCallError::bad("INVALID_PARAMS", "branch is required"))?;
            let service = require_service(state).await?;
            let created = service
                .worktree_create(
                    Path::new(&params.path),
                    WorktreeCreateSpec {
                        branch,
                        start_ref: params.start_ref,
                    },
                )
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&created)
        }
        "worktree.remove" => {
            #[derive(Deserialize)]
            struct Params {
                path: String,
                #[serde(default)]
                force: bool,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            service
                .worktree_remove(Path::new(&params.path), params.force)
                .await
                .map_err(RpcCallError::basaka)?;
            Ok(json!({ "removed": true }))
        }
        "status.get" => {
            parse_params::<EmptyParams>(params)?;
            let service = require_service(state).await?;
            let status = service.status_get().await.map_err(RpcCallError::basaka)?;
            to_value(&status)
        }
        "diff.commit" => {
            #[derive(Deserialize)]
            struct Params {
                oid: String,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let diff = service
                .diff_commit(&params.oid)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&diff)
        }
        "diff.worktree" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                worktree: Option<String>,
                #[serde(default)]
                scope: Option<DiffScope>,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let diff = service
                .diff_worktree(params.worktree.as_deref(), params.scope.unwrap_or(DiffScope::All))
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&diff)
        }
        "diff.branch" => {
            #[derive(Deserialize)]
            struct Params {
                base: String,
                branch: String,
                #[serde(default)]
                worktree: Option<String>,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let diff = service
                .diff_branch(&params.base, &params.branch, params.worktree.as_deref())
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&diff)
        }
        "merge.create" => {
            #[derive(Deserialize)]
            struct Params {
                source_ref: String,
                target_ref: String,
                strategy: MergeStrategy,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_create(&params.source_ref, &params.target_ref, params.strategy)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.preflight" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_preflight(&params.gate_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.approve" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
                #[serde(default = "default_approved_by")]
                approved_by: String,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_approve(&params.gate_id, &params.approved_by)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.execute" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_execute(&params.gate_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.cancel" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_cancel(&params.gate_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.reject" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
                #[serde(default)]
                reason: Option<String>,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_reject(&params.gate_id, params.reason.as_deref())
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.get" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<Params>(params)?;
            let service = require_service(state).await?;
            let gate = service
                .merge_get(&params.gate_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.list" => {
            parse_params::<EmptyParams>(params)?;
            let service = require_service(state).await?;
            let gates = service.merge_list().await.map_err(RpcCallError::basaka)?;
            to_value(&gates)
        }
        "events.subscribe" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                since_seq: Option<i64>,
                #[serde(default)]
                limit: Option<usize>,
            }
            let params = parse_params::<Params>(params)?;
            let since_seq = params.since_seq.unwrap_or(0);
            let limit = params
                .limit
                .unwrap_or(DEFAULT_EVENT_LIMIT)
                .min(MAX_EVENT_LIMIT);
            let service = require_service(state).await?;
            let events = service
                .run_blocking(move |service| service.store().events_since(since_seq, limit))
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&events)
        }
        other => Err(RpcCallError {
            status: StatusCode::BAD_REQUEST,
            code: "UNKNOWN_METHOD".to_string(),
            message: format!("unknown RPC method: {other}"),
        }),
    }
}

fn default_graph_limit() -> usize {
    100
}

fn default_approved_by() -> String {
    "human".to_string()
}

async fn events_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let since_seq = match parse_query_i64(query.get("since_seq")) {
        Ok(value) => value,
        Err(message) => return rpc_error(StatusCode::BAD_REQUEST, "INVALID_PARAMS", &message),
    };
    let limit = match parse_query_usize(query.get("limit")) {
        Ok(Some(value)) => value.min(MAX_EVENT_LIMIT),
        Ok(None) => DEFAULT_EVENT_LIMIT,
        Err(message) => return rpc_error(StatusCode::BAD_REQUEST, "INVALID_PARAMS", &message),
    };
    let service = match require_service(&state).await {
        Ok(service) => service,
        Err(err) => return rpc_error(err.status, &err.code, &err.message),
    };
    match service
        .run_blocking(move |service| service.store().events_since(since_seq, limit))
        .await
    {
        Ok(events) => (StatusCode::OK, Json(events)).into_response(),
        Err(err) => rpc_error(StatusCode::OK, err.code(), &err.to_string()),
    }
}

fn parse_query_i64(raw: Option<&String>) -> std::result::Result<i64, String> {
    match raw {
        None => Ok(0),
        Some(value) => value
            .parse::<i64>()
            .map_err(|_| format!("invalid since_seq: {value}")),
    }
}

fn parse_query_usize(raw: Option<&String>) -> std::result::Result<Option<usize>, String> {
    match raw {
        None => Ok(None),
        Some(value) => value
            .parse::<usize>()
            .map(Some)
            .map_err(|_| format!("invalid limit: {value}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_validation_allows_only_loopback_with_matching_port() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, "127.0.0.1:1234".parse().unwrap());
        assert!(host_allowed(&headers, 1234));
        headers.insert(HOST, "localhost:1234".parse().unwrap());
        assert!(host_allowed(&headers, 1234));
        headers.insert(HOST, "127.0.0.1:9999".parse().unwrap());
        assert!(!host_allowed(&headers, 1234));
        headers.insert(HOST, "evil.example".parse().unwrap());
        assert!(!host_allowed(&headers, 1234));
        headers.remove(HOST);
        assert!(!host_allowed(&headers, 1234));
    }

    #[test]
    fn origin_validation_rejects_browser_origins_except_loopback() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers, 1234));
        headers.insert(ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!origin_allowed(&headers, 1234));
        headers.insert(ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        assert!(origin_allowed(&headers, 1234));
        headers.insert(ORIGIN, "http://127.0.0.1:5555".parse().unwrap());
        assert!(!origin_allowed(&headers, 1234));
        headers.insert(ORIGIN, "null".parse().unwrap());
        assert!(!origin_allowed(&headers, 1234));
    }

    #[test]
    fn token_file_is_created_and_reused() {
        let dir = std::env::temp_dir().join(format!(
            "basaka-token-test-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let path = dir.join("engine.token");
        let first = load_or_create_token(&path).unwrap();
        assert!(!first.is_empty());
        assert_eq!(load_or_create_token(&path).unwrap(), first);
        assert_eq!(resolve_token_file(Some(&path)).unwrap(), path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn constant_time_eq_handles_mismatches() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"", b"a"));
    }
}
