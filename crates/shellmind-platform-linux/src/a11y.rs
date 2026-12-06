use std::time::{Duration, Instant};

use shellmind_core::{
    A11yNode, A11yRole, A11yState, ElementFingerprint, IdSpace, LogicalRect, NativeHandle,
    RefRegistry, Result, VisionError, WindowInfo,
};
use shellmind_platform::{A11yAction, A11yWalkOptions, A11yWalkResult};
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::session::LinuxSession;

const ATSPI_REGISTRY_DEST: &str = "org.a11y.atspi.Registry";
const ATSPI_ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";

/// Connects to the dedicated AT-SPI2 accessibility D-Bus and ensures `org.a11y.Status.IsEnabled = true`
/// so GTK, Qt, Chromium, and Electron apps dynamically expose their live DOM/widget trees.
pub async fn connect_a11y_bus(session: &LinuxSession) -> Result<Connection> {
    let sess = session.session_dbus().await?;

    // Best-effort enable AT-SPI2 status property so Electron/Chromium expose trees.
    let _ = tokio::time::timeout(
        Duration::from_millis(350),
        sess.call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &("org.a11y.Status", "IsEnabled", Value::Bool(true)),
        ),
    )
    .await;

    let reply = tokio::time::timeout(
        Duration::from_millis(500),
        sess.call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("AT-SPI2 GetAddress timed out".into()))?
    .map_err(|e| VisionError::PermissionDeniedAccessibility {
        message: format!("AT-SPI2 accessibility bus unavailable: {e}"),
        hint: Some("Ensure at-spi2-core is running (`gsettings set org.gnome.desktop.interface toolkit-accessibility true`).".into()),
    })?;

    let addr_str: String = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("invalid AT-SPI2 bus address: {e}")))?;

    let parsed: zbus::Address = addr_str
        .parse()
        .map_err(|e| VisionError::Internal(format!("parse AT-SPI2 address failed: {e}")))?;

    zbus::connection::Builder::address(parsed)
        .map_err(|e| VisionError::Internal(format!("AT-SPI2 builder error: {e}")))?
        .build()
        .await
        .map_err(|e| VisionError::PermissionDeniedAccessibility {
            message: format!("failed connecting to AT-SPI2 bus: {e}"),
            hint: Some("Verify AT-SPI2 bus socket permissions.".into()),
        })
}

/// Enumerates top-level desktop windows via AT-SPI2 (works on GNOME Wayland without any extension!).
pub async fn list_windows_atspi(session: &LinuxSession) -> Result<Vec<WindowInfo>> {
    let conn = connect_a11y_bus(session).await?;
    let per_call = Duration::from_millis(400);
    let apps = get_children(&conn, ATSPI_REGISTRY_DEST, ATSPI_ROOT_PATH, per_call).await?;
    let mut windows = Vec::new();

    for (app_dest, app_path) in apps {
        let app_name = get_name(&conn, &app_dest, &app_path, per_call)
            .await
            .unwrap_or_else(|| app_dest.clone());
        let pid = get_bus_pid(&conn, &app_dest, per_call).await.unwrap_or(0);
        let Ok(children) = get_children(&conn, &app_dest, &app_path, per_call).await else {
            continue;
        };

        for (w_dest, w_path) in children {
            let title = get_name(&conn, &w_dest, &w_path, per_call)
                .await
                .unwrap_or_default();
            let states = get_state_flags(&conn, &w_dest, &w_path, per_call).await;
            let bounds = get_extents(&conn, &w_dest, &w_path, per_call)
                .await
                .unwrap_or(LogicalRect::new(0.0, 0.0, 0.0, 0.0));
            if title.is_empty() && bounds.area() <= 0.0 {
                continue;
            }
            let focused = states.focused;
            let minimized = !states.visible;
            windows.push(WindowInfo {
                window_id: format!("atspi://{w_dest}{w_path}"),
                id_space: IdSpace::Atspi,
                pid,
                app_id: app_name.clone(),
                title,
                focused,
                minimized,
                monitor_id: None,
                bounds,
            });
        }
    }

    Ok(windows)
}

