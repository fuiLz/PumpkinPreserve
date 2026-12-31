#![deny(clippy::unwrap_used)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod auth;
pub mod backup;
pub mod config_api;
pub mod files;
pub mod logs;
pub mod metrics;
pub mod rpc;
pub mod scheduler;
pub mod ws;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, RawQuery, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use pumpkin_config::PanelConfig;
use pumpkin_core::server::Server;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing::{error, info};

use crate::auth::{AuthManager, extract_client_ip, generate_access_token, hash_pbkdf2_password};
use crate::config_api::ConfigSummary;
use crate::logs::LogBuffer;
use crate::metrics::MetricsCollector;
use crate::rpc::PanelRpcCall;
use crate::scheduler::{ScheduledTask, TaskScheduler};

const INDEX_HTML: &str = include_str!("assets/index.html");
const STYLE_CSS: &str = include_str!("assets/style.css");
const APP_JS: &str = include_str!("assets/app.js");

pub struct PanelState {
    pub server: Arc<Server>,
    pub server_root: PathBuf,
    pub config: PanelConfig,
    pub auth: AuthManager,
    pub logs: Arc<LogBuffer>,
    pub metrics: MetricsCollector,
    pub scheduler: Arc<TaskScheduler>,
}

pub struct PanelServer;

impl PanelServer {
    pub async fn run(
        server: Arc<Server>,
        server_root: PathBuf,
        config: PanelConfig,
        logs: Arc<LogBuffer>,
    ) {
        let bind_addr = config.effective_address();
        let world_name = server.basic_config.default_level_name.clone();
        let scheduler = TaskScheduler::load(
            server_root.clone(),
            config.backup_dir.clone(),
            config.max_backups,
            world_name,
        );
        scheduler.spawn_loop(Arc::clone(&server));

        let auth = AuthManager::new(
            config.token.clone(),
            config.password_hash.clone(),
            bind_addr,
            config.allow_remote,
        );

        let state = Arc::new(PanelState {
            server,
            server_root,
            config,
            auth,
            logs,
            metrics: MetricsCollector::new(),
            scheduler,
        });

        let app = build_router(state);

        let listener = match TcpListener::bind(bind_addr).await {
            Ok(listener) => listener,
            Err(err) => {
                error!("Failed to bind embedded management panel on {bind_addr}: {err}");
                return;
            }
        };

        info!("Embedded management panel listening on http://{bind_addr}");

        let make_svc = app.into_make_service_with_connect_info::<SocketAddr>();
        let server_fut = axum::serve(listener, make_svc).with_graceful_shutdown(async {
            pumpkin_core::STOP_INTERRUPT.cancelled().await;
        });

        if let Err(err) = server_fut.await {
            error!("Embedded management panel stopped with error: {err}");
        }
    }
}

fn json_ok<T: Serialize>(value: &T) -> Response {
    json_status(StatusCode::OK, value)
}

fn json_status<T: Serialize>(status: StatusCode, value: &T) -> Response {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body,
    )
        .into_response()
}

fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|err| {
        json_status(
            StatusCode::BAD_REQUEST,
            &json!({ "error": format!("Invalid JSON body: {err}") }),
        )
    })
}

fn query_param(raw_query: Option<&str>, key: &str) -> String {
    let Some(raw) = raw_query else {
        return String::new();
    };
    for pair in raw.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return percent_decode(v);
        }
    }
    String::new()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn upload_body_limit_bytes(max_upload_mb: u64) -> usize {
    let bytes = max_upload_mb.saturating_mul(1024 * 1024);
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

fn is_https_request(headers: &HeaderMap) -> bool {
    let header_is_https = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| {
                s.trim()
                    .as_bytes()
                    .get(..8)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"https://"))
            })
    };
    header_is_https(header::ORIGIN)
        || header_is_https(header::REFERER)
        || headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
            .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
}

fn insert_set_cookie(resp: &mut Response, cookie_header: &str) {
    if let Ok(val) = HeaderValue::from_str(cookie_header) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
}

