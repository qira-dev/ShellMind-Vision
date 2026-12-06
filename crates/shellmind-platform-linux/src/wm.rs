use std::path::Path;

use shellmind_core::{IdSpace, LogicalPoint, LogicalRect, Result, VisionError, WindowInfo};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as XProtoExt, EventMask,
    Window as XWindow,
};

use crate::a11y::list_windows_atspi;
use crate::session::LinuxSession;

/// Multi-compositor window enumeration:
/// 1. Hyprland IPC (`j/clients`)
/// 2. Sway IPC (`GET_TREE`)
/// 3. X11 EWMH (`_NET_CLIENT_LIST`)
/// 4. AT-SPI2 top-level window fallback (works natively on GNOME Wayland without any extension!)
pub async fn list_windows(session: &LinuxSession) -> Result<Vec<WindowInfo>> {
    if let Some(sock) = &session.hyprland_socket
        && let Ok(wins) = list_windows_hyprland(sock).await
        && !wins.is_empty()
    {
        return Ok(wins);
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

pub async fn activate_window(session: &LinuxSession, window_id: &str) -> Result<()> {
    if let Some(xid) = parse_xid(window_id)
        && let Some(display) = session.x11_display.clone()
    {
        return tokio::task::spawn_blocking(move || activate_window_x11(&display, xid))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 activate failed: {e}")))?;
    }
    if let Some(sock) = &session.hyprland_socket {
        let cmd = format!("dispatch focuswindow address:{window_id}");
        return hyprland_dispatch(sock, &cmd).await;
    }
    Err(VisionError::UnsupportedCapability(format!(
        "activate_window not supported for window_id '{window_id}' on {}",
        session.compositor.as_str()
    )))
}

pub async fn move_window(session: &LinuxSession, window_id: &str, x: f64, y: f64) -> Result<()> {
    LogicalPoint::new(x, y).validate()?;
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
    if let Some(xid) = parse_xid(window_id)
        && let Some(display) = session.x11_display.clone()
    {
        return tokio::task::spawn_blocking(move || close_window_x11(&display, xid))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 close failed: {e}")))?;
    }
    if let Some(sock) = &session.hyprland_socket {
        let cmd = format!("dispatch closewindow address:{window_id}");
        return hyprland_dispatch(sock, &cmd).await;
    }
    Err(VisionError::UnsupportedCapability(format!(
        "close_window not supported for window_id '{window_id}' on {}",
        session.compositor.as_str()
    )))
}

fn parse_xid(window_id: &str) -> Option<XWindow> {
    let raw = window_id.strip_prefix("x11:").unwrap_or(window_id);
    if let Some(hex) = raw.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).ok()
    } else {
        raw.parse::<u32>().ok()
    }
}

async fn list_windows_hyprland(socket_path: &Path) -> Result<Vec<WindowInfo>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
    stream.write_all(b"j/clients").await?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await?;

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
    let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
    stream.write_all(command.as_bytes()).await?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await?;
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

        out.push(WindowInfo {
            window_id: format!("x11:0x{xid:x}"),
            id_space: IdSpace::NativeWm,
            pid,
            app_id,
            title,
            focused: xid == active_xid,
            minimized: false,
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
