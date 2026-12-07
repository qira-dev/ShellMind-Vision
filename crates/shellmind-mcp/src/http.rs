use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use shellmind_core::MAX_HTTP_BODY_BYTES;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use crate::auth::AuthConfig;
use crate::handlers::McpRuntime;
use crate::protocol::dispatch_payload_with_session;

/// Maximum concurrent SSE sessions allowed by the daemon.
pub const MAX_SSE_SESSIONS: usize = 64;

/// Shared HTTP server state.
#[derive(Debug)]
pub struct HttpServerState {
    pub runtime: Arc<McpRuntime>,
    pub auth: AuthConfig,
    sse_sessions: Mutex<HashMap<String, mpsc::Sender<String>>>,
}

impl HttpServerState {
    pub fn new(runtime: Arc<McpRuntime>, auth: AuthConfig) -> Self {
        Self {
            runtime,
            auth,
            sse_sessions: Mutex::new(HashMap::new()),
        }
    }
}

/// Builds the hardened `axum` router for `/health`, `/mcp`, `/sse`, and `/messages`.
pub fn build_router(state: Arc<HttpServerState>) -> Router {
    Router::new()
        .route("/health", get(handle_health))
        .route("/mcp", post(handle_mcp_post))
        .route("/sse", get(handle_sse))
        .route("/messages", post(handle_sse_message))
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .with_state(state)
}

/// Binds to `addr` (typically `127.0.0.1:39200` or `127.0.0.1:0` in tests) and serves HTTP
/// with graceful shutdown on `SIGINT` / `SIGTERM`.
pub async fn serve_http(addr: SocketAddr, state: Arc<HttpServerState>) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let router = build_router(state);
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

fn check_origin_and_host(headers: &HeaderMap, auth: &AuthConfig) -> Result<(), Response> {
    // Reject ANY request with an Origin header to prevent browser DNS rebinding / CSRF.
    if headers.contains_key(header::ORIGIN) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "Origin header forbidden" })),
        )
            .into_response());
    }
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(first_host) = hosts.next() else {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "Host header required" })),
        )
            .into_response());
    };
    if hosts.next().is_some() {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "Duplicate Host header forbidden" })),
        )
            .into_response());
    }
    let host = first_host.to_str().ok();
    if !auth.is_host_allowed(host) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "Host not allowlisted" })),
        )
            .into_response());
    }
    Ok(())
}

fn check_bearer(headers: &HeaderMap, auth: &AuthConfig) -> Result<(), Response> {
    let mut auths = headers.get_all(header::AUTHORIZATION).iter();
    let Some(first) = auths.next() else {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "Invalid or missing Bearer token" })),
        )
            .into_response());
    };
    if auths.next().is_some() {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "Duplicate Authorization header forbidden" })),
        )
            .into_response());
    }
    let auth_hdr = first.to_str().ok();
    if !auth.verify_bearer_header(auth_hdr) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "Invalid or missing Bearer token" })),
        )
            .into_response());
    }
    Ok(())
}

fn check_json_content_type(headers: &HeaderMap) -> Result<(), Response> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let media_type = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media_type != "application/json" {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(json!({ "ok": false, "error": "Content-Type must be application/json" })),
        )
            .into_response());
    }
    Ok(())
}

async fn handle_health(State(state): State<Arc<HttpServerState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_origin_and_host(&headers, &state.auth) {
        return resp;
    }
    Json(json!({
        "ok": true,
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "mode": state.runtime.runtime_mode,
        "binary_sha256": state.runtime.binary_sha256,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH
    }))
    .into_response()
}

async fn handle_mcp_post(
    State(state): State<Arc<HttpServerState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_origin_and_host(&headers, &state.auth) {
        return resp;
    }
    if let Err(resp) = check_bearer(&headers, &state.auth) {
        return resp;
    }
    if let Err(resp) = check_json_content_type(&headers) {
        return resp;
    }

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                })),
            )
                .into_response();
        }
    };

    let session_id = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .map_or_else(|| Uuid::new_v4().to_string(), str::to_string);

    let mut resp =
        match dispatch_payload_with_session(&state.runtime, payload, Some(session_id.as_str()))
            .await
        {
            Some(val) => (StatusCode::OK, Json(val)).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        };

    if let Ok(hdr_val) = HeaderValue::from_str(&session_id) {
        resp.headers_mut().insert("mcp-session-id", hdr_val);
    }
    resp
}

async fn handle_sse(State(state): State<Arc<HttpServerState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_origin_and_host(&headers, &state.auth) {
        return resp;
    }
    if let Err(resp) = check_bearer(&headers, &state.auth) {
        return resp;
    }

    let session_id = Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::channel::<String>(32);

    {
        let mut map = state.sse_sessions.lock();
        if map.len() >= MAX_SSE_SESSIONS {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "error": "SSE session limit reached" })),
            )
                .into_response();
        }
        map.insert(session_id.clone(), tx.clone());
    }

    // Send initial MCP SSE endpoint event.
    let endpoint_event = format!("/messages?session_id={session_id}");
    let _ = tx.try_send(format!("endpoint:{endpoint_event}"));

    let state_cleanup = state.clone();
    let cleanup_id = session_id.clone();

    let stream = ReceiverStream::new(rx).map(move |msg| {
        let ev = if let Some(ep) = msg.strip_prefix("endpoint:") {
            Event::default().event("endpoint").data(ep)
        } else {
            Event::default().event("message").data(msg)
        };
        Ok::<Event, Infallible>(ev)
    });

    // Clean up closed sessions lazily when channel drops (sender closed on client disconnect).
    tokio::spawn(async move {
        tx.closed().await;
        state_cleanup.sse_sessions.lock().remove(&cleanup_id);
    });

    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(25))
                .text("ping"),
        )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct SseQuery {
    session_id: String,
}

async fn handle_sse_message(
    State(state): State<Arc<HttpServerState>>,
    headers: HeaderMap,
    Query(query): Query<SseQuery>,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_origin_and_host(&headers, &state.auth) {
        return resp;
    }
    if let Err(resp) = check_bearer(&headers, &state.auth) {
        return resp;
    }
    if let Err(resp) = check_json_content_type(&headers) {
        return resp;
    }

    let sender = state.sse_sessions.lock().get(&query.session_id).cloned();
    let Some(tx) = sender else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "unknown SSE session_id" })),
        )
            .into_response();
    };

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("parse error: {e}") })),
            )
                .into_response();
        }
    };

    let progress_tx = tx.clone();
    let scope = crate::protocol::RequestScope {
        session_id: Some(query.session_id.clone()),
        progress_sink: Some(std::sync::Arc::new(move |value: Value| {
            if let Ok(line) = serde_json::to_string(&value) {
                let _ = progress_tx.try_send(line);
            }
        })),
    };
    if let Some(resp_val) =
        crate::protocol::dispatch_payload_with_scope(&state.runtime, payload, scope).await
    {
        let serialized = serde_json::to_string(&resp_val).unwrap_or_else(|_| "{}".into());
        match tx.try_send(serialized) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                // Evict stalled SSE consumer instead of blocking HTTP handlers indefinitely.
                state.sse_sessions.lock().remove(&query.session_id);
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({
                        "ok": false,
                        "error": "SSE session buffer full (stalled reader evicted)"
                    })),
                )
                    .into_response();
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                state.sse_sessions.lock().remove(&query.session_id);
                return (
                    StatusCode::GONE,
                    Json(json!({ "ok": false, "error": "SSE session closed" })),
                )
                    .into_response();
            }
        }
    }
    StatusCode::ACCEPTED.into_response()
}
