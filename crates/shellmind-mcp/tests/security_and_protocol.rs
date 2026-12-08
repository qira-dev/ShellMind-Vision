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

    // 7. observe_ui(include_som_image) emits a native MCP image block, not inline JSON base64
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
    let som_content = som_json["result"]["content"].as_array().unwrap();
    let som_image = som_content
        .iter()
        .find(|block| block["type"] == "image")
        .expect("observe_ui must emit a native image content block");
    assert_eq!(som_image["mimeType"], "image/png");
    let som_b64 = som_image["data"].as_str().unwrap();
    assert_ne!(som_b64.len(), 0);
    let som_structured = &som_json["result"]["structuredContent"];
    assert!(
        som_structured.get("som_image_png_base64").is_none(),
        "inline base64 must be omitted by default"
    );
    assert_eq!(som_structured["som_image"]["format"], "png");
    assert_eq!(som_structured["som_image"]["mime_type"], "image/png");
    let som_text = som_content
        .iter()
        .find(|block| block["type"] == "text")
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(
        !som_text.contains(som_b64),
        "text JSON must not duplicate the image base64 payload"
    );

    // 7b. Legacy callers explicitly requesting inline_base64 still get the historical field
    let legacy_som: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 66,
        "method": "tools/call",
        "params": {
            "name": "observe_ui",
            "arguments": { "window_id": "win-1", "include_som_image": true, "inline_base64": true }
        }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_ne!(
        legacy_som["result"]["structuredContent"]["som_image_png_base64"]
            .as_str()
            .unwrap()
            .len(),
        0
    );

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

