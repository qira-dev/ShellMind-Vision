use std::future::Future;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;
use shellmind_core::{MAX_HTTP_BODY_BYTES, Result, VisionError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::handlers::McpRuntime;
use crate::protocol::{JsonRpcResponse, RequestScope, dispatch_payload_with_scope};

/// Maximum concurrent in-flight MCP requests per stdio session.
const MAX_CONCURRENT_STDIO_REQUESTS: usize = 32;

/// Reads a single `\n`-delimited frame up to `max_bytes`, avoiding unbounded allocation on
/// malformed lines without a newline and preserving raw bytes so invalid UTF-8 emits `-32700`
/// rather than crashing the stdio transport loop.
async fn read_line_bytes_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<std::result::Result<Vec<u8>, usize>>> {
    let mut out = Vec::new();
    let mut oversized = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            if out.is_empty() && !oversized {
                return Ok(None);
            }
            return Ok(Some(if oversized { Err(max_bytes) } else { Ok(out) }));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if !oversized {
                if out.len().saturating_add(pos) <= max_bytes {
                    out.extend_from_slice(&buf[..pos]);
                } else {
                    oversized = true;
                }
            }
            reader.consume(pos + 1);
            return Ok(Some(if oversized { Err(max_bytes) } else { Ok(out) }));
        }
        let len = buf.len();
        if !oversized {
            if out.len().saturating_add(len) <= max_bytes {
                out.extend_from_slice(buf);
            } else {
                oversized = true;
                out.clear();
            }
        }
        reader.consume(len);
    }
}

/// Runs a non-blocking concurrent in-process JSON-RPC 2.0 MCP server over stdin/stdout.
/// Slow tool calls (OCR, screen capture, UIA walk) never block fast calls (`ping`, `list_windows`).
pub async fn run_stdio_in_process(runtime: Arc<McpRuntime>) -> Result<()> {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    run_stdio_in_process_io(BufReader::new(stdin), stdout, runtime).await
}

/// Stream-generic concurrent stdio runner (used by both live stdio and unit tests).
pub async fn run_stdio_in_process_io<R, W>(
    mut reader: R,
    mut writer: W,
    runtime: Arc<McpRuntime>,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel::<String>(256);
    let writer_task = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if writer.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if writer.write_all(b"\n").await.is_err() {
                break;
            }
            if writer.flush().await.is_err() {
                break;
            }
        }
    });

    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_STDIO_REQUESTS));
    let mut in_flight = JoinSet::new();
    let session_id = Arc::new(format!("stdio-{}", Uuid::new_v4()));

    while let Some(frame) = read_line_bytes_bounded(&mut reader, MAX_HTTP_BODY_BYTES).await? {
        let raw_bytes = match frame {
            Ok(b) => b,
            Err(limit) => {
                let err = JsonRpcResponse::err(
                    None,
                    -32600,
                    format!("JSON-RPC line exceeds maximum allowed size ({limit} bytes)"),
                );
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                let _ = tx.send(out).await;
                continue;
            }
        };
        let line = match String::from_utf8(raw_bytes) {
            Ok(s) => s,
            Err(e) => {
                let err = JsonRpcResponse::err(None, -32700, format!("invalid UTF-8 input: {e}"));
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                let _ = tx.send(out).await;
                continue;
            }
        };

        let trimmed = line.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }

        let payload: Value = match serde_json::from_str(&trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = JsonRpcResponse::err(None, -32700, format!("parse error: {e}"));
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                let _ = tx.send(out).await;
                continue;
            }
        };

        let permit = sem.clone().acquire_owned().await.map_err(|e| {
            VisionError::Internal(format!("stdio concurrency semaphore closed: {e}"))
        })?;
        let rt = runtime.clone();
        let tx_clone = tx.clone();
        let sid_clone = session_id.clone();

        in_flight.spawn(async move {
            let _permit = permit;
            // Out-of-band progress frames share the stdio writer channel; a full buffer
            // simply drops advisory progress updates (never blocks tool execution).
            let progress_tx = tx_clone.clone();
            let scope = RequestScope {
                session_id: Some(sid_clone.to_string()),
                progress_sink: Some(Arc::new(move |value: Value| {
                    if let Ok(line) = serde_json::to_string(&value) {
                        let _ = progress_tx.try_send(line);
                    }
                })),
            };
            if let Some(resp) = dispatch_payload_with_scope(&rt, payload, scope).await {
                let out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
                let _ = tx_clone.send(out).await;
            }
        });
    }

    while in_flight.join_next().await.is_some() {}
    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

/// Proxies newline-delimited JSON-RPC 2.0 over stdin/stdout concurrently to the singleton HTTP MCP
/// daemon, attaching `Authorization: Bearer`, persisting `Mcp-Session-Id`, and preserving incoming
/// JSON-RPC `id` on transport errors so clients never stall waiting on uncorrelated requests.
pub async fn run_stdio_http_proxy(endpoint_url: &str, bearer_token: &str) -> Result<()> {
    run_stdio_http_proxy_with_reconnect(endpoint_url, bearer_token, || async { None }).await
}

