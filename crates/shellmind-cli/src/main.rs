mod plugin_installer;

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{Shell, generate};
use fs2::FileExt;
use image::{Rgba, RgbaImage};
use plugin_installer::{PluginHost, install_for_host, uninstall_from_hosts_in};
use shellmind_core::{
    A11yRole, A11yState, AppPaths, CaptureTransform, CheckStatus, CompactFormat, DoctorCheck,
    ElementSource, LogicalPoint, SafetyPolicy, UiElement, UiSnapshot, sha256_hex,
};
use shellmind_mcp::{
    AuthConfig, HttpServerState, McpRuntime, run_stdio_http_proxy_with_reconnect,
    run_stdio_in_process, serve_http,
};
use shellmind_platform::{MockPlatformBackend, PlatformBackend};
use shellmind_vision::{
    OcrScriptPack, allowlisted_languages, compute_auto_language_combo, detect_visual_boxes,
    ensure_languages_with_state, inspect_svg_str, install_onnx_ppocr_models, install_onnx_runtime,
    install_script_pack, list_installed_languages, onnx_engine_status, probe_tesseract_binary,
    render_som_overlay_png,
};
use tracing_subscriber::EnvFilter;

const DEFAULT_PPOCR_DET_URL: &str =
    "https://huggingface.co/monkt/paddleocr-onnx/resolve/main/detection/v5/det.onnx";
const DEFAULT_PPOCR_REC_URL: &str =
    "https://huggingface.co/monkt/paddleocr-onnx/resolve/main/languages/english/rec.onnx";
const DEFAULT_PPOCR_KEYS_URL: &str =
    "https://huggingface.co/monkt/paddleocr-onnx/resolve/main/languages/english/dict.txt";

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

    /// Bind host (strictly loopback 127.0.0.1 / ::1 / localhost unless SHELLMIND_VISION_ALLOW_REMOTE=1).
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

#[derive(Debug, Subcommand)]
enum EngineCommand {
    /// Show OCR engine readiness (OS-Native, ONNX PP-OCR runtime/models, Tesseract binary & catalog).
    Status,
    /// Download optional ONNX PP-OCR models (`det.onnx`, `rec.onnx`, `keys.txt`) into OS cache dir.
    /// With `--script`, installs a pinned multilingual pack AND auto-bootstraps the pinned
    /// official `libonnxruntime` (SHA-256 verified) into `onnx_runtime_dir` - one command.
    Install {
        /// OCR script pack (`eng`, `latin`, `cjk`, `cyrillic`, `arabic`, `devanagari`).
        #[arg(long)]
        script: Option<String>,
        /// HTTPS URL for DBNet detection ONNX model (`det.onnx`).
        #[arg(long, default_value = DEFAULT_PPOCR_DET_URL)]
        det_url: String,
        /// HTTPS URL for SVTR/CRNN recognition ONNX model (`rec.onnx`).
        #[arg(long, default_value = DEFAULT_PPOCR_REC_URL)]
        rec_url: String,
        /// HTTPS URL for character dictionary (`keys.txt`).
        #[arg(long, default_value = DEFAULT_PPOCR_KEYS_URL)]
        keys_url: String,
    },
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the detached singleton HTTP/SSE MCP daemon (auto-restarts on binary version skew).
    Up,
    /// Gracefully stop the running singleton daemon (with recycled-PID safety verification).
    Down,
    /// Stop and restart the singleton daemon.
    Restart,
    /// Run the foreground HTTP/SSE MCP daemon (acquires singleton OS lock).
    Serve,
    /// Run MCP JSON-RPC over stdio (defaults to singleton HTTP daemon proxy with auto-start).
    Stdio {
        /// Run directly in-process without starting or proxying to the singleton HTTP daemon.
        #[arg(long, default_value_t = false)]
        in_process: bool,
    },
    /// Check local daemon health and binary version parity.
    Status,
    /// Inspect or tail rolling daemon logs from the OS standard log directory.
    Logs {
        /// Number of trailing log lines to display.
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
        /// Continuously follow newly appended log lines until interrupted.
        #[arg(short = 'f', long, default_value_t = false)]
        follow: bool,
    },
    /// Inspect or install optional Tier-2 ONNX PP-OCR engine models.
    Engine {
        #[command(subcommand)]
        action: EngineCommand,
    },
    /// Run live platform & environment self-diagnostics.
    Doctor,
    /// Emergency kill-switch: pause every mutating desktop tool until `resume` runs.
    Pause,
    /// Lift the emergency kill-switch created by `pause` and re-enable mutating tools.
    Resume,
    /// List or download allowlisted OCR language models (124 tessdata_fast models, English default).
    /// Supports both `lang list` / `lang active` / `lang add ben` and `lang ben --list --catalog`.
    Lang {
        /// Sub-action (`list`, `active`, `add`) and/or language codes (e.g. `add ben`, `eng ben`, or `all`).
        languages: Vec<String>,
        /// Only list installed & active models without downloading.
        #[arg(long, default_value_t = false)]
        list: bool,
        /// Also include the full 124-entry allowlisted catalog in output.
        #[arg(long, default_value_t = false)]
        catalog: bool,
    },
    /// Install (or preview with `--dry-run`) MCP server config, skills, and rules for AI coding hosts.
    InstallPlugin {
        /// Target AI host (`antigravity`, `claude`, `cursor`, `windsurf`, `zed`, `codex`, `vscode`, `cline`, `opencode`, `print-mcp`, `all`).
        #[arg(long, value_enum, default_value_t = PluginHost::All)]
        target: PluginHost,
        /// Print generated config paths and skills without writing files.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Configure plugin entries to run `--in-process` instead of singleton daemon proxy.
        #[arg(long, default_value_t = false)]
        in_process: bool,
    },
    /// Stop the daemon and remove ONLY shellmind-vision MCP entries, skills, and rules
    /// from all detected hosts, preserving every other server and all comments.
    Uninstall {
        /// Also delete the downloaded OCR model cache (`cache/models`).
        #[arg(long, default_value_t = false)]
        purge_cache: bool,
        /// Report what would be removed without writing or deleting anything.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
    /// Directly inspect a local SVG or raster image file (JSON output, no MCP boilerplate).
    Inspect {
        /// Path to a local `.svg`, `.png`, `.jpg`, `.webp`, `.bmp`, or `.tiff` file.
        path: PathBuf,
        /// Include geometric shapes when inspecting `.svg` files.
        #[arg(long, default_value_t = false)]
        include_shapes: bool,
        /// Comma-separated OCR language codes (e.g. `eng,ben`).
        #[arg(long, value_delimiter = ',')]
        languages: Vec<String>,
    },
    /// Run OCR directly on a local image file or live desktop/window screenshot.
    Ocr {
        /// Optional local image path (omit to capture live screen/window).
        path: Option<PathBuf>,
        /// Target window ID when capturing live screen.
        #[arg(long)]
        window: Option<String>,
        /// Comma-separated OCR language codes (e.g. `eng,ben`).
        #[arg(long, value_delimiter = ',')]
        languages: Vec<String>,
    },
    /// List visible desktop windows as structured JSON.
    Windows,
    /// Observe the live UI tree (and optional OCR) returning compact `@eN` elements as JSON.
    Observe {
        /// Optional target window ID (defaults to focused window).
        #[arg(long)]
        window: Option<String>,
        /// Include OCR fusion over a RAM screenshot.
        #[arg(long, default_value_t = false)]
        ocr: bool,
        /// Compact snapshot format (`yaml` or `json`).
        #[arg(long, default_value = "yaml")]
        format: String,
        /// Comma-separated OCR language codes when `--ocr` is enabled.
        #[arg(long, value_delimiter = ',')]
        languages: Vec<String>,
    },
    /// Run empirical local latency, SVG, contour, SoM, and token-compaction benchmarks.
    Bench,
    /// Generate shell auto-completion scripts (`bash`, `zsh`, `fish`, `powershell`, `elvish`).
    Completions {
        /// Target shell for completion script generation.
        #[arg(value_enum)]
        shell: Shell,
    },
}

#[derive(Debug, Clone)]
struct DaemonHealth {
    pid: Option<u32>,
    version: String,
    mode: String,
    binary_sha256: String,
    raw: serde_json::Value,
}

fn current_binary_sha256() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| fs::read(p).ok())
        .map_or_else(|| "unknown".into(), |bytes| sha256_hex(&bytes))
}