fn parse_overwrite_flag(raw_query: Option<&str>) -> bool {
    matches!(
        query_param(raw_query, "overwrite")
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

fn rate_limited_response(remaining: Duration) -> Response {
    let retry_after = remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() > 0))
        .max(1);
    let mut resp = json_status(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({
            "error": format!("Too many failed attempts; please try again in {retry_after}s"),
            "retry_after_secs": retry_after,
        }),
    );
    if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, val);
    }
    resp
}

fn cors_preflight_response(auth: &AuthManager, headers: &HeaderMap) -> Response {
    if !auth.is_cors_origin_allowed(headers) {
        let mut resp = json_status(
            StatusCode::FORBIDDEN,
            &json!({ "error": "CORS origin not allowed" }),
        );
        apply_security_and_cors_headers(auth, headers, &mut resp);
        return resp;
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let resp_headers = resp.headers_mut();
    resp_headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    resp_headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Authorization, Content-Type"),
    );
    apply_security_and_cors_headers(auth, headers, &mut resp);
    resp
}

fn apply_security_and_cors_headers(
    auth: &AuthManager,
    req_headers: &HeaderMap,
    resp: &mut Response,
) {
    let resp_headers = resp.headers_mut();
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    resp_headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    if req_headers.contains_key(header::ORIGIN) {
        resp_headers.append(header::VARY, HeaderValue::from_static("Origin"));
        if auth.is_cors_origin_allowed(req_headers)
            && let Some(origin) = req_headers.get(header::ORIGIN).cloned()
        {
            resp_headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            resp_headers.insert(
                header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            );
        }
    }
}

async fn cors_and_security_middleware(
    State(state): State<Arc<PanelState>>,
    req: Request,
    next: Next,
) -> Response {
    let req_headers = req.headers().clone();
    if req.method() == Method::OPTIONS {
        return cors_preflight_response(&state.auth, &req_headers);
    }
    let mut resp = next.run(req).await;
    apply_security_and_cors_headers(&state.auth, &req_headers, &mut resp);
    resp
}

fn build_router(state: Arc<PanelState>) -> Router {
    let upload_limit = upload_body_limit_bytes(state.config.max_upload_mb);
    let middleware_state = Arc::clone(&state);
    Router::new()
        .route("/", get(serve_index))
        .route("/assets/style.css", get(serve_css))
        .route("/assets/app.js", get(serve_js))
        .route("/api/auth/status", get(api_auth_status))
        .route("/api/auth/login", post(api_auth_login))
        .route("/api/auth/logout", post(api_auth_logout))
        .route("/api/auth/password", post(api_auth_set_password))
        .route("/api/auth/rotate-session", post(api_auth_rotate_session))
        .route("/api/auth/rotate-token", post(api_auth_rotate_token))
        .route("/api/metrics", get(api_metrics))
        .route("/api/server/action", post(api_server_action))
        .route("/api/rpc", post(api_rpc))
        .route(
            "/api/config/summary",
            get(api_config_summary_get).post(api_config_summary_post),
        )
        .route(
            "/api/config/raw",
            get(api_config_raw_get).put(api_config_raw_put),
        )
        .route("/api/files/list", get(api_files_list))
        .route("/api/files/read", get(api_files_read))
        .route("/api/files/write", put(api_files_write))
        .route(
            "/api/files/upload",
            post(api_files_upload).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route("/api/files/mkdir", post(api_files_mkdir))
        .route("/api/files/delete", delete(api_files_delete))
        .route("/api/plugins", get(api_plugins_list))
        .route("/api/plugins/toggle", post(api_plugins_toggle))
        .route(
            "/api/backups",
            get(api_backups_list).post(api_backups_create),
        )
        .route("/api/backups/delete", delete(api_backups_delete))
        .route("/api/backups/restore", post(api_backups_restore))
        .route("/api/tasks", get(api_tasks_list).post(api_tasks_upsert))
        .route("/api/tasks/delete", delete(api_tasks_delete))
        .route("/ws/console", get(api_ws_console))
        .layer(middleware::from_fn_with_state(
            middleware_state,
            cors_and_security_middleware,
        ))
        .with_state(state)
}

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn serve_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        STYLE_CSS,
    )
        .into_response()
}

async fn serve_js() -> Response {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        APP_JS,
    )
        .into_response()
}