/// Like [`run_stdio_http_proxy`], with an optional reconnect hook invoked **only** on pure TCP
/// connect-refused errors (`err.is_connect()`, guaranteeing the daemon never received the request).
/// The hook may respawn/verify the daemon and return an updated bearer token for one safe retry.
pub async fn run_stdio_http_proxy_with_reconnect<F, Fut>(
    endpoint_url: &str,
    bearer_token: &str,
    on_connect_error: F,
) -> Result<()>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<String>> + Send,
{
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    let (tx, mut rx) = mpsc::channel::<String>(256);
    let writer_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdout.write_all(b"\n").await.is_err() {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    });

    // Assign a stable per-process session ID upfront so concurrent clients never share @eN refs
    // even before `initialize` completes (updated if the daemon assigns a canonical ID).
    let session_id: Arc<Mutex<Option<String>>> =
        Arc::new(Mutex::new(Some(format!("stdio-{}", Uuid::new_v4()))));
    let bearer = Arc::new(Mutex::new(format!("Bearer {bearer_token}")));
    let reconnect = Arc::new(on_connect_error);
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_STDIO_REQUESTS));
    let mut in_flight = JoinSet::new();
    let endpoint = Arc::new(endpoint_url.to_string());

    let mut reader = BufReader::new(tokio::io::stdin());

    while let Some(frame) = read_line_bytes_bounded(&mut reader, MAX_HTTP_BODY_BYTES).await? {
        let raw_bytes = match frame {
            Ok(b) => b,
            Err(limit) => {
                let err = JsonRpcResponse::err(
                    None,
                    -32600,
                    format!("JSON-RPC line exceeds maximum allowed size ({limit} bytes)"),
                );
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                let _ = tx.send(out).await;
                continue;
            }
        };
        let line = match String::from_utf8(raw_bytes) {
            Ok(s) => s,
            Err(e) => {
                let err = JsonRpcResponse::err(None, -32700, format!("invalid UTF-8 input: {e}"));
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                let _ = tx.send(out).await;
                continue;
            }
        };

        let trimmed = line.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }

        let incoming_id = extract_jsonrpc_id(&trimmed);
        let is_initialize = is_initialize_request(&trimmed);

        // Execute `initialize` inline first so subsequent concurrent requests immediately inherit
        // the daemon's `Mcp-Session-Id` header.
        if is_initialize {
            send_proxy_request(
                &client,
                &endpoint,
                &bearer,
                &session_id,
                &reconnect,
                trimmed,
                incoming_id,
                &tx,
            )
            .await;
            continue;
        }

        let permit = sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| VisionError::Internal(format!("proxy semaphore closed: {e}")))?;
        let client_c = client.clone();
        let endpoint_c = endpoint.clone();
        let bearer_c = bearer.clone();
        let sid_c = session_id.clone();
        let reconnect_c = reconnect.clone();
        let tx_c = tx.clone();

        in_flight.spawn(async move {
            let _permit = permit;
            send_proxy_request(
                &client_c,
                &endpoint_c,
                &bearer_c,
                &sid_c,
                &reconnect_c,
                trimmed,
                incoming_id,
                &tx_c,
            )
            .await;
        });
    }

    while in_flight.join_next().await.is_some() {}
    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn send_proxy_request<F, Fut>(
    client: &reqwest::Client,
    endpoint: &str,
    bearer_header: &Arc<Mutex<String>>,
    session_id: &Arc<Mutex<Option<String>>>,
    on_connect_error: &Arc<F>,
    body: String,
    incoming_id: Option<Value>,
    tx: &mpsc::Sender<String>,
) where
    F: Fn() -> Fut + Send + Sync,
    Fut: Future<Output = Option<String>> + Send,
{
    let send_once = |auth_hdr: String, sid_opt: Option<String>, payload: String| {
        let mut req = client
            .post(endpoint)
            .header("Content-Type", "application/json")
            .header("Authorization", auth_hdr)
            .body(payload);
        if let Some(sid) = sid_opt {
            req = req.header("Mcp-Session-Id", sid);
        }
        req.send()
    };

    let current_auth = bearer_header.lock().clone();
    let current_sid = session_id.lock().clone();
    let first_attempt = send_once(current_auth, current_sid.clone(), body.clone()).await;

    let final_attempt = match first_attempt {
        Err(ref e) if e.is_connect() => {
            // Connection refused BEFORE daemon accepted the request: safe to respawn daemon once
            // and retry without risking duplicate execution of a mutating tool.
            if let Some(new_token) = (on_connect_error)().await {
                let updated = format!("Bearer {new_token}");
                (*bearer_header.lock()).clone_from(&updated);
                send_once(updated, current_sid, body).await
            } else {
                first_attempt
            }
        }
        other => other,
    };

    match final_attempt {
        Ok(resp) => {
            if let Some(sid) = resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
            {
                *session_id.lock() = Some(sid.to_string());
            }
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let cleaned = text.trim();
            if !cleaned.is_empty() {
                let _ = tx.send(cleaned.to_string()).await;
            } else if incoming_id.is_some() {
                // ANY empty body for a request carrying a JSON-RPC `id` (even 202/204) must emit
                // an explicit JSON-RPC error so the caller never hangs waiting for a reply.
                let err = JsonRpcResponse::err(
                    incoming_id,
                    -32000,
                    format!("daemon returned HTTP {status} with empty body"),
                );
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                let _ = tx.send(out).await;
            }
        }
        Err(e) => {
            // Never retry timed-out or mid-stream requests blindly; report transport error with original JSON-RPC id.
            let err = JsonRpcResponse::err(
                incoming_id,
                -32000,
                format!("daemon transport error (state may be unknown): {e}"),
            );
            let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
            let _ = tx.send(out).await;
        }
    }
}

