use std::fs::{self, OpenOptions};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use fs2::FileExt;
use image::{Rgba, RgbaImage};
use shellmind_core::{
    A11yRole, A11yState, AppPaths, CaptureTransform, CompactFormat, ElementSource, LogicalPoint,
    SafetyPolicy, UiElement, UiSnapshot, sha256_hex,
};
use shellmind_mcp::{
    AuthConfig, HttpServerState, McpRuntime, run_stdio_http_proxy, run_stdio_in_process, serve_http,
};
use shellmind_platform::{MockPlatformBackend, PlatformBackend};
use shellmind_vision::{
    detect_visual_boxes, ensure_languages, inspect_svg_str, render_som_overlay_png,
};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "shellmind-vision",
    version,
    about = "100% Pure-Rust Cross-Platform Deterministic OS Vision, Accessibility & Computer-Use MCP Platform"
)]
struct Cli {
    /// Port for the local Streamable HTTP / SSE MCP daemon.
    #[arg(
        long,
        env = "SHELLMIND_VISION_PORT",
        default_value_t = 39200,
        global = true
    )]
    port: u16,

    /// Bind host (strictly 127.0.0.1 by default).
    #[arg(
        long,
        env = "SHELLMIND_VISION_HOST",
        default_value = "127.0.0.1",
        global = true
    )]
    host: String,

    /// Use deterministic MockPlatformBackend instead of the host OS native driver.
    #[arg(long, default_value_t = false, global = true)]
    mock: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PluginHost {
    Claude,
    Cursor,
    Antigravity,
    Windsurf,
    Zed,
    Codex,
    All,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the foreground HTTP/SSE MCP daemon (acquires singleton OS lock).
    Serve,
    /// Run MCP JSON-RPC over stdio (in-process or proxying to the singleton HTTP daemon).
    Stdio {
        /// Run directly in-process without connecting to the HTTP daemon.
        #[arg(long, default_value_t = true)]
        in_process: bool,
    },
    /// Check local daemon health and binary version parity.
    Status,
    /// Run live platform & environment self-diagnostics.
    Doctor,
    /// List or download allowlisted OCR language models into OS cache dir.
    Lang {
        /// Language codes (e.g. `eng ben hin`).
        languages: Vec<String>,
        /// Only list installed models without downloading.
        #[arg(long, default_value_t = false)]
        list: bool,
    },
    /// Generate or install MCP client configs for AI coding hosts.
    InstallPlugin {
        /// Target AI host (`claude`, `cursor`, `antigravity`, `windsurf`, `zed`, `codex`, `all`).
        #[arg(long, value_enum, default_value_t = PluginHost::All)]
        target: PluginHost,
        /// Print generated config paths and JSON without writing files.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
    /// Run empirical local latency, SVG, contour, SoM, and token-compaction benchmarks.
    Bench,
}

fn current_binary_sha256() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| fs::read(p).ok())
        .map_or_else(|| "unknown".into(), |bytes| sha256_hex(&bytes))
}

fn init_logging(logs_dir: &Path, to_stderr: bool) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if to_stderr {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .try_init();
    } else {
        let file_appender = tracing_appender::rolling::daily(logs_dir, "shellmind-vision.log");
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(file_appender)
            .try_init();
    }
}

fn build_backend(use_mock: bool) -> Arc<dyn PlatformBackend> {
    if use_mock {
        return Arc::new(MockPlatformBackend::new());
    }

    #[cfg(target_os = "linux")]
    {
        Arc::new(shellmind_platform_linux::LinuxPlatformBackend::new())
    }

    #[cfg(target_os = "windows")]
    {
        Arc::new(shellmind_platform_windows::WindowsPlatformBackend::new())
    }

    #[cfg(target_os = "macos")]
    {
        Arc::new(shellmind_platform_macos::MacosPlatformBackend::new())
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Arc::new(MockPlatformBackend::new())
    }
}

