use std::path::Path;
use std::time::Duration;

use shellmind_core::{IdSpace, LogicalPoint, LogicalRect, Result, VisionError, WindowInfo};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as XProtoExt, EventMask,
    Window as XWindow,
};

use crate::a11y::{focus_atspi_window, list_windows_atspi};
use crate::session::LinuxSession;

const GNOME_WM_DEST: &str = "dev.avifenesh.ComputerUseLinux.WindowControl";
const GNOME_WM_PATH: &str = "/dev/avifenesh/ComputerUseLinux/WindowControl";

/// Multi-compositor window enumeration:
/// 1. GNOME Shell WindowControl D-Bus (exact compositor Meta.Window IDs on GNOME Wayland)
/// 2. Hyprland IPC (`j/clients`)
/// 3. Sway IPC (`i3-ipc` `GET_TREE`)
/// 4. X11 EWMH (`_NET_CLIENT_LIST`)
/// 5. AT-SPI2 top-level window fallback (works natively on any Wayland/X11 DE without extensions)
pub async fn list_windows(session: &LinuxSession) -> Result<Vec<WindowInfo>> {
    if let Ok(wins) = list_windows_gnome_ext(session).await
        && !wins.is_empty()
    {
        return Ok(wins);
    }

    if let Some(sock) = &session.hyprland_socket
        && let Ok(wins) = list_windows_hyprland(sock).await
        && !wins.is_empty()
    {
        return Ok(wins);
    }

    if let Some(sock) = &session.sway_socket
        && let Ok(wins) = list_windows_sway(sock).await
        && !wins.is_empty()
    {
        return Ok(wins);
    }

    // On Wayland without a compositor WM adapter (e.g., GNOME without WindowControl extension, KDE),
    // query AT-SPI2 FIRST so a single XWayland app never hides native Wayland windows, then merge
    // any XWayland windows not already represented.
    if session.wayland_display.is_some() {
        let mut atspi_wins = list_windows_atspi(session).await.unwrap_or_default();
        if let Some(display) = session.x11_display.clone() {
            let x11_res = tokio::task::spawn_blocking(move || list_windows_x11(&display))
                .await
                .map_err(|e| VisionError::Internal(format!("X11 window list failed: {e}")))?;
            if let Ok(x11_wins) = x11_res {
                for xw in x11_wins {
                    let already_present = atspi_wins.iter().any(|aw| {
                        (xw.pid > 0 && aw.pid == xw.pid && aw.title == xw.title)
                            || (!xw.title.is_empty() && aw.title == xw.title)
                    });
                    if !already_present {
                        atspi_wins.push(xw);
                    }
                }
            }
        }
        if !atspi_wins.is_empty() {
            return Ok(atspi_wins);
        }
    }

    if let Some(display) = session.x11_display.clone() {
        let x11_res = tokio::task::spawn_blocking(move || list_windows_x11(&display))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 window list failed: {e}")))?;
        if let Ok(wins) = x11_res
            && !wins.is_empty()
        {
            return Ok(wins);
        }
    }

    list_windows_atspi(session).await
}

pub async fn focused_window(session: &LinuxSession) -> Result<Option<WindowInfo>> {
    let wins = list_windows(session).await?;
    Ok(wins.into_iter().find(|w| w.focused))
}

/// Validates that `window_id` is a strict Hyprland hex window address (`0x[0-9a-fA-F]+`),
/// rejecting `x11:`-prefixed IDs, whitespace, commas, and IPC dispatcher injection tokens.
fn parse_hyprland_address(window_id: &str) -> Option<&str> {
    let hex = window_id.strip_prefix("0x")?;
    if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(window_id)
    } else {
        None
    }
}

pub async fn activate_window(session: &LinuxSession, window_id: &str) -> Result<()> {
    if let Some(gid) = parse_gnome_id(window_id) {
        return gnome_ext_activate(session, gid).await;
    }
    if let Some(con_id) = parse_sway_id(window_id)
        && let Some(sock) = &session.sway_socket
    {
        let cmd = format!("[con_id={con_id}] focus");
        return sway_run_command(sock, &cmd).await;
    }
    if window_id.starts_with("atspi://") {
        return focus_atspi_window(session, window_id).await;
    }
    // Check Hyprland BEFORE bare `0x...` XID parsing so Hyprland window addresses are not
    // misrouted to XWayland X11 ClientMessages.
    if let Some(addr) = parse_hyprland_address(window_id)
        && let Some(sock) = &session.hyprland_socket
    {
        let cmd = format!("dispatch focuswindow address:{addr}");
        return hyprland_dispatch(sock, &cmd).await;
    }
    if let Some(xid) = parse_xid(window_id)
        && let Some(display) = session.x11_display.clone()
    {
        return tokio::task::spawn_blocking(move || activate_window_x11(&display, xid))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 activate failed: {e}")))?;
    }
    Err(VisionError::UnsupportedCapability(format!(
        "activate_window not supported for window_id '{window_id}' on {}",
        session.compositor.as_str()
    )))
}

