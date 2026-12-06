use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::SUPPORTED_MCP_VERSIONS;
use crate::handlers::McpRuntime;
use crate::schemas::all_tool_definitions;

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
                if let Some(resp) = dispatch_single_value(runtime, item).await {
                    responses.push(serde_json::to_value(resp).unwrap_or(Value::Null));
                }
            }
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        other => dispatch_single_value(runtime, other)
            .await
            .map(|resp| serde_json::to_value(resp).unwrap_or(Value::Null)),
    }
}

async fn dispatch_single_value(runtime: &McpRuntime, val: Value) -> Option<JsonRpcResponse> {
    let req: JsonRpcRequest = match serde_json::from_value(val) {
        Ok(r) => r,
        Err(e) => {
            return Some(JsonRpcResponse::err(
                None,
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

    // Notifications carry no `id` and expect no response.
    if req.id.is_none() && req.method.starts_with("notifications/") {
        return None;
    }

    let id = req.id.clone();
    let resp = match req.method.as_str() {
        "initialize" => handle_initialize(id, req.params.as_ref()),
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": all_tool_definitions() })),
        "tools/call" => handle_tools_call(runtime, id, req.params).await,
        "resources/list" => JsonRpcResponse::ok(id, json!({ "resources": list_resources() })),
        "resources/read" => handle_resources_read(runtime, id, req.params).await,
        other => JsonRpcResponse::err(id, -32601, format!("method not found: {other}")),
    };
    Some(resp)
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

    match runtime.call_tool(name, args).await {
        Ok(result_value) => {
            let text = serde_json::to_string(&result_value).unwrap_or_else(|_| "{}".into());
            JsonRpcResponse::ok(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": result_value,
                    "isError": false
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
) -> JsonRpcResponse {
    let Some(uri) = params
        .as_ref()
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
    else {
        return JsonRpcResponse::err(id, -32602, "missing uri for resources/read");
    };

    match runtime.read_resource(uri).await {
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