fn check_auth_with_manager(
    auth: &AuthManager,
    headers: &HeaderMap,
    is_mutating: bool,
) -> Result<(), Response> {
    if !auth.validate_host_and_origin(headers, is_mutating) {
        return Err(json_status(
            StatusCode::FORBIDDEN,
            &json!({ "error": "Invalid Host or Origin header" }),
        ));
    }
    if !auth.is_authenticated(headers) {
        return Err(json_status(
            StatusCode::UNAUTHORIZED,
            &json!({ "error": "Unauthorized" }),
        ));
    }
    Ok(())
}

fn check_auth(state: &PanelState, headers: &HeaderMap, is_mutating: bool) -> Result<(), Response> {
    check_auth_with_manager(&state.auth, headers, is_mutating)
}

async fn api_auth_status(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if !state.auth.validate_host_and_origin(&headers, false) {
        return json_status(
            StatusCode::FORBIDDEN,
            &json!({ "error": "Invalid Host or Origin header" }),
        );
    }
    let authenticated = state.auth.is_authenticated(&headers);
    json_ok(&json!({
        "authenticated": authenticated,
        "has_password": state.auth.has_password(),
        "is_subserver": state.server.advanced_config.networking.proxy.enabled,
    }))
}

#[derive(Deserialize)]
struct LoginRequest {
    secret: String,
}

async fn api_auth_login(
    State(state): State<Arc<PanelState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.auth.validate_host_and_origin(&headers, true) {
        return json_status(
            StatusCode::FORBIDDEN,
            &json!({ "error": "Forbidden Host/Origin" }),
        );
    }
    let req: LoginRequest = match parse_json(&body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let client_ip = extract_client_ip(addr.ip(), &headers, false);
    if let Some(remaining) = state.auth.rate_limit_remaining(client_ip) {
        return rate_limited_response(remaining);
    }
    if !state.auth.verify_secret(req.secret.trim()) {
        state.auth.record_failure(client_ip);
        return json_status(
            StatusCode::UNAUTHORIZED,
            &json!({ "error": "Invalid token or password" }),
        );
    }
    state.auth.clear_failures(client_ip);
    let cookie_val = state.auth.create_session_cookie_value();
    let cookie = AuthManager::build_session_cookie_header(&cookie_val, is_https_request(&headers));
    let mut resp = json_ok(&json!({ "ok": true }));
    insert_set_cookie(&mut resp, &cookie);
    resp
}

async fn api_auth_logout(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if !state.auth.validate_host_and_origin(&headers, true) {
        return json_status(
            StatusCode::FORBIDDEN,
            &json!({ "error": "Invalid Host or Origin header" }),
        );
    }
    let _ = state.auth.revoke_session_from_headers(&headers);
    let cookie = AuthManager::build_clear_session_cookie_header(is_https_request(&headers));
    let mut resp = json_ok(&json!({ "ok": true }));
    insert_set_cookie(&mut resp, &cookie);
    resp
}

#[derive(Deserialize)]
struct SetPasswordRequest {
    password: String,
}

async fn api_auth_set_password(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: SetPasswordRequest = match parse_json(&body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    if req.password.len() < 8 {
        return json_status(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "Password must be at least 8 characters long" }),
        );
    }
    if req.password.len() > 1024 {
        return json_status(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "Password must be at most 1024 bytes long" }),
        );
    }
    let hashed = hash_pbkdf2_password(&req.password);
    match config_api::save_panel_password_hash(&state.server_root, &hashed) {
        Ok(()) => {
            state.auth.update_password_hash(hashed);
            let cookie_val = state.auth.create_session_cookie_value();
            let cookie =
                AuthManager::build_session_cookie_header(&cookie_val, is_https_request(&headers));
            let mut resp = json_ok(&json!({ "ok": true }));
            insert_set_cookie(&mut resp, &cookie);
            resp
        }
        Err(err) => json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err })),
    }
}

async fn api_auth_rotate_session(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let Some(new_cookie_val) = state.auth.rotate_session_from_headers(&headers) else {
        return json_status(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "No active session cookie to rotate" }),
        );
    };
    let cookie =
        AuthManager::build_session_cookie_header(&new_cookie_val, is_https_request(&headers));
    let mut resp = json_ok(&json!({ "ok": true }));
    insert_set_cookie(&mut resp, &cookie);
    resp
}