#[tokio::test]
async fn blocked_password_manager_is_denied_across_observation_capture_input_and_a11y() {
    use shellmind_core::{IdSpace, LogicalRect, WindowInfo};

    let base = std::env::temp_dir().join(format!("smv-policy-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();

    let backend = Arc::new(MockPlatformBackend::new());
    backend.add_window(WindowInfo {
        window_id: "win-vault".into(),
        id_space: IdSpace::Mock,
        pid: 4242,
        app_id: "org.keepassxc.KeePassXC".into(),
        title: "Personal.kdbx - KeePassXC".into(),
        focused: true,
        minimized: false,
        monitor_id: Some("mon-primary".into()),
        bounds: LogicalRect::new(50.0, 50.0, 600.0, 400.0),
    });
    let runtime = McpRuntime::new(
        backend,
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    // Explicit blocked window_id is denied across observation, capture, A11y, and WM control.
    assert!(
        runtime
            .call_tool("observe_ui", json!({ "window_id": "win-vault" }))
            .await
            .is_err()
    );
    assert!(
        runtime
            .call_tool("screenshot", json!({ "window_id": "win-vault" }))
            .await
            .is_err()
    );
    assert!(
        runtime
            .call_tool("screenshot_and_ocr", json!({ "window_id": "win-vault" }))
            .await
            .is_err()
    );
    assert!(
        runtime
            .call_tool("deep_a11y_tree", json!({ "window_id": "win-vault" }))
            .await
            .is_err()
    );
    assert!(
        runtime
            .call_tool(
                "a11y_invoke_node",
                json!({
                    "handle_id": "mock://win-vault/copy",
                    "pid": 4242,
                    "expect_name": "Copy",
                    "expect_role": "button",
                    "action": "press"
                })
            )
            .await
            .is_err()
    );
    // Full-desktop screenshot is also blocked while a non-minimized password manager is visible.
    assert!(runtime.call_tool("screenshot", json!({})).await.is_err());
    // Hardware input targeting the blocked window or focused vault is denied.
    assert!(
        runtime
            .call_tool("click", json!({ "x": 100.0, "y": 100.0 }))
            .await
            .is_err()
    );
    assert!(
        runtime
            .call_tool("type_text", json!({ "text": "probe" }))
            .await
            .is_err()
    );
    assert!(
        runtime
            .call_tool("press_key", json!({ "key": "Return" }))
            .await
            .is_err()
    );
    // Unknown window_id fails closed with WindowNotFound rather than bypassing policy.
    assert!(
        runtime
            .call_tool(
                "activate_window",
                json!({ "window_id": "win-does-not-exist" })
            )
            .await
            .is_err()
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn http_hardening_case_insensitive_bearer_mode_and_session_isolation() {
    let addr = spawn_test_server().await;
    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // 1. /health reports runtime mode
    let health: Value = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["mode"], "mock");

    // 2. Case-insensitive `bearer` scheme succeeds per RFC 7235
    let lower_bearer = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(lower_bearer.status(), 200);

    // 3. Session-scoped latest snapshot isolation between Session A and Session B
    let obs_a: Value = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .header("Mcp-Session-Id", "session-a")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "observe_ui", "arguments": { "window_id": "win-1" } }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snap_a = obs_a["result"]["structuredContent"]["snapshot_id"]
        .as_str()
        .unwrap()
        .to_string();

    let obs_b: Value = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .header("Mcp-Session-Id", "session-b")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "observe_ui", "arguments": { "window_id": "win-2" } }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snap_b = obs_b["result"]["structuredContent"]["snapshot_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(snap_a, snap_b);

    // Reading vision://snapshot/latest for session-a returns snap_a (NOT overwritten by session-b!).
    let res_a: Value = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .header("Content-Type", "application/json")
        .header("Mcp-Session-Id", "session-a")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "resources/read",
            "params": { "uri": "vision://snapshot/latest" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let latest_a: Value =
        serde_json::from_str(res_a["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(latest_a["snapshot_id"], snap_a);
}

#[tokio::test]
async fn hover_batch_abort_preservation_and_pixel_screen_changes_work() {
    let base = std::env::temp_dir().join(format!("smv-ops-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();

    let backend = Arc::new(MockPlatformBackend::new());
    let runtime = Arc::new(McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    ));

    // 1. observe_ui + hover executes real move_cursor
    let obs = runtime
        .call_tool("observe_ui", json!({ "window_id": "win-1" }))
        .await
        .unwrap();
    let snap_id = obs["snapshot_id"].as_str().unwrap().to_string();
    let hover = runtime
        .call_tool(
            "act",
            json!({ "ref": "@e4", "action": "hover", "snapshot_id": snap_id }),
        )
        .await
        .unwrap();
    assert_eq!(hover["ok"], true);
    assert!(
        backend
            .input_log()
            .iter()
            .any(|line| line.starts_with("move_cursor("))
    );

    // 2. batch_actions with abort_on_error preserves executed step 0 when step 1 fails
    let batch = runtime
        .call_tool(
            "batch_actions",
            json!({
                "abort_on_error": true,
                "steps": [
                    { "tool": "list_monitors", "args": {} },
                    { "tool": "activate_window", "args": { "window_id": "win-missing" } },
                    { "tool": "list_windows", "args": {} }
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(batch["ok"], false);
    assert_eq!(batch["aborted_at_step"], 1);
    assert_eq!(batch["steps"].as_array().unwrap().len(), 2);
    assert_eq!(batch["steps"][0]["ok"], true);
    assert_eq!(batch["steps"][1]["ok"], false);

    // 3. wait_for rejects empty target for text_appears
    assert!(
        runtime
            .call_tool(
                "wait_for",
                json!({ "condition": "text_appears", "target": "   ", "timeout_ms": 100 })
            )
            .await
            .is_err()
    );

    // 4. wait_for(screen_changes) detects pixel-only frame SHA-256 mutation even with no prior pixel snapshot
    let backend_flip = backend.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        backend_flip.set_frame_fill_byte(120);
    });
    let wait_res = runtime
        .call_tool(
            "wait_for",
            json!({
                "condition": "screen_changes",
                "window_id": "win-1",
                "timeout_ms": 1000,
                "poll_interval_ms": 30
            }),
        )
        .await
        .unwrap();
    assert_eq!(wait_res["ok"], true);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn concurrent_hardware_input_is_serialized_while_reads_stay_parallel() {
    use std::time::{Duration, Instant};

    let base = std::env::temp_dir().join(format!("smv-input-lock-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();

    let backend = Arc::new(MockPlatformBackend::new());
    backend.set_input_delay(Duration::from_millis(200));
    let runtime = Arc::new(McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    ));

    let rt_drag1 = runtime.clone();
    let drag1 = tokio::spawn(async move {
        rt_drag1
            .call_tool(
                "drag",
                json!({
                    "from_x": 120.0, "from_y": 140.0,
                    "to_x": 220.0, "to_y": 140.0,
                    "duration_ms": 200
                }),
            )
            .await
    });
    let rt_drag2 = runtime.clone();
    let drag2 = tokio::spawn(async move {
        rt_drag2
            .call_tool(
                "drag",
                json!({
                    "from_x": 320.0, "from_y": 240.0,
                    "to_x": 420.0, "to_y": 240.0,
                    "duration_ms": 200
                }),
            )
            .await
    });

    // Let both drags contend for the input lock (the first one is mid-gesture).
    tokio::time::sleep(Duration::from_millis(50)).await;
    let read_start = Instant::now();
    let windows = runtime.call_tool("list_windows", json!({})).await.unwrap();
    let read_elapsed = read_start.elapsed();
    assert_eq!(windows["ok"], true);
    assert!(
        read_elapsed < Duration::from_millis(100),
        "read-only list_windows must not block on the input mutex (took {read_elapsed:?})"
    );

    drag1.await.unwrap().unwrap();
    drag2.await.unwrap().unwrap();

    let markers: Vec<String> = backend
        .input_log()
        .into_iter()
        .filter(|line| line.starts_with("drag_begin(") || line.starts_with("drag_end("))
        .collect();
    assert_eq!(
        markers.len(),
        4,
        "both gestures must record begin/end: {markers:?}"
    );
    assert!(markers[0].starts_with("drag_begin("), "{markers:?}");
    assert!(
        markers[1].starts_with("drag_end("),
        "first gesture must complete before the second begins: {markers:?}"
    );
    assert!(markers[2].starts_with("drag_begin("), "{markers:?}");
    assert!(markers[3].starts_with("drag_end("), "{markers:?}");

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn occluded_window_fails_closed_without_auto_focus_and_raises_with_auto_focus() {
    use shellmind_core::{ErrorCode, IdSpace, LogicalRect, WindowInfo};
    use shellmind_platform::WindowManager;

    let base = std::env::temp_dir().join(format!("smv-occluded-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();

    let backend = Arc::new(MockPlatformBackend::new());
    backend.set_occluded_window_capture(false);
    backend.add_window(WindowInfo {
        window_id: "win-minimized".into(),
        id_space: IdSpace::Mock,
        pid: 5150,
        app_id: "org.shellmind.minimized".into(),
        title: "Minimized Document".into(),
        focused: false,
        minimized: true,
        monitor_id: Some("mon-primary".into()),
        bounds: LogicalRect::new(300.0, 200.0, 640.0, 480.0),
    });
    let runtime = McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    // 1. Pixel capture of a minimized window fails closed with WINDOW_OCCLUDED.
    let err = runtime
        .call_tool("screenshot", json!({ "window_id": "win-minimized" }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::WindowOccluded);
    assert!(err.recoverable());
    assert!(
        err.hint()
            .is_some_and(|hint| hint.contains("auto_focus: true")),
        "hint must point at auto_focus"
    );

    // 2. observe_ui that needs a pixel frame is guarded the same way; A11y-only observation
    //    of a minimized window stays allowed (no pixels are captured).
    let err = runtime
        .call_tool(
            "observe_ui",
            json!({ "window_id": "win-minimized", "include_ocr": true }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::WindowOccluded);
    assert!(
        runtime
            .call_tool("observe_ui", json!({ "window_id": "win-minimized" }))
            .await
            .is_ok()
    );

    // 3. auto_focus raises/unminimizes the window first, then capture succeeds.
    let shot = runtime
        .call_tool(
            "screenshot",
            json!({ "window_id": "win-minimized", "auto_focus": true }),
        )
        .await
        .unwrap();
    assert_eq!(shot["ok"], true);
    let win = backend
        .list_windows()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.window_id == "win-minimized")
        .unwrap();
    assert!(!win.minimized, "auto_focus must unminimize the target");
    assert!(win.focused, "auto_focus must focus the target");

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn screenshot_emits_native_mcp_image_content_block_without_base64_in_text_json() {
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

    let shot: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "screenshot", "arguments": { "window_id": "win-1" } }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();

    let content = shot["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "text block + one native image block");
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    let b64 = content[1]["data"].as_str().unwrap();
    assert_ne!(b64.len(), 0);

    let structured = &shot["result"]["structuredContent"];
    assert_eq!(structured["ok"], true);
    assert_eq!(structured["mime_type"], "image/png");
    assert!(structured["width"].as_u64().unwrap() > 0);
    assert!(structured["height"].as_u64().unwrap() > 0);
    assert!(structured["bytes"].as_u64().unwrap() > 0);
    assert_ne!(structured["sha256"].as_str().unwrap().len(), 0);
    assert!(structured["transform"].is_object());
    assert!(
        structured.get("image_base64").is_none(),
        "screenshot must not inline base64 in the text JSON by default"
    );
    let text = content[0]["text"].as_str().unwrap();
    assert!(
        !text.contains(b64),
        "text JSON must not duplicate the image payload"
    );

    // Legacy callers that explicitly request inline_base64 still receive the historical field
    // while ALSO getting the native image block.
    let legacy: Value = rpc(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "screenshot",
            "arguments": { "window_id": "win-1", "inline_base64": true }
        }
    }))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_ne!(
        legacy["result"]["structuredContent"]["image_base64"]
            .as_str()
            .unwrap()
            .len(),
        0
    );
    assert!(
        legacy["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|block| block["type"] == "image")
    );
}

#[tokio::test]
async fn dry_run_validates_policy_and_resolves_window_relative_coords_without_mutating() {
    use shellmind_core::{ErrorCode, IdSpace, LogicalRect, WindowInfo};

    let base = std::env::temp_dir().join(format!("smv-dry-run-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();

    let backend = Arc::new(MockPlatformBackend::new());
    let runtime = McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    // Mock win-1 bounds are (100, 80): relative (40, 30) resolves to logical (140, 110).
    let click = runtime
        .call_tool(
            "click",
            json!({
                "x": 40.0, "y": 30.0,
                "window_id": "win-1", "relative": true, "dry_run": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(click["ok"], true);
    assert_eq!(click["dry_run"], true);
    assert_eq!(click["would_execute"]["point"]["x"], 140.0);
    assert_eq!(click["would_execute"]["point"]["y"], 110.0);

    let drag = runtime
        .call_tool(
            "drag",
            json!({
                "from_x": 5.0, "from_y": 6.0,
                "to_x": 25.0, "to_y": 26.0,
                "window_id": "win-1", "relative": true, "dry_run": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(drag["would_execute"]["from"]["x"], 105.0);
    assert_eq!(drag["would_execute"]["from"]["y"], 86.0);
    assert_eq!(drag["would_execute"]["to"]["x"], 125.0);
    assert_eq!(drag["would_execute"]["to"]["y"], 106.0);

    let scroll = runtime
        .call_tool(
            "scroll",
            json!({
                "x": 10.0, "y": 20.0,
                "window_id": "win-1", "relative": true,
                "delta_y": 3.0, "dry_run": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(scroll["would_execute"]["point"]["x"], 110.0);
    assert_eq!(scroll["would_execute"]["point"]["y"], 100.0);

    // Semantic dry runs must resolve refs and report the intended mode without executing.
    let obs = runtime
        .call_tool("observe_ui", json!({ "window_id": "win-1" }))
        .await
        .unwrap();
    let snap_id = obs["snapshot_id"].as_str().unwrap().to_string();

    let act = runtime
        .call_tool(
            "act",
            json!({ "ref": "@e4", "action": "click", "snapshot_id": snap_id, "dry_run": true }),
        )
        .await
        .unwrap();
    assert_eq!(act["would_execute"]["mode"], "background_a11y");

    let fill = runtime
        .call_tool(
            "fill",
            json!({ "ref": "@e2", "text": "secret", "snapshot_id": snap_id, "dry_run": true }),
        )
        .await
        .unwrap();
    assert_eq!(fill["would_execute"]["text_chars"], 6);
    assert_eq!(fill["would_execute"]["mode"], "background_a11y");

    let typed = runtime
        .call_tool("type_text", json!({ "text": "hello", "dry_run": true }))
        .await
        .unwrap();
    assert_eq!(typed["would_execute"]["text_chars"], 5);

    let pressed = runtime
        .call_tool("press_key", json!({ "key": "Return", "dry_run": true }))
        .await
        .unwrap();
    assert_eq!(pressed["would_execute"]["chord"]["key"], "Return");

    let batch = runtime
        .call_tool(
            "batch_actions",
            json!({
                "dry_run": true,
                "steps": [
                    { "tool": "click", "args": { "x": 1.0, "y": 1.0 } },
                    { "tool": "type_text", "args": { "text": "x" } }
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(batch["dry_run"], true);
    assert_eq!(batch["would_execute"]["steps"].as_array().unwrap().len(), 2);

    // Nothing was injected and no A11y node was mutated.
    assert!(
        backend.input_log().is_empty(),
        "dry_run must never inject hardware input"
    );
    let after = runtime
        .call_tool("observe_ui", json!({ "window_id": "win-1" }))
        .await
        .unwrap();
    let username = after["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|el| el["name"] == "Username")
        .unwrap();
    assert_eq!(username["value"], "");

    // Policy still fails closed in simulation mode: a blocked app denies the resolved target.
    backend.add_window(WindowInfo {
        window_id: "win-vault".into(),
        id_space: IdSpace::Mock,
        pid: 4242,
        app_id: "org.keepassxc.KeePassXC".into(),
        title: "Vault".into(),
        focused: true,
        minimized: false,
        monitor_id: Some("mon-primary".into()),
        bounds: LogicalRect::new(600.0, 700.0, 300.0, 200.0),
    });
    let blocked = runtime
        .call_tool(
            "click",
            json!({
                "x": 10.0, "y": 10.0,
                "window_id": "win-vault", "relative": true, "dry_run": true
            }),
        )
        .await;
    assert!(blocked.is_err());
    assert_eq!(blocked.unwrap_err().code(), ErrorCode::PolicyDenied);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn auto_scroll_performs_bounded_scrolls_only_when_requested() {
    use shellmind_core::ErrorCode;

    let base = std::env::temp_dir().join(format!("smv-auto-scroll-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let backend = Arc::new(MockPlatformBackend::new());
    let runtime = McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    // A needle that never appears: wait_for times out after issuing exactly `max_scrolls`.
    let err = runtime
        .call_tool(
            "wait_for",
            json!({
                "condition": "text_appears",
                "target": "definitely-not-present-anywhere",
                "window_id": "win-1",
                "timeout_ms": 260,
                "poll_interval_ms": 40,
                "auto_scroll": true,
                "max_scrolls": 2
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::Timeout);
    let scrolls: Vec<String> = backend
        .input_log()
        .into_iter()
        .filter(|line| line.starts_with("scroll("))
        .collect();
    assert_eq!(
        scrolls.len(),
        2,
        "auto_scroll must be bounded by max_scrolls: {scrolls:?}"
    );
    // Scrolls target the window center (win-1 bounds 100,80 800x600 -> center 500,380).
    assert!(
        scrolls
            .iter()
            .all(|line| line.starts_with("scroll(500.0,380.0")),
        "{scrolls:?}"
    );

    // Without auto_scroll no scroll input is ever produced.
    let before = backend
        .input_log()
        .iter()
        .filter(|line| line.starts_with("scroll("))
        .count();
    let _ = runtime
        .call_tool(
            "wait_for",
            json!({
                "condition": "text_appears",
                "target": "still-not-present",
                "window_id": "win-1",
                "timeout_ms": 120,
                "poll_interval_ms": 40
            }),
        )
        .await;
    let after = backend
        .input_log()
        .iter()
        .filter(|line| line.starts_with("scroll("))
        .count();
    assert_eq!(after, before);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn clipboard_image_returns_native_block_and_ocr_when_requested() {
    // 1x1 PNG (valid minimal image) placed on the mock clipboard.
    const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    let base = std::env::temp_dir().join(format!("smv-clip-img-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let backend = Arc::new(MockPlatformBackend::new());
    backend.set_clipboard_image(1, 1, TINY_PNG_B64.to_string());
    let runtime = McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    // Native image content block, metadata only in structured JSON.
    let output = runtime
        .call_tool_output_in_session(None, "clipboard_read", json!({}))
        .await
        .unwrap();
    assert_eq!(output.images.len(), 1);
    assert_eq!(output.images[0].0, "image/png");
    assert_eq!(output.images[0].1, TINY_PNG_B64);
    assert_eq!(output.structured["clipboard"]["kind"], "image_png");
    assert_eq!(output.structured["clipboard"]["width"], 1);
    assert!(output.structured["clipboard"].get("png_base64").is_none());

    // run_ocr decodes the PNG in RAM and routes it through the OCR engine.
    let ocr = runtime
        .call_tool(
            "clipboard_read",
            json!({ "run_ocr": true, "languages": ["eng"] }),
        )
        .await
        .unwrap();
    assert_eq!(ocr["ocr"]["blocks"][0]["text"], "Sign In");
    assert_eq!(ocr["ocr"]["engine_name"], "mock-native-ocr");

    // inline_base64 remains available for legacy callers.
    let legacy = runtime
        .call_tool("clipboard_read", json!({ "inline_base64": true }))
        .await
        .unwrap();
    assert_eq!(legacy["clipboard"]["png_base64"], TINY_PNG_B64);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn kill_switch_rate_limiter_shell_close_and_chord_guards_fail_closed() {
    use shellmind_core::{ErrorCode, IdSpace, LogicalRect, WindowInfo};
    use shellmind_platform::WindowManager;

    let base = std::env::temp_dir().join(format!("smv-kill-switch-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let backend = Arc::new(MockPlatformBackend::new());
    backend.add_window(WindowInfo {
        window_id: "win-shell".into(),
        id_space: IdSpace::Mock,
        pid: 31337,
        app_id: "org.gnome.Shell".into(),
        title: "GNOME Shell".into(),
        focused: false,
        minimized: false,
        monitor_id: Some("mon-primary".into()),
        bounds: LogicalRect::new(0.0, 0.0, 1920.0, 1080.0),
    });
    let runtime = McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths.clone(),
        "test-binary-sha256".into(),
    );

    // 1. Kill switch: pause blocks every mutating tool, read-only tools keep working.
    shellmind_core::paths::write_restricted_file(&paths.pause_flag_file(), b"paused").unwrap();
    let err = runtime
        .call_tool("click", json!({ "x": 100.0, "y": 100.0 }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::PolicyDenied);
    assert!(
        err.to_string().contains("kill-switch"),
        "error must name the kill-switch: {err}"
    );
    for tool in [
        ("type_text", json!({ "text": "x" })),
        ("press_key", json!({ "key": "Return" })),
        ("clipboard_write", json!({ "text": "x" })),
        (
            "move_window",
            json!({ "window_id": "win-1", "x": 0.0, "y": 0.0 }),
        ),
        (
            "a11y_invoke_node",
            json!({
                "handle_id": "mock://win-1/btn-sign-in",
                "pid": 1001,
                "expect_name": "Sign In",
                "expect_role": "button",
                "action": "press"
            }),
        ),
    ] {
        assert!(
            runtime.call_tool(tool.0, tool.1).await.is_err(),
            "{} must fail while paused",
            tool.0
        );
    }
    assert!(
        runtime.call_tool("list_windows", json!({})).await.is_ok(),
        "read-only tools must keep working while paused"
    );
    // dry_run is also gated (it precedes validation) — kill-switch wins in every state.
    assert!(
        runtime
            .call_tool("type_text", json!({ "text": "x", "dry_run": true }))
            .await
            .is_err()
    );
    assert!(
        std::fs::remove_file(paths.pause_flag_file()).is_ok(),
        "resume must remove the flag"
    );
    assert!(
        runtime
            .call_tool("click", json!({ "x": 150.0, "y": 150.0 }))
            .await
            .is_ok()
    );

    // 2. Rate limiter: > 20 mutating calls within the 1s window are denied (sliding).
    // Drain the sliding window first so earlier gate calls don't count against this phase.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    for _ in 0..20 {
        runtime
            .call_tool("scroll", json!({ "x": 500.0, "y": 380.0, "delta_y": 1.0 }))
            .await
            .unwrap();
    }
    let err = runtime
        .call_tool("scroll", json!({ "x": 500.0, "y": 380.0, "delta_y": 1.0 }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::PolicyDenied);
    assert!(
        err.to_string().contains("rate limit"),
        "error must name the rate limiter: {err}"
    );
    // Read-only traffic is never rate limited even while mutations are.
    assert!(runtime.call_tool("list_monitors", json!({})).await.is_ok());
    // Window advances and the limiter admits new mutations again.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    assert!(
        runtime
            .call_tool("scroll", json!({ "x": 500.0, "y": 380.0, "delta_y": 1.0 }))
            .await
            .is_ok()
    );

    // 3. Protected shell: close_window against the desktop shell is denied.
    let err = runtime
        .call_tool("close_window", json!({ "window_id": "win-shell" }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::PolicyDenied);
    assert!(err.to_string().contains("desktop-shell"));
    // A normal window still closes.
    assert!(
        runtime
            .call_tool("close_window", json!({ "window_id": "win-2" }))
            .await
            .is_ok()
    );

    // 4. Blocked chords: ctrl+alt+delete is denied for press_key.
    for args in [
        json!({ "modifiers": ["ctrl", "alt"], "key": "delete" }),
        json!({ "modifiers": ["ctrl", "alt"], "key": "Delete" }),
        json!({ "modifiers": ["alt", "ctrl"], "key": "Delete" }),
    ] {
        let err = runtime.call_tool("press_key", args).await.unwrap_err();
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
        assert!(err.to_string().contains("blocked"));
    }
    // An allowed chord still passes.
    assert!(
        runtime
            .call_tool("press_key", json!({ "modifiers": ["ctrl"], "key": "c" }))
            .await
            .is_ok()
    );

    // 5. Policy batch cap: steps beyond SafetyPolicy::max_batch_steps are rejected.
    let steps: Vec<Value> = (0..51)
        .map(|i| json!({ "tool": "scroll", "args": { "x": 1.0 + f64::from(i), "y": 2.0 } }))
        .collect();
    let err = runtime
        .call_tool("batch_actions", json!({ "steps": steps }))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidInput);
    assert!(err.to_string().contains("at most 50"));

    // Nothing was mutated by the denied calls (shell window still present).
    let windows = backend.list_windows().await.unwrap();
    assert!(
        windows.iter().any(|w| w.window_id == "win-shell"),
        "protected shell must never be closed"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn audit_jsonl_never_logs_typed_text_or_passwords() {
    use shellmind_core::{ErrorCode, IdSpace, LogicalRect, WindowInfo};

    const SECRET: &str = "hunter2-super-secret-password";
    let base = std::env::temp_dir().join(format!("smv-audit-mcp-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let backend = Arc::new(MockPlatformBackend::new());
    let runtime = McpRuntime::new(
        backend.clone(),
        SafetyPolicy::default(),
        paths.clone(),
        "test-binary-sha256".into(),
    );

    // Register the snapshot so @e2 resolves for the hardware-input fill path.
    let _obs = runtime
        .call_tool("observe_ui", json!({ "window_id": "win-1" }))
        .await
        .unwrap();
    let fill = runtime
        .call_tool(
            "fill",
            json!({ "ref": "@e2", "text": SECRET, "background": false }),
        )
        .await
        .unwrap();
    assert_eq!(fill["mode"], "hardware_input");
    let _ = runtime
        .call_tool("type_text", json!({ "text": SECRET }))
        .await
        .unwrap();
    let _ = runtime
        .call_tool("clipboard_write", json!({ "text": SECRET }))
        .await
        .unwrap();

    // A denied mutating call is also audited with its error code.
    backend.add_window(WindowInfo {
        window_id: "win-vault".into(),
        id_space: IdSpace::Mock,
        pid: 4242,
        app_id: "org.keepassxc.KeePassXC".into(),
        title: "Vault".into(),
        focused: true,
        minimized: false,
        monitor_id: Some("mon-primary".into()),
        bounds: LogicalRect::new(700.0, 700.0, 200.0, 150.0),
    });
    let denied = runtime
        .call_tool("type_text", json!({ "text": "probe" }))
        .await;
    assert_eq!(denied.unwrap_err().code(), ErrorCode::PolicyDenied);

    let audit_logger = shellmind_core::AuditLogger::new(paths.logs_dir.clone());
    let lines = audit_logger.read_today().unwrap();
    assert_eq!(
        lines.len(),
        4,
        "one line per mutating call: {}",
        lines.join("\n")
    );

    // STRICT PRIVACY: the secret text must appear nowhere in the trail.
    let raw = lines.join("\n");
    assert!(
        !raw.contains(SECRET),
        "audit trail leaked typed text: {raw}"
    );
    assert!(!raw.contains("hunter2"));

    let records: Vec<serde_json::Value> = lines
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // fill + type_text + clipboard_write record text_chars with redacted: true.
    for tool in ["fill", "type_text", "clipboard_write"] {
        let record = records
            .iter()
            .find(|r| r["tool"] == tool)
            .unwrap_or_else(|| panic!("missing audit record for {tool}"));
        assert_eq!(record["ok"], true);
        assert_eq!(
            record["text_chars"].as_u64().unwrap(),
            SECRET.chars().count() as u64,
            "{tool} must record char count only"
        );
        assert_eq!(record["redacted"], true);
        assert!(record["ts"].as_str().unwrap().contains('T'));
    }
    // The denied type_text record carries the policy error code and no ok:true.
    let denied_record = records
        .iter()
        .find(|r| r["tool"] == "type_text" && r["ok"] == false)
        .expect("denied call must be audited");
    assert_eq!(denied_record["error_code"], "POLICY_DENIED");

    // Audit files are 0600 on Unix and never contain base64/pixels.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let audit_file = paths
            .logs_dir
            .join(shellmind_core::AuditLogger::audit_file_for_day(&day));
        let mode = std::fs::metadata(&audit_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert!(!raw.to_lowercase().contains("base64"));

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn mcp_cancelled_notification_aborts_inflight_wait_for_immediately() {
    use shellmind_mcp::{RequestScope, dispatch_payload_with_scope, dispatch_payload_with_session};

    let base = std::env::temp_dir().join(format!("smv-cancel-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let runtime = Arc::new(McpRuntime::new(
        Arc::new(MockPlatformBackend::new()),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    ));

    // Long-running wait_for that would normally poll for 30 seconds.
    let rt = runtime.clone();
    let wait = tokio::spawn(async move {
        dispatch_payload_with_scope(
            &rt,
            json!({
                "jsonrpc": "2.0",
                "id": 77,
                "method": "tools/call",
                "params": {
                    "name": "wait_for",
                    "arguments": {
                        "condition": "text_appears",
                        "target": "never-ever-appears-cancel-test",
                        "window_id": "win-1",
                        "timeout_ms": 30000,
                        "poll_interval_ms": 100
                    }
                }
            }),
            RequestScope {
                session_id: Some("cancel-session".into()),
                progress_sink: None,
            },
        )
        .await
    });

    // Let the request register its in-flight token and enter the polling loop.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    let cancelled_at = std::time::Instant::now();
    let cancellation_response = dispatch_payload_with_session(
        &runtime,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 77, "reason": "test cancellation" }
        }),
        Some("cancel-session"),
    )
    .await;
    assert!(
        cancellation_response.is_none(),
        "cancelled notification must not emit a response"
    );

    let response = tokio::time::timeout(std::time::Duration::from_secs(2), wait)
        .await
        .expect("wait_for must abort promptly after notifications/cancelled")
        .expect("spawned dispatch must not panic")
        .expect("tools/call must return a JSON-RPC response");
    let abort_latency = cancelled_at.elapsed();
    assert!(
        abort_latency < std::time::Duration::from_millis(1500),
        "cancellation must be immediate, took {abort_latency:?}"
    );

    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        response["result"]["structuredContent"]["error_code"],
        "REQUEST_CANCELLED"
    );

    // The in-flight registry is empty again (no token leak).
    assert!(runtime.in_flight.lock().is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn mcp_progress_token_emits_batch_progress_notifications() {
    use shellmind_mcp::{RequestScope, dispatch_payload_with_scope};

    let base = std::env::temp_dir().join(format!("smv-progress-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let runtime = McpRuntime::new(
        Arc::new(MockPlatformBackend::new()),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    let events: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let scope = RequestScope {
        session_id: Some("progress-session".into()),
        progress_sink: Some(Arc::new(move |value: Value| {
            sink_events.lock().unwrap().push(value);
        })),
    };

    let response = dispatch_payload_with_scope(
        &runtime,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "_meta": { "progressToken": "tok-1" },
            "params": {
                "name": "batch_actions",
                "arguments": {
                    "steps": [
                        { "tool": "list_monitors", "args": {} },
                        { "tool": "list_windows", "args": {} }
                    ]
                },
                "_meta": { "progressToken": "tok-1" }
            }
        }),
        scope,
    )
    .await
    .expect("JSON-RPC response");

    assert_eq!(response["result"]["structuredContent"]["ok"], true);
    let events = events.lock().unwrap();
    assert!(
        events.len() >= 2,
        "expected at least one progress notification per batch step, got {}",
        events.len()
    );
    assert_eq!(events[0]["method"], "notifications/progress");
    assert_eq!(events[0]["params"]["progressToken"], "tok-1");
    assert_eq!(events[0]["params"]["progress"], 1);
    assert_eq!(events[0]["params"]["total"], 2);
    assert_eq!(events[1]["params"]["progress"], 2);
    assert!(
        events[1]["params"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("list_windows"))
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn audit_regressions_policy_dry_run_cancel_and_notifications() {
    use shellmind_core::VisionError;
    use shellmind_mcp::{RequestScope, dispatch_payload_with_scope};

    let base = std::env::temp_dir().join(format!("smv-audit-reg-{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(&base);
    paths.ensure_dirs().unwrap();
    let runtime = McpRuntime::new(
        Arc::new(MockPlatformBackend::new()),
        SafetyPolicy::default(),
        paths,
        "test-binary-sha256".into(),
    );

    // SMV-003: a11y_invoke_node rejects pid: 0 (no blocked-app bypass).
    let zero_pid = runtime
        .call_tool(
            "a11y_invoke_node",
            json!({
                "handle_id": "mock://win-vault/btn",
                "pid": 0,
                "expect_name": "Unlock",
                "expect_role": "button",
                "action": "press"
            }),
        )
        .await;
    assert!(matches!(zero_pid, Err(VisionError::InvalidInput(_))));

    // SMV-004: Modifier::Mod + Alt + Delete and alias "Ctrl+Alt+Del" are blocked.
    if !cfg!(target_os = "macos") {
        let mod_chord = runtime
            .call_tool(
                "press_key",
                json!({
                    "modifiers": ["mod", "alt"],
                    "key": "Delete"
                }),
            )
            .await;
        assert!(matches!(mod_chord, Err(VisionError::PolicyDenied(_))));
    }
    assert_eq!(
        shellmind_core::policy::normalize_chord_str("Ctrl+Alt+Del"),
        shellmind_core::policy::normalize_chord_str("alt+control+delete")
    );

    // SMV-005: batch_actions(dry_run: true) validates without mutating close_window/clipboard_write.
    let before_wins = runtime
        .backend
        .windows()
        .list_windows()
        .await
        .unwrap()
        .len();
    let dry_batch = runtime
        .call_tool(
            "batch_actions",
            json!({
                "dry_run": true,
                "steps": [
                    { "tool": "close_window", "args": { "window_id": "win-1" } },
                    { "tool": "activate_window", "args": { "window_id": "win-1" } },
                    { "tool": "clipboard_write", "args": { "text": "must-not-write" } }
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(dry_batch["ok"], true, "dry_batch failed: {dry_batch}");
    let after_wins = runtime
        .backend
        .windows()
        .list_windows()
        .await
        .unwrap()
        .len();
    assert_eq!(
        before_wins, after_wins,
        "close_window must not execute on dry_run"
    );

    // SMV-010: kill-switch blocks activate_window.
    std::fs::write(runtime.paths.pause_flag_file(), b"paused").unwrap();
    let paused_act = runtime
        .call_tool("activate_window", json!({ "window_id": "win-1" }))
        .await;
    assert!(matches!(paused_act, Err(VisionError::PolicyDenied(_))));
    let _ = std::fs::remove_file(runtime.paths.pause_flag_file());

    // SMV-029: JSON-RPC 2.0 notification without `id` returns None even for non-notifications/* methods.
    let notif = dispatch_payload_with_scope(
        &runtime,
        json!({ "jsonrpc": "2.0", "method": "ping" }),
        RequestScope::default(),
    )
    .await;
    assert!(
        notif.is_none(),
        "id-less ping notification must not emit a response"
    );

    // SMV-014: cancellation notifications are isolated by session_id.
    let runtime_arc = Arc::new(runtime);
    let rt_a = runtime_arc.clone();
    let task_a = tokio::spawn(async move {
        dispatch_payload_with_scope(
            &rt_a,
            json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": "wait_for",
                    "arguments": {
                        "condition": "text_appears",
                        "target": "never-exists-xyz",
                        "timeout_ms": 5000,
                        "poll_ms": 50
                    }
                }
            }),
            RequestScope {
                session_id: Some("sess-A".into()),
                progress_sink: None,
            },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    // Session B cancels id 99: MUST NOT cancel Session A.
    let _ = dispatch_payload_with_scope(
        &runtime_arc,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 99 }
        }),
        RequestScope {
            session_id: Some("sess-B".into()),
            progress_sink: None,
        },
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(
        !task_a.is_finished(),
        "Session B cancellation must not cancel Session A"
    );
    // Session A cancels its own id 99: MUST abort promptly.
    let _ = dispatch_payload_with_scope(
        &runtime_arc,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 99 }
        }),
        RequestScope {
            session_id: Some("sess-A".into()),
            progress_sink: None,
        },
    )
    .await;
    let res_a = tokio::time::timeout(std::time::Duration::from_secs(2), task_a)
        .await
        .expect("Session A must cancel promptly")
        .unwrap()
        .unwrap();
    assert_eq!(res_a["result"]["isError"], true);

    let _ = std::fs::remove_dir_all(&base);
}
