use std::fs::{self, OpenOptions};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use fs2::FileExt;
use shellmind_core::{AppPaths, SafetyPolicy, sha256_hex};
use shellmind_mcp::{
    AuthConfig, HttpServerState, McpRuntime, run_stdio_http_proxy, run_stdio_in_process, serve_http,
};
use shellmind_platform::{MockPlatformBackend, PlatformBackend};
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
