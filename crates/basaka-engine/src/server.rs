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

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, Request, State};
use axum::http::header::{AUTHORIZATION, HOST, ORIGIN, VARY};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use basaka_core::agent::ConversationKind;
use basaka_core::event::EventEnvelope;
use basaka_core::lane::LaneDisplayConfig;
use basaka_core::merge::MergeStrategy;
use basaka_core::worktree::{ScanTrigger, WorktreeBranch, WorktreeCreateSpec};
use basaka_core::{BasakaError, Result};
use basaka_git::DiffScope;
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::hooks::HookIngestError;
use crate::logging::log_line;
use crate::runs::RunOutputChunk;
use crate::service::RepoService;
use crate::watcher::RepoWatcher;
use crate::ws::protocol::{ClientMessage, ServerMessage};
use crate::ws::{replay_decision, ReplayDecision};

pub const DEFAULT_EVENT_LIMIT: usize = 100;
pub const MAX_EVENT_LIMIT: usize = 1000;

/// An open repository together with its background monitoring tasks.
///
/// Dropping this value stops both the file watcher and the periodic
/// reconciliation loop, which is how `repo.open` replaces the previous
/// repository and how server shutdown cleans up.
struct OpenRepo {
    service: RepoService,
    // Dropping the watcher aborts its debounce task and removes OS watches.
    _watcher: Option<RepoWatcher>,
    reconcile: Option<JoinHandle<()>>,
}

impl OpenRepo {
    /// Start file watching (best-effort) and periodic reconciliation for a
    /// freshly opened service.
    fn start(service: RepoService) -> Self {
        let watcher = crate::watcher::start_watcher(&service).ok();
        let reconcile = Some(service.spawn_default_reconciliation());
        OpenRepo {
            service,
            _watcher: watcher,
            reconcile,
        }
    }
}

impl Drop for OpenRepo {
    fn drop(&mut self) {
        if let Some(handle) = self.reconcile.take() {
            handle.abort();
        }
    }
}

struct AppState {
    service: RwLock<Option<OpenRepo>>,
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
    let _ = crate::logging::init_logging();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(BasakaError::Io)?;
    let addr = listener.local_addr().map_err(BasakaError::Io)?;
    log_line(
        "info",
        "server",
        &format!("listening on 127.0.0.1:{}", addr.port()),
    );
    let hook_url = format!("http://127.0.0.1:{}/hook", addr.port());
    if let Some(service) = &initial {
        service.set_hook_base_url(hook_url);
    }
    let state = Arc::new(AppState {
        service: RwLock::new(initial.map(OpenRepo::start)),
        token,
        port: addr.port(),
    });
    let app = Router::new()
        .route("/rpc", post(rpc_handler))
        .route("/events", get(events_handler))
        .route("/hook", post(hook_handler))
        .route("/ws", get(ws_handler))
        .layer(middleware::from_fn_with_state(state.clone(), cors_middleware))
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

/// Whether a browser `Origin` may call the loopback service.
///
/// Allowed: any loopback page (dev server on another port such as
/// `http://localhost:5173`, local tools) and the Tauri webview origins
/// (`tauri://localhost`, `http://tauri.localhost`, `https://tauri.localhost`).
/// Cross-origin pages still need the bearer token, which web pages cannot
/// read, so this does not weaken authentication. Everything else is rejected.
fn origin_allowed(headers: &HeaderMap, _port: u16) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    origin_is_allowed(origin.trim())
}

fn origin_is_allowed(origin: &str) -> bool {
    let lower = origin.to_ascii_lowercase();
    if lower == "tauri://localhost" {
        return true;
    }
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    if rest.contains('/') || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return false;
    }
    let host = if let Some(stripped) = rest.strip_prefix('[') {
        let Some((host, port_part)) = stripped.split_once(']') else {
            return false;
        };
        if !port_part.is_empty() {
            let Some(port) = port_part.strip_prefix(':') else {
                return false;
            };
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
        }
        format!("[{host}]")
    } else if let Some((host, port)) = rest.rsplit_once(':') {
        if host.contains(':')
            || port.is_empty()
            || !port.chars().all(|c| c.is_ascii_digit())
        {
            return false;
        }
        host.to_string()
    } else {
        rest.to_string()
    };
    matches!(
        host.as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "tauri.localhost"
    )
}

