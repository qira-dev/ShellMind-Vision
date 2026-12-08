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
            let (states, iconified) = get_state_flags(&conn, &w_dest, &w_path, per_call).await;
            let bounds = get_extents(&conn, &w_dest, &w_path, per_call)
                .await
                .unwrap_or(LogicalRect::new(0.0, 0.0, 0.0, 0.0));
            if title.is_empty() && bounds.area() <= 0.0 {
                continue;
            }
            let focused = states.focused;
            let minimized = iconified || !states.visible;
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
        max_depth: options.max_depth.min(64),
        max_nodes: options.max_nodes.min(100_000),
        deadline,
        per_call,
        visited: std::collections::HashSet::new(),
        pid_cache: std::collections::HashMap::new(),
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

    // Stale-node guard: verify live name, role, and PID before invoking.
    let live_name = get_name(&conn, &dest, &path, per_call)
        .await
        .unwrap_or_default();
    let (live_states, _) = get_state_flags(&conn, &dest, &path, per_call).await;
    let live_role = get_role(&conn, &dest, &path, live_states.editable, per_call).await;
    let live_pid = get_bus_pid(&conn, &dest, per_call).await;
    RefRegistry::verify_fingerprint_with_pid(fingerprint, &live_name, live_role, live_pid)?;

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
    visited: std::collections::HashSet<(String, String)>,
    pid_cache: std::collections::HashMap<String, u32>,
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
        state.visited.insert((dest.to_string(), path.to_string()));
        // Parallel per-node property fetch: name/role/states/extents/pid are independent
        // D-Bus round-trips, so issuing them concurrently cuts per-node latency ~4-5x.
        // role depends on states.editable, so role resolution stays sequenced behind states.
        let within_deadline = Instant::now() < state.deadline;
        let cached_pid = state.pid_cache.get(dest).copied();
        let name_fut = get_name(conn, dest, path, state.per_call);
        let states_fut = get_state_flags(conn, dest, path, state.per_call);
        let extents_fut = async {
            if within_deadline {
                get_extents(conn, dest, path, state.per_call).await
            } else {
                None
            }
        };
        let pid_fut = async {
            if let Some(p) = cached_pid {
                p
            } else if within_deadline {
                get_bus_pid(conn, dest, state.per_call).await.unwrap_or(0)
            } else {
                0
            }
        };
        let (name_opt, states_and_iconified, bounds, pid) =
            tokio::join!(name_fut, states_fut, extents_fut, pid_fut);
        if cached_pid.is_none() && pid > 0 {
            state.pid_cache.insert(dest.to_string(), pid);
        }
        let name = name_opt.unwrap_or_default();
        if !within_deadline {
            state.timed_out = true;
        }
        let (mut states, _) = states_and_iconified;
        let role = get_role(conn, dest, path, states.editable, state.per_call).await;
        if role == A11yRole::PasswordInput {
            states.password = true;
        }

        // Populate text value for non-password editable/text inputs via org.a11y.atspi.Text.
        let value = if !states.password
            && role != A11yRole::PasswordInput
            && (states.editable || matches!(role, A11yRole::TextInput | A11yRole::ComboBox))
            && Instant::now() < state.deadline
        {
            get_text_value(conn, dest, path, state.per_call).await
        } else {
            None
        };

        let handle_id = format!("atspi://{dest}{path}");
        let mut children = Vec::new();

        if depth < state.max_depth && state.node_count < state.max_nodes {
            if Instant::now() >= state.deadline {
                state.timed_out = true;
            } else {
                match get_children(conn, dest, path, state.per_call).await {
                    Ok(child_refs) => {
                        for (c_dest, c_path) in child_refs {
                            if state.visited.contains(&(c_dest.clone(), c_path.clone())) {
                                continue;
                            }
                            if Instant::now() >= state.deadline {
                                state.timed_out = true;
                                break;
                            }
                            if state.node_count >= state.max_nodes {
                                state.truncated = true;
                                break;
                            }
                            let child =
                                walk_recursive(conn, &c_dest, &c_path, depth + 1, state).await;
                            children.push(child);
                        }
                    }
                    Err(VisionError::Timeout(_)) => {
                        state.timed_out = true;
                    }
                    Err(_) => {
                        state.truncated = true;
                    }
                }
            }
        } else if depth >= state.max_depth || state.node_count >= state.max_nodes {
            state.truncated = true;
        }

        A11yNode {
            uid: handle_id.clone(),
            role,
            name,
            value,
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

    let raw: Vec<(String, OwnedObjectPath)> = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("AT-SPI2 GetChildren decode error: {e}")))?;
    Ok(raw
        .into_iter()
        .map(|(d, p)| (d, p.as_str().to_string()))
        .collect())
}