pub async fn move_window(session: &LinuxSession, window_id: &str, x: f64, y: f64) -> Result<()> {
    LogicalPoint::new(x, y).validate()?;
    if let Some(gid) = parse_gnome_id(window_id) {
        return gnome_ext_move(session, gid, x.round() as i32, y.round() as i32).await;
    }
    if let Some(con_id) = parse_sway_id(window_id)
        && let Some(sock) = &session.sway_socket
    {
        let cmd = format!(
            "[con_id={con_id}] move position {} px {} px",
            x.round() as i32,
            y.round() as i32
        );
        return sway_run_command(sock, &cmd).await;
    }
    if let Some(addr) = parse_hyprland_address(window_id)
        && let Some(sock) = &session.hyprland_socket
    {
        let cmd = format!(
            "dispatch movewindowpixel exact {} {},address:{addr}",
            x.round() as i32,
            y.round() as i32
        );
        return hyprland_dispatch(sock, &cmd).await;
    }
    if let Some(xid) = parse_xid(window_id)
        && let Some(display) = session.x11_display.clone()
    {
        return tokio::task::spawn_blocking(move || {
            configure_window_x11(
                &display,
                xid,
                Some((x.round() as i32, y.round() as i32)),
                None,
            )
        })
        .await
        .map_err(|e| VisionError::Internal(format!("X11 move failed: {e}")))?;
    }
    Err(VisionError::UnsupportedCapability(format!(
        "move_window not supported for window_id '{window_id}' on {}",
        session.compositor.as_str()
    )))
}

pub async fn resize_window(
    session: &LinuxSession,
    window_id: &str,
    width: f64,
    height: f64,
) -> Result<()> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(VisionError::InvalidCoordinates(
            "width and height must be positive finite numbers".into(),
        ));
    }
    if let Some(gid) = parse_gnome_id(window_id) {
        return gnome_ext_resize(session, gid, width.round() as i32, height.round() as i32).await;
    }
    if let Some(con_id) = parse_sway_id(window_id)
        && let Some(sock) = &session.sway_socket
    {
        let cmd = format!(
            "[con_id={con_id}] resize set width {} px height {} px",
            width.round() as i32,
            height.round() as i32
        );
        return sway_run_command(sock, &cmd).await;
    }
    if let Some(addr) = parse_hyprland_address(window_id)
        && let Some(sock) = &session.hyprland_socket
    {
        let cmd = format!(
            "dispatch resizewindowpixel exact {} {},address:{addr}",
            width.round() as i32,
            height.round() as i32
        );
        return hyprland_dispatch(sock, &cmd).await;
    }
    if let Some(xid) = parse_xid(window_id)
        && let Some(display) = session.x11_display.clone()
    {
        return tokio::task::spawn_blocking(move || {
            configure_window_x11(
                &display,
                xid,
                None,
                Some((width.round() as u32, height.round() as u32)),
            )
        })
        .await
        .map_err(|e| VisionError::Internal(format!("X11 resize failed: {e}")))?;
    }
    Err(VisionError::UnsupportedCapability(format!(
        "resize_window not supported for window_id '{window_id}' on {}",
        session.compositor.as_str()
    )))
}

pub async fn close_window(session: &LinuxSession, window_id: &str) -> Result<()> {
    if let Some(gid) = parse_gnome_id(window_id) {
        return gnome_ext_close(session, gid).await;
    }
    if let Some(con_id) = parse_sway_id(window_id)
        && let Some(sock) = &session.sway_socket
    {
        let cmd = format!("[con_id={con_id}] kill");
        return sway_run_command(sock, &cmd).await;
    }
    if let Some(addr) = parse_hyprland_address(window_id)
        && let Some(sock) = &session.hyprland_socket
    {
        let cmd = format!("dispatch closewindow address:{addr}");
        return hyprland_dispatch(sock, &cmd).await;
    }
    if let Some(xid) = parse_xid(window_id)
        && let Some(display) = session.x11_display.clone()
    {
        return tokio::task::spawn_blocking(move || close_window_x11(&display, xid))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 close failed: {e}")))?;
    }
    Err(VisionError::UnsupportedCapability(format!(
        "close_window not supported for window_id '{window_id}' on {}",
        session.compositor.as_str()
    )))
}

