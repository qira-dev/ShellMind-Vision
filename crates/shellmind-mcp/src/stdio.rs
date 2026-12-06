use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;
use shellmind_core::{Result, VisionError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;

use crate::handlers::McpRuntime;
use crate::protocol::{JsonRpcResponse, dispatch_payload};

/// Maximum concurrent in-flight MCP requests per stdio session.
const MAX_CONCURRENT_STDIO_REQUESTS: usize = 32;

/// Runs a non-blocking concurrent in-process JSON-RPC 2.0 MCP server over stdin/stdout.
/// Slow tool calls (OCR, screen capture, UIA walk) never block fast calls (`ping`, `list_windows`).
pub async fn run_stdio_in_process(runtime: Arc<McpRuntime>) -> Result<()> {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    run_stdio_in_process_io(BufReader::new(stdin), stdout, runtime).await
}

/// Stream-generic concurrent stdio runner (used by both live stdio and unit tests).
pub async fn run_stdio_in_process_io<R, W>(
    reader: R,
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
    let mut lines = reader.lines();

    while let Some(line) = lines.next_line().await? {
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

        in_flight.spawn(async move {
            let _permit = permit;
            if let Some(resp) = dispatch_payload(&rt, payload).await {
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

    let session_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_STDIO_REQUESTS));
    let mut in_flight = JoinSet::new();
    let endpoint = Arc::new(endpoint_url.to_string());
    let bearer = Arc::new(format!("Bearer {bearer_token}"));

    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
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
        let tx_c = tx.clone();

        in_flight.spawn(async move {
            let _permit = permit;
            send_proxy_request(
                &client_c,
                &endpoint_c,
                &bearer_c,
                &sid_c,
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

async fn send_proxy_request(
    client: &reqwest::Client,
    endpoint: &str,
    bearer_header: &str,
    session_id: &Arc<Mutex<Option<String>>>,
    body: String,
    incoming_id: Option<Value>,
    tx: &mpsc::Sender<String>,
) {
    let mut req = client
        .post(endpoint)
        .header("Content-Type", "application/json")
        .header("Authorization", bearer_header)
        .body(body);

    let current_sid = session_id.lock().clone();
    if let Some(sid) = current_sid {
        req = req.header("Mcp-Session-Id", sid);
    }

    match req.send().await {
        Ok(resp) => {
            if let Some(sid) = resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
            {
                *session_id.lock() = Some(sid.to_string());
            }
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let cleaned = text.trim();
            if !cleaned.is_empty() {
                let _ = tx.send(cleaned.to_string()).await;
            } else if !status.is_success() && incoming_id.is_some() {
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
            // Never retry mutating requests blindly; report transport error with original JSON-RPC id.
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
}