fn parse_semver_tuple(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim().trim_start_matches('v').split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn validate_bind_host(host: &str) -> std::result::Result<(), String> {
    if is_loopback_host(host) {
        return Ok(());
    }
    let allow_remote = std::env::var("SHELLMIND_VISION_ALLOW_REMOTE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if allow_remote {
        return Ok(());
    }
    Err(format!(
        "refusing to bind non-loopback host '{host}' without SHELLMIND_VISION_ALLOW_REMOTE=1"
    ))
}

fn format_url_host(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]")
    } else {
        trimmed.to_string()
    }
}

fn resolve_bind_addr(host: &str, port: u16) -> std::result::Result<SocketAddr, String> {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let addrs: Vec<SocketAddr> = (bare, port)
        .to_socket_addrs()
        .map_err(|e| format!("failed resolving bind host '{host}:{port}': {e}"))?
        .collect();
    addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addrs.first())
        .copied()
        .ok_or_else(|| format!("no socket addresses resolved for '{host}:{port}'"))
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

async fn fetch_health(host: &str, port: u16) -> Option<DaemonHealth> {
    let url = format!("http://{}:{port}/health", format_url_host(host));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1200))
        .build()
        .ok()?;
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let raw: serde_json::Value = resp.json().await.ok()?;
    let pid = raw
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .map(|v| v as u32);
    let version = raw
        .get("version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let mode = raw
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("native")
        .to_string();
    let binary_sha256 = raw
        .get("binary_sha256")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(DaemonHealth {
        pid,
        version,
        mode,
        binary_sha256,
        raw,
    })
}

#[cfg(target_os = "linux")]
fn read_linux_proc_starttime(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close_paren = stat.rfind(')')?;
    let after = stat.get(close_paren + 1..)?.trim();
    // After `(comm)`, field 3 is state (index 0), so field 22 (starttime) is index 19.
    after.split_whitespace().nth(19)?.parse::<u64>().ok()
}