fn parse_gnome_id(window_id: &str) -> Option<u64> {
    window_id.strip_prefix("gnome:")?.parse::<u64>().ok()
}

fn parse_sway_id(window_id: &str) -> Option<i64> {
    window_id.strip_prefix("sway:")?.parse::<i64>().ok()
}

fn parse_xid(window_id: &str) -> Option<XWindow> {
    let raw = window_id.strip_prefix("x11:").unwrap_or(window_id);
    if let Some(hex) = raw.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).ok()
    } else {
        raw.parse::<u32>().ok()
    }
}

async fn list_windows_gnome_ext(session: &LinuxSession) -> Result<Vec<WindowInfo>> {
    let conn = session.session_dbus().await?;
    let reply = tokio::time::timeout(
        Duration::from_millis(600),
        conn.call_method(
            Some(GNOME_WM_DEST),
            GNOME_WM_PATH,
            Some(GNOME_WM_DEST),
            "ListWindows",
            &(),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("GNOME WindowControl ListWindows timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("GNOME WindowControl unavailable: {e}")))?;

    let raw: String = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("GNOME WindowControl decode: {e}")))?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| VisionError::Internal(format!("GNOME WindowControl JSON: {e}")))?;

    let arr = val
        .as_array()
        .or_else(|| val.get("windows").and_then(serde_json::Value::as_array))
        .ok_or_else(|| VisionError::Internal("GNOME WindowControl returned non-array".into()))?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = item["window_id"].as_u64().or_else(|| item["id"].as_u64()) else {
            continue;
        };
        let pid = item["pid"].as_u64().unwrap_or(0) as u32;
        let app_id = item["app_id"]
            .as_str()
            .or_else(|| item["wm_class"].as_str())
            .unwrap_or("unknown")
            .to_string();
        let title = item["title"].as_str().unwrap_or("").to_string();
        let focused = item["focused"].as_bool().unwrap_or(false);
        let minimized = item["minimized"].as_bool().unwrap_or(false);
        let rect = item
            .get("bounds")
            .or_else(|| item.get("frame_rect"))
            .unwrap_or(item);
        let x = rect["x"].as_f64().unwrap_or(0.0);
        let y = rect["y"].as_f64().unwrap_or(0.0);
        let w = rect["width"].as_f64().unwrap_or(0.0);
        let h = rect["height"].as_f64().unwrap_or(0.0);

        out.push(WindowInfo {
            window_id: format!("gnome:{id}"),
            id_space: IdSpace::NativeWm,
            pid,
            app_id,
            title,
            focused,
            minimized,
            monitor_id: item["monitor"].as_i64().map(|m| m.to_string()),
            bounds: LogicalRect::new(x, y, w, h),
        });
    }
    Ok(out)
}

