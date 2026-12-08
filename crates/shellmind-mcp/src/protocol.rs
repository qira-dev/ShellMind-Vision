use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::sync::Arc;

use crate::SUPPORTED_MCP_VERSIONS;
use crate::handlers::{CallContext, McpRuntime, ProgressReporter};
use crate::schemas::all_tool_definitions;

/// Optional per-request streaming scope: session id plus a sink for out-of-band
/// `notifications/progress` frames (stdio writer channel or SSE session sender).
#[derive(Clone, Default)]
pub struct RequestScope {
    pub session_id: Option<String>,
    pub progress_sink: Option<Arc<dyn Fn(Value) + Send + Sync>>,
}

impl std::fmt::Debug for RequestScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestScope")
            .field("session_id", &self.session_id)
            .field("has_progress_sink", &self.progress_sink.is_some())
            .finish()
    }
}

/// Canonical in-flight key for a JSON-RPC request id (numbers and strings both supported).
pub fn request_id_key(id: &Value) -> Option<String> {
    match id {
        Value::Number(n) => Some(format!("n:{n}")),
        Value::String(s) => Some(format!("s:{s}")),
        _ => None,
    }
}

/// JSON-RPC 2.0 request object.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// JSON-RPC 2.0 response object.
#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcResponse {
    pub fn ok(id: Option<Value>, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Option<Value>, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

/// Dispatches either a single JSON-RPC request object or a JSON-RPC batch array.
/// Returns `None` for pure notifications (no `id`).
pub async fn dispatch_payload(runtime: &McpRuntime, payload: Value) -> Option<Value> {
    dispatch_payload_with_session(runtime, payload, None).await
}

/// Session-aware variant of [`dispatch_payload`] so concurrent clients sharing the singleton
/// daemon get isolated `@eN` latest-snapshot cursors.
pub async fn dispatch_payload_with_session(
    runtime: &McpRuntime,
    payload: Value,
    session_id: Option<&str>,
) -> Option<Value> {
    dispatch_payload_with_scope(
        runtime,
        payload,
        RequestScope {
            session_id: session_id.map(str::to_owned),
            progress_sink: None,
        },
    )
    .await
}

/// Full dispatch carrying a [`RequestScope`] with progress streaming support. Used by the
/// stdio transport (writer channel) and the HTTP SSE transport (per-session sender).
pub async fn dispatch_payload_with_scope(
    runtime: &McpRuntime,
    payload: Value,
    scope: RequestScope,
) -> Option<Value> {
    match payload {
        Value::Array(items) => {
            if items.is_empty() {
                return Some(
                    serde_json::to_value(JsonRpcResponse::err(None, -32600, "empty batch"))
                        .unwrap_or(Value::Null),
                );
            }
            let mut responses = Vec::new();
            for item in items {
                if let Some(resp) = dispatch_single_value(runtime, item, &scope).await {
                    responses.push(serde_json::to_value(resp).unwrap_or(Value::Null));
                }
            }
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        other => dispatch_single_value(runtime, other, &scope)
            .await
            .map(|resp| serde_json::to_value(resp).unwrap_or(Value::Null)),
    }
}

fn dispatch_single_value<'a>(
    runtime: &'a McpRuntime,
    val: Value,
    scope: &'a RequestScope,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<JsonRpcResponse>> + Send + 'a>> {
    Box::pin(dispatch_single_value_inner(runtime, val, scope))
}

async fn dispatch_single_value_inner(
    runtime: &McpRuntime,
    val: Value,
    scope: &RequestScope,
) -> Option<JsonRpcResponse> {
    let has_id_member = val.as_object().is_some_and(|obj| obj.contains_key("id"));
    let fallback_id = val.get("id").filter(|v| !v.is_null()).cloned();
    let req: JsonRpcRequest = match serde_json::from_value(val) {
        Ok(r) => r,
        Err(e) => {
            return Some(JsonRpcResponse::err(
                fallback_id,
                -32600,
                format!("invalid JSON-RPC request: {e}"),
            ));
        }
    };
    if req.jsonrpc != "2.0" {
        return Some(JsonRpcResponse::err(
            req.id,
            -32600,
            "jsonrpc version must be \"2.0\"",
        ));
    }

    // `notifications/cancelled` carries no id: cancel the matching in-flight request
    // immediately so polling loops, downloads, and batches abort without waiting.
    if req.method == "notifications/cancelled" {
        handle_cancelled_notification(runtime, scope.session_id.as_deref(), req.params.as_ref());
        return None;
    }

    // Per JSON-RPC 2.0 Section 4.1, any message omitting the `id` member is a Notification
    // and MUST NOT receive a response.
    if !has_id_member {
        return None;
    }

    let id = req.id.clone();
    let resp = match req.method.as_str() {
        "initialize" => handle_initialize(id, req.params.as_ref()),
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": all_tool_definitions() })),
        "tools/call" => handle_tools_call(runtime, id, req.params, scope).await,
        "resources/list" => JsonRpcResponse::ok(id, json!({ "resources": list_resources() })),
        "resources/read" => {
            handle_resources_read(runtime, id, req.params, scope.session_id.as_deref()).await
        }
        other => JsonRpcResponse::err(id, -32601, format!("method not found: {other}")),
    };
    Some(resp)
}

/// Cancels the in-flight request identified by `(session_id, params.requestId)`.
fn handle_cancelled_notification(
    runtime: &McpRuntime,
    session_id: Option<&str>,
    params: Option<&Value>,
) {
    let Some(params) = params else {
        return;
    };
    let Some(request_id) = params.get("requestId") else {
        return;
    };
    let Some(key) = request_id_key(request_id) else {
        return;
    };
    let scoped_key = (session_id.map(str::to_string), key);
    if let Some(token) = runtime.in_flight.lock().get(&scoped_key).cloned() {
        token.cancel();
    }
}

fn handle_initialize(id: Option<Value>, params: Option<&Value>) -> JsonRpcResponse {
    let requested = params
        .and_then(|p| p.get("protocolVersion"))
        .and_then(Value::as_str);

    let negotiated = requested
        .filter(|v| SUPPORTED_MCP_VERSIONS.contains(v))
        .unwrap_or(SUPPORTED_MCP_VERSIONS[0]);

    JsonRpcResponse::ok(
        id,
        json!({
            "protocolVersion": negotiated,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false }
            },
            "serverInfo": {
                "name": "shellmind-vision",
                "version": env!("CARGO_PKG_VERSION")
            }
        }),
    )
}