fn write_pid_file(path: &Path) {
    let pid = std::process::id();
    #[cfg(target_os = "linux")]
    let body = if let Some(st) = read_linux_proc_starttime(pid) {
        format!("{pid}:{st}")
    } else {
        pid.to_string()
    };
    #[cfg(not(target_os = "linux"))]
    let body = pid.to_string();
    let _ = fs::write(path, body);
}

fn read_pid_file(path: &Path) -> Option<(u32, Option<u64>)> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if let Some((pid_s, st_s)) = trimmed.split_once(':') {
        let pid = pid_s.parse::<u32>().ok()?;
        let st = st_s.parse::<u64>().ok();
        return Some((pid, st));
    }
    Some((trimmed.parse::<u32>().ok()?, None))
}

fn is_shellmind_exe_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let cleaned = lower
        .strip_suffix(" (deleted)")
        .unwrap_or(&lower)
        .trim_end_matches(".exe");
    cleaned == "shellmind-vision" || cleaned == "shellmind_vision"
}

/// Verifies that `pid` genuinely belongs to a `shellmind-vision` executable (and optionally matches
/// its original Linux kernel `starttime`) before sending any termination signal.
fn verify_pid_is_shellmind(pid: u32, expected_starttime: Option<u64>) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(expected) = expected_starttime {
            match read_linux_proc_starttime(pid) {
                Some(actual) if actual == expected => {}
                _ => return false,
            }
        }
        // Strictly check `/proc/{pid}/exe` basename; NEVER fall back to `/proc/{pid}/cmdline`
        // (which could match unrelated shells/editors opening a `shellmind-vision` file).
        let Ok(exe) = fs::read_link(format!("/proc/{pid}/exe")) else {
            return false;
        };
        let Some(base) = exe.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        is_shellmind_exe_name(base)
    }

    #[cfg(target_os = "macos")]
    {
        let _ = expected_starttime;
        Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| {
                let raw = String::from_utf8_lossy(&o.stdout);
                let comm = raw.trim();
                let base = Path::new(comm)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(comm);
                is_shellmind_exe_name(base)
            })
    }

    #[cfg(target_os = "windows")]
    {
        let _ = expected_starttime;
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| {
                let raw = String::from_utf8_lossy(&o.stdout);
                raw.lines().any(|line| {
                    line.split(',')
                        .next()
                        .map(|col| col.trim().trim_matches('"'))
                        .is_some_and(is_shellmind_exe_name)
                })
            })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = expected_starttime;
        false
    }
}

