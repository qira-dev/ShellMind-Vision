//! Pure-Rust Linux native backend (`Wayland` / `X11` / `GNOME Mutter` / `Hyprland` / `AT-SPI2` D-Bus / `XTest`).

#[cfg(target_os = "linux")]
pub mod a11y;
#[cfg(target_os = "linux")]
pub mod capture;
#[cfg(target_os = "linux")]
pub mod clipboard;
#[cfg(target_os = "linux")]
pub mod input;
#[cfg(target_os = "linux")]
pub mod launcher;
#[cfg(target_os = "linux")]
pub mod monitors;
#[cfg(target_os = "linux")]
pub mod portal_input;
#[cfg(target_os = "linux")]
pub mod session;
#[cfg(target_os = "linux")]
pub mod wm;

/// Returns true when compiled for Linux.
pub const fn is_supported_target() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(target_os = "linux")]
mod backend {
    use async_trait::async_trait;
    use shellmind_core::{
        AppInfo, CapturedFrame, CheckStatus, DoctorCheck, DoctorReport, ElementFingerprint,
        LogicalPoint, MonitorInfo, NativeHandle, Result, WindowInfo,
    };
    use shellmind_platform::{
        A11yAction, A11yWalkOptions, A11yWalkResult, AccessibilityProvider, AppLauncher,
        CaptureTarget, ClickKind, ClipboardContent, ClipboardProvider, InputInjector, KeyChord,
        Modifier, MonitorProvider, MouseButton, NativeOcrEngine, PlatformBackend,
        PlatformCapabilities, ScreenCapturer, WindowManager,
    };

    use crate::{
        a11y, capture, clipboard, input, launcher, monitors, portal_input::PortalInputManager,
        session::LinuxSession, wm,
    };

    /// First-class 100% Pure-Rust Linux implementation of [`PlatformBackend`].
    #[derive(Debug)]
    pub struct LinuxPlatformBackend {
        session: LinuxSession,
        portal_input: PortalInputManager,
    }

    impl Default for LinuxPlatformBackend {
        fn default() -> Self {
            Self::new()
        }
    }

    impl LinuxPlatformBackend {
        pub fn new() -> Self {
            Self {
                session: LinuxSession::discover(),
                portal_input: PortalInputManager::new(),
            }
        }

        pub fn session(&self) -> &LinuxSession {
            &self.session
        }
    }

    #[async_trait]
    impl MonitorProvider for LinuxPlatformBackend {
        async fn list_monitors(&self) -> Result<Vec<MonitorInfo>> {
            monitors::list_monitors(&self.session).await
        }
    }

    #[async_trait]
    impl WindowManager for LinuxPlatformBackend {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            wm::list_windows(&self.session).await
        }

        async fn focused_window(&self) -> Result<Option<WindowInfo>> {
            wm::focused_window(&self.session).await
        }

        async fn activate_window(&self, window_id: &str) -> Result<()> {
            wm::activate_window(&self.session, window_id).await
        }

        async fn move_window(&self, window_id: &str, x: f64, y: f64) -> Result<()> {
            wm::move_window(&self.session, window_id, x, y).await
        }

        async fn resize_window(&self, window_id: &str, width: f64, height: f64) -> Result<()> {
            wm::resize_window(&self.session, window_id, width, height).await
        }

