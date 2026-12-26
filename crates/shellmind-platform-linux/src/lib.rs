//! Pure-Rust Linux native backend (`Wayland` / `X11` / `GNOME Mutter` / `Hyprland` / `AT-SPI2` D-Bus / `XTest`).

#[cfg(target_os = "linux")]
pub mod stream_adapter;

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
        a11y, capture, clipboard, input, launcher, monitors,
        portal_input::PortalInputManager,
        session::{LinuxSession, is_recoverable_session_error},
        wm,
    };

    /// First-class 100% Pure-Rust Linux implementation of [`PlatformBackend`].
    #[derive(Debug)]
    pub struct LinuxPlatformBackend {
        session: parking_lot::RwLock<LinuxSession>,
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
                session: parking_lot::RwLock::new(LinuxSession::discover()),
                portal_input: PortalInputManager::new(),
            }
        }

        /// Returns a snapshot clone of the currently cached desktop session.
        pub fn current_session(&self) -> LinuxSession {
            self.session.read().clone()
        }

        /// Re-discovers the live desktop-session endpoints (compositor restart, D-Bus
        /// reconnection, Wayland socket rotation) and caches them.
        pub fn refresh_session(&self) -> LinuxSession {
            let fresh = LinuxSession::discover();
            *self.session.write() = fresh.clone();
            fresh
        }

        /// Runs a session-dependent operation; when the first attempt fails with a recoverable
        /// stale-endpoint error, refreshes the cached session and retries exactly once.
        pub(crate) async fn retry_on_session_error<T, F, Fut>(&self, mut op: F) -> Result<T>
        where
            T: Send,
            F: FnMut(&LinuxSession) -> Fut + Send,
            Fut: std::future::Future<Output = Result<T>> + Send,
        {
            let session = self.current_session();
            match op(&session).await {
                Err(err) if is_recoverable_session_error(&err) => {
                    let fresh = self.refresh_session();
                    op(&fresh).await
                }
                other => other,
            }
        }

        #[cfg(test)]
        pub(crate) fn replace_cached_session(&self, session: LinuxSession) {
            *self.session.write() = session;
        }
    }

    #[async_trait]
    impl MonitorProvider for LinuxPlatformBackend {
        async fn list_monitors(&self) -> Result<Vec<MonitorInfo>> {
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                async move { monitors::list_monitors(&session).await }
            })
            .await
        }
    }

    #[async_trait]
    impl WindowManager for LinuxPlatformBackend {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                async move { wm::list_windows(&session).await }
            })
            .await
        }

        async fn focused_window(&self) -> Result<Option<WindowInfo>> {
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                async move { wm::focused_window(&session).await }
            })
            .await
        }

        async fn activate_window(&self, window_id: &str) -> Result<()> {
            let window_id = window_id.to_string();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let window_id = window_id.clone();
                async move { wm::activate_window(&session, &window_id).await }
            })
            .await
        }

        async fn move_window(&self, window_id: &str, x: f64, y: f64) -> Result<()> {
            let window_id = window_id.to_string();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let window_id = window_id.clone();
                async move { wm::move_window(&session, &window_id, x, y).await }
            })
            .await
        }

        async fn resize_window(&self, window_id: &str, width: f64, height: f64) -> Result<()> {
            let window_id = window_id.to_string();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let window_id = window_id.clone();
                async move { wm::resize_window(&session, &window_id, width, height).await }
            })
            .await
        }

        async fn close_window(&self, window_id: &str) -> Result<()> {
            let window_id = window_id.to_string();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let window_id = window_id.clone();
                async move { wm::close_window(&session, &window_id).await }
            })
            .await
        }
    }

    #[async_trait]
    impl ScreenCapturer for LinuxPlatformBackend {
        async fn capture(&self, target: CaptureTarget) -> Result<CapturedFrame> {
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let target = target.clone();
                async move { capture::capture_frame(&session, target).await }
            })
            .await
        }
    }

    #[async_trait]
    impl AccessibilityProvider for LinuxPlatformBackend {
        async fn walk_tree(
            &self,
            window_id: Option<&str>,
            options: &A11yWalkOptions,
        ) -> Result<A11yWalkResult> {
            let window_id = window_id.map(str::to_owned);
            let options = options.clone();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let window_id = window_id.clone();
                let options = options.clone();
                async move { a11y::walk_a11y_tree(&session, window_id.as_deref(), &options).await }
            })
            .await
        }

        async fn invoke_node(
            &self,
            handle: &NativeHandle,
            fingerprint: &ElementFingerprint,
            action: A11yAction,
        ) -> Result<()> {
            let handle = handle.clone();
            let fingerprint = fingerprint.clone();
            let action = action.clone();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let handle = handle.clone();
                let fingerprint = fingerprint.clone();
                let action = action.clone();
                async move { a11y::invoke_a11y_node(&session, &handle, &fingerprint, action).await }
            })
            .await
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
            let portal = self.portal_input.clone();
            let modifiers = modifiers.to_vec();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let portal = portal.clone();
                let modifiers = modifiers.clone();
                async move {
                    input::click(&session, &portal, point, button, kind, &modifiers).await
                }
            })
            .await
        }

        async fn move_cursor(&self, point: LogicalPoint) -> Result<()> {
            let portal = self.portal_input.clone();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let portal = portal.clone();
                async move { input::move_cursor(&session, &portal, point).await }
            })
            .await
        }

        async fn drag(
            &self,
            from: LogicalPoint,
            to: LogicalPoint,
            button: MouseButton,
            duration_ms: u64,
        ) -> Result<()> {
            let portal = self.portal_input.clone();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let portal = portal.clone();
                async move { input::drag(&session, &portal, from, to, button, duration_ms).await }
            })
            .await
        }

        async fn scroll(&self, point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
            let portal = self.portal_input.clone();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let portal = portal.clone();
                async move { input::scroll(&session, &portal, point, delta_x, delta_y).await }
            })
            .await
        }

        async fn type_text(&self, text: &str) -> Result<()> {
            let portal = self.portal_input.clone();
            let text = text.to_string();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let portal = portal.clone();
                let text = text.clone();
                async move { input::type_text(&session, &portal, &text).await }
            })
            .await
        }

        async fn press_key(&self, chord: &KeyChord) -> Result<()> {
            let portal = self.portal_input.clone();
            let chord = chord.clone();
            self.retry_on_session_error(|session: &LinuxSession| {
                let session = session.clone();
                let portal = portal.clone();
                let chord = chord.clone();
                async move { input::press_key(&session, &portal, &chord).await }
            })
            .await
        }
    }

    #[async_trait]
    impl AppLauncher for LinuxPlatformBackend {
        async fn list_apps(&self) -> Result<Vec<AppInfo>> {
            let session = self.current_session();
            Ok(launcher::list_installed_apps_with_status(&session).await)
        }

        async fn launch_app(&self, app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
            let session = self.current_session();
            launcher::launch_allowlisted_app(&session, app_id, timeout_ms).await
        }
    }

    #[async_trait]
    impl ClipboardProvider for LinuxPlatformBackend {
        async fn read(&self, max_bytes: usize) -> Result<ClipboardContent> {
            let session = self.current_session();
            let x11_display = session.x11_display.clone();
            tokio::task::spawn_blocking(move || {
                if clipboard::clipboard_has_concealed_marker(x11_display.as_deref()) {
                    return Ok(ClipboardContent::Concealed);
                }
                clipboard::read_clipboard(max_bytes)
            })
            .await
            .map_err(|e| shellmind_core::VisionError::Internal(format!("clipboard join: {e}")))?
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
            let session = self.current_session();
            PlatformCapabilities {
                os: "linux".into(),
                display_server: session.display_server_label(),
                zero_copy_capture: false,
                occluded_window_capture: false,
                background_a11y_invoke: session.dbus_address.is_some(),
                native_ocr: false,
                native_ocr_languages: vec![],
                unicode_input: session.dbus_address.is_some() || session.x11_display.is_some(),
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
            let session = self.current_session();

            checks.push(DoctorCheck {
                name: "display_session".into(),
                status: if session.wayland_display.is_some() || session.x11_display.is_some() {
                    CheckStatus::Ok
                } else {
                    all_ok = false;
                    CheckStatus::Warn
                },
                detail: format!(
                    "{} (uid={}, dbus={})",
                    session.display_server_label(),
                    session.uid,
                    session.dbus_address.as_deref().unwrap_or("none")
                ),
                remediation: None,
            });

            match monitors::list_monitors(&session).await {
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

            match a11y::connect_a11y_bus(&session).await {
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