/// Outer CORS layer: answers preflight `OPTIONS` requests for allowed
/// loopback/Tauri origins and attaches `Access-Control-Allow-Origin` to
/// responses so the Tauri webview (dev server or `tauri.localhost`) can call
/// the loopback RPC/events endpoints from a browser context.
async fn cors_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let headers = req.headers();
    let origin = headers
        .get(ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string());
    let host_ok = host_allowed(headers, state.port);
    let origin_ok = origin_allowed(headers, state.port);

    if req.method() == axum::http::Method::OPTIONS {
        if !host_ok {
            return forbidden("Host header is not a loopback address for this server");
        }
        let Some(origin) = origin.filter(|_| origin_ok) else {
            return forbidden("Origin header is not allowed");
        };
        return (
            StatusCode::NO_CONTENT,
            [
                ("access-control-allow-origin", origin),
                ("access-control-allow-methods", "GET, POST, OPTIONS".to_string()),
                (
                    "access-control-allow-headers",
                    "authorization, content-type".to_string(),
                ),
                ("access-control-max-age", "600".to_string()),
                ("vary", "Origin".to_string()),
            ],
        )
            .into_response();
    }

    let mut response = next.run(req).await;
    if let Some(origin) = origin.filter(|_| origin_ok) {
        if let Ok(value) = origin.parse() {
            response.headers_mut().insert("access-control-allow-origin", value);
        }
        response.headers_mut().insert(VARY, "Origin".parse().unwrap());
    }
    response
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
        return Err(forbidden(
            "Host header is not a loopback address for this server",
        ));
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

#[derive(Deserialize)]
struct RepoParams<T> {
    #[serde(default)]
    repo_id: Option<String>,
    #[serde(flatten)]
    params: T,
}

fn check_repo_id(
    service: &RepoService,
    repo_id: Option<&str>,
) -> std::result::Result<(), RpcCallError> {
    if let Some(id) = repo_id {
        if id != service.repo_id() {
            return Err(RpcCallError::bad(
                "INVALID_PARAMS",
                format!(
                    "repo_id {id} does not match the open repository {}",
                    service.repo_id()
                ),
            ));
        }
    }
    Ok(())
}