/// Bounded Pure-Rust AT-SPI2 tree walker with per-call D-Bus timeout, total walk deadline,
/// and explicit `truncated` / `timed_out` metadata.
pub async fn walk_a11y_tree(
    session: &LinuxSession,
    window_id: Option<&str>,
    options: &A11yWalkOptions,
) -> Result<A11yWalkResult> {
    let conn = connect_a11y_bus(session).await?;
    let deadline = Instant::now() + Duration::from_millis(options.deadline_ms.max(200));
    let per_call = Duration::from_millis(options.per_call_timeout_ms.clamp(100, 2000));

    let (start_dest, start_path) = if let Some(wid) = window_id
        && let Some((dest, path)) = parse_atspi_handle(wid)
    {
        (dest, path)
    } else {
        (ATSPI_REGISTRY_DEST.to_string(), ATSPI_ROOT_PATH.to_string())
    };

    let mut state = WalkState {
        node_count: 0,
        truncated: false,
        timed_out: false,
        max_depth: options.max_depth,
        max_nodes: options.max_nodes,
        deadline,
        per_call,
    };

    let root = walk_recursive(&conn, &start_dest, &start_path, 0, &mut state).await;
    Ok(A11yWalkResult {
        root,
        node_count: state.node_count,
        truncated: state.truncated,
        timed_out: state.timed_out,
    })
}

/// Performs a silent background native AT-SPI2 action (`Action.DoAction`, `EditableText.SetTextContents`,
/// `Component.GrabFocus`) after verifying the live node's fingerprint `(expected_name, expected_role)`.
pub async fn invoke_a11y_node(
    session: &LinuxSession,
    handle: &NativeHandle,
    fingerprint: &ElementFingerprint,
    action: A11yAction,
) -> Result<()> {
    let (dest, path) = parse_atspi_handle(&handle.handle_id).ok_or_else(|| {
        VisionError::InvalidInput(format!(
            "invalid AT-SPI2 handle_id '{}' (expected 'atspi://<bus><path>')",
            handle.handle_id
        ))
    })?;

    let conn = connect_a11y_bus(session).await?;
    let per_call = Duration::from_millis(500);

    // Stale-node guard: verify live name & role before invoking.
    let live_name = get_name(&conn, &dest, &path, per_call)
        .await
        .unwrap_or_default();
    let live_role = get_role(&conn, &dest, &path, per_call).await;
    RefRegistry::verify_fingerprint(fingerprint, &live_name, live_role)?;

    match action {
        A11yAction::Press
        | A11yAction::Toggle
        | A11yAction::Select
        | A11yAction::Expand
        | A11yAction::Collapse => {
            tokio::time::timeout(
                per_call,
                conn.call_method(
                    Some(dest.as_str()),
                    path.as_str(),
                    Some("org.a11y.atspi.Action"),
                    "DoAction",
                    &(0_i32,),
                ),
            )
            .await
            .map_err(|_| VisionError::ActionTimeoutUnknownState(handle.handle_id.clone()))?
            .map_err(|e| VisionError::Internal(format!("AT-SPI2 DoAction failed: {e}")))?;
        }
        A11yAction::Focus | A11yAction::ScrollIntoView => {
            tokio::time::timeout(
                per_call,
                conn.call_method(
                    Some(dest.as_str()),
                    path.as_str(),
                    Some("org.a11y.atspi.Component"),
                    "GrabFocus",
                    &(),
                ),
            )
            .await
            .map_err(|_| VisionError::ActionTimeoutUnknownState(handle.handle_id.clone()))?
            .map_err(|e| VisionError::Internal(format!("AT-SPI2 GrabFocus failed: {e}")))?;
        }
        A11yAction::SetValue(text) => {
            tokio::time::timeout(
                per_call,
                conn.call_method(
                    Some(dest.as_str()),
                    path.as_str(),
                    Some("org.a11y.atspi.EditableText"),
                    "SetTextContents",
                    &(text,),
                ),
            )
            .await
            .map_err(|_| VisionError::ActionTimeoutUnknownState(handle.handle_id.clone()))?
            .map_err(|e| VisionError::Internal(format!("AT-SPI2 SetTextContents failed: {e}")))?;
        }
    }

    Ok(())
}

