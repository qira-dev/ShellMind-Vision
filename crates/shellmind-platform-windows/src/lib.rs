//! Pure-Rust Windows native backend (Per-Monitor DPI v2, `PrintWindow`/`BitBlt` 100% RAM capture,
//! dedicated MTA COM UIA, `SendInput` Unicode + UIPI guard, WinRT `Windows.Media.Ocr`, Start Menu launcher).

pub mod mapping;
pub mod stream_adapter;

#[cfg(target_os = "windows")]
pub mod ocr;
#[cfg(target_os = "windows")]
pub mod uia;
#[cfg(target_os = "windows")]
pub mod win32;

/// Returns true when compiled for Windows.
pub const fn is_supported_target() -> bool {
    cfg!(target_os = "windows")
}

#[cfg(target_os = "windows")]
mod backend {
    use async_trait::async_trait;
    use shellmind_core::{
        AppInfo, CapturedFrame, CheckStatus, DoctorCheck, DoctorReport, ElementFingerprint,
        LogicalPoint, MonitorInfo, NativeHandle, Result, VisionError, WindowInfo,
    };
    use shellmind_platform::{
        A11yAction, A11yWalkOptions, A11yWalkResult, AccessibilityProvider, AppLauncher,
        CaptureTarget, ClickKind, ClipboardContent, ClipboardProvider, InputInjector, KeyChord,
        Modifier, MonitorProvider, MouseButton, NativeOcrEngine, PlatformBackend,
        PlatformCapabilities, ScreenCapturer, WindowManager,
    };

    use crate::{ocr::WinRtOcrEngine, uia, win32};

    /// First-class 100% Pure-Rust Windows implementation of [`PlatformBackend`].
    #[derive(Debug, Default)]
    pub struct WindowsPlatformBackend {
        ocr: WinRtOcrEngine,
    }

    impl WindowsPlatformBackend {
        pub fn new() -> Self {
            win32::ensure_per_monitor_dpi_v2();
            Self {
                ocr: WinRtOcrEngine::new(),
            }
        }
    }

    #[async_trait]
    impl MonitorProvider for WindowsPlatformBackend {
        async fn list_monitors(&self) -> Result<Vec<MonitorInfo>> {
            tokio::task::spawn_blocking(win32::list_monitors)
                .await
                .map_err(|e| VisionError::Internal(format!("monitor enum join: {e}")))?
        }
    }

    #[async_trait]
    impl WindowManager for WindowsPlatformBackend {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            tokio::task::spawn_blocking(win32::list_windows)
                .await
                .map_err(|e| VisionError::Internal(format!("window enum join: {e}")))?
        }

        async fn focused_window(&self) -> Result<Option<WindowInfo>> {
            Ok(self.list_windows().await?.into_iter().find(|w| w.focused))
        }