async fn require_service(state: &Arc<AppState>) -> std::result::Result<RepoService, RpcCallError> {
    state
        .service
        .read()
        .await
        .as_ref()
        .map(|open| open.service.clone())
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
        Ok(result) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "result": result })),
        )
            .into_response(),
        Err(err) => {
            log_line(
                "warn",
                "rpc",
                &format!(
                    "method={} code={} message={}",
                    request.method, err.code, err.message
                ),
            );
            rpc_error(err.status, &err.code, &err.message)
        }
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
            // again so we do not restart its watcher/reconciliation tasks.
            let active = state
                .service
                .read()
                .await
                .as_ref()
                .map(|open| open.service.clone());
            if let Some(service) = &active {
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
                    log_line("info", "repo", &format!("open repo_id={}", service.repo_id()));
                    return Ok(json!({
                        "repo_id": service.repo_id(),
                        "repository": service.repo_info(),
                        "latest_seq": service.store().latest_seq().map_err(RpcCallError::basaka)?,
                    }));
                }
            }
            let service = RepoService::open(&params.path)
                .await
                .map_err(RpcCallError::basaka)?;
            service.set_hook_base_url(format!("http://127.0.0.1:{}/hook", state.port));
            let result = json!({
                "repo_id": service.repo_id(),
                "repository": service.repo_info(),
                "latest_seq": service.store().latest_seq().map_err(RpcCallError::basaka)?,
            });
            // Stop live runs on the previous repository before swapping: its
            // hook URL is about to be replaced and its agent processes would
            // otherwise keep running without a manager.
            if let Some(old_service) = active {
                old_service
                    .run_manager()
                    .stop_all_runs()
                    .await
                    .map_err(RpcCallError::basaka)?;
            }
            // Start monitoring for the new repository, then swap it in;
            // dropping the previous OpenRepo aborts its watcher/reconcile tasks.
            let repo_id = service.repo_id().to_string();
            let open = OpenRepo::start(service);
            *state.service.write().await = Some(open);
            log_line("info", "repo", &format!("open repo_id={repo_id}"));
            Ok(result)
        }
        "repo.scan" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let report = service
                .scan_now(ScanTrigger::Manual)
                .await
                .map_err(RpcCallError::basaka)?;
            let latest_seq = service.store().latest_seq().map_err(RpcCallError::basaka)?;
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
                tip: Option<String>,
                #[serde(default)]
                before_oid: Option<String>,
                #[serde(default = "default_graph_limit")]
                limit: usize,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let page = service
                .graph_page_cursor(
                    params.params.tip.as_deref(),
                    params.params.before_oid.as_deref(),
                    params.params.limit,
                )
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&page)
        }
        "refs.list" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let refs = service.refs_list().await.map_err(RpcCallError::basaka)?;
            to_value(&refs)
        }
        "worktree.list" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let worktrees = service
                .worktree_list()
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&worktrees)
        }
        "lanes.list" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let lanes = service.lanes_list().await.map_err(RpcCallError::basaka)?;
            to_value(&lanes)
        }
        "lane.display_set" => {
            #[derive(Deserialize)]
            struct Params {
                key: String,
                #[serde(default)]
                title: Option<String>,
                #[serde(default)]
                color: Option<String>,
                #[serde(default)]
                order: Option<i32>,
                #[serde(default)]
                hidden: bool,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            if params.params.key.trim().is_empty() {
                return Err(RpcCallError::bad("INVALID_PARAMS", "key must not be empty"));
            }
            let config = LaneDisplayConfig {
                key: params.params.key,
                title: params.params.title,
                color: params.params.color,
                order: params.params.order,
                hidden: params.params.hidden,
            };
            let persisted = config.clone();
            service
                .run_blocking(move |service| {
                    service
                        .store()
                        .set_lane_display(service.repo_id(), &persisted)
                })
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&config)
        }
        "lane.display_clear" => {
            #[derive(Deserialize)]
            struct Params {
                key: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            if params.params.key.trim().is_empty() {
                return Err(RpcCallError::bad("INVALID_PARAMS", "key must not be empty"));
            }
            let key = params.params.key;
            service
                .run_blocking(move |service| {
                    service.store().remove_lane_display(service.repo_id(), &key)
                })
                .await
                .map_err(RpcCallError::basaka)?;
            Ok(json!({ "cleared": true }))
        }
        "profiles.list" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            to_value(&service.run_manager().list_profiles())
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
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let branch = params
                .params
                .branch
                .ok_or_else(|| RpcCallError::bad("INVALID_PARAMS", "branch is required"))?;
            let created = service
                .worktree_create(
                    Path::new(&params.params.path),
                    WorktreeCreateSpec {
                        branch,
                        start_ref: params.params.start_ref,
                    },
                )
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&created)
        }
        "worktree.remove" => {
            #[derive(Deserialize)]
            struct Params {
                worktree_id: String,
                #[serde(default)]
                force: bool,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let worktrees = service
                .worktree_list()
                .await
                .map_err(RpcCallError::basaka)?;
            let worktree = worktrees
                .iter()
                .find(|wt| wt.id == params.params.worktree_id)
                .ok_or_else(|| {
                    RpcCallError::bad(
                        "INVALID_PARAMS",
                        format!("unknown worktree_id: {}", params.params.worktree_id),
                    )
                })?;
            service
                .worktree_remove(&worktree.path, params.params.force)
                .await
                .map_err(RpcCallError::basaka)?;
            Ok(json!({ "removed": true }))
        }
        "status.get" => {
            #[derive(Deserialize)]
            struct Params {
                worktree_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let worktree = service
                .status_get_worktree(&params.params.worktree_id)
                .await
                .map_err(RpcCallError::basaka)?
                .ok_or_else(|| {
                    RpcCallError::bad(
                        "INVALID_PARAMS",
                        format!("unknown worktree_id: {}", params.params.worktree_id),
                    )
                })?;
            to_value(&worktree)
        }
        "diff.commit" => {
            #[derive(Deserialize)]
            struct Params {
                oid: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let diff = service
                .diff_commit(&params.params.oid)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&diff)
        }
        "diff.worktree" => {
            #[derive(Deserialize)]
            struct Params {
                worktree_id: String,
                scope: DiffScope,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let diff = service
                .diff_worktree(Some(&params.params.worktree_id), params.params.scope)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&diff)
        }
        "diff.branch" => {
            #[derive(Deserialize)]
            struct Params {
                branch: String,
                #[serde(default)]
                base: Option<String>,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let base = params.params.base.unwrap_or_else(|| "HEAD".to_string());
            let diff = service
                .diff_branch(&base, &params.params.branch, None)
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
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = service
                .merge_create(
                    &params.params.source_ref,
                    &params.params.target_ref,
                    params.params.strategy,
                )
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.preflight" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                gate_id: Option<String>,
                #[serde(default)]
                source_ref: Option<String>,
                #[serde(default)]
                target_ref: Option<String>,
                #[serde(default)]
                strategy: Option<MergeStrategy>,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = match params.params.gate_id {
                Some(gate_id) => service
                    .merge_preflight(&gate_id)
                    .await
                    .map_err(RpcCallError::basaka)?,
                None => {
                    let source_ref = params.params.source_ref.ok_or_else(|| {
                        RpcCallError::bad(
                            "INVALID_PARAMS",
                            "merge.preflight requires source_ref, target_ref and strategy (or gate_id)",
                        )
                    })?;
                    let target_ref = params.params.target_ref.ok_or_else(|| {
                        RpcCallError::bad("INVALID_PARAMS", "target_ref is required")
                    })?;
                    let strategy = params.params.strategy.ok_or_else(|| {
                        RpcCallError::bad("INVALID_PARAMS", "strategy is required")
                    })?;
                    service
                        .merge_preflight_new(&source_ref, &target_ref, strategy)
                        .await
                        .map_err(RpcCallError::basaka)?
                }
            };
            to_value(&gate)
        }
        "merge.approve" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
                #[serde(default = "default_approved_by")]
                approved_by: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = service
                .merge_approve(&params.params.gate_id, &params.params.approved_by)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.execute" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = service
                .merge_execute(&params.params.gate_id)
                .await
                .map_err(RpcCallError::basaka)?;
            log_line(
                "info",
                "merge",
                &format!("execute gate={} state={:?}", gate.id, gate.state),
            );
            to_value(&gate)
        }
        "merge.cancel" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = service
                .merge_cancel(&params.params.gate_id)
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
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = service
                .merge_reject(&params.params.gate_id, params.params.reason.as_deref())
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.get" => {
            #[derive(Deserialize)]
            struct Params {
                gate_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gate = service
                .merge_get(&params.params.gate_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&gate)
        }
        "merge.list" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let gates = service.merge_list().await.map_err(RpcCallError::basaka)?;
            to_value(&gates)
        }
        "conversation.create" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                kind: Option<ConversationKind>,
                #[serde(default)]
                worktree_id: Option<String>,
                #[serde(default, alias = "provider_id")]
                provider: Option<String>,
                #[serde(default, alias = "profile_id")]
                profile: Option<String>,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let conversation = service
                .run_manager()
                .create_conversation(
                    params.params.kind.unwrap_or(ConversationKind::Top),
                    params.params.worktree_id,
                    params.params.provider.as_deref(),
                    params.params.profile.as_deref(),
                )
                .map_err(RpcCallError::basaka)?;
            to_value(&conversation)
        }
        "conversation.list" => {
            let params = parse_params::<RepoParams<EmptyParams>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let conversations = service
                .run_manager()
                .list_conversations()
                .map_err(RpcCallError::basaka)?;
            to_value(&conversations)
        }
        "conversation.archive" => {
            #[derive(Deserialize)]
            struct Params {
                conversation_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let conversation_id = params.params.conversation_id;
            if manager
                .get_conversation(&conversation_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown conversation_id: {conversation_id}"),
                ));
            }
            let archived = manager
                .archive_conversation(&conversation_id)
                .map_err(RpcCallError::basaka)?;
            to_value(&archived)
        }
        "run.start" => {
            #[derive(Deserialize)]
            struct Params {
                conversation_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager().clone();
            let conversation_id = params.params.conversation_id;
            if manager
                .get_conversation(&conversation_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown conversation_id: {conversation_id}"),
                ));
            }
            let run = manager
                .start_run(&conversation_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&run)
        }
        "run.stop" => {
            #[derive(Deserialize)]
            struct Params {
                run_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager().clone();
            let run_id = params.params.run_id;
            if manager
                .get_run(&run_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown run_id: {run_id}"),
                ));
            }
            let run = manager
                .stop_run(&run_id)
                .await
                .map_err(RpcCallError::basaka)?;
            to_value(&run)
        }
        "run.input" => {
            #[derive(Deserialize)]
            struct Params {
                run_id: String,
                text: String,
                #[serde(default)]
                submit: bool,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let run_id = params.params.run_id;
            if manager
                .get_run(&run_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown run_id: {run_id}"),
                ));
            }
            let written = manager
                .input(&run_id, &params.params.text, params.params.submit)
                .map_err(RpcCallError::basaka)?;
            Ok(json!({ "run_id": run_id, "written": written }))
        }
        "run.resize" => {
            #[derive(Deserialize)]
            struct Params {
                run_id: String,
                cols: u16,
                rows: u16,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let run_id = params.params.run_id;
            if manager
                .get_run(&run_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown run_id: {run_id}"),
                ));
            }
            if params.params.cols == 0 || params.params.rows == 0 {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    "cols and rows must be non-zero",
                ));
            }
            manager
                .resize(&run_id, params.params.cols, params.params.rows)
                .map_err(RpcCallError::basaka)?;
            Ok(json!({
                "run_id": run_id,
                "cols": params.params.cols,
                "rows": params.params.rows,
            }))
        }
        "run.attach" => {
            #[derive(Deserialize)]
            struct Params {
                run_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let run_id = params.params.run_id;
            if manager
                .get_run(&run_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown run_id: {run_id}"),
                ));
            }
            let attached = manager.attach(&run_id).map_err(RpcCallError::basaka)?;
            to_value(&attached)
        }
        "run.list" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                conversation_id: Option<String>,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let runs = service
                .run_manager()
                .list_runs(params.params.conversation_id.as_deref())
                .map_err(RpcCallError::basaka)?;
            to_value(&runs)
        }
        "session.list" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                conversation_id: Option<String>,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let sessions = service
                .run_manager()
                .list_sessions(params.params.conversation_id.as_deref())
                .map_err(RpcCallError::basaka)?;
            to_value(&sessions)
        }
        "memory.list_changes" => {
            #[derive(Deserialize)]
            struct Params {
                conversation_id: String,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let conversation_id = params.params.conversation_id;
            if manager
                .get_conversation(&conversation_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown conversation_id: {conversation_id}"),
                ));
            }
            let changes = manager
                .memory_list_changes(&conversation_id)
                .map_err(RpcCallError::basaka)?;
            to_value(&changes)
        }
        "memory.apply_to_user" => {
            #[derive(Deserialize)]
            struct Params {
                conversation_id: String,
                paths: Vec<String>,
                #[serde(default)]
                apply: bool,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let conversation_id = params.params.conversation_id;
            if manager
                .get_conversation(&conversation_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown conversation_id: {conversation_id}"),
                ));
            }
            if params.params.paths.is_empty() {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    "paths must contain at least one memory file",
                ));
            }
            let result = manager
                .memory_apply_to_user(&conversation_id, &params.params.paths, params.params.apply)
                .map_err(RpcCallError::basaka)?;
            to_value(&result)
        }
        "import.plan" | "import.apply" => {
            let apply = method == "import.apply";
            #[derive(Deserialize)]
            struct Params {
                conversation_id: String,
                #[serde(default)]
                source_dir: Option<String>,
                #[serde(default = "default_true")]
                include_claude_md: bool,
                #[serde(default = "default_true")]
                include_skills: bool,
                #[serde(default = "default_true")]
                include_settings: bool,
                #[serde(default)]
                include_hooks: bool,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
            let manager = service.run_manager();
            let conversation_id = params.params.conversation_id;
            if manager
                .get_conversation(&conversation_id)
                .map_err(RpcCallError::basaka)?
                .is_none()
            {
                return Err(RpcCallError::bad(
                    "INVALID_PARAMS",
                    format!("unknown conversation_id: {conversation_id}"),
                ));
            }
            let options = crate::import::ImportOptions {
                include_claude_md: params.params.include_claude_md,
                include_skills: params.params.include_skills,
                include_settings: params.params.include_settings,
                include_hooks: params.params.include_hooks,
            };
            let source = params.params.source_dir.map(PathBuf::from);
            if apply {
                let report = manager
                    .import_apply(&conversation_id, source.as_deref(), &options)
                    .map_err(RpcCallError::basaka)?;
                to_value(&report)
            } else {
                let plan = manager
                    .import_plan(&conversation_id, source.as_deref(), &options)
                    .map_err(RpcCallError::basaka)?;
                to_value(&plan)
            }
        }
        "events.subscribe" => {
            #[derive(Deserialize)]
            struct Params {
                #[serde(default)]
                since_seq: Option<i64>,
                #[serde(default)]
                limit: Option<usize>,
            }
            let params = parse_params::<RepoParams<Params>>(params)?;
            let since_seq = params.params.since_seq.unwrap_or(0);
            let limit = params
                .params
                .limit
                .unwrap_or(DEFAULT_EVENT_LIMIT)
                .min(MAX_EVENT_LIMIT);
            let service = require_service(state).await?;
            check_repo_id(&service, params.repo_id.as_deref())?;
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

fn default_true() -> bool {
    true
}

fn default_approved_by() -> String {
    "human".to_string()
}

/// Hook endpoint for the `basaka-hook` shim. Authenticated by the per-run
/// hook token (bearer), not the engine RPC token.
async fn hook_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !host_allowed(&headers, state.port) {
        return forbidden("Host header is not a loopback address for this server");
    }
    if !origin_allowed(&headers, state.port) {
        return forbidden("Origin header is not allowed");
    }
    let Some(token) = bearer_token(&headers) else {
        return rpc_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "missing hook bearer token",
        );
    };
    let service = state
        .service
        .read()
        .await
        .as_ref()
        .map(|open| open.service.clone());
    let Some(service) = service else {
        return rpc_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "no active repository",
        );
    };
    match service.run_manager().ingest_hook(token, &body) {
        Ok(result) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "result": result })),
        )
            .into_response(),
        Err(HookIngestError::Unauthorized) => rpc_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "invalid hook token",
        ),
        Err(HookIngestError::InvalidPayload(message)) => {
            rpc_error(StatusCode::BAD_REQUEST, "INVALID_HOOK", &message)
        }
        Err(HookIngestError::Internal(message)) => {
            rpc_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", &message)
        }
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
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