async fn run_benchmarks(backend: &Arc<dyn PlatformBackend>) -> serde_json::Value {
    // 1. 1000-element SVG parse benchmark (SLO: < 15ms)
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1000" viewBox="0 0 1000 1000">"#,
    );
    for i in 0..1000 {
        use std::fmt::Write;
        let x = (i % 50) * 20;
        let y = (i / 50) * 50;
        let _ = write!(
            &mut svg,
            r#"<rect id="r{i}" x="{x}" y="{y}" width="16" height="16"/>"#
        );
    }
    svg.push_str("</svg>");
    let t_svg = Instant::now();
    let parsed_svg = inspect_svg_str(&svg, true).expect("bench svg");
    let svg_ms = t_svg.elapsed().as_secs_f64() * 1000.0;

    // 2. 1280x720 Contour UI detection & Set-of-Mark PNG overlay benchmark
    let mut img = RgbaImage::from_pixel(1280, 720, Rgba([22, 24, 30, 255]));
    for i in 0..12_u32 {
        let bx = 40 + (i % 4) * 280;
        let by = 60 + (i / 4) * 200;
        for y in by..(by + 48) {
            for x in bx..(bx + 180) {
                img.put_pixel(x, y, Rgba([59, 130, 246, 255]));
            }
        }
    }
    let tf = CaptureTransform::identity(1280, 720);
    let t_contour = Instant::now();
    let boxes = detect_visual_boxes(&img, &tf);
    let contour_ms = t_contour.elapsed().as_secs_f64() * 1000.0;

    let elements: Vec<UiElement> = boxes
        .iter()
        .enumerate()
        .map(|(i, b)| UiElement {
            ref_id: format!("@e{}", i + 1),
            source: ElementSource::VisualIcon,
            role: A11yRole::Button,
            name: b.label.clone(),
            value: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            logical_bbox: b.logical_bbox,
            logical_center: LogicalPoint::new(b.logical_bbox.center().x, b.logical_bbox.center().y),
            window_bbox: None,
            image_bbox: Some(b.image_bbox),
            confidence: b.confidence,
            native_handle: None,
        })
        .collect();

    let t_som = Instant::now();
    let som_png = render_som_overlay_png(&img, &elements, &tf).expect("bench som");
    let som_ms = t_som.elapsed().as_secs_f64() * 1000.0;

    // 3. Token-budgeted compaction ratio
    let snap = UiSnapshot {
        snapshot_id: "bench-snap".into(),
        captured_at: chrono::Utc::now(),
        window: None,
        transform: tf,
        elements,
        ocr_blocks: vec![],
        truncated: false,
        timed_out: false,
    };
    let full_bytes = serde_json::to_string(&snap).map_or(0, |s| s.len());
    let compact = snap.to_compact(CompactFormat::Yaml, 250, 32 * 1024);
    let compact_bytes = compact.body.len();

    // 4. Live backend monitor & window latency
    let t_mon = Instant::now();
    let mon_count = backend
        .monitors()
        .list_monitors()
        .await
        .map_or(0, |v| v.len());
    let monitors_ms = t_mon.elapsed().as_secs_f64() * 1000.0;

    let t_win = Instant::now();
    let win_count = backend
        .windows()
        .list_windows()
        .await
        .map_or(0, |v| v.len());
    let windows_ms = t_win.elapsed().as_secs_f64() * 1000.0;

    serde_json::json!({
        "ok": true,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "svg_1000_elements": {
            "shapes_parsed": parsed_svg.shapes.len(),
            "elapsed_ms": (svg_ms * 100.0).round() / 100.0,
            "slo_ms": 15.0
        },
        "contour_1280x720": {
            "boxes_detected": boxes.len(),
            "elapsed_ms": (contour_ms * 100.0).round() / 100.0
        },
        "som_overlay_1280x720": {
            "png_bytes": som_png.len(),
            "elapsed_ms": (som_ms * 100.0).round() / 100.0
        },
        "snapshot_compaction": {
            "full_json_bytes": full_bytes,
            "compact_yaml_bytes": compact_bytes,
            "reduction_pct": if full_bytes > 0 {
                ((1.0 - (compact_bytes as f64 / full_bytes as f64)) * 1000.0).round() / 10.0
            } else {
                0.0
            }
        },
        "live_backend": {
            "monitors_found": mon_count,
            "list_monitors_ms": (monitors_ms * 100.0).round() / 100.0,
            "windows_found": win_count,
            "list_windows_ms": (windows_ms * 100.0).round() / 100.0
        }
    })
}

