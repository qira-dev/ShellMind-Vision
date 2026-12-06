use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use shellmind_core::{Result, VisionError};
use zbus::Connection;

/// Detected Linux desktop compositor / display environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compositor {
    Gnome,
    KWin,
    Hyprland,
    Sway,
    X11,
    Headless,
}

impl Compositor {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gnome => "gnome-wayland",
            Self::KWin => "kde-kwin",
            Self::Hyprland => "hyprland",
            Self::Sway => "sway",
            Self::X11 => "x11",
            Self::Headless => "headless",
        }
    }
}

/// Discovered live Linux desktop session endpoints (works even when invoked from
/// non-login daemons where `DISPLAY`/`WAYLAND_DISPLAY`/`DBUS_SESSION_BUS_ADDRESS` are unset).
#[derive(Debug, Clone)]
pub struct LinuxSession {
    pub uid: u32,
    pub runtime_dir: PathBuf,
    pub dbus_address: Option<String>,
    pub wayland_display: Option<String>,
    pub x11_display: Option<String>,
    pub hyprland_socket: Option<PathBuf>,
    pub sway_socket: Option<PathBuf>,
    pub compositor: Compositor,
}

impl LinuxSession {
    pub fn discover() -> Self {
        let uid = fs::metadata("/proc/self").map_or(1000, |m| m.uid());

        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));

        let dbus_address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let bus = runtime_dir.join("bus");
                bus.exists().then(|| format!("unix:path={}", bus.display()))
            });

        let wayland_display = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| find_wayland_socket(&runtime_dir));

        let x11_display = std::env::var("DISPLAY")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(find_x11_display);

        let hyprland_socket = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|sig| runtime_dir.join("hypr").join(sig).join(".socket.sock"))
            .filter(|p| p.exists());

        let sway_socket = std::env::var_os("SWAYSOCK")
            .map(PathBuf::from)
            .filter(|p| p.exists());

        let compositor = detect_compositor(
            wayland_display.is_some(),
            x11_display.is_some(),
            hyprland_socket.is_some(),
            sway_socket.is_some(),
        );

        Self {
            uid,
            runtime_dir,
            dbus_address,
            wayland_display,
            x11_display,
            hyprland_socket,
            sway_socket,
            compositor,
        }
    }

    /// Opens an async `zbus::Connection` to the user's session D-Bus.
    pub async fn session_dbus(&self) -> Result<Connection> {
        if let Some(addr) = &self.dbus_address {
            let parsed: zbus::Address = addr.parse().map_err(|e| {
                VisionError::Internal(format!("invalid DBUS_SESSION_BUS_ADDRESS '{addr}': {e}"))
            })?;
            zbus::connection::Builder::address(parsed)
                .map_err(|e| VisionError::Internal(format!("D-Bus builder error: {e}")))?
                .build()
                .await
                .map_err(|e| {
                    VisionError::Internal(format!("failed connecting to session D-Bus: {e}"))
                })
        } else {
            Connection::session()
                .await
                .map_err(|e| VisionError::Internal(format!("no session D-Bus available: {e}")))
        }
    }

    /// Probes both `org.gnome.ScreenSaver` and `org.freedesktop.ScreenSaver` (`GetActive`)
    /// and returns `Err(ScreenLocked)` when the desktop session is locked.
    pub async fn ensure_unlocked(&self) -> Result<()> {
        let Ok(conn) = self.session_dbus().await else {
            return Ok(());
        };
        for (dest, path, iface) in [
            (
                "org.gnome.ScreenSaver",
                "/org/gnome/ScreenSaver",
                "org.gnome.ScreenSaver",
            ),
            (
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
            ),
        ] {
            let reply = tokio::time::timeout(
                std::time::Duration::from_millis(350),
                conn.call_method(Some(dest), path, Some(iface), "GetActive", &()),
            )
            .await;

            if let Ok(Ok(msg)) = reply
                && let Ok(active) = msg.body().deserialize::<bool>()
                && active
            {
                return Err(VisionError::ScreenLocked {
                    message: format!("Linux desktop session is locked ({dest} active)"),
                });
            }
        }
        Ok(())
    }

    pub fn display_server_label(&self) -> String {
        match (&self.wayland_display, &self.x11_display) {
            (Some(w), Some(x)) => {
                format!("{} (wayland={w}, xwayland={x})", self.compositor.as_str())
            }
            (Some(w), None) => format!("{} (wayland={w})", self.compositor.as_str()),
            (None, Some(x)) => format!("x11 ({x})"),
            (None, None) => "headless".into(),
        }
    }
}

fn find_wayland_socket(runtime_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(runtime_dir).ok()?;
    let mut candidates: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("wayland-")
                && !Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
            {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by_key(|name| {
        let num = name
            .strip_prefix("wayland-")
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        (num, name.clone())
    });
    candidates.into_iter().next()
}

fn find_x11_display() -> Option<String> {
    let entries = fs::read_dir("/tmp/.X11-unix").ok()?;
    let mut nums: Vec<u32> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_prefix('X')?.parse::<u32>().ok()
        })
        .collect();
    nums.sort_unstable();
    nums.first().map(|n| format!(":{n}"))
}

#[allow(clippy::fn_params_excessive_bools)]
fn detect_compositor(
    has_wayland: bool,
    has_x11: bool,
    has_hypr: bool,
    has_sway: bool,
) -> Compositor {
    if has_hypr {
        return Compositor::Hyprland;
    }
    if has_sway {
        return Compositor::Sway;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if desktop.contains("gnome") {
        return Compositor::Gnome;
    }
    if desktop.contains("kde") || desktop.contains("plasma") {
        return Compositor::KWin;
    }
    if desktop.contains("hyprland") {
        return Compositor::Hyprland;
    }
    if desktop.contains("sway") {
        return Compositor::Sway;
    }

    // Fallback: inspect live /proc/*/comm when env vars are stripped in background daemons.
    if let Ok(proc_dir) = fs::read_dir("/proc") {
        for entry in proc_dir.flatten() {
            let comm_path = entry.path().join("comm");
            if let Ok(comm) = fs::read_to_string(comm_path) {
                let c = comm.trim();
                match c {
                    "gnome-shell" => return Compositor::Gnome,
                    "kwin_wayland" => return Compositor::KWin,
                    "Hyprland" => return Compositor::Hyprland,
                    "sway" => return Compositor::Sway,
                    _ => {}
                }
            }
        }
    }

    if has_x11 && !has_wayland {
        Compositor::X11
    } else if has_wayland {
        Compositor::Gnome
    } else {
        Compositor::Headless
    }
}