async fn handle_tools_call(
    runtime: &McpRuntime,
    id: Option<Value>,
    params: Option<Value>,
    scope: &RequestScope,
) -> JsonRpcResponse {
    let Some(params) = params else {
        return JsonRpcResponse::err(id, -32602, "missing params for tools/call");
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(id, -32602, "missing tool name");
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // Register the request's cancellation token BEFORE any await so an immediately
    // following `notifications/cancelled` can never race ahead of the registration.
    let request_key = id
        .as_ref()
        .and_then(request_id_key)
        .map(|k| (scope.session_id.clone(), k));
    let cancel = tokio_util::sync::CancellationToken::new();
    if let Some(key) = &request_key {
        runtime.in_flight.lock().insert(key.clone(), cancel.clone());
    }

    let progress: Option<ProgressReporter> = params
        .get("_meta")
        .and_then(|meta| meta.get("progressToken"))
        .cloned()
        .and_then(|token| {
            let sink = scope.progress_sink.clone()?;
            Some(
                Arc::new(move |progress: u64, total: Option<u64>, message: &str| {
                    let mut params = json!({
                        "progressToken": token,
                        "progress": progress,
                        "message": message
                    });
                    if let Some(total) = total {
                        params["total"] = json!(total);
                    }
                    sink(json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/progress",
                        "params": params
                    }));
                }) as ProgressReporter,
            )
        });

    let ctx = CallContext {
        cancel: Some(cancel),
        progress,
    };
    let outcome = runtime
        .call_tool_output_with_context(scope.session_id.as_deref(), name, args, &ctx)
        .await;
    if let Some(key) = &request_key {
        runtime.in_flight.lock().remove(key);
    }

    match outcome {
        Ok(output) => {
            let is_err = output
                .structured
                .get("ok")
                .and_then(Value::as_bool)
                .is_some_and(|ok| !ok);
            let text = serde_json::to_string(&output.structured).unwrap_or_else(|_| "{}".into());
            // Payload stays small: image pixels travel only in native MCP image blocks.
            let mut content = vec![json!({ "type": "text", "text": text })];
            for (mime_type, data) in &output.images {
                content.push(json!({
                    "type": "image",
                    "data": data,
                    "mimeType": mime_type
                }));
            }
            JsonRpcResponse::ok(
                id,
                json!({
                    "content": content,
                    "structuredContent": output.structured,
                    "isError": is_err
                }),
            )
        }
        Err(err) => {
            let payload = err.to_payload();
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
            JsonRpcResponse::ok(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": payload,
                    "isError": true
                }),
            )
        }
    }
}

fn list_resources() -> Value {
    json!([
        {
            "uri": "vision://monitors",
            "name": "Monitors",
            "description": "Connected display topology and DPI scales",
            "mimeType": "application/json"
        },
        {
            "uri": "vision://windows",
            "name": "Windows",
            "description": "Visible desktop windows with canonical logical bounds",
            "mimeType": "application/json"
        },
        {
            "uri": "vision://focused",
            "name": "Focused Window",
            "description": "Currently active window metadata",
            "mimeType": "application/json"
        },
        {
            "uri": "vision://snapshot/latest",
            "name": "Latest UI Snapshot",
            "description": "Most recent observed UI snapshot with @eN refs",
            "mimeType": "application/json"
        },
        {
            "uri": "vision://capabilities",
            "name": "Platform Capabilities",
            "description": "Native driver capabilities advertised by host OS backend",
            "mimeType": "application/json"
        }
    ])
}

async fn handle_resources_read(
    runtime: &McpRuntime,
    id: Option<Value>,
    params: Option<Value>,
    session_id: Option<&str>,
) -> JsonRpcResponse {
    let Some(uri) = params
        .as_ref()
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
    else {
        return JsonRpcResponse::err(id, -32602, "missing uri for resources/read");
    };

    match runtime.read_resource_in_session(session_id, uri).await {
        Ok(val) => {
            let text = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
            JsonRpcResponse::ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                }),
            )
        }
        Err(err) => JsonRpcResponse::err(id, -32002, err.to_string()),
    }
}
