use std::collections::HashMap;

use shellmind_core::{LogicalRect, MonitorInfo, Result, VisionError};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::randr::ConnectionExt as RandrExt;
use zbus::zvariant::OwnedValue;

use crate::session::LinuxSession;

/// Discovers connected monitors across GNOME Mutter D-Bus (`GetCurrentState`),
/// Hyprland IPC (`j/monitors`), and X11 RandR (`get_monitors`), preserving exact
/// logical bounds, physical pixels, and fractional DPI scale.
pub async fn list_monitors(session: &LinuxSession) -> Result<Vec<MonitorInfo>> {
    // 1. GNOME Mutter DisplayConfig D-Bus (most accurate on GNOME Wayland including fractional scaling).
    if let Ok(monitors) = list_monitors_mutter(session).await
        && !monitors.is_empty()
    {
        return Ok(monitors);
    }

    // 2. Hyprland IPC
    if let Some(sock) = &session.hyprland_socket
        && let Ok(monitors) = list_monitors_hyprland(sock).await
        && !monitors.is_empty()
    {
        return Ok(monitors);
    }

    // 3. Sway IPC (GET_OUTPUTS)
    if let Some(sock) = &session.sway_socket
        && let Ok(monitors) = list_monitors_sway(sock).await
        && !monitors.is_empty()
    {
        return Ok(monitors);
    }

    // 4. X11 RandR (pure-Rust x11rb — works on X11 and XWayland)
    if let Some(display) = session.x11_display.clone() {
        let res = tokio::task::spawn_blocking(move || list_monitors_x11(&display))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 RandR task failed: {e}")))?;
        if let Ok(monitors) = res
            && !monitors.is_empty()
        {
            return Ok(monitors);
        }
    }

    Err(VisionError::UnsupportedCapability(
        "no display server reachable to enumerate monitors (headless Linux session)".into(),
    ))
}

type MutterMonitorSpec = (String, String, String, String);
type MutterMode = (
    String,
    i32,
    i32,
    f64,
    f64,
    Vec<f64>,
    HashMap<String, OwnedValue>,
);
type MutterMonitor = (
    MutterMonitorSpec,
    Vec<MutterMode>,
    HashMap<String, OwnedValue>,
);
type MutterLogicalMonitor = (
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<MutterMonitorSpec>,
    HashMap<String, OwnedValue>,
);
type MutterState = (
    u32,
    Vec<MutterMonitor>,
    Vec<MutterLogicalMonitor>,
    HashMap<String, OwnedValue>,
);

async fn list_monitors_mutter(session: &LinuxSession) -> Result<Vec<MonitorInfo>> {
    let conn = session.session_dbus().await?;
    let reply = tokio::time::timeout(
        std::time::Duration::from_millis(800),
        conn.call_method(
            Some("org.gnome.Mutter.DisplayConfig"),
            "/org/gnome/Mutter/DisplayConfig",
            Some("org.gnome.Mutter.DisplayConfig"),
            "GetCurrentState",
            &(),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("Mutter DisplayConfig timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("Mutter DisplayConfig error: {e}")))?;

    let (_serial, physical_monitors, logical_monitors, _props): MutterState = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("Mutter DisplayConfig decode failed: {e}")))?;

    // Map connector name -> active physical mode (width, height)
    let mut phys_dims: HashMap<String, (u32, u32)> = HashMap::new();
    for (spec, modes, _mprops) in physical_monitors {
        let connector = spec.0;
        for mode in modes {
            let is_current = mode
                .6
                .get("is-current")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            if is_current {
                phys_dims.insert(
                    connector.clone(),
                    (mode.1.max(1) as u32, mode.2.max(1) as u32),
                );
                break;
            }
        }
    }

    let mut out = Vec::new();
    for (idx, (x, y, scale, transform, primary, specs, _lprops)) in
        logical_monitors.into_iter().enumerate()
    {
        let connector = specs
            .first()
            .map_or_else(|| format!("monitor-{idx}"), |s| s.0.clone());
        let name = specs.first().map_or_else(
            || connector.clone(),
            |s| {
                if s.2.is_empty() {
                    s.0.clone()
                } else {
                    format!("{} ({})", s.0, s.2)
                }
            },
        );

        let (unrot_w, unrot_h) = phys_dims.get(&connector).copied().unwrap_or((1920, 1080));
        // Mutter transform values 1 (90°), 3 (270°), 5 (flipped-90°), 7 (flipped-270°) swap width & height.
        let (pw, ph) = if matches!(transform, 1 | 3 | 5 | 7) {
            (unrot_h, unrot_w)
        } else {
            (unrot_w, unrot_h)
        };
        let dpi = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let lw = f64::from(pw) / dpi;
        let lh = f64::from(ph) / dpi;

        out.push(MonitorInfo {
            id: connector,
            name,
            primary,
            logical_bounds: LogicalRect::new(f64::from(x), f64::from(y), lw, lh),
            physical_width: pw,
            physical_height: ph,
            dpi_scale: dpi,
        });
    }

    Ok(out)
}

async fn list_monitors_hyprland(socket_path: &std::path::Path) -> Result<Vec<MonitorInfo>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let raw = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
        stream.write_all(b"j/monitors").await?;
        let mut buf = String::new();
        stream.read_to_string(&mut buf).await?;
        Ok::<String, std::io::Error>(buf)
    })
    .await
    .map_err(|_| VisionError::Timeout("Hyprland IPC j/monitors timed out after 3s".into()))??;

    let items: Vec<serde_json::Value> = serde_json::from_str(&raw)
        .map_err(|e| VisionError::Internal(format!("Hyprland monitors JSON error: {e}")))?;

    let mut out = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let name = item["name"].as_str().unwrap_or("hypr-mon").to_string();
        let x = item["x"].as_f64().unwrap_or(0.0);
        let y = item["y"].as_f64().unwrap_or(0.0);
        let unrot_w = item["width"].as_u64().unwrap_or(1920) as u32;
        let unrot_h = item["height"].as_u64().unwrap_or(1080) as u32;
        let transform = item["transform"].as_u64().unwrap_or(0);
        let (pw, ph) = if matches!(transform, 1 | 3 | 5 | 7) {
            (unrot_h, unrot_w)
        } else {
            (unrot_w, unrot_h)
        };
        let scale = item["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
        let focused = item["focused"].as_bool().unwrap_or(idx == 0);

        out.push(MonitorInfo {
            id: name.clone(),
            name,
            primary: focused,
            logical_bounds: LogicalRect::new(x, y, f64::from(pw) / scale, f64::from(ph) / scale),
            physical_width: pw,
            physical_height: ph,
            dpi_scale: scale,
        });
    }
    Ok(out)
}

