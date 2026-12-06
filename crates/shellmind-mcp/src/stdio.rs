use std::sync::Arc;

use serde_json::Value;
use shellmind_core::{Result, VisionError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::handlers::McpRuntime;
use crate::protocol::{JsonRpcResponse, dispatch_payload};

/// Runs an in-process JSON-RPC 2.0 MCP server directly over stdin/stdout (newline-delimited JSON).
pub async fn run_stdio_in_process(runtime: Arc<McpRuntime>) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let payload: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = JsonRpcResponse::err(None, -32700, format!("parse error: {e}"));
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                stdout.write_all(out.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                continue;
            }
        };

        if let Some(resp) = dispatch_payload(&runtime, payload).await {
            let out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
            stdout.write_all(out.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

/// Proxies newline-delimited JSON-RPC 2.0 over stdin/stdout to the singleton HTTP MCP daemon,
/// attaching `Authorization: Bearer` and persisting `Mcp-Session-Id`.
pub async fn run_stdio_http_proxy(endpoint_url: &str, bearer_token: &str) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();
    let mut session_id: Option<String> = None;

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let mut req = client
            .post(endpoint_url)
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {bearer_token}"))
            .body(trimmed.to_string());

        if let Some(sid) = &session_id {
            req = req.header("Mcp-Session-Id", sid);
        }

        match req.send().await {
            Ok(resp) => {
                if let Some(sid) = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                {
                    session_id = Some(sid.to_string());
                }
                let text = resp.text().await.unwrap_or_default();
                if !text.trim().is_empty() {
                    stdout.write_all(text.trim().as_bytes()).await?;
                    stdout.write_all(b"\n").await?;
                    stdout.flush().await?;
                }
            }
            Err(e) => {
                // Never retry mutating requests blindly; report transport error cleanly.
                let err = JsonRpcResponse::err(
                    None,
                    -32000,
                    format!("daemon transport error (state may be unknown): {e}"),
                );
                let out = serde_json::to_string(&err).unwrap_or_else(|_| "{}".into());
                stdout.write_all(out.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
        }
    }
    Ok(())
}
