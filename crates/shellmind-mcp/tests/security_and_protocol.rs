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