async fn get_text_value(
    conn: &Connection,
    dest: &str,
    path: &str,
    timeout: Duration,
) -> Option<String> {
    let reply = tokio::time::timeout(
        timeout,
        conn.call_method(
            Some(dest),
            path,
            Some("org.a11y.atspi.Text"),
            "GetText",
            &(0_i32, 4096_i32),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let text: String = reply.body().deserialize().ok()?;
    Some(text)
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

async fn get_role(
    conn: &Connection,
    dest: &str,
    path: &str,
    editable: bool,
    timeout: Duration,
) -> A11yRole {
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
    map_atspi_role_with_state(code, editable)
}

async fn get_state_flags(
    conn: &Connection,
    dest: &str,
    path: &str,
    timeout: Duration,
) -> (A11yState, bool) {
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
        return (A11yState::default(), false);
    };
    let bits: Vec<u32> = reply.body().deserialize().unwrap_or_default();
    decode_atspi_state_bits(&bits)
}

/// Decodes AT-SPI2 `AtspiStateType` bitset (`atspi-constants.h`, 0-indexed from `ATSPI_STATE_INVALID=0`).
/// Returns `(A11yState, iconified)`.
pub fn decode_atspi_state_bits(bits: &[u32]) -> (A11yState, bool) {
    let has = |bit: u32| -> bool {
        let word = (bit / 32) as usize;
        let offset = bit % 32;
        bits.get(word).is_some_and(|w| (w & (1_u32 << offset)) != 0)
    };
    // Verified against /usr/include/at-spi-2.0/atspi/atspi-constants.h (at-spi2-core):
    // ACTIVE=1, CHECKED=4, DEFUNCT=6, EDITABLE=7, ENABLED=8, EXPANDABLE=9, EXPANDED=10,
    // FOCUSABLE=11, FOCUSED=12, ICONIFIED=15, SELECTABLE=22, SELECTED=23, SENSITIVE=24,
    // SHOWING=25, TRANSIENT=28, VISIBLE=30.
    let state = A11yState {
        enabled: has(8),             // ATSPI_STATE_ENABLED
        focused: has(12) || has(1),  // ATSPI_STATE_FOCUSED | ATSPI_STATE_ACTIVE
        visible: has(30) || has(25), // ATSPI_STATE_VISIBLE | ATSPI_STATE_SHOWING
        checked: if has(4) { Some(true) } else { None },
        expanded: if has(10) { Some(true) } else { None },
        selected: if has(23) { Some(true) } else { None },
        editable: has(7), // ATSPI_STATE_EDITABLE
        password: false,
    };
    let iconified = has(15); // ATSPI_STATE_ICONIFIED
    (state, iconified)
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

/// Maps AT-SPI2 `AtspiRole` numeric codes (`atspi-constants.h`, 0-indexed from `ATSPI_ROLE_INVALID=0`)
/// to normalized [`A11yRole`], distinguishing editable `ATSPI_ROLE_TEXT` from static text.
pub const fn map_atspi_role_with_state(code: u32, editable: bool) -> A11yRole {
    match code {
        61 => {
            if editable {
                A11yRole::TextInput
            } else {
                A11yRole::Label
            }
        }
        other => map_atspi_role(other),
    }
}

/// Maps AT-SPI2 `AtspiRole` numeric codes (`atspi-constants.h`, 0-indexed from `ATSPI_ROLE_INVALID=0`)
/// to normalized [`A11yRole`].
pub const fn map_atspi_role(code: u32) -> A11yRole {
    match code {
        2 => A11yRole::Alert,               // ATSPI_ROLE_ALERT
        7 | 130 => A11yRole::CheckBox,      // ATSPI_ROLE_CHECK_BOX / ATSPI_ROLE_SWITCH
        8 | 35 | 45 => A11yRole::MenuItem,  // CHECK_MENU_ITEM / MENU_ITEM / RADIO_MENU_ITEM
        11 => A11yRole::ComboBox,           // ATSPI_ROLE_COMBO_BOX
        16 => A11yRole::Dialog,             // ATSPI_ROLE_DIALOG
        23 | 69 => A11yRole::Window,        // ATSPI_ROLE_FRAME / ATSPI_ROLE_WINDOW
        27 => A11yRole::Image,              // ATSPI_ROLE_IMAGE
        29 | 61 | 116 => A11yRole::Label,   // LABEL / TEXT (read-only) / STATIC
        31 | 98 => A11yRole::List,          // ATSPI_ROLE_LIST / ATSPI_ROLE_LIST_BOX
        32 => A11yRole::ListItem,           // ATSPI_ROLE_LIST_ITEM
        33 | 34 | 41 => A11yRole::Menu,     // MENU / MENU_BAR / POPUP_MENU
        37 => A11yRole::Tab,                // ATSPI_ROLE_PAGE_TAB
        38 => A11yRole::TabList,            // ATSPI_ROLE_PAGE_TAB_LIST
        39 => A11yRole::Panel,              // ATSPI_ROLE_PANEL
        40 => A11yRole::PasswordInput,      // ATSPI_ROLE_PASSWORD_TEXT
        43 | 62 | 129 => A11yRole::Button,  // BUTTON / TOGGLE_BUTTON / PUSH_BUTTON_MENU
        44 => A11yRole::RadioButton,        // ATSPI_ROLE_RADIO_BUTTON
        48 => A11yRole::ScrollBar,          // ATSPI_ROLE_SCROLL_BAR
        51 => A11yRole::Slider,             // ATSPI_ROLE_SLIDER
        55 => A11yRole::Table,              // ATSPI_ROLE_TABLE
        56 => A11yRole::Cell,               // ATSPI_ROLE_TABLE_CELL
        63 => A11yRole::Toolbar,            // ATSPI_ROLE_TOOL_BAR
        65 | 66 => A11yRole::Tree,          // ATSPI_ROLE_TREE / ATSPI_ROLE_TREE_TABLE
        75 => A11yRole::Application,        // ATSPI_ROLE_APPLICATION
        79 => A11yRole::TextInput,          // ATSPI_ROLE_ENTRY
        82 | 92..=96 => A11yRole::Document, // DOCUMENT_FRAME / SPREADSHEET / PRESENTATION / TEXT / WEB / EMAIL
        83 => A11yRole::Heading,            // ATSPI_ROLE_HEADING
        88 => A11yRole::Link,               // ATSPI_ROLE_LINK
        91 => A11yRole::TreeItem,           // ATSPI_ROLE_TREE_ITEM
        _ => A11yRole::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atspi_state_bits_match_atspi_constants_header() {
        // FOCUSABLE (11) alone must NOT report focused=true; FOCUSED (12) must.
        let (focusable_only, iconified) = decode_atspi_state_bits(&[1_u32 << 11]);
        assert!(!focusable_only.focused);
        assert!(!iconified);

        let (focused, _) = decode_atspi_state_bits(&[1_u32 << 12]);
        assert!(focused.focused);

        // DEFUNCT (6) must NOT set editable; EDITABLE (7) must; ENABLED (8) must set enabled.
        let (defunct, _) = decode_atspi_state_bits(&[1_u32 << 6]);
        assert!(!defunct.editable);
        assert!(!defunct.enabled);

        let (editable_enabled, _) = decode_atspi_state_bits(&[(1_u32 << 7) | (1_u32 << 8)]);
        assert!(editable_enabled.editable);
        assert!(editable_enabled.enabled);

        // CHECKED (4), EXPANDED (10), SELECTED (23), SHOWING (25), VISIBLE (30), ICONIFIED (15)
        let (full, is_iconified) = decode_atspi_state_bits(&[(1_u32 << 4)
            | (1_u32 << 10)
            | (1_u32 << 15)
            | (1_u32 << 23)
            | (1_u32 << 25)
            | (1_u32 << 30)]);
        assert_eq!(full.checked, Some(true));
        assert_eq!(full.expanded, Some(true));
        assert_eq!(full.selected, Some(true));
        assert!(full.visible);
        assert!(is_iconified);
    }

    #[test]
    fn atspi_role_codes_match_atspi_constants_header() {
        assert_eq!(map_atspi_role(23), A11yRole::Window); // FRAME
        assert_eq!(map_atspi_role(69), A11yRole::Window); // WINDOW
        assert_eq!(map_atspi_role(39), A11yRole::Panel); // PANEL
        assert_eq!(map_atspi_role(40), A11yRole::PasswordInput); // PASSWORD_TEXT
        assert_eq!(map_atspi_role(43), A11yRole::Button); // BUTTON
        assert_eq!(map_atspi_role(44), A11yRole::RadioButton); // RADIO_BUTTON
        assert_eq!(map_atspi_role(61), A11yRole::Label); // TEXT (read-only)
        assert_eq!(map_atspi_role_with_state(61, true), A11yRole::TextInput); // TEXT (editable)
        assert_eq!(map_atspi_role(79), A11yRole::TextInput); // ENTRY
        assert_eq!(map_atspi_role(75), A11yRole::Application); // APPLICATION
        assert_eq!(map_atspi_role(83), A11yRole::Heading); // HEADING
        assert_eq!(map_atspi_role(88), A11yRole::Link); // LINK
        assert_eq!(map_atspi_role(91), A11yRole::TreeItem); // TREE_ITEM
        assert_eq!(map_atspi_role(130), A11yRole::CheckBox); // SWITCH
    }
}