async fn gnome_ext_activate(session: &LinuxSession, id: u64) -> Result<()> {
    let conn = session.session_dbus().await?;
    let reply = tokio::time::timeout(
        Duration::from_millis(1200),
        conn.call_method(
            Some(GNOME_WM_DEST),
            GNOME_WM_PATH,
            Some(GNOME_WM_DEST),
            "ActivateWindow",
            &(id,),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("GNOME ActivateWindow timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("GNOME ActivateWindow error: {e}")))?;

    let (ok, msg): (bool, String) = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("GNOME ActivateWindow decode: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(VisionError::WindowNotFound(msg))
    }
}

async fn gnome_ext_move(session: &LinuxSession, id: u64, x: i32, y: i32) -> Result<()> {
    let conn = session.session_dbus().await?;
    let reply = tokio::time::timeout(
        Duration::from_millis(1200),
        conn.call_method(
            Some(GNOME_WM_DEST),
            GNOME_WM_PATH,
            Some(GNOME_WM_DEST),
            "MoveWindow",
            &(id, x, y),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("GNOME MoveWindow timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("GNOME MoveWindow error: {e}")))?;

    let (ok, msg): (bool, String) = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("GNOME MoveWindow decode: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(VisionError::Internal(msg))
    }
}

async fn gnome_ext_resize(session: &LinuxSession, id: u64, w: i32, h: i32) -> Result<()> {
    let conn = session.session_dbus().await?;
    let reply = tokio::time::timeout(
        Duration::from_millis(1200),
        conn.call_method(
            Some(GNOME_WM_DEST),
            GNOME_WM_PATH,
            Some(GNOME_WM_DEST),
            "ResizeWindow",
            &(id, w, h),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("GNOME ResizeWindow timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("GNOME ResizeWindow error: {e}")))?;

    let (ok, msg): (bool, String) = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("GNOME ResizeWindow decode: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(VisionError::Internal(msg))
    }
}

async fn gnome_ext_close(session: &LinuxSession, id: u64) -> Result<()> {
    let conn = session.session_dbus().await?;
    let reply = tokio::time::timeout(
        Duration::from_millis(1200),
        conn.call_method(
            Some(GNOME_WM_DEST),
            GNOME_WM_PATH,
            Some(GNOME_WM_DEST),
            "CloseWindow",
            &(id,),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("GNOME CloseWindow timed out".into()))?
    .map_err(|e| {
        VisionError::UnsupportedCapability(format!("GNOME CloseWindow unavailable: {e}"))
    })?;

    let (ok, msg): (bool, String) = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("GNOME CloseWindow decode: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(VisionError::Internal(msg))
    }
}

/// Pure-Rust `i3-ipc` binary framing for Sway (`b"i3-ipc"` + u32 LE payload len + u32 LE type)
/// wrapped in a 3-second IPC timeout so a hung compositor socket never blocks daemon workers.
pub async fn sway_ipc_request(socket_path: &Path, msg_type: u32, payload: &str) -> Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
        let bytes = payload.as_bytes();
        let mut frame = Vec::with_capacity(14 + bytes.len());
        frame.extend_from_slice(b"i3-ipc");
        frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        frame.extend_from_slice(&msg_type.to_le_bytes());
        frame.extend_from_slice(bytes);
        stream.write_all(&frame).await?;

        let mut hdr = [0_u8; 14];
        stream.read_exact(&mut hdr).await?;
        if &hdr[0..6] != b"i3-ipc" {
            return Err(VisionError::Internal(
                "invalid Sway IPC magic header".into(),
            ));
        }
        let resp_len = u32::from_le_bytes([hdr[6], hdr[7], hdr[8], hdr[9]]) as usize;
        if resp_len > 32 * 1024 * 1024 {
            return Err(VisionError::Internal(
                "Sway IPC response exceeded 32 MiB".into(),
            ));
        }
        let mut body = vec![0_u8; resp_len];
        stream.read_exact(&mut body).await?;
        String::from_utf8(body).map_err(|e| VisionError::Internal(format!("Sway IPC UTF-8: {e}")))
    })
    .await
    .map_err(|_| VisionError::Timeout("Sway IPC request timed out after 3s".into()))?
}

async fn sway_run_command(socket_path: &Path, cmd: &str) -> Result<()> {
    let raw = sway_ipc_request(socket_path, 0, cmd).await?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| VisionError::Internal(format!("Sway command JSON error: {e}")))?;
    let ok = val
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v["success"].as_bool())
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(VisionError::Internal(format!(
            "Sway command '{cmd}' failed: {raw}"
        )))
    }
}

async fn list_windows_sway(socket_path: &Path) -> Result<Vec<WindowInfo>> {
    let raw = sway_ipc_request(socket_path, 4, "").await?; // IPC_GET_TREE = 4
    let root: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| VisionError::Internal(format!("Sway tree JSON error: {e}")))?;
    let mut out = Vec::new();
    collect_sway_windows(&root, &mut out);
    Ok(out)
}

fn collect_sway_windows(node: &serde_json::Value, out: &mut Vec<WindowInfo>) {
    let node_type = node["type"].as_str().unwrap_or("");
    let has_pid = node["pid"].as_u64().is_some_and(|p| p > 0);
    if (node_type == "con" || node_type == "floating_con") && has_pid {
        let id = node["id"].as_i64().unwrap_or(0);
        let pid = node["pid"].as_u64().unwrap_or(0) as u32;
        let app_id = node["app_id"]
            .as_str()
            .or_else(|| node["window_properties"]["class"].as_str())
            .unwrap_or("unknown")
            .to_string();
        let title = node["name"].as_str().unwrap_or("").to_string();
        let focused = node["focused"].as_bool().unwrap_or(false);
        let visible = node["visible"].as_bool().unwrap_or(true);
        let rect = &node["rect"];
        let bounds = LogicalRect::new(
            rect["x"].as_f64().unwrap_or(0.0),
            rect["y"].as_f64().unwrap_or(0.0),
            rect["width"].as_f64().unwrap_or(0.0),
            rect["height"].as_f64().unwrap_or(0.0),
        );
        out.push(WindowInfo {
            window_id: format!("sway:{id}"),
            id_space: IdSpace::NativeWm,
            pid,
            app_id,
            title,
            focused,
            minimized: !visible,
            monitor_id: None,
            bounds,
        });
    }
    if let Some(nodes) = node["nodes"].as_array() {
        for child in nodes {
            collect_sway_windows(child, out);
        }
    }
    if let Some(floating) = node["floating_nodes"].as_array() {
        for child in floating {
            collect_sway_windows(child, out);
        }
    }
}

async fn list_windows_hyprland(socket_path: &Path) -> Result<Vec<WindowInfo>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let raw = tokio::time::timeout(Duration::from_secs(3), async {
        let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
        stream.write_all(b"j/clients").await?;
        let mut buf = String::new();
        stream.read_to_string(&mut buf).await?;
        Ok::<String, std::io::Error>(buf)
    })
    .await
    .map_err(|_| VisionError::Timeout("Hyprland IPC j/clients timed out after 3s".into()))??;

    let items: Vec<serde_json::Value> = serde_json::from_str(&raw)
        .map_err(|e| VisionError::Internal(format!("Hyprland clients JSON error: {e}")))?;

    let mut out = Vec::new();
    for item in items {
        let addr = item["address"].as_str().unwrap_or("").to_string();
        let title = item["title"].as_str().unwrap_or("").to_string();
        let class = item["class"].as_str().unwrap_or("unknown").to_string();
        let pid = item["pid"].as_u64().unwrap_or(0) as u32;
        let x = item["at"][0].as_f64().unwrap_or(0.0);
        let y = item["at"][1].as_f64().unwrap_or(0.0);
        let w = item["size"][0].as_f64().unwrap_or(0.0);
        let h = item["size"][1].as_f64().unwrap_or(0.0);
        let focused = item["focusHistoryID"].as_i64() == Some(0);
        let hidden = item["hidden"].as_bool().unwrap_or(false);

        out.push(WindowInfo {
            window_id: addr,
            id_space: IdSpace::NativeWm,
            pid,
            app_id: class,
            title,
            focused,
            minimized: hidden,
            monitor_id: item["monitor"].as_i64().map(|m| m.to_string()),
            bounds: LogicalRect::new(x, y, w, h),
        });
    }
    Ok(out)
}

async fn hyprland_dispatch(socket_path: &Path, command: &str) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let resp = tokio::time::timeout(Duration::from_secs(3), async {
        let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
        stream.write_all(command.as_bytes()).await?;
        let mut buf = String::new();
        stream.read_to_string(&mut buf).await?;
        Ok::<String, std::io::Error>(buf)
    })
    .await
    .map_err(|_| {
        VisionError::Timeout(format!("Hyprland dispatch '{command}' timed out after 3s"))
    })??;
    if resp.trim() == "ok" {
        Ok(())
    } else {
        Err(VisionError::Internal(format!(
            "Hyprland dispatch '{command}' failed: {}",
            resp.trim()
        )))
    }
}

fn list_windows_x11(display: &str) -> Result<Vec<WindowInfo>> {
    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect({display}) failed: {e}")))?;
    let root = conn.setup().roots[screen_num].root;

    let net_client_list = intern(&conn, b"_NET_CLIENT_LIST")?;
    let net_active = intern(&conn, b"_NET_ACTIVE_WINDOW")?;
    let net_wm_name = intern(&conn, b"_NET_WM_NAME")?;
    let utf8_string = intern(&conn, b"UTF8_STRING")?;
    let net_wm_pid = intern(&conn, b"_NET_WM_PID")?;
    let net_wm_state = intern(&conn, b"_NET_WM_STATE")?;
    let net_wm_state_hidden = intern(&conn, b"_NET_WM_STATE_HIDDEN")?;

    let active_xid = conn
        .get_property(false, root, net_active, AtomEnum::WINDOW, 0, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32()?.next())
        .unwrap_or(0);

    let list_reply = conn
        .get_property(false, root, net_client_list, AtomEnum::WINDOW, 0, 1024)
        .map_err(|e| VisionError::Internal(format!("X11 _NET_CLIENT_LIST error: {e}")))?
        .reply()
        .map_err(|e| VisionError::Internal(format!("X11 _NET_CLIENT_LIST reply: {e}")))?;

    let xids: Vec<XWindow> = list_reply
        .value32()
        .map(Iterator::collect)
        .unwrap_or_default();

    let mut out = Vec::new();
    for xid in xids {
        let title = conn
            .get_property(false, xid, net_wm_name, utf8_string, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
            .filter(|r| !r.value.is_empty())
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .or_else(|| {
                conn.get_property(false, xid, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            })
            .unwrap_or_default();

        let app_id = conn
            .get_property(false, xid, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 128)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or_else(
                || "unknown".into(),
                |r| {
                    let parts: Vec<&str> = r
                        .value
                        .split(|&b| b == 0)
                        .filter(|s| !s.is_empty())
                        .filter_map(|s| std::str::from_utf8(s).ok())
                        .collect();
                    parts.last().copied().unwrap_or("unknown").to_string()
                },
            );

        let pid = conn
            .get_property(false, xid, net_wm_pid, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32()?.next())
            .unwrap_or(0);

        let geom = conn.get_geometry(xid).ok().and_then(|c| c.reply().ok());
        let trans = conn
            .translate_coordinates(xid, root, 0, 0)
            .ok()
            .and_then(|c| c.reply().ok());

        let bounds = match (geom, trans) {
            (Some(g), Some(t)) => LogicalRect::new(
                f64::from(t.dst_x),
                f64::from(t.dst_y),
                f64::from(g.width),
                f64::from(g.height),
            ),
            (Some(g), None) => LogicalRect::new(
                f64::from(g.x),
                f64::from(g.y),
                f64::from(g.width),
                f64::from(g.height),
            ),
            _ => LogicalRect::new(0.0, 0.0, 0.0, 0.0),
        };

        let minimized = conn
            .get_property(false, xid, net_wm_state, AtomEnum::ATOM, 0, 32)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| {
                r.value32()
                    .map(|mut atoms| atoms.any(|a| a == net_wm_state_hidden))
            })
            .unwrap_or(false);

        out.push(WindowInfo {
            window_id: format!("x11:0x{xid:x}"),
            id_space: IdSpace::NativeWm,
            pid,
            app_id,
            title,
            focused: xid == active_xid,
            minimized,
            monitor_id: None,
            bounds,
        });
    }

    Ok(out)
}

fn activate_window_x11(display: &str, xid: XWindow) -> Result<()> {
    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
    let root = conn.setup().roots[screen_num].root;
    let net_active = intern(&conn, b"_NET_ACTIVE_WINDOW")?;
    let ev = ClientMessageEvent::new(32, xid, net_active, [1, 0, 0, 0, 0]);
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    )
    .map_err(|e| VisionError::Internal(format!("X11 send_event failed: {e}")))?;
    conn.flush()
        .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
    Ok(())
}

fn configure_window_x11(
    display: &str,
    xid: XWindow,
    pos: Option<(i32, i32)>,
    size: Option<(u32, u32)>,
) -> Result<()> {
    let (conn, _) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
    let mut aux = ConfigureWindowAux::new();
    if let Some((x, y)) = pos {
        aux = aux.x(x).y(y);
    }
    if let Some((w, h)) = size {
        aux = aux.width(w).height(h);
    }
    conn.configure_window(xid, &aux)
        .map_err(|e| VisionError::Internal(format!("X11 configure_window failed: {e}")))?;
    conn.flush()
        .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
    Ok(())
}

fn close_window_x11(display: &str, xid: XWindow) -> Result<()> {
    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
    let root = conn.setup().roots[screen_num].root;
    let net_close = intern(&conn, b"_NET_CLOSE_WINDOW")?;
    let ev = ClientMessageEvent::new(32, xid, net_close, [0, 1, 0, 0, 0]);
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    )
    .map_err(|e| VisionError::Internal(format!("X11 close_window failed: {e}")))?;
    conn.flush()
        .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
    Ok(())
}

fn intern<C: X11Connection>(conn: &C, name: &[u8]) -> Result<u32> {
    conn.intern_atom(false, name)
        .map_err(|e| VisionError::Internal(format!("X11 intern_atom failed: {e}")))?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| VisionError::Internal(format!("X11 intern_atom reply failed: {e}")))
}
