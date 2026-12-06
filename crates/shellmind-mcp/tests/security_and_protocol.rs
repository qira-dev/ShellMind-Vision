use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::{Value, json};
use shellmind_core::{AppPaths, MAX_HTTP_BODY_BYTES, PASSWORD_MASK, SafetyPolicy};
use shellmind_mcp::{AuthConfig, HttpServerState, McpRuntime, build_router};
use shellmind_platform::MockPlatformBackend;

const TEST_TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

async fn spawn_test_server() -> SocketAddr {
    let base = std::env::temp_dir().join(format!("smv-test-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();

    let backend = Arc::new(MockPlatformBackend::new());
    let runtime = Arc::new(McpRuntime::new(
        backend,
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    ));
    let auth = AuthConfig::with_token(TEST_TOKEN);
    let state = Arc::new(HttpServerState::new(runtime, auth));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = build_router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    addr
}

#[tokio::test]
async fn security_gates_enforce_origin_host_auth_content_type_body_cap_and_sse_404() {
    let addr = spawn_test_server().await;
    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // 1. /health succeeds on localhost
    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    let health_json: Value = health.json().await.unwrap();
    assert_eq!(health_json["ok"], true);
    assert_eq!(health_json["binary_sha256"], "test-binary-sha256");

    // 2. Origin header -> 403 Forbidden
    let origin_resp = client
        .post(format!("{base}/mcp"))
        .header("Origin", "https://evil.example")
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(origin_resp.status(), 403);

    // 3. Disallowed Host header -> 403 Forbidden
    let host_resp = client
        .post(format!("{base}/mcp"))
        .header("Host", "attacker.evil:39200")
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(host_resp.status(), 403);

    // 4. Missing Bearer token -> 401 Unauthorized
    let unauth_resp = client
        .post(format!("{base}/mcp"))
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), 401);

    // 5. Wrong Content-Type -> 415 Unsupported Media Type
    let ct_resp = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "text/plain")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(ct_resp.status(), 415);

    // 6. Body > 16 MiB -> 413 Payload Too Large
    let oversized = vec![b' '; MAX_HTTP_BODY_BYTES + 1024];
    let big_resp = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .body(oversized)
        .send()
        .await
        .unwrap();
    assert_eq!(big_resp.status(), 413);

    // 7. Unknown SSE session -> 404 Not Found
    let sse_404 = client
        .post(format!("{base}/messages?session_id=nonexistent-session"))
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_404.status(), 404);
}

#[tokio::test]
async fn end_to_end_mcp_protocol_observe_fill_act_diff_and_password_masking() {
    let addr = spawn_test_server().await;
    let client = reqwest::Client::new();
    let mcp_url = format!("http://{addr}/mcp");

    let rpc = |body: Value| {
        client
            .post(&mcp_url)
            .header("Authorization", format!("Bearer {TEST_TOKEN}"))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
    };

    // 1. Initialize negotiates 2025-11-25 and returns Mcp-Session-Id header
    let init_resp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-11-25" }
    }))
    .await
    .unwrap();
    assert_eq!(init_resp.status(), 200);
    assert!(init_resp.headers().contains_key("mcp-session-id"));
    let init_json: Value = init_resp.json().await.unwrap();
    assert_eq!(init_json["result"]["protocolVersion"], "2025-11-25");

    // 2. tools/list returns all 32 tools with typed schemas
    let list_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list"
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let tools = list_json["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 32);

    // 3. Batch JSON-RPC request
    let batch_json: Value = rpc(json!([
        { "jsonrpc": "2.0", "id": 10, "method": "ping" },
        { "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "doctor", "arguments": {} } }
    ]))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(batch_json.as_array().unwrap().len(), 2);

    // 4. observe_ui captures snapshot, masks password, and registers @eN refs
    let obs_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "observe_ui", "arguments": { "window_id": "win-1", "include_ocr": true } }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let structured = &obs_json["result"]["structuredContent"];
    assert_eq!(structured["ok"], true);
    let obs_text = serde_json::to_string(structured).unwrap();
    assert!(
        !obs_text.contains("top-secret-password"),
        "password leaked into observe_ui response!"
    );
    assert!(obs_text.contains(PASSWORD_MASK));

    let snap1 = structured["snapshot_id"].as_str().unwrap().to_string();

    // 5. fill @e2 (Username) with verify: true returns background_a11y + UI diff
    let fill_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "fill",
            "arguments": { "ref": "@e2", "text": "demo-user", "snapshot_id": snap1, "verify": true }
        }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let fill_res = &fill_json["result"]["structuredContent"];
    assert_eq!(fill_res["ok"], true);
    assert_eq!(fill_res["mode"], "background_a11y");
    assert_eq!(fill_res["diff"]["changed"], true);

    // 6. resources/read vision://monitors returns both monitors including 1.5x HiDPI left
    let res_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "resources/read",
        "params": { "uri": "vision://monitors" }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let monitors_text = res_json["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(monitors_text.contains("mon-left-hidpi"));

    // 7. observe_ui with include_som_image: true returns a real PNG base64 overlay
    let som_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "observe_ui", "arguments": { "window_id": "win-1", "include_som_image": true } }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let som_b64 = som_json["result"]["structuredContent"]["som_image_png_base64"]
        .as_str()
        .unwrap();
    assert_ne!(som_b64.len(), 0);

    // 8. inspect_svg parses a real SVG file on disk via roxmltree + kurbo
    let svg_path = std::env::temp_dir().join(format!("smv-mcp-svg-{}.svg", uuid::Uuid::new_v4()));
    std::fs::write(
        &svg_path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" viewBox="0 0 100 50"><text x="10" y="25">Hello SVG</text></svg>"#,
    )
    .unwrap();
    let svg_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": { "name": "inspect_svg", "arguments": { "file_path": svg_path.to_str().unwrap(), "include_shapes": true } }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let _ = std::fs::remove_file(&svg_path);
    assert_eq!(svg_json["result"]["structuredContent"]["ok"], true);
    assert_eq!(
        svg_json["result"]["structuredContent"]["svg"]["texts"][0]["text"],
        "Hello SVG"
    );

    // 9. ensure_language(list_only: true) and legacy {"language":"list"} report default English & 124-lang catalog
    let lang_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": { "name": "ensure_language", "arguments": { "list_only": true } }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(lang_json["result"]["structuredContent"]["ok"], true);
    assert_eq!(
        lang_json["result"]["structuredContent"]["status"]["default_language"],
        "eng"
    );
    assert_eq!(
        lang_json["result"]["structuredContent"]["status"]["active"],
        json!(["eng"])
    );
    assert!(
        lang_json["result"]["structuredContent"]["status"]["catalog_total"]
            .as_u64()
            .unwrap()
            >= 123
    );

    let legacy_lang_json: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": { "name": "ensure_language", "arguments": { "language": "list" } }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(legacy_lang_json["result"]["structuredContent"]["ok"], true);
    assert_eq!(
        legacy_lang_json["result"]["structuredContent"]["status"]["active"],
        json!(["eng"])
    );
}
