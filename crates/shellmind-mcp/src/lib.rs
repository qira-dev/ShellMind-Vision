//! Hardened MCP 2025-11-25 / 2024-11-05 JSON-RPC server (`stdio` + `axum` Streamable HTTP/SSE)
//! with `schemars`-generated typed tool schemas and strict localhost security invariants.

pub mod auth;
pub mod handlers;
pub mod http;
pub mod protocol;
pub mod schemas;
pub mod stdio;

pub use auth::AuthConfig;
pub use handlers::McpRuntime;
pub use http::{HttpServerState, MAX_SSE_SESSIONS, build_router, serve_http};
pub use protocol::{
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, dispatch_payload, dispatch_payload_with_session,
};
pub use schemas::{ToolDefinition, all_tool_definitions};
pub use stdio::{run_stdio_http_proxy, run_stdio_http_proxy_with_reconnect, run_stdio_in_process};

/// Supported MCP protocol versions (newest first).
pub const SUPPORTED_MCP_VERSIONS: &[&str] = &["2025-11-25", "2024-11-05"];