        async fn activate_window(&self, window_id: &str) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || win32::activate_window(&wid))
                .await
                .map_err(|e| VisionError::Internal(format!("activate join: {e}")))?
        }

        async fn move_window(&self, window_id: &str, x: f64, y: f64) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || win32::move_window(&wid, x, y))
                .await
                .map_err(|e| VisionError::Internal(format!("move join: {e}")))?
        }

        async fn resize_window(&self, window_id: &str, width: f64, height: f64) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || win32::resize_window(&wid, width, height))
                .await
                .map_err(|e| VisionError::Internal(format!("resize join: {e}")))?
        }

        async fn close_window(&self, window_id: &str) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || win32::close_window(&wid))
                .await
                .map_err(|e| VisionError::Internal(format!("close join: {e}")))?
        }
    }

    #[async_trait]
    impl ScreenCapturer for WindowsPlatformBackend {
        async fn capture(&self, target: CaptureTarget) -> Result<CapturedFrame> {
            tokio::task::spawn_blocking(move || win32::capture_frame(&target))
                .await
                .map_err(|e| VisionError::Internal(format!("capture join: {e}")))?
        }
    }

    #[async_trait]
    impl AccessibilityProvider for WindowsPlatformBackend {
        async fn walk_tree(
            &self,
            window_id: Option<&str>,
            options: &A11yWalkOptions,
        ) -> Result<A11yWalkResult> {
            let wid = window_id.map(String::from);
            let opts = options.clone();
            let timeout =
                std::time::Duration::from_millis(opts.deadline_ms.clamp(500, 30_000) + 1500);
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::Builder::new()
                .name("smv-uia-walk".into())
                .spawn(move || {
                    let _ = tx.send(uia::walk_uia_tree(wid.as_deref(), &opts));
                })
                .map_err(|e| VisionError::Internal(format!("UIA walk thread spawn: {e}")))?;

            tokio::time::timeout(timeout, rx)
                .await
                .map_err(|_| {
                    VisionError::Timeout("Windows UIA walk exceeded wall-clock timeout".into())
                })?
                .map_err(|e| VisionError::Internal(format!("UIA walk channel: {e}")))?
        }

        async fn invoke_node(
            &self,
            handle: &NativeHandle,
            fingerprint: &ElementFingerprint,
            action: A11yAction,
        ) -> Result<()> {
            let h = handle.clone();
            let fp = fingerprint.clone();
            let handle_id = handle.handle_id.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::Builder::new()
                .name("smv-uia-invoke".into())
                .spawn(move || {
                    let _ = tx.send(uia::invoke_uia_node(&h, &fp, action));
                })
                .map_err(|e| VisionError::Internal(format!("UIA invoke thread spawn: {e}")))?;

            tokio::time::timeout(std::time::Duration::from_secs(5), rx)
                .await
                .map_err(|_| VisionError::ActionTimeoutUnknownState(handle_id))?
                .map_err(|e| VisionError::Internal(format!("UIA invoke channel: {e}")))?
        }
    }

    #[async_trait]
    impl InputInjector for WindowsPlatformBackend {
        async fn click(
            &self,
            point: LogicalPoint,
            button: MouseButton,
            kind: ClickKind,
            modifiers: &[Modifier],
        ) -> Result<()> {
            let mods = modifiers.to_vec();
            tokio::task::spawn_blocking(move || win32::click(point, button, kind, &mods))
                .await
                .map_err(|e| VisionError::Internal(format!("click join: {e}")))?
        }

        async fn move_cursor(&self, point: LogicalPoint) -> Result<()> {
            tokio::task::spawn_blocking(move || win32::move_cursor(point))
                .await
                .map_err(|e| VisionError::Internal(format!("move_cursor join: {e}")))?
        }

        async fn drag(
            &self,
            from: LogicalPoint,
            to: LogicalPoint,
            button: MouseButton,
            duration_ms: u64,
        ) -> Result<()> {
            tokio::task::spawn_blocking(move || win32::drag(from, to, button, duration_ms))
                .await
                .map_err(|e| VisionError::Internal(format!("drag join: {e}")))?
        }

        async fn scroll(&self, point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
            tokio::task::spawn_blocking(move || win32::scroll(point, delta_x, delta_y))
                .await
                .map_err(|e| VisionError::Internal(format!("scroll join: {e}")))?
        }

        async fn type_text(&self, text: &str) -> Result<()> {
            let owned = text.to_string();
            tokio::task::spawn_blocking(move || win32::type_text(&owned))
                .await
                .map_err(|e| VisionError::Internal(format!("type_text join: {e}")))?
        }

        async fn press_key(&self, chord: &KeyChord) -> Result<()> {
            let c = chord.clone();
            tokio::task::spawn_blocking(move || win32::press_key(&c))
                .await
                .map_err(|e| VisionError::Internal(format!("press_key join: {e}")))?
        }
    }

    #[async_trait]
    impl AppLauncher for WindowsPlatformBackend {
        async fn list_apps(&self) -> Result<Vec<AppInfo>> {
            tokio::task::spawn_blocking(win32::scan_start_menu_apps)
                .await
                .map_err(|e| VisionError::Internal(format!("list_apps join: {e}")))
        }

        async fn launch_app(&self, app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
            win32::launch_allowlisted_app(app_id, timeout_ms).await
        }
    }

    #[async_trait]
    impl ClipboardProvider for WindowsPlatformBackend {
        async fn read(&self, max_bytes: usize) -> Result<ClipboardContent> {
            tokio::task::spawn_blocking(move || {
                if win32::clipboard_has_concealed_marker() {
                    return Ok(ClipboardContent::Concealed);
                }
                win32::read_clipboard(max_bytes)
            })
            .await
            .map_err(|e| VisionError::Internal(format!("clipboard join: {e}")))?
        }

        async fn write_text(&self, text: &str) -> Result<()> {
            let owned = text.to_string();
            tokio::task::spawn_blocking(move || win32::write_clipboard(&owned))
                .await
                .map_err(|e| VisionError::Internal(format!("clipboard join: {e}")))?
        }
    }

    #[async_trait]
    impl PlatformBackend for WindowsPlatformBackend {
        fn capabilities(&self) -> PlatformCapabilities {
            let langs = self.ocr.supported_languages();
            PlatformCapabilities {
                os: "windows".into(),
                display_server: "win32-dwm".into(),
                zero_copy_capture: false,
                occluded_window_capture: true,
                background_a11y_invoke: true,
                native_ocr: !langs.is_empty(),
                native_ocr_languages: langs,
                unicode_input: true,
                clipboard_image: false,
            }
        }

        fn monitors(&self) -> &dyn MonitorProvider {
            self
        }

        fn windows(&self) -> &dyn WindowManager {
            self
        }

        fn capture(&self) -> &dyn ScreenCapturer {
            self
        }

        fn a11y(&self) -> &dyn AccessibilityProvider {
            self
        }

        fn input(&self) -> &dyn InputInjector {
            self
        }

        fn launcher(&self) -> &dyn AppLauncher {
            self
        }

        fn clipboard(&self) -> &dyn ClipboardProvider {
            self
        }

        fn native_ocr(&self) -> Option<&dyn NativeOcrEngine> {
            Some(&self.ocr)
        }

        async fn doctor(&self) -> DoctorReport {
            let mut checks = Vec::new();
            let mons = self.list_monitors().await.unwrap_or_default();
            checks.push(DoctorCheck {
                name: "monitors_dpi_v2".into(),
                status: if mons.is_empty() {
                    CheckStatus::Warn
                } else {
                    CheckStatus::Ok
                },
                detail: format!(
                    "Per-Monitor DPI v2 active; detected {} monitor(s)",
                    mons.len()
                ),
                remediation: None,
            });
            let langs = self.ocr.supported_languages();
            checks.push(DoctorCheck {
                name: "winrt_native_ocr".into(),
                status: if langs.is_empty() {
                    CheckStatus::Warn
                } else {
                    CheckStatus::Ok
                },
                detail: format!("Windows.Media.Ocr languages: {langs:?}"),
                remediation: None,
            });
            DoctorReport {
                ok: !mons.is_empty(),
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                backend: "shellmind-platform-windows".into(),
                checks,
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use backend::WindowsPlatformBackend;