async fn list_monitors_sway(socket_path: &std::path::Path) -> Result<Vec<MonitorInfo>> {
    let raw = crate::wm::sway_ipc_request(socket_path, 3, "").await?; // IPC_GET_OUTPUTS = 3
    let items: Vec<serde_json::Value> = serde_json::from_str(&raw)
        .map_err(|e| VisionError::Internal(format!("Sway outputs JSON error: {e}")))?;

    let mut out = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        if !item["active"].as_bool().unwrap_or(true) {
            continue;
        }
        let name = item["name"].as_str().unwrap_or("sway-out").to_string();
        let rect = &item["rect"];
        let x = rect["x"].as_f64().unwrap_or(0.0);
        let y = rect["y"].as_f64().unwrap_or(0.0);
        let lw = rect["width"].as_f64().unwrap_or(1920.0).max(1.0);
        let lh = rect["height"].as_f64().unwrap_or(1080.0).max(1.0);
        let scale = item["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
        let pw = item["current_mode"]["width"]
            .as_u64()
            .map_or((lw * scale).round() as u32, |v| v as u32);
        let ph = item["current_mode"]["height"]
            .as_u64()
            .map_or((lh * scale).round() as u32, |v| v as u32);
        let primary = item["focused"].as_bool().unwrap_or(idx == 0);

        out.push(MonitorInfo {
            id: name.clone(),
            name,
            primary,
            logical_bounds: LogicalRect::new(x, y, lw, lh),
            physical_width: pw.max(1),
            physical_height: ph.max(1),
            dpi_scale: scale,
        });
    }
    Ok(out)
}

fn list_monitors_x11(display: &str) -> Result<Vec<MonitorInfo>> {
    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect({display}) failed: {e}")))?;
    let screen = &conn.setup().roots[screen_num];
    let reply = conn
        .randr_get_monitors(screen.root, true)
        .map_err(|e| VisionError::Internal(format!("RandR request failed: {e}")))?
        .reply()
        .map_err(|e| VisionError::Internal(format!("RandR reply failed: {e}")))?;

    let mut out = Vec::new();
    for (idx, m) in reply.monitors.into_iter().enumerate() {
        let id = format!("x11-mon-{idx}");
        let pw = u32::from(m.width).max(1);
        let ph = u32::from(m.height).max(1);
        out.push(MonitorInfo {
            id: id.clone(),
            name: id,
            primary: m.primary || idx == 0,
            logical_bounds: LogicalRect::new(
                f64::from(m.x),
                f64::from(m.y),
                f64::from(pw),
                f64::from(ph),
            ),
            physical_width: pw,
            physical_height: ph,
            dpi_scale: 1.0,
        });
    }
    Ok(out)
}