fn send_graceful_stop(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(windows)]
    {
        Command::new("taskkill")
            .args(["/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

fn send_force_stop(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(windows)]
    {
        Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

async fn stop_daemon(paths: &AppPaths, host: &str, port: u16) -> serde_json::Value {
    let pid_file_entry = read_pid_file(&paths.pid_file());
    let pid_from_health = fetch_health(host, port).await.and_then(|h| h.pid);
    let (target_pid, expected_starttime) = match (pid_from_health, pid_file_entry) {
        (Some(hp), Some((fp, st))) if hp == fp => (Some(hp), st),
        (Some(hp), _) => (Some(hp), None),
        (None, Some((fp, st))) => (Some(fp), st),
        (None, None) => (None, None),
    };

    let Some(pid) = target_pid else {
        let _ = fs::remove_file(paths.pid_file());
        return serde_json::json!({
            "ok": true,
            "stopped": false,
            "reason": "no running daemon found"
        });
    };

    if !verify_pid_is_shellmind(pid, expected_starttime) {
        let _ = fs::remove_file(paths.pid_file());
        return serde_json::json!({
            "ok": true,
            "stopped": false,
            "pid": pid,
            "reason": "stale pid file did not match a shellmind-vision process (recycled-PID guard)"
        });
    }

    let _ = send_graceful_stop(pid);
    let start = Instant::now();
    let deadline = Duration::from_secs(3);
    while start.elapsed() < deadline {
        if !verify_pid_is_shellmind(pid, expected_starttime)
            && fetch_health(host, port).await.is_none()
        {
            let _ = fs::remove_file(paths.pid_file());
            return serde_json::json!({
                "ok": true,
                "stopped": true,
                "pid": pid,
                "graceful": true,
                "elapsed_ms": start.elapsed().as_millis()
            });
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    // Escalate if the daemon did not exit within 3 seconds.
    if verify_pid_is_shellmind(pid, expected_starttime) {
        let _ = send_force_stop(pid);
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let _ = fs::remove_file(paths.pid_file());
    serde_json::json!({
        "ok": true,
        "stopped": true,
        "pid": pid,
        "graceful": false,
        "elapsed_ms": start.elapsed().as_millis()
    })
}

async fn ensure_daemon_up(
    paths: &AppPaths,
    host: &str,
    port: u16,
    use_mock: bool,
    bin_hash: &str,
) -> std::result::Result<serde_json::Value, String> {
    validate_bind_host(host)?;

    // Serialize concurrent `up` / `stdio` auto-start attempts across processes via an exclusive OS lock.
    let startup_lock_path = paths.startup_lock_file();
    let startup_lock_file = tokio::task::spawn_blocking(move || -> std::io::Result<fs::File> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&startup_lock_path)?;
        f.lock_exclusive()?;
        Ok(f)
    })
    .await
    .map_err(|e| format!("startup lock join failed: {e}"))?
    .map_err(|e| format!("failed acquiring daemon startup lock: {e}"))?;

    let start = Instant::now();
    let mut action = "started";
    let expected_mode = if use_mock { "mock" } else { "native" };
    let url_base = format!("http://{}:{port}", format_url_host(host));
    let my_ver = parse_semver_tuple(env!("CARGO_PKG_VERSION"));

    if let Some(health) = fetch_health(host, port).await {
        if health.binary_sha256 == bin_hash && health.mode == expected_mode {
            drop(startup_lock_file);
            return Ok(serde_json::json!({
                "ok": true,
                "action": "already_running",
                "pid": health.pid,
                "mode": health.mode,
                "url": url_base,
                "binary_sha256": health.binary_sha256,
                "elapsed_ms": start.elapsed().as_millis()
            }));
        }

        // Never downgrade-kill a strictly newer daemon running in the same mode.
        if health.mode == expected_mode
            && let (Some(running_v), Some(ours)) = (parse_semver_tuple(&health.version), my_ver)
            && running_v > ours
        {
            drop(startup_lock_file);
            return Ok(serde_json::json!({
                "ok": true,
                "action": "already_running_newer_daemon",
                "pid": health.pid,
                "running_version": health.version,
                "client_version": env!("CARGO_PKG_VERSION"),
                "mode": health.mode,
                "url": url_base,
                "binary_sha256": health.binary_sha256,
                "elapsed_ms": start.elapsed().as_millis()
            }));
        }

        // Version skew or mode change detected: transparently restart the stale daemon!
        action = if health.mode == expected_mode {
            "restarted_version_skew"
        } else {
            "restarted_mode_change"
        };
        let _ = stop_daemon(paths, host, port).await;
    }

    let exe =
        std::env::current_exe().map_err(|e| format!("failed resolving current executable: {e}"))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--host")
        .arg(host)
        .arg("--port")
        .arg(port.to_string());
    if use_mock {
        cmd.arg("--mock");
    }
    cmd.arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Detach the singleton daemon into its own process group so closing the parent
        // terminal or MCP stdio client never sends SIGHUP/SIGINT to the background daemon.
        cmd.process_group(0);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed spawning detached daemon '{}': {e}", exe.display()))?;
    let spawned_pid = child.id();

    // Reap the spawned child asynchronously if it later exits while this client process stays alive
    // (prevents `<defunct>` zombie processes in long-lived `shellmind-vision stdio` proxies).
    let _ = std::thread::Builder::new()
        .name("smv-daemon-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });

    let poll_deadline = Duration::from_secs(5);
    while start.elapsed() < poll_deadline {
        if let Some(health) = fetch_health(host, port).await
            && health.binary_sha256 == bin_hash
            && health.mode == expected_mode
        {
            drop(startup_lock_file);
            return Ok(serde_json::json!({
                "ok": true,
                "action": action,
                "pid": health.pid.unwrap_or(spawned_pid),
                "mode": health.mode,
                "url": url_base,
                "binary_sha256": health.binary_sha256,
                "elapsed_ms": start.elapsed().as_millis()
            }));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    drop(startup_lock_file);
    Err(format!(
        "daemon spawned (pid {spawned_pid}) did not become healthy at {url_base}/health within 5s (inspect logs via `shellmind-vision logs`)"
    ))
}

fn find_latest_log_file(logs_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(logs_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if let Some(name) = p.file_name().and_then(|n| n.to_str())
            && name.starts_with("shellmind-vision.log")
            && let Ok(meta) = entry.metadata()
            && let Ok(mtime) = meta.modified()
        {
            candidates.push((mtime, p));
        }
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

async fn handle_logs(
    logs_dir: &Path,
    tail_lines: usize,
    follow: bool,
) -> std::result::Result<(), String> {
    let Some(log_path) = find_latest_log_file(logs_dir) else {
        println!("No daemon log files found in '{}' yet.", logs_dir.display());
        return Ok(());
    };

    let content = fs::read_to_string(&log_path)
        .map_err(|e| format!("failed reading '{}': {e}", log_path.display()))?;
    let all_lines: Vec<&str> = content.lines().collect();
    let start_idx = all_lines.len().saturating_sub(tail_lines);
    for line in &all_lines[start_idx..] {
        println!("{line}");
    }

    if !follow {
        return Ok(());
    }

    let mut pos = content.len() as u64;
    let mut file = fs::File::open(&log_path)
        .map_err(|e| format!("failed opening '{}' for follow: {e}", log_path.display()))?;
    let _ = file.seek(SeekFrom::Start(pos));

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            () = tokio::time::sleep(Duration::from_millis(200)) => {
                let mut chunk = String::new();
                if let Ok(n) = file.read_to_string(&mut chunk)
                    && n > 0
                {
                    pos += n as u64;
                    print!("{chunk}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                } else if let Ok(meta) = fs::metadata(&log_path)
                    && meta.len() < pos
                {
                    // File rotated or truncated.
                    pos = 0;
                    let _ = file.seek(SeekFrom::Start(0));
                }
            }
        }
    }
    Ok(())
}

async fn run_benchmarks(backend: &Arc<dyn PlatformBackend>) -> serde_json::Value {
    // 1. 1000-element SVG parse benchmark (SLO: < 15ms local / 50ms CI)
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
        frame_sha256: None,
        a11y_warming: false,
        frame_thumb: None,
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

fn parse_cli_lang_args(raw: &[String], list_flag: bool) -> (Vec<String>, bool) {
    if list_flag || raw.is_empty() {
        return (Vec::new(), true);
    }
    match raw[0].trim().to_ascii_lowercase().as_str() {
        "list" | "status" | "active" => (Vec::new(), true),
        "add" | "install" => {
            let rest = raw[1..].to_vec();
            let is_list = rest.is_empty();
            (rest, is_list)
        }
        _ => (raw.to_vec(), false),
    }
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

    // Fail closed on malformed policy.toml instead of silently falling back and dropping blocked_apps.
    let policy = match SafetyPolicy::load_or_default(&paths.policy_file()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "refusing to start with invalid safety policy '{}': {e}",
                paths.policy_file().display()
            );
            std::process::exit(1);
        }
    };
    let backend = build_backend(cli.mock);

    match cli.command {
        Commands::Up => {
            let bin_hash = current_binary_sha256();
            match ensure_daemon_up(&paths, &cli.host, cli.port, cli.mock, &bin_hash).await {
                Ok(report) => println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("failed starting daemon: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Down => {
            let report = stop_daemon(&paths, &cli.host, cli.port).await;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
            );
        }
        Commands::Uninstall {
            purge_cache,
            dry_run,
        } => {
            // Stop the singleton daemon cleanly first unless previewing with --dry-run.
            let stopped = if dry_run {
                serde_json::json!({ "ok": true, "stopped": false, "dry_run": true })
            } else {
                stop_daemon(&paths, &cli.host, cli.port).await
            };
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
            let report = uninstall_from_hosts_in(
                &home,
                &PluginHost::all_hosts(),
                purge_cache,
                dry_run,
                true,
                Some(&paths.cache_dir),
            );
            let mut out = report;
            out["daemon_stopped"] = stopped;
            println!(
                "{}",
                serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
            );
        }
        Commands::Restart => {
            let stopped = stop_daemon(&paths, &cli.host, cli.port).await;
            let bin_hash = current_binary_sha256();
            match ensure_daemon_up(&paths, &cli.host, cli.port, cli.mock, &bin_hash).await {
                Ok(started) => println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "stop": stopped,
                        "start": started
                    }))
                    .unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("failed restarting daemon: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Logs { lines, follow } => {
            if let Err(e) = handle_logs(&paths.logs_dir, lines, follow).await {
                eprintln!("logs error: {e}");
                std::process::exit(1);
            }
        }
        Commands::Engine { action } => match action {
            EngineCommand::Status => {
                let onnx = onnx_engine_status(&paths);
                let caps = backend.capabilities();
                let installed_tess = list_installed_languages(&paths.models_dir());
                let catalog_count = allowlisted_languages().len();
                let tess_probe = probe_tesseract_binary();
                let out = serde_json::json!({
                    "ok": true,
                    "native_ocr": {
                        "available": caps.native_ocr,
                        "languages": caps.native_ocr_languages
                    },
                    "onnx_ppocr": onnx,
                    "tesseract_binary": {
                        "available": tess_probe.is_ok(),
                        "detail": tess_probe.unwrap_or_else(|e| e)
                    },
                    "tesseract_models": {
                        "installed": installed_tess,
                        "catalog_total": catalog_count,
                        "models_dir": paths.models_dir().display().to_string()
                    },
                    "onnx_runtime_dir": paths.onnx_runtime_dir().display().to_string()
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
                );
            }
            EngineCommand::Install {
                script,
                det_url,
                rec_url,
                keys_url,
            } => {
                // 1-command bootstrap: pinned libonnxruntime first (idempotent), then models.
                let runtime_result = install_onnx_runtime(&paths).await;
                if let Err(e) = &runtime_result {
                    eprintln!("onnxruntime bootstrap warning: {e}");
                }
                let custom_urls = det_url != DEFAULT_PPOCR_DET_URL
                    || rec_url != DEFAULT_PPOCR_REC_URL
                    || keys_url != DEFAULT_PPOCR_KEYS_URL;
                if let Some(script_raw) = script.as_deref() {
                    let parsed = OcrScriptPack::parse(script_raw).ok_or_else(|| {
                        shellmind_core::VisionError::InvalidInput(format!(
                            "unknown script '{script_raw}' (expected eng, latin, cjk, cyrillic, arabic, devanagari)"
                        ))
                    });
                    match parsed {
                        Ok(pack) => match install_script_pack(&paths, pack).await {
                            Ok(pack_dir) => {
                                println!(
                                    "{}",
                                    serde_json::json!({
                                        "ok": true,
                                        "script": pack.dir_name(),
                                        "pack_dir": pack_dir.display().to_string(),
                                        "onnx_ppocr": onnx_engine_status(&paths),
                                        "onnxruntime": runtime_result.as_ref().ok().map(|p| p.display().to_string())
                                    })
                                );
                            }
                            Err(e) => {
                                eprintln!("engine install error: {e}");
                                std::process::exit(1);
                            }
                        },
                        Err(e) => {
                            eprintln!("engine install error: {e}");
                            std::process::exit(1);
                        }
                    }
                } else if !custom_urls {
                    // Default (no --script and no custom URL override): install the SHA-256 pinned English pack.
                    match install_script_pack(&paths, OcrScriptPack::Eng).await {
                        Ok(pack_dir) => {
                            let status = onnx_engine_status(&paths);
                            let out = serde_json::json!({
                                "ok": true,
                                "script": OcrScriptPack::Eng.dir_name(),
                                "pack_dir": pack_dir.display().to_string(),
                                "onnx_ppocr": status,
                                "note": if status.runtime_installed {
                                    "ONNX PP-OCR runtime and SHA-256 pinned models are ready."
                                } else {
                                    "SHA-256 pinned PP-OCR models downloaded; place libonnxruntime.{so,dylib} / onnxruntime.dll into onnx_runtime_dir (or set ORT_DYLIB_PATH) to activate Tier-2 ONNX inference."
                                }
                            });
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
                            );
                        }
                        Err(e) => {
                            eprintln!("engine install error: {e}");
                            std::process::exit(1);
                        }
                    }
                } else {
                    match install_onnx_ppocr_models(&paths, &det_url, &rec_url, &keys_url).await {
                        Ok(status) => {
                            let out = serde_json::json!({
                                "ok": true,
                                "onnx_ppocr": status,
                                "note": if status.runtime_installed {
                                    "ONNX PP-OCR runtime and models are ready."
                                } else {
                                    "PP-OCR models downloaded; place libonnxruntime.{so,dylib} / onnxruntime.dll into onnx_runtime_dir (or set ORT_DYLIB_PATH) to activate Tier-2 ONNX inference."
                                }
                            });
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
                            );
                        }
                        Err(e) => {
                            eprintln!("engine install error: {e}");
                            std::process::exit(1);
                        }
                    }
                }
            }
        },
        Commands::Pause => {
            if let Err(e) = paths.ensure_dirs() {
                eprintln!("pause error: {e}");
                std::process::exit(1);
            }
            let flag = paths.pause_flag_file();
            if flag.exists() {
                println!(
                    "{}",
                    serde_json::json!({ "ok": true, "already_paused": true, "flag": flag.display().to_string() })
                );
            } else if let Err(e) = shellmind_core::paths::write_restricted_file(&flag, b"paused") {
                eprintln!("pause error: {e}");
                std::process::exit(1);
            } else {
                println!(
                    "{}",
                    serde_json::json!({ "ok": true, "paused": true, "flag": flag.display().to_string() })
                );
            }
        }
        Commands::Resume => {
            if let Err(e) = paths.ensure_dirs() {
                eprintln!("resume error: {e}");
                std::process::exit(1);
            }
            let flag = paths.pause_flag_file();
            let removed = match fs::remove_file(&flag) {
                Ok(()) => true,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(err) => {
                    eprintln!("resume error: {}", shellmind_core::VisionError::Io(err));
                    std::process::exit(1);
                }
            };
            println!(
                "{}",
                serde_json::json!({ "ok": true, "resumed": removed, "flag": flag.display().to_string() })
            );
        }
        Commands::Doctor => {
            let mut report = backend.doctor().await;
            let onnx = onnx_engine_status(&paths);
            report.checks.push(DoctorCheck {
                name: "onnx_ppocr_engine".into(),
                status: if onnx.ready {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warn
                },
                detail: if onnx.ready {
                    format!(
                        "ONNX PP-OCR ready (runtime: {})",
                        onnx.runtime_path.unwrap_or_default()
                    )
                } else {
                    format!(
                        "ONNX PP-OCR optional Tier-2 not fully installed (runtime={}, det={}, rec={}, keys={})",
                        onnx.runtime_installed,
                        onnx.det_model_present,
                        onnx.rec_model_present,
                        onnx.keys_present
                    )
                },
                remediation: (!onnx.ready).then(|| {
                    "Run `shellmind-vision engine status` or `shellmind-vision engine install` to enable Tier-2 ONNX OCR.".into()
                }),
            });
            match probe_tesseract_binary() {
                Ok(banner) => report.checks.push(DoctorCheck {
                    name: "tesseract_binary".into(),
                    status: CheckStatus::Ok,
                    detail: banner,
                    remediation: None,
                }),
                Err(err) => report.checks.push(DoctorCheck {
                    name: "tesseract_binary".into(),
                    status: CheckStatus::Warn,
                    detail: err,
                    remediation: Some(if cfg!(target_os = "linux") {
                        "Install Tesseract for 124-language OCR: sudo apt install tesseract-ocr".into()
                    } else if cfg!(target_os = "macos") {
                        "Optional for languages beyond Apple Vision: brew install tesseract".into()
                    } else {
                        "Optional for languages beyond WinRT OCR: winget install UB-Mannheim.TesseractOCR".into()
                    }),
                }),
            }
            let installed = list_installed_languages(&paths.models_dir());
            let active = compute_auto_language_combo(&paths.models_dir(), &paths.state_dir);
            report.checks.push(DoctorCheck {
                name: "ocr_language_models".into(),
                status: CheckStatus::Ok,
                detail: format!(
                    "active={active:?}, {} cached model(s) in '{}' ({} models available in catalog)",
                    installed.len(),
                    paths.models_dir().display(),
                    allowlisted_languages().len()
                ),
                remediation: None,
            });
            report.checks.push(DoctorCheck {
                name: "v5_temporal_and_codecs".into(),
                status: CheckStatus::Ok,
                detail: format!(
                    "ring_cap_bytes={}, video_backends={:?}",
                    shellmind_temporal::DEFAULT_RING_CAP_BYTES,
                    shellmind_temporal::available_video_backends()
                ),
                remediation: None,
            });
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
        Commands::Lang {
            languages,
            list,
            catalog,
        } => {
            let (requested, list_only) = parse_cli_lang_args(&languages, list);
            match ensure_languages_with_state(
                &paths.models_dir(),
                &paths.state_dir,
                &requested,
                list_only,
                true,
            )
            .await
            {
                Ok(status) => {
                    if catalog {
                        let all = allowlisted_languages();
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "default_language": status.default_language,
                                "active": status.active,
                                "installed": status.installed,
                                "downloaded": status.downloaded,
                                "models_dir": status.models_dir,
                                "catalog_total": all.len(),
                                "catalog": all
                            }))
                            .unwrap_or_else(|_| "{}".into())
                        );
                    } else {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&status).unwrap_or_else(|_| "{}".into())
                        );
                    }
                }
                Err(e) => {
                    eprintln!("language error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::InstallPlugin {
            target,
            dry_run,
            in_process,
        } => {
            let report = install_for_host(target, dry_run, in_process);
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
            );
            if report.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
                std::process::exit(1);
            }
        }
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            generate(shell, &mut cmd, "shellmind-vision", &mut std::io::stdout());
        }
        Commands::Inspect {
            path,
            include_shapes,
            languages,
        } => {
            let runtime = McpRuntime::new(backend, policy, paths, "cli-direct".into());
            let is_svg = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
            let res = if is_svg {
                runtime
                    .call_tool(
                        "inspect_svg",
                        serde_json::json!({
                            "file_path": path.display().to_string(),
                            "include_shapes": include_shapes
                        }),
                    )
                    .await
            } else {
                runtime
                    .call_tool(
                        "inspect_image_ocr",
                        serde_json::json!({
                            "file_path": path.display().to_string(),
                            "languages": languages
                        }),
                    )
                    .await
            };
            match res {
                Ok(val) => println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("inspect error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Ocr {
            path,
            window,
            languages,
        } => {
            let runtime = McpRuntime::new(backend, policy, paths, "cli-direct".into());
            let res = if let Some(p) = path {
                runtime
                    .call_tool(
                        "inspect_image_ocr",
                        serde_json::json!({
                            "file_path": p.display().to_string(),
                            "languages": languages
                        }),
                    )
                    .await
            } else {
                runtime
                    .call_tool(
                        "screenshot_and_ocr",
                        serde_json::json!({
                            "window_id": window,
                            "languages": languages
                        }),
                    )
                    .await
            };
            match res {
                Ok(val) => println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("ocr error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Windows => {
            let runtime = McpRuntime::new(backend, policy, paths, "cli-direct".into());
            match runtime
                .call_tool("list_windows", serde_json::json!({}))
                .await
            {
                Ok(val) => println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("windows error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Observe {
            window,
            ocr,
            format,
            languages,
        } => {
            let runtime = McpRuntime::new(backend, policy, paths, "cli-direct".into());
            match runtime
                .call_tool(
                    "observe_ui",
                    serde_json::json!({
                        "window_id": window,
                        "include_ocr": ocr,
                        "format": format,
                        "languages": languages
                    }),
                )
                .await
            {
                Ok(val) => println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into())
                ),
                Err(e) => {
                    eprintln!("observe error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Commands::Status => {
            let bin_hash = current_binary_sha256();
            let url = format!("http://{}:{}/health", format_url_host(&cli.host), cli.port);
            if let Some(health) = fetch_health(&cli.host, cli.port).await {
                let parity = health.binary_sha256 == bin_hash;
                let mut out = health.raw;
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("binary_parity".into(), serde_json::Value::Bool(parity));
                    obj.insert("endpoint".into(), serde_json::Value::String(url));
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
                );
            } else {
                eprintln!("daemon not reachable at {url}");
                std::process::exit(1);
            }
        }
        Commands::Serve => {
            let bin_hash = current_binary_sha256();
            if let Err(e) = validate_bind_host(&cli.host) {
                eprintln!("{e}");
                std::process::exit(1);
            }
            let addr = match resolve_bind_addr(&cli.host, cli.port) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            init_logging(&paths.logs_dir, false);
            let lock_file = match OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(paths.lock_file())
            {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("failed opening daemon lock file: {e}");
                    std::process::exit(1);
                }
            };
            if lock_file.try_lock_exclusive().is_err() {
                eprintln!(
                    "another shellmind-vision daemon already holds {}",
                    paths.lock_file().display()
                );
                std::process::exit(1);
            }
            write_pid_file(&paths.pid_file());

            let auth = match AuthConfig::load_or_create(&paths.auth_token_file()) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("failed initializing bearer token: {e}");
                    let _ = fs::remove_file(paths.pid_file());
                    std::process::exit(1);
                }
            };
            let runtime = Arc::new(McpRuntime::new(backend, policy, paths.clone(), bin_hash));
            let state = Arc::new(HttpServerState::new(runtime, auth));

            tracing::info!("shellmind-vision daemon listening on http://{addr}");
            let res = serve_http(addr, state).await;
            let _ = fs::remove_file(paths.pid_file());
            if let Err(e) = res {
                tracing::error!("daemon server error: {e}");
                std::process::exit(1);
            }
        }
        Commands::Stdio { in_process } => {
            init_logging(&paths.logs_dir, true);
            if in_process {
                let runtime = Arc::new(McpRuntime::new(
                    backend,
                    policy,
                    paths,
                    "stdio-in-process".into(),
                ));
                if let Err(e) = run_stdio_in_process(runtime).await {
                    eprintln!("stdio MCP error: {e}");
                    std::process::exit(1);
                }
            } else {
                let bin_hash = current_binary_sha256();
                if let Err(e) =
                    ensure_daemon_up(&paths, &cli.host, cli.port, cli.mock, &bin_hash).await
                {
                    eprintln!("failed ensuring singleton daemon: {e}");
                    std::process::exit(1);
                }
                let auth = match AuthConfig::load_existing(&paths.auth_token_file()) {
                    Ok(a) => a,
                    Err(e) => {
                        eprintln!("failed loading daemon bearer token: {e}");
                        std::process::exit(1);
                    }
                };
                let endpoint = format!("http://{}:{}/mcp", format_url_host(&cli.host), cli.port);
                let paths_re = paths.clone();
                let host_re = cli.host.clone();
                let port_re = cli.port;
                let mock_re = cli.mock;
                let hash_re = bin_hash.clone();
                let res =
                    run_stdio_http_proxy_with_reconnect(&endpoint, &auth.bearer_token, move || {
                        let p = paths_re.clone();
                        let h = host_re.clone();
                        let bh = hash_re.clone();
                        async move {
                            ensure_daemon_up(&p, &h, port_re, mock_re, &bh).await.ok()?;
                            AuthConfig::load_existing(&p.auth_token_file())
                                .ok()
                                .map(|a| a.bearer_token)
                        }
                    })
                    .await;
                if let Err(e) = res {
                    eprintln!("stdio proxy error: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycled_pid_guard_rejects_self_zero_and_non_shellmind_names() {
        assert!(!verify_pid_is_shellmind(0, None));
        assert!(!verify_pid_is_shellmind(std::process::id(), None));
        assert!(is_shellmind_exe_name("shellmind-vision"));
        assert!(is_shellmind_exe_name("shellmind-vision (deleted)"));
        assert!(is_shellmind_exe_name("shellmind-vision.exe"));
        assert!(!is_shellmind_exe_name("bash"));
        assert!(!is_shellmind_exe_name("vim"));
    }

    #[test]
    fn bind_host_guard_allows_loopback_and_rejects_wildcard_by_default() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("192.168.1.50"));
        assert!(resolve_bind_addr("localhost", 39200).is_ok());
        assert!(resolve_bind_addr("::1", 39200).is_ok());
    }

    #[test]
    fn semver_comparison_prevents_downgrade_kills() {
        assert!(parse_semver_tuple("2.0.1") > parse_semver_tuple("1.0.1"));
        assert!(parse_semver_tuple("v2.1.0") > parse_semver_tuple("2.0.1"));
        assert_eq!(parse_semver_tuple("2.0.1-rc.1"), Some((2, 0, 1)));
    }

    #[test]
    fn install_plugin_defaults_to_singleton_proxy_and_supports_in_process() {
        let proxy_cfg = install_for_host(PluginHost::Claude, true, false);
        assert_eq!(proxy_cfg["mcp_entry"]["args"], serde_json::json!(["stdio"]));

        let inproc_cfg = install_for_host(PluginHost::Claude, true, true);
        assert_eq!(
            inproc_cfg["mcp_entry"]["args"],
            serde_json::json!(["stdio", "--in-process"])
        );
    }

    #[test]
    fn cli_lang_subcommand_supports_list_active_add_and_shorthand() {
        assert_eq!(parse_cli_lang_args(&["list".into()], false), (vec![], true));
        assert_eq!(
            parse_cli_lang_args(&["active".into()], false),
            (vec![], true)
        );
        assert_eq!(
            parse_cli_lang_args(&["add".into(), "ben".into()], false),
            (vec!["ben".into()], false)
        );
        assert_eq!(
            parse_cli_lang_args(&["ben".into(), "hin".into()], false),
            (vec!["ben".into(), "hin".into()], false)
        );
    }

    #[test]
    fn find_latest_log_file_picks_matching_log() {
        let dir = std::env::temp_dir().join(format!(
            "smv-logs-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let ignored = dir.join("other.txt");
        let log1 = dir.join("shellmind-vision.log.2026-12-06");
        fs::write(&ignored, "ignore").unwrap();
        fs::write(&log1, "hello log\n").unwrap();

        assert_eq!(find_latest_log_file(&dir), Some(log1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn completions_subcommand_generates_non_empty_script() {
        let mut cmd = Cli::command();
        let mut buf = Vec::new();
        generate(Shell::Bash, &mut cmd, "shellmind-vision", &mut buf);
        let script = String::from_utf8(buf).expect("valid utf-8 completion script");
        assert!(script.contains("shellmind-vision"));
        assert!(script.contains("install-plugin"));
    }
}