// ---------------------------------------------------------------------------
// WebSocket gateway (`GET /ws`)
// ---------------------------------------------------------------------------

/// Events fetched per replay page when serving `subscribe`.
const WS_EVENT_BATCH: usize = 1000;

async fn ws_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !host_allowed(&headers, state.port) {
        log_line("warn", "ws", "rejected: host not allowed");
        return forbidden("Host header is not a loopback address for this server");
    }
    if !origin_allowed(&headers, state.port) {
        log_line("warn", "ws", "rejected: origin not allowed");
        return forbidden("Origin header is not allowed");
    }
    let header_token_ok = bearer_token(&headers)
        .map(|token| constant_time_eq(token.as_bytes(), state.token.as_bytes()))
        .unwrap_or(false);
    let query_token_ok = query
        .get("token")
        .map(|token| constant_time_eq(token.as_bytes(), state.token.as_bytes()))
        .unwrap_or(false);
    if !header_token_ok && !query_token_ok {
        log_line("warn", "ws", "rejected: missing or invalid token");
        return unauthorized();
    }
    upgrade.on_upgrade(move |socket| async move {
        WsSession::new(state, socket).run().await;
    })
}

async fn latest_seq_for(service: &RepoService) -> i64 {
    service
        .run_blocking(|service| service.store().latest_seq())
        .await
        .unwrap_or(0)
}