        async fn close_window(&self, window_id: &str) -> Result<()> {
            wm::close_window(&self.session, window_id).await
        }
    }

    #[async_trait]
    impl ScreenCapturer for LinuxPlatformBackend {
        async fn capture(&self, target: CaptureTarget) -> Result<CapturedFrame> {
            capture::capture_frame(&self.session, target).await
        }
    }

    #[async_trait]
    impl AccessibilityProvider for LinuxPlatformBackend {
        async fn walk_tree(
            &self,
            window_id: Option<&str>,
            options: &A11yWalkOptions,
        ) -> Result<A11yWalkResult> {
            a11y::walk_a11y_tree(&self.session, window_id, options).await
        }

        async fn invoke_node(
            &self,
            handle: &NativeHandle,
            fingerprint: &ElementFingerprint,
            action: A11yAction,
        ) -> Result<()> {
            a11y::invoke_a11y_node(&self.session, handle, fingerprint, action).await
        }
    }

    #[async_trait]
    impl InputInjector for LinuxPlatformBackend {
        async fn click(
            &self,
            point: LogicalPoint,
            button: MouseButton,
            kind: ClickKind,
            modifiers: &[Modifier],
        ) -> Result<()> {
            input::click(
                &self.session,
                &self.portal_input,
                point,
                button,
                kind,
                modifiers,
            )
            .await
        }

        async fn move_cursor(&self, point: LogicalPoint) -> Result<()> {
            input::move_cursor(&self.session, &self.portal_input, point).await
        }

        async fn drag(
            &self,
            from: LogicalPoint,
            to: LogicalPoint,
            button: MouseButton,
            duration_ms: u64,
        ) -> Result<()> {
            input::drag(
                &self.session,
                &self.portal_input,
                from,
                to,
                button,
                duration_ms,
            )
            .await
        }

        async fn scroll(&self, point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
            input::scroll(&self.session, &self.portal_input, point, delta_x, delta_y).await
        }

        async fn type_text(&self, text: &str) -> Result<()> {
            input::type_text(&self.session, &self.portal_input, text).await
        }

        async fn press_key(&self, chord: &KeyChord) -> Result<()> {
            input::press_key(&self.session, &self.portal_input, chord).await
        }
    }

    #[async_trait]
    impl AppLauncher for LinuxPlatformBackend {
        async fn list_apps(&self) -> Result<Vec<AppInfo>> {
            Ok(launcher::list_installed_apps_with_status(&self.session).await)
        }

        async fn launch_app(&self, app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
            launcher::launch_allowlisted_app(&self.session, app_id, timeout_ms).await
        }
    }

    #[async_trait]
    impl ClipboardProvider for LinuxPlatformBackend {
        async fn read(&self, max_bytes: usize) -> Result<ClipboardContent> {
            tokio::task::spawn_blocking(move || clipboard::read_clipboard(max_bytes))
                .await
                .map_err(|e| {
                    shellmind_core::VisionError::Internal(format!("clipboard join: {e}"))
                })?
        }

        async fn write_text(&self, text: &str) -> Result<()> {
            let owned = text.to_string();
            tokio::task::spawn_blocking(move || clipboard::write_text(&owned))
                .await
                .map_err(|e| {
                    shellmind_core::VisionError::Internal(format!("clipboard join: {e}"))
                })?
        }
    }

    #[async_trait]
    impl PlatformBackend for LinuxPlatformBackend {
        fn capabilities(&self) -> PlatformCapabilities {
            PlatformCapabilities {
                os: "linux".into(),
                display_server: self.session.display_server_label(),
                zero_copy_capture: false,
                occluded_window_capture: false,
                background_a11y_invoke: self.session.dbus_address.is_some(),
                native_ocr: false,
                native_ocr_languages: vec![],
                unicode_input: self.session.dbus_address.is_some()
                    || self.session.x11_display.is_some(),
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
            None
        }

        async fn doctor(&self) -> DoctorReport {
            let mut checks = Vec::new();
            let mut all_ok = true;

            checks.push(DoctorCheck {
                name: "display_session".into(),
                status: if self.session.wayland_display.is_some()
                    || self.session.x11_display.is_some()
                {
                    CheckStatus::Ok
                } else {
                    all_ok = false;
                    CheckStatus::Warn
                },
                detail: format!(
                    "{} (uid={}, dbus={})",
                    self.session.display_server_label(),
                    self.session.uid,
                    self.session.dbus_address.as_deref().unwrap_or("none")
                ),
                remediation: None,
            });

            match monitors::list_monitors(&self.session).await {
                Ok(mons) => checks.push(DoctorCheck {
                    name: "monitors".into(),
                    status: CheckStatus::Ok,
                    detail: format!("detected {} monitor(s)", mons.len()),
                    remediation: None,
                }),
                Err(e) => {
                    all_ok = false;
                    checks.push(DoctorCheck {
                        name: "monitors".into(),
                        status: CheckStatus::Warn,
                        detail: e.to_string(),
                        remediation: Some("Ensure Wayland/X11 session is active.".into()),
                    });
                }
            }

            match a11y::connect_a11y_bus(&self.session).await {
                Ok(_) => checks.push(DoctorCheck {
                    name: "atspi2_dbus".into(),
                    status: CheckStatus::Ok,
                    detail: "Pure-Rust AT-SPI2 D-Bus connected (IsEnabled=true)".into(),
                    remediation: None,
                }),
                Err(e) => {
                    all_ok = false;
                    checks.push(DoctorCheck {
                        name: "atspi2_dbus".into(),
                        status: CheckStatus::Error,
                        detail: e.to_string(),
                        remediation: Some(
                            "Run: gsettings set org.gnome.desktop.interface toolkit-accessibility true".into(),
                        ),
                    });
                }
            }

            let apps = launcher::scan_installed_apps();
            checks.push(DoctorCheck {
                name: "desktop_apps_allowlist".into(),
                status: CheckStatus::Ok,
                detail: format!("indexed {} allowlisted .desktop application(s)", apps.len()),
                remediation: None,
            });

            DoctorReport {
                ok: all_ok,
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                backend: "shellmind-platform-linux".into(),
                checks,
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use backend::LinuxPlatformBackend;