async fn api_auth_rotate_token(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let new_token = generate_access_token();
    if let Err(err) = config_api::save_panel_token(&state.server_root, &new_token) {
        return json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err }));
    }
    state.auth.update_access_token(new_token.clone());
    let cookie_val = state.auth.create_session_cookie_value();
    let cookie = AuthManager::build_session_cookie_header(&cookie_val, is_https_request(&headers));
    let mut resp = json_ok(&json!({ "ok": true, "token": new_token }));
    insert_set_cookie(&mut resp, &cookie);
    resp
}

async fn api_metrics(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    let snapshot = state.metrics.collect(&state.server, &state.server_root);
    json_ok(&snapshot)
}

#[derive(Deserialize)]
struct ServerActionRequest {
    action: String,
}

async fn api_server_action(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: ServerActionRequest = match parse_json(&body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    match req.action.as_str() {
        "save" => {
            pumpkin_core::execute_console_command(&state.server, "save-all".to_string()).await;
            json_ok(&json!({ "ok": true, "message": "World save triggered" }))
        }
        "stop" => {
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                pumpkin_core::stop_server();
            });
            json_ok(&json!({ "ok": true, "message": "Stopping server gracefully..." }))
        }
        "restart" => {
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                pumpkin_core::request_restart();
            });
            json_ok(&json!({ "ok": true, "message": "Restarting server gracefully..." }))
        }
        _ => json_status(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "Unsupported action" }),
        ),
    }
}

async fn api_rpc(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let call: PanelRpcCall = match parse_json(&body) {
        Ok(call) => call,
        Err(resp) => return resp,
    };
    let value: Value = rpc::call_msmp(&state.server, call).await;
    json_ok(&value)
}

async fn api_config_summary_get(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    match config_api::read_summary(&state.server_root) {
        Ok(summary) => json_ok(&summary),
        Err(err) => json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err })),
    }
}

async fn api_config_summary_post(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let summary: ConfigSummary = match parse_json(&body) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match config_api::update_summary(&state.server_root, &summary) {
        Ok(()) => json_ok(&json!({
            "ok": true,
            "message": "Settings saved (backup written to pumpkin.toml.bak). Restart the server to apply."
        })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_config_raw_get(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    match config_api::read_raw_config(&state.server_root) {
        Ok(content) => json_ok(&json!({ "content": content })),
        Err(err) => json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err })),
    }
}

#[derive(Deserialize)]
struct RawConfigRequest {
    content: String,
}