struct WalkState {
    node_count: usize,
    truncated: bool,
    timed_out: bool,
    max_depth: usize,
    max_nodes: usize,
    deadline: Instant,
    per_call: Duration,
}

fn walk_recursive<'a>(
    conn: &'a Connection,
    dest: &'a str,
    path: &'a str,
    depth: usize,
    state: &'a mut WalkState,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = A11yNode> + Send + 'a>> {
    Box::pin(async move {
        state.node_count += 1;
        let name = get_name(conn, dest, path, state.per_call)
            .await
            .unwrap_or_default();
        let role = get_role(conn, dest, path, state.per_call).await;
        let states = get_state_flags(conn, dest, path, state.per_call).await;
        let bounds = get_extents(conn, dest, path, state.per_call).await;
        let pid = get_bus_pid(conn, dest, state.per_call).await.unwrap_or(0);

        let handle_id = format!("atspi://{dest}{path}");
        let mut children = Vec::new();

        if depth < state.max_depth && state.node_count < state.max_nodes {
            if Instant::now() >= state.deadline {
                state.timed_out = true;
            } else if let Ok(child_refs) = get_children(conn, dest, path, state.per_call).await {
                for (c_dest, c_path) in child_refs {
                    if Instant::now() >= state.deadline {
                        state.timed_out = true;
                        break;
                    }
                    if state.node_count >= state.max_nodes {
                        state.truncated = true;
                        break;
                    }
                    let child = walk_recursive(conn, &c_dest, &c_path, depth + 1, state).await;
                    children.push(child);
                }
            }
        } else if depth >= state.max_depth || state.node_count >= state.max_nodes {
            state.truncated = true;
        }

        A11yNode {
            uid: handle_id.clone(),
            role,
            name,
            value: None,
            description: None,
            states,
            bounds,
            native_handle: Some(NativeHandle {
                id_space: IdSpace::Atspi,
                handle_id,
                pid,
                supported_actions: vec!["press".into(), "focus".into()],
            }),
            children,
        }
    })
}

pub fn parse_atspi_handle(raw: &str) -> Option<(String, String)> {
    let rest = raw.strip_prefix("atspi://")?;
    let slash_idx = rest.find('/')?;
    let dest = &rest[..slash_idx];
    let path = &rest[slash_idx..];
    if dest.is_empty() || path.is_empty() {
        return None;
    }
    Some((dest.to_string(), path.to_string()))
}

async fn get_children(
    conn: &Connection,
    dest: &str,
    path: &str,
    timeout: Duration,
) -> Result<Vec<(String, String)>> {
    let reply = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some(dest),
            path,
            Some("org.a11y.atspi.Accessible"),
            "GetChildren",
            &(),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("AT-SPI2 GetChildren timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("AT-SPI2 GetChildren error: {e}")))?;

    let raw: Vec<(String, OwnedObjectPath)> = reply.body().deserialize().unwrap_or_default();
    Ok(raw
        .into_iter()
        .map(|(d, p)| (d, p.as_str().to_string()))
        .collect())
}

async fn get_name(conn: &Connection, dest: &str, path: &str, timeout: Duration) -> Option<String> {
    let reply = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some(dest),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.a11y.atspi.Accessible", "Name"),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let val: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(val).ok()
}

async fn get_role(conn: &Connection, dest: &str, path: &str, timeout: Duration) -> A11yRole {
    let Ok(Ok(reply)) = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some(dest),
            path,
            Some("org.a11y.atspi.Accessible"),
            "GetRole",
            &(),
        ),
    )
    .await
    else {
        return A11yRole::Unknown;
    };
    let code: u32 = reply.body().deserialize().unwrap_or(0);
    map_atspi_role(code)
}