/// Wait for the next broadcast item, or never resolve when unsubscribed.
async fn recv_broadcast<T: Clone>(
    rx: &mut Option<broadcast::Receiver<T>>,
) -> Option<std::result::Result<T, broadcast::error::RecvError>> {
    match rx {
        Some(receiver) => Some(receiver.recv().await),
        None => std::future::pending().await,
    }
}

struct WsSession {
    state: Arc<AppState>,
    socket: WebSocket,
    event_rx: Option<broadcast::Receiver<EventEnvelope>>,
    last_sent_seq: i64,
    output_rx: Option<broadcast::Receiver<RunOutputChunk>>,
    output_repo_id: Option<String>,
    /// Followed run id -> lowest `end_offset` not yet covered by its snapshot.
    followed: HashMap<String, u64>,
}

impl WsSession {
    fn new(state: Arc<AppState>, socket: WebSocket) -> Self {
        Self {
            state,
            socket,
            event_rx: None,
            last_sent_seq: 0,
            output_rx: None,
            output_repo_id: None,
            followed: HashMap::new(),
        }
    }

    async fn current_service(state: &Arc<AppState>) -> Option<RepoService> {
        state
            .service
            .read()
            .await
            .as_ref()
            .map(|open| open.service.clone())
    }

    async fn send(&mut self, message: ServerMessage) -> bool {
        let Ok(text) = serde_json::to_string(&message) else {
            return false;
        };
        self.socket.send(Message::Text(text)).await.is_ok()
    }