async fn api_config_raw_put(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: RawConfigRequest = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match config_api::write_raw_config(&state.server_root, &req.content) {
        Ok(()) => json_ok(&json!({ "ok": true })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_files_list(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    let path = query_param(raw.as_deref(), "path");
    match files::list_directory(&state.server_root, &path) {
        Ok(entries) => json_ok(&json!({ "path": path, "entries": entries })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_files_read(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    let path = query_param(raw.as_deref(), "path");
    match files::read_text_file(&state.server_root, &path) {
        Ok(content) => json_ok(&json!({ "path": path, "content": content })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

#[derive(Deserialize)]
struct WriteFileRequest {
    path: String,
    content: String,
}

async fn api_files_write(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: WriteFileRequest = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match files::write_text_file(&state.server_root, &req.path, &req.content) {
        Ok(()) => json_ok(&json!({ "ok": true })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_files_upload(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let max_bytes = state.config.max_upload_mb.saturating_mul(1024 * 1024);
    if body.len() as u64 > max_bytes {
        return json_status(
            StatusCode::PAYLOAD_TOO_LARGE,
            &json!({ "error": format!("File exceeds upload limit ({} MiB)", state.config.max_upload_mb) }),
        );
    }
    let path = query_param(raw.as_deref(), "path");
    let allow_overwrite = parse_overwrite_flag(raw.as_deref());
    match files::write_uploaded_file(&state.server_root, &path, &body, max_bytes, allow_overwrite) {
        Ok(()) => json_ok(&json!({ "ok": true, "bytes": body.len() })),
        Err(err) => {
            let status = if err.contains("already exists") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            json_status(status, &json!({ "error": err }))
        }
    }
}

#[derive(Deserialize)]
struct MkdirRequest {
    path: String,
}

async fn api_files_mkdir(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: MkdirRequest = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match files::create_sandboxed_dir(&state.server_root, &req.path) {
        Ok(_) => json_ok(&json!({ "ok": true })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_files_delete(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let path = query_param(raw.as_deref(), "path");
    match files::resolve_sandboxed_non_root_path(&state.server_root, &path)
        .and_then(|p| files::delete_path_no_follow(&p))
    {
        Ok(()) => json_ok(&json!({ "ok": true })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_plugins_list(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    match files::list_plugins(&state.server_root) {
        Ok(plugins) => json_ok(&json!({ "plugins": plugins })),
        Err(err) => json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err })),
    }
}

#[derive(Deserialize)]
struct PluginToggleRequest {
    name: String,
    enabled: bool,
}

async fn api_plugins_toggle(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: PluginToggleRequest = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match config_api::set_plugin_enabled(&state.server_root, &req.name, req.enabled) {
        Ok(()) => json_ok(&json!({ "ok": true })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_backups_list(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    match backup::list_backups(&state.server_root, &state.config.backup_dir) {
        Ok(backups) => json_ok(&json!({ "backups": backups })),
        Err(err) => json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err })),
    }
}

async fn api_backups_create(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    if let Err(err) = state.server.save_all().await {
        error!("Failed to save world before backup: {err}");
        return json_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({ "error": format!("Failed to save world; backup aborted: {err}") }),
        );
    }
    let root = state.server_root.clone();
    let world_name = state.server.basic_config.default_level_name.clone();
    let backup_dir = state.config.backup_dir.clone();
    let max_backups = state.config.max_backups;
    match tokio::task::spawn_blocking(move || {
        backup::create_world_backup(&root, &world_name, &backup_dir, max_backups)
    })
    .await
    {
        Ok(Ok(entry)) => json_ok(&json!({ "ok": true, "backup": entry })),
        Ok(Err(err)) => json_status(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": err })),
        Err(err) => json_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({ "error": format!("Backup task failed: {err}") }),
        ),
    }
}

async fn api_backups_delete(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let name = query_param(raw.as_deref(), "name");
    match backup::delete_backup(&state.server_root, &state.config.backup_dir, &name) {
        Ok(()) => json_ok(&json!({ "ok": true })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

#[derive(Deserialize)]
struct RestoreBackupRequest {
    name: String,
}

async fn api_backups_restore(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let req: RestoreBackupRequest = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let world_name = state.server.basic_config.default_level_name.clone();
    match backup::schedule_restore(
        &state.server_root,
        &state.config.backup_dir,
        &req.name,
        &world_name,
    ) {
        Ok(()) => {
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                pumpkin_core::request_restart();
            });
            json_ok(&json!({
                "ok": true,
                "message": "Restore scheduled. Restarting server to apply backup before loading worlds..."
            }))
        }
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_tasks_list(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&state, &headers, false) {
        return resp;
    }
    json_ok(&json!({ "tasks": state.scheduler.list() }))
}

async fn api_tasks_upsert(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let task: ScheduledTask = match parse_json(&body) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    match state.scheduler.upsert(task) {
        Ok(tasks) => json_ok(&json!({ "ok": true, "tasks": tasks })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_tasks_delete(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    let id = query_param(raw.as_deref(), "id");
    match state.scheduler.delete(&id) {
        Ok(tasks) => json_ok(&json!({ "ok": true, "tasks": tasks })),
        Err(err) => json_status(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    }
}

async fn api_ws_console(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, true) {
        return resp;
    }
    ws.on_upgrade(move |socket| ws::handle_console_socket(socket, state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SESSION_COOKIE_NAME;
    use std::net::Ipv4Addr;

    fn local_auth() -> AuthManager {
        AuthManager::new(
            "secret-access-token".to_string(),
            String::new(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 25590)),
            false,
        )
    }

    #[test]
    fn upload_body_limit_scales_and_clamps() {
        assert_eq!(upload_body_limit_bytes(0), 0);
        assert_eq!(upload_body_limit_bytes(256), 256 * 1024 * 1024);
        assert_eq!(upload_body_limit_bytes(u64::MAX), usize::MAX);
    }

    #[test]
    fn overwrite_flag_and_https_detection_parse_safely() {
        assert!(!parse_overwrite_flag(None));
        assert!(!parse_overwrite_flag(Some("path=foo.txt")));
        assert!(!parse_overwrite_flag(Some("path=foo.txt&overwrite=false")));
        assert!(parse_overwrite_flag(Some("path=foo.txt&overwrite=true")));
        assert!(parse_overwrite_flag(Some("overwrite=1&path=foo.txt")));
        assert!(parse_overwrite_flag(Some("overwrite=YES")));

        let mut headers = HeaderMap::new();
        assert!(!is_https_request(&headers));
        headers.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1:25590"));
        assert!(!is_https_request(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("HTTPS://panel.example.com"),
        );
        assert!(is_https_request(&headers));

        let mut xfp = HeaderMap::new();
        xfp.insert("x-forwarded-proto", HeaderValue::from_static("https, http"));
        assert!(is_https_request(&xfp));
    }

    #[test]
    fn rate_limit_response_sets_429_and_retry_after() {
        let resp = rate_limited_response(Duration::from_millis(12_300));
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            resp.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
            Some("13")
        );

        let min_resp = rate_limited_response(Duration::from_millis(10));
        assert_eq!(
            min_resp
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
    }

    #[test]
    fn auth_and_csrf_boundary_enforces_host_origin_and_revocation() {
        let auth = local_auth();
        let cookie_val = auth.create_session_cookie_value();
        let cookie_hdr = HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={cookie_val}")).unwrap();

        // Missing Host is rejected (DNS rebinding guard)
        let mut missing_host = HeaderMap::new();
        missing_host.insert(header::COOKIE, cookie_hdr.clone());
        assert_eq!(
            check_auth_with_manager(&auth, &missing_host, false).unwrap_err().status(),
            StatusCode::FORBIDDEN
        );

        // Cross-origin mutating request is rejected even with valid session cookie
        let mut cross_origin = HeaderMap::new();
        cross_origin.insert(header::HOST, HeaderValue::from_static("127.0.0.1:25590"));
        cross_origin.insert(header::ORIGIN, HeaderValue::from_static("https://evil.example"));
        cross_origin.insert(header::COOKIE, cookie_hdr.clone());
        assert_eq!(
            check_auth_with_manager(&auth, &cross_origin, true).unwrap_err().status(),
            StatusCode::FORBIDDEN
        );

        // Same-origin mutating request with active session succeeds
        let mut valid_mutating = HeaderMap::new();
        valid_mutating.insert(header::HOST, HeaderValue::from_static("127.0.0.1:25590"));
        valid_mutating.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1:25590"));
        valid_mutating.insert(header::COOKIE, cookie_hdr);
        assert!(check_auth_with_manager(&auth, &valid_mutating, true).is_ok());

        // Revoking session immediately invalidates subsequent requests
        assert!(auth.revoke_session_from_headers(&valid_mutating));
        assert_eq!(
            check_auth_with_manager(&auth, &valid_mutating, true).unwrap_err().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn cors_middleware_allows_same_origin_and_blocks_cross_origin() {
        let auth = local_auth();

        // Same-origin preflight succeeds and echoes origin without wildcard
        let mut same_origin = HeaderMap::new();
        same_origin.insert(header::HOST, HeaderValue::from_static("127.0.0.1:25590"));
        same_origin.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1:25590"));
        let preflight = cors_preflight_response(&auth, &same_origin);
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("http://127.0.0.1:25590")
        );
        assert_eq!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
        assert_eq!(
            preflight
                .headers()
                .get(header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );

        // Cross-origin preflight is blocked with 403 and emits no ACAO header
        let mut cross_origin = HeaderMap::new();
        cross_origin.insert(header::HOST, HeaderValue::from_static("127.0.0.1:25590"));
        cross_origin.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1:9999"));
        let blocked = cors_preflight_response(&auth, &cross_origin);
        assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
        assert!(blocked.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
        assert!(blocked.headers().get(header::VARY).is_some());

        // Normal response with cross-origin Origin header does not receive ACAO
        let mut normal_resp = json_ok(&json!({ "ok": true }));
        apply_security_and_cors_headers(&auth, &cross_origin, &mut normal_resp);
        assert!(normal_resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
        assert_eq!(
            normal_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }
}