async fn get_state_flags(
    conn: &Connection,
    dest: &str,
    path: &str,
    timeout: Duration,
) -> A11yState {
    let Ok(Ok(reply)) = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some(dest),
            path,
            Some("org.a11y.atspi.Accessible"),
            "GetState",
            &(),
        ),
    )
    .await
    else {
        return A11yState::default();
    };
    let bits: Vec<u32> = reply.body().deserialize().unwrap_or_default();
    let has = |bit: u32| -> bool {
        let word = (bit / 32) as usize;
        let offset = bit % 32;
        bits.get(word).is_some_and(|w| (w & (1_u32 << offset)) != 0)
    };
    // Standard AT-SPI2 StateType bit indices
    A11yState {
        enabled: has(7),             // STATE_ENABLED
        focused: has(11) || has(1),  // STATE_FOCUSED | STATE_ACTIVE
        visible: has(28) || has(24), // STATE_VISIBLE | STATE_SHOWING
        checked: if has(4) { Some(true) } else { None },
        expanded: if has(9) { Some(true) } else { None },
        selected: if has(22) { Some(true) } else { None },
        editable: has(6), // STATE_EDITABLE
        password: false,
    }
}

async fn get_extents(
    conn: &Connection,
    dest: &str,
    path: &str,
    timeout: Duration,
) -> Option<LogicalRect> {
    let reply = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some(dest),
            path,
            Some("org.a11y.atspi.Component"),
            "GetExtents",
            &(0_u32,), // ATSPI_COORD_TYPE_SCREEN = 0
        ),
    )
    .await
    .ok()?
    .ok()?;
    let (x, y, w, h): (i32, i32, i32, i32) = reply.body().deserialize().ok()?;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(LogicalRect::new(
        f64::from(x),
        f64::from(y),
        f64::from(w),
        f64::from(h),
    ))
}

async fn get_bus_pid(conn: &Connection, dest: &str, timeout: Duration) -> Option<u32> {
    let reply = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixProcessID",
            &(dest,),
        ),
    )
    .await
    .ok()?
    .ok()?;
    reply.body().deserialize::<u32>().ok()
}

/// Focuses an AT-SPI2 window via `org.a11y.atspi.Component.GrabFocus`.
pub async fn focus_atspi_window(session: &LinuxSession, window_id: &str) -> Result<()> {
    let (dest, path) = parse_atspi_handle(window_id)
        .ok_or_else(|| VisionError::WindowNotFound(window_id.to_string()))?;
    let conn = connect_a11y_bus(session).await?;
    let reply = tokio::time::timeout(
        Duration::from_millis(800),
        conn.call_method(
            Some(dest.as_str()),
            path.as_str(),
            Some("org.a11y.atspi.Component"),
            "GrabFocus",
            &(),
        ),
    )
    .await
    .map_err(|_| VisionError::Timeout("AT-SPI2 GrabFocus timed out".into()))?
    .map_err(|e| VisionError::Internal(format!("AT-SPI2 GrabFocus failed: {e}")))?;

    let ok: bool = reply.body().deserialize().unwrap_or(true);
    if ok {
        Ok(())
    } else {
        Err(VisionError::Internal(format!(
            "AT-SPI2 GrabFocus returned false for '{window_id}'"
        )))
    }
}

/// Maps AT-SPI2 `AtspiRole` numeric codes to normalized [`A11yRole`].
const fn map_atspi_role(code: u32) -> A11yRole {
    match code {
        2 => A11yRole::Alert,
        7 => A11yRole::CheckBox,
        11 => A11yRole::ComboBox,
        16 => A11yRole::Dialog,
        22 | 68 => A11yRole::Window, // Frame / Window
        26 => A11yRole::Image,
        28 => A11yRole::Label,
        30 => A11yRole::List,
        31 => A11yRole::ListItem,
        32 => A11yRole::Menu,
        34 => A11yRole::MenuItem,
        36 => A11yRole::Tab,
        37 => A11yRole::TabList,
        38 => A11yRole::Panel,
        39 => A11yRole::PasswordInput,
        42 => A11yRole::Button, // PushButton
        43 => A11yRole::RadioButton,
        47 => A11yRole::ScrollBar,
        50 => A11yRole::Slider,
        54 => A11yRole::Table,
        55 => A11yRole::Cell,
        60 | 18 => A11yRole::TextInput, // Text / Entry
        62 => A11yRole::Toolbar,
        64 => A11yRole::Tree,
        65 => A11yRole::TreeItem,
        73 => A11yRole::Application,
        80..=82 => A11yRole::Document,
        83 => A11yRole::Heading,
        86 => A11yRole::Link,
        _ => A11yRole::Unknown,
    }
}