    async fn send_error(&mut self, code: &str, message: impl Into<String>) -> bool {
        self.send(ServerMessage::error(code, message)).await
    }

    async fn run(mut self) {
        let latest_seq = match Self::current_service(&self.state).await {
            Some(service) => latest_seq_for(&service).await,
            None => 0,
        };
        if !self.send(ServerMessage::Hello { latest_seq }).await {
            return;
        }
        loop {
            tokio::select! {
                message = self.socket.recv() => {
                    match message {
                        Some(Ok(Message::Text(text))) => {
                            if !self.handle_client_text(&text).await {
                                break;
                            }
                        }
                        Some(Ok(Message::Binary(_))) => {
                            if !self
                                .send_error("INVALID_MESSAGE", "binary frames are not supported")
                                .await
                            {
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        Some(Err(_)) => break,
                    }
                }
                event = recv_broadcast(&mut self.event_rx) => {
                    if let Some(result) = event {
                        if !self.handle_event_broadcast(result).await {
                            break;
                        }
                    }
                }
                chunk = recv_broadcast(&mut self.output_rx) => {
                    if let Some(result) = chunk {
                        if !self.handle_output_broadcast(result).await {
                            break;
                        }
                    }
                }
            }
        }
    }

    async fn handle_client_text(&mut self, text: &str) -> bool {
        let message: ClientMessage = match serde_json::from_str(text) {
            Ok(message) => message,
            Err(err) => {
                return self
                    .send_error("INVALID_MESSAGE", format!("invalid message: {err}"))
                    .await;
            }
        };
        match message {
            ClientMessage::Ping => self.send(ServerMessage::Pong).await,
            ClientMessage::Subscribe { since_seq } => self.handle_subscribe(since_seq).await,
            ClientMessage::RunFollow { run_id } => self.handle_run_follow(run_id).await,
            ClientMessage::RunUnfollow { run_id } => {
                self.followed.remove(&run_id);
                true
            }
            ClientMessage::RunInput {
                run_id,
                text,
                submit,
            } => self.handle_run_input(&run_id, &text, submit).await,
            ClientMessage::RunResize { run_id, cols, rows } => {
                self.handle_run_resize(&run_id, cols, rows).await
            }
        }
    }

    async fn send_resync_required(&mut self, message: &str) -> bool {
        self.event_rx = None;
        let latest_seq = match Self::current_service(&self.state).await {
            Some(service) => latest_seq_for(&service).await,
            None => 0,
        };
        self.send(ServerMessage::Error {
            code: "RESYNC_REQUIRED".to_string(),
            message: message.to_string(),
            latest_seq: Some(latest_seq),
            run_id: None,
        })
        .await
    }

    async fn handle_subscribe(&mut self, since_seq: i64) -> bool {
        self.event_rx = None;
        self.last_sent_seq = 0;
        if since_seq < 0 {
            return self.send_resync_required("invalid since_seq").await;
        }
        let Some(service) = Self::current_service(&self.state).await else {
            return self
                .send_error("INVALID_PARAMS", "no repository open; call repo.open first")
                .await;
        };
        // Subscribe before replaying so events committed during replay are
        // buffered and never lost.
        let rx = service.store().subscribe();
        let latest_seq = latest_seq_for(&service).await;
        let first_batch = match service
            .run_blocking(move |service| {
                service.store().events_since(since_seq, WS_EVENT_BATCH)
            })
            .await
        {
            Ok(events) => events,
            Err(err) => return self.send_error("INTERNAL", err.to_string()).await,
        };
        let decision = replay_decision(
            since_seq,
            first_batch.first().map(|event| event.seq),
            latest_seq,
        );
        match decision {
            ReplayDecision::ResyncRequired => {
                return self
                    .send(ServerMessage::Error {
                        code: "RESYNC_REQUIRED".to_string(),
                        message: "since_seq is not contiguous with the event log".to_string(),
                        latest_seq: Some(latest_seq),
                        run_id: None,
                    })
                    .await;
            }
            ReplayDecision::LiveOnly => {
                self.last_sent_seq = since_seq;
            }
            ReplayDecision::ReplayFromStart | ReplayDecision::ReplayLive => {
                let mut batch = first_batch;
                loop {
                    let count = batch.len();
                    for event in batch.drain(..) {
                        self.last_sent_seq = event.seq;
                        if !self
                            .send(ServerMessage::Event {
                                event: Box::new(event),
                            })
                            .await
                        {
                            return false;
                        }
                    }
                    if count < WS_EVENT_BATCH {
                        break;
                    }
                    let cursor = self.last_sent_seq;
                    batch = match service
                        .run_blocking(move |service| {
                            service.store().events_since(cursor, WS_EVENT_BATCH)
                        })
                        .await
                    {
                        Ok(events) => events,
                        Err(err) => return self.send_error("INTERNAL", err.to_string()).await,
                    };
                    if batch.is_empty() {
                        break;
                    }
                }
            }
        }
        self.event_rx = Some(rx);
        true
    }

    async fn handle_event_broadcast(
        &mut self,
        result: std::result::Result<EventEnvelope, broadcast::error::RecvError>,
    ) -> bool {
        match result {
            Ok(event) => {
                if event.seq <= self.last_sent_seq {
                    return true;
                }
                if event.seq != self.last_sent_seq + 1 {
                    return self.send_resync_required("event sequence gap").await;
                }
                self.last_sent_seq = event.seq;
                self.send(ServerMessage::Event {
                    event: Box::new(event),
                })
                .await
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                self.send_resync_required("event stream lagged").await
            }
            Err(broadcast::error::RecvError::Closed) => {
                self.event_rx = None;
                true
            }
        }
    }

    async fn handle_output_broadcast(
        &mut self,
        result: std::result::Result<RunOutputChunk, broadcast::error::RecvError>,
    ) -> bool {
        match result {
            Ok(chunk) => {
                let Some(min_offset) = self.followed.get_mut(&chunk.run_id) else {
                    return true;
                };
                if chunk.end_offset <= *min_offset {
                    return true;
                }
                *min_offset = chunk.end_offset;
                let data = base64::engine::general_purpose::STANDARD.encode(&chunk.bytes);
                self.send(ServerMessage::RunOutput {
                    run_id: chunk.run_id,
                    end_offset: chunk.end_offset,
                    data,
                })
                .await
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let run_ids: Vec<String> = self.followed.keys().cloned().collect();
                self.followed.clear();
                self.output_rx = None;
                for run_id in run_ids {
                    let ok = self
                        .send(ServerMessage::Error {
                            code: "RUN_RESYNC_REQUIRED".to_string(),
                            message: "run output stream lagged".to_string(),
                            latest_seq: None,
                            run_id: Some(run_id),
                        })
                        .await;
                    if !ok {
                        return false;
                    }
                }
                true
            }
            Err(broadcast::error::RecvError::Closed) => {
                self.output_rx = None;
                true
            }
        }
    }

    async fn handle_run_follow(&mut self, run_id: String) -> bool {
        let Some(service) = Self::current_service(&self.state).await else {
            return self
                .send_error("INVALID_PARAMS", "no repository open; call repo.open first")
                .await;
        };
        // Subscribe to raw output before attaching so chunks emitted between
        // the snapshot and the first forwarded chunk are buffered and filtered
        // by `end_offset > snapshot.output_total_bytes`.
        let repo_id = service.repo_id().to_string();
        if self.output_rx.is_none() || self.output_repo_id.as_deref() != Some(repo_id.as_str()) {
            self.output_rx = Some(service.run_manager().subscribe_output());
            self.output_repo_id = Some(repo_id);
            self.followed.clear();
        }
        let attached = service
            .run_blocking(move |service| service.run_manager().attach(&run_id))
            .await;
        let attach = match attached {
            Ok(attach) => attach,
            Err(err) => {
                let message = err.to_string();
                let code = if message.contains("unknown run_id") {
                    "UNKNOWN_RUN"
                } else {
                    "INTERNAL"
                };
                return self.send_error(code, message).await;
            }
        };
        self.followed
            .insert(attach.run_id.clone(), attach.output_total_bytes);
        self.send(ServerMessage::RunSnapshot { run: attach }).await
    }

    async fn handle_run_input(&mut self, run_id: &str, text: &str, submit: bool) -> bool {
        let Some(service) = Self::current_service(&self.state).await else {
            return self
                .send_error("INVALID_PARAMS", "no repository open; call repo.open first")
                .await;
        };
        match service.run_manager().input(run_id, text, submit) {
            Ok(_) => true,
            Err(err) => {
                let message = err.to_string();
                let code = if message.contains("not live") || message.contains("unknown run_id") {
                    "UNKNOWN_RUN"
                } else {
                    "INTERNAL"
                };
                self.send_error(code, message).await
            }
        }
    }

    async fn handle_run_resize(&mut self, run_id: &str, cols: u16, rows: u16) -> bool {
        let Some(service) = Self::current_service(&self.state).await else {
            return self
                .send_error("INVALID_PARAMS", "no repository open; call repo.open first")
                .await;
        };
        match service.run_manager().resize(run_id, cols, rows) {
            Ok(()) => true,
            Err(err) => {
                let message = err.to_string();
                let code = if message.contains("non-zero") {
                    "INVALID_PARAMS"
                } else if message.contains("not live") || message.contains("unknown run_id") {
                    "UNKNOWN_RUN"
                } else {
                    "INTERNAL"
                };
                self.send_error(code, message).await
            }
        }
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
    fn origin_validation_allows_loopback_and_tauri_only() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers, 1234));
        for good in [
            "http://127.0.0.1:1234",
            "http://127.0.0.1:5555",
            "http://localhost:5173",
            "https://localhost",
            "http://[::1]:5173",
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "TAURI://LOCALHOST",
        ] {
            headers.insert(ORIGIN, good.parse().unwrap());
            assert!(origin_allowed(&headers, 1234), "{good}");
        }
        for bad in [
            "https://evil.example",
            "http://localhost.evil.example",
            "http://evil.example:5173",
            "http://127.0.0.1@evil.example",
            "http://localhost:51x3",
            "file://localhost",
            "null",
        ] {
            headers.insert(ORIGIN, bad.parse().unwrap());
            assert!(!origin_allowed(&headers, 1234), "{bad}");
        }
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