fn handle_install_plugin(host: PluginHost, dry_run: bool) -> serde_json::Value {
    let bin_path = std::env::current_exe().ok().map_or_else(
        || "shellmind-vision".to_string(),
        |p| p.display().to_string(),
    );

    let mcp_entry = serde_json::json!({
        "command": bin_path,
        "args": ["stdio", "--in-process"]
    });

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);

    let targets: Vec<(&str, PathBuf)> = match host {
        PluginHost::Claude => vec![("claude", home.join(".claude/mcp_shellmind_vision.json"))],
        PluginHost::Cursor => vec![("cursor", home.join(".cursor/mcp_shellmind_vision.json"))],
        PluginHost::Antigravity => vec![(
            "antigravity",
            home.join(".gemini/antigravity/mcp_shellmind_vision.json"),
        )],
        PluginHost::Windsurf => vec![(
            "windsurf",
            home.join(".codeium/windsurf/mcp_shellmind_vision.json"),
        )],
        PluginHost::Zed => vec![("zed", home.join(".config/zed/shellmind_vision.mcp.json"))],
        PluginHost::Codex => vec![("codex", home.join(".codex/shellmind_vision.mcp.json"))],
        PluginHost::All => vec![
            ("claude", home.join(".claude/mcp_shellmind_vision.json")),
            ("cursor", home.join(".cursor/mcp_shellmind_vision.json")),
            (
                "antigravity",
                home.join(".gemini/antigravity/mcp_shellmind_vision.json"),
            ),
            (
                "windsurf",
                home.join(".codeium/windsurf/mcp_shellmind_vision.json"),
            ),
            ("zed", home.join(".config/zed/shellmind_vision.mcp.json")),
            ("codex", home.join(".codex/shellmind_vision.mcp.json")),
        ],
    };

    let config_doc = serde_json::json!({
        "mcpServers": {
            "shellmind-vision": mcp_entry
        }
    });
    let serialized = serde_json::to_string_pretty(&config_doc).unwrap_or_else(|_| "{}".into());

    let mut installed = Vec::new();
    for (name, path) in targets {
        let mut written = false;
        if !dry_run {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            written = fs::write(&path, &serialized).is_ok();
        }
        installed.push(serde_json::json!({
            "host": name,
            "path": path.display().to_string(),
            "written": written
        }));
    }

    serde_json::json!({
        "ok": true,
        "dry_run": dry_run,
        "config": config_doc,
        "targets": installed
    })
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let paths = match AppPaths::resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("failed to resolve OS directories: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = paths.ensure_dirs() {
        eprintln!("failed to create application directories: {e}");
        std::process::exit(1);
    }

    let policy = SafetyPolicy::load_or_default(&paths.policy_file()).unwrap_or_default();
    let backend = build_backend(cli.mock);
    let bin_hash = current_binary_sha256();

    match cli.command {
        Commands::Doctor => {
            let report = backend.doctor().await;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
            );
        }
        Commands::Bench => {
            let report = run_benchmarks(&backend).await;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
            );
        }
        Commands::Lang { languages, list } => {
            match ensure_languages(&paths.models_dir(), &languages, list).await {
                Ok(status) => println!(
                    "{}",
                    serde_json::to_string_pretty(&status).unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("language error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::InstallPlugin { target, dry_run } => {
            let report = handle_install_plugin(target, dry_run);
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
            );
        }
        Commands::Status => {
            let url = format!("http://{}:{}/health", cli.host, cli.port);
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .expect("http client");
            match client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    let body = resp.text().await.unwrap_or_else(|_| "{}".into());
                    println!("{body}");
                }
                Ok(resp) => {
                    eprintln!("daemon returned HTTP {}", resp.status());
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("daemon not reachable at {url}: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Serve => {
            init_logging(&paths.logs_dir, false);
            let lock_file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(paths.lock_file())
                .expect("open daemon lock file");
            if lock_file.try_lock_exclusive().is_err() {
                eprintln!(
                    "another shellmind-vision daemon already holds {}",
                    paths.lock_file().display()
                );
                std::process::exit(1);
            }
            let _ = fs::write(paths.pid_file(), std::process::id().to_string());

            let auth = AuthConfig::load_or_create(&paths.auth_token_file())
                .expect("initialize bearer token");
            let runtime = Arc::new(McpRuntime::new(backend, policy, paths.clone(), bin_hash));
            let state = Arc::new(HttpServerState::new(runtime, auth));

            let addr: SocketAddr = format!("{}:{}", cli.host, cli.port)
                .parse()
                .expect("valid bind socket address");
            tracing::info!("shellmind-vision daemon listening on http://{addr}");
            if let Err(e) = serve_http(addr, state).await {
                tracing::error!("daemon server error: {e}");
                std::process::exit(1);
            }
        }
        Commands::Stdio { in_process } => {
            init_logging(&paths.logs_dir, true);
            if in_process {
                let runtime = Arc::new(McpRuntime::new(backend, policy, paths, bin_hash));
                if let Err(e) = run_stdio_in_process(runtime).await {
                    eprintln!("stdio MCP error: {e}");
                    std::process::exit(1);
                }
            } else {
                let auth = AuthConfig::load_or_create(&paths.auth_token_file())
                    .expect("load bearer token");
                let endpoint = format!("http://{}:{}/mcp", cli.host, cli.port);
                if let Err(e) = run_stdio_http_proxy(&endpoint, &auth.bearer_token).await {
                    eprintln!("stdio proxy error: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}