/// Extracts the JSON-RPC `id` field from a raw request line, if present.
pub fn extract_jsonrpc_id(raw: &str) -> Option<Value> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    parsed.get("id").filter(|v| !v.is_null()).cloned()
}

fn is_initialize_request(raw: &str) -> bool {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.get("method").and_then(Value::as_str).map(String::from))
        .is_some_and(|m| m == "initialize")
}

#[cfg(test)]
mod tests {
    use shellmind_core::{AppPaths, SafetyPolicy};
    use shellmind_platform::MockPlatformBackend;
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    #[test]
    fn extracts_numeric_and_string_jsonrpc_ids() {
        assert_eq!(
            extract_jsonrpc_id(r#"{"jsonrpc":"2.0","id":42,"method":"ping"}"#),
            Some(Value::from(42))
        );
        assert_eq!(
            extract_jsonrpc_id(r#"{"jsonrpc":"2.0","id":"req-9","method":"ping"}"#),
            Some(Value::from("req-9"))
        );
        assert_eq!(
            extract_jsonrpc_id(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            None
        );
    }

    #[tokio::test]
    async fn concurrent_stdio_dispatches_multiple_requests_and_preserves_ids() {
        let base = std::env::temp_dir().join(format!("smv-stdio-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(&base);
        paths.ensure_dirs().unwrap();
        let runtime = Arc::new(McpRuntime::new(
            Arc::new(MockPlatformBackend::new()),
            SafetyPolicy::default(),
            paths,
            "test-hash".into(),
        ));

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":"w3","method":"tools/call","params":{"name":"list_windows","arguments":{}}}"#,
            "\n",
        );

        let (client_read, server_write) = tokio::io::duplex(64 * 1024);
        let reader = BufReader::new(input.as_bytes());
        run_stdio_in_process_io(reader, server_write, runtime)
            .await
            .unwrap();

        let mut lines = BufReader::new(client_read).lines();
        let mut ids = Vec::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            let v: Value = serde_json::from_str(&line).unwrap();
            assert!(v.get("error").is_none(), "unexpected error: {v}");
            ids.push(v["id"].clone());
        }
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&Value::from(1)));
        assert!(ids.contains(&Value::from(2)));
        assert!(ids.contains(&Value::from("w3")));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn stdio_recovers_from_invalid_utf8_line_without_aborting_session() {
        let base = std::env::temp_dir().join(format!("smv-stdio-utf8-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(&base);
        paths.ensure_dirs().unwrap();
        let runtime = Arc::new(McpRuntime::new(
            Arc::new(MockPlatformBackend::new()),
            SafetyPolicy::default(),
            paths,
            "test-hash".into(),
        ));

        let mut raw = Vec::new();
        raw.extend_from_slice(&[0xff, 0xfe, b'\n']);
        raw.extend_from_slice(br#"{"jsonrpc":"2.0","id":77,"method":"ping","params":{}}"#);
        raw.push(b'\n');

        let (client_read, server_write) = tokio::io::duplex(16 * 1024);
        let reader = BufReader::new(&raw[..]);
        run_stdio_in_process_io(reader, server_write, runtime)
            .await
            .unwrap();

        let mut lines = BufReader::new(client_read).lines();
        let mut saw_parse_error = false;
        let mut saw_ping_ok = false;
        while let Some(line) = lines.next_line().await.unwrap() {
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("error").and_then(|e| e.get("code")) == Some(&Value::from(-32700)) {
                saw_parse_error = true;
            }
            if v.get("id") == Some(&Value::from(77)) && v.get("error").is_none() {
                saw_ping_ok = true;
            }
        }
        assert!(saw_parse_error, "expected -32700 for invalid UTF-8 line");
        assert!(saw_ping_ok, "expected session to continue handling ping");

        let _ = std::fs::remove_dir_all(&base);
    }
}
