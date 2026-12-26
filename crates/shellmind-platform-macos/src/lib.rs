//! Pure-Rust macOS native backend (CoreGraphics Retina RAM capture, `AXUIElement` with automatic
//! Electron/Chromium `AXManualAccessibility` activation & window control, `CGEvent` Unicode input
//! with RAII `InputGuard`, Apple Vision OCR via `objc2-vision`, TCC & Secure Input guards).

pub mod mapping;
pub mod stream_adapter;

#[cfg(target_os = "macos")]
pub mod ax;
#[cfg(target_os = "macos")]
pub mod quartz;
#[cfg(target_os = "macos")]
pub mod screencapturekit;
#[cfg(target_os = "macos")]
pub mod vision_ocr;

/// Returns true when compiled for macOS.
pub const fn is_supported_target() -> bool {
    cfg!(target_os = "macos")
}

#[cfg(target_os = "macos")]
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

    use crate::{ax, quartz, vision_ocr::AppleVisionOcrEngine};

    /// First-class 100% Pure-Rust macOS implementation of [`PlatformBackend`].
    #[derive(Debug, Default)]
    pub struct MacosPlatformBackend {
        ocr: AppleVisionOcrEngine,
    }

    impl MacosPlatformBackend {
        pub fn new() -> Self {
            Self {
                ocr: AppleVisionOcrEngine::new(),
            }
        }
    }

    #[async_trait]
    impl MonitorProvider for MacosPlatformBackend {
        async fn list_monitors(&self) -> Result<Vec<MonitorInfo>> {
            tokio::task::spawn_blocking(quartz::list_monitors)
                .await
                .map_err(|e| VisionError::Internal(format!("monitor enum join: {e}")))?
        }
    }

    #[async_trait]
    impl WindowManager for MacosPlatformBackend {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            tokio::task::spawn_blocking(quartz::list_windows)
                .await
                .map_err(|e| VisionError::Internal(format!("window enum join: {e}")))?
        }

        async fn focused_window(&self) -> Result<Option<WindowInfo>> {
            Ok(self.list_windows().await?.into_iter().find(|w| w.focused))
        }

        async fn activate_window(&self, window_id: &str) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || ax::activate_window(&wid))
                .await
                .map_err(|e| VisionError::Internal(format!("activate_window join: {e}")))?
        }

        async fn move_window(&self, window_id: &str, x: f64, y: f64) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || ax::move_window(&wid, x, y))
                .await
                .map_err(|e| VisionError::Internal(format!("move_window join: {e}")))?
        }

        async fn resize_window(&self, window_id: &str, width: f64, height: f64) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || ax::resize_window(&wid, width, height))
                .await
                .map_err(|e| VisionError::Internal(format!("resize_window join: {e}")))?
        }

        async fn close_window(&self, window_id: &str) -> Result<()> {
            let wid = window_id.to_string();
            tokio::task::spawn_blocking(move || ax::close_window(&wid))
                .await
                .map_err(|e| VisionError::Internal(format!("close_window join: {e}")))?
        }
    }

    #[async_trait]
    impl ScreenCapturer for MacosPlatformBackend {
        async fn capture(&self, target: CaptureTarget) -> Result<CapturedFrame> {
            tokio::task::spawn_blocking(move || quartz::capture_frame(&target))
                .await
                .map_err(|e| VisionError::Internal(format!("capture join: {e}")))?
        }
    }

    #[async_trait]
    impl AccessibilityProvider for MacosPlatformBackend {
        async fn walk_tree(
            &self,
            window_id: Option<&str>,
            options: &A11yWalkOptions,
        ) -> Result<A11yWalkResult> {
            let wid = window_id.map(String::from);
            let opts = options.clone();
            tokio::task::spawn_blocking(move || ax::walk_ax_tree(wid.as_deref(), &opts))
                .await
                .map_err(|e| VisionError::Internal(format!("AX walk join: {e}")))?
        }

        async fn invoke_node(
            &self,
            handle: &NativeHandle,
            fingerprint: &ElementFingerprint,
            action: A11yAction,
        ) -> Result<()> {
            let h = handle.clone();
            let fp = fingerprint.clone();
            tokio::task::spawn_blocking(move || ax::invoke_ax_node(&h, &fp, action))
                .await
                .map_err(|e| VisionError::Internal(format!("AX invoke join: {e}")))?
        }
    }

    #[async_trait]
    impl InputInjector for MacosPlatformBackend {
        async fn click(
            &self,
            point: LogicalPoint,
            button: MouseButton,
            kind: ClickKind,
            modifiers: &[Modifier],
        ) -> Result<()> {
            let mods = modifiers.to_vec();
            tokio::task::spawn_blocking(move || quartz::click(point, button, kind, &mods))
                .await
                .map_err(|e| VisionError::Internal(format!("click join: {e}")))?
        }

        async fn move_cursor(&self, point: LogicalPoint) -> Result<()> {
            tokio::task::spawn_blocking(move || quartz::move_cursor(point))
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
            tokio::task::spawn_blocking(move || quartz::drag(from, to, button, duration_ms))
                .await
                .map_err(|e| VisionError::Internal(format!("drag join: {e}")))?
        }

        async fn scroll(&self, point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
            tokio::task::spawn_blocking(move || quartz::scroll(point, delta_x, delta_y))
                .await
                .map_err(|e| VisionError::Internal(format!("scroll join: {e}")))?
        }

        async fn type_text(&self, text: &str) -> Result<()> {
            let owned = text.to_string();
            tokio::task::spawn_blocking(move || quartz::type_text(&owned))
                .await
                .map_err(|e| VisionError::Internal(format!("type_text join: {e}")))?
        }

        async fn press_key(&self, chord: &KeyChord) -> Result<()> {
            let c = chord.clone();
            tokio::task::spawn_blocking(move || quartz::press_key(&c))
                .await
                .map_err(|e| VisionError::Internal(format!("press_key join: {e}")))?
        }
    }

    #[async_trait]
    impl AppLauncher for MacosPlatformBackend {
        async fn list_apps(&self) -> Result<Vec<AppInfo>> {
            tokio::task::spawn_blocking(quartz::scan_installed_apps)
                .await
                .map_err(|e| VisionError::Internal(format!("list_apps join: {e}")))
        }

        async fn launch_app(&self, app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
            quartz::launch_allowlisted_app(app_id, timeout_ms).await
        }
    }

    #[async_trait]
    impl ClipboardProvider for MacosPlatformBackend {
        async fn read(&self, max_bytes: usize) -> Result<ClipboardContent> {
            tokio::task::spawn_blocking(move || {
                if quartz::clipboard_has_concealed_marker() {
                    return Ok(ClipboardContent::Concealed);
                }
                quartz::read_clipboard(max_bytes)
            })
            .await
            .map_err(|e| VisionError::Internal(format!("clipboard join: {e}")))?
        }

        async fn write_text(&self, text: &str) -> Result<()> {
            let owned = text.to_string();
            tokio::task::spawn_blocking(move || quartz::write_clipboard(&owned))
                .await
                .map_err(|e| VisionError::Internal(format!("clipboard join: {e}")))?
        }
    }

    #[async_trait]
    impl PlatformBackend for MacosPlatformBackend {
        fn capabilities(&self) -> PlatformCapabilities {
            let langs = self.ocr.supported_languages();
            PlatformCapabilities {
                os: "macos".into(),
                display_server: "quartz-coregraphics".into(),
                zero_copy_capture: false,
                occluded_window_capture: quartz::has_screen_recording_permission(),
                background_a11y_invoke: ax::is_accessibility_trusted(),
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
            let ax_ok = ax::is_accessibility_trusted();
            let scr_ok = quartz::has_screen_recording_permission();
            let secure_ok = quartz::ensure_not_secure_input().is_ok();
            let vision_langs = self.ocr.supported_languages();
            let checks = vec![
                DoctorCheck {
                    name: "tcc_accessibility".into(),
                    status: if ax_ok { CheckStatus::Ok } else { CheckStatus::Error },
                    detail: if ax_ok {
                        "AXIsProcessTrusted = true".into()
                    } else {
                        "AXIsProcessTrusted = false".into()
                    },
                    remediation: (!ax_ok).then(|| {
                        "Grant permission in System Settings -> Privacy & Security -> Accessibility".into()
                    }),
                },
                DoctorCheck {
                    name: "tcc_screen_recording".into(),
                    status: if scr_ok { CheckStatus::Ok } else { CheckStatus::Error },
                    detail: if scr_ok {
                        "CGPreflightScreenCaptureAccess = true".into()
                    } else {
                        "CGPreflightScreenCaptureAccess = false".into()
                    },
                    remediation: (!scr_ok).then(|| {
                        "Grant permission in System Settings -> Privacy & Security -> Screen & System Audio Recording".into()
                    }),
                },
                DoctorCheck {
                    name: "secure_input".into(),
                    status: if secure_ok { CheckStatus::Ok } else { CheckStatus::Warn },
                    detail: if secure_ok {
                        "Secure Event Input is inactive".into()
                    } else {
                        "Secure Event Input is active (keyboard injection blocked)".into()
                    },
                    remediation: None,
                },
                DoctorCheck {
                    name: "apple_vision_ocr".into(),
                    status: if vision_langs.is_empty() {
                        CheckStatus::Warn
                    } else {
                        CheckStatus::Ok
                    },
                    detail: format!(
                        "VNRecognizeTextRequest (Accurate) supports {} language(s)",
                        vision_langs.len()
                    ),
                    remediation: None,
                },
            ];
            DoctorReport {
                ok: ax_ok && scr_ok,
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                backend: "shellmind-platform-macos".into(),
                checks,
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use backend::MacosPlatformBackend;
