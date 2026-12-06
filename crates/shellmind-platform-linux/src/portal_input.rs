use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use shellmind_core::{AppPaths, LogicalPoint, Result, VisionError};
use tokio::sync::Mutex;
use tokio_stream::StreamExt;
use uuid::Uuid;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MessageStream};

use crate::session::LinuxSession;

/// Persistent XDG Desktop Portal `RemoteDesktop` session for native Wayland pointer & keyboard
/// injection (works on GNOME, KDE Plasma, Hyprland, Sway, COSMIC without XWayland/uinput).
#[derive(Debug, Default)]
pub struct PortalInputManager {
    active: Mutex<Option<ActivePortalSession>>,
}

#[derive(Debug)]
struct ActivePortalSession {
    conn: Connection,
    session_handle: OwnedObjectPath,
    stream_id: u32,
}

impl PortalInputManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn move_pointer(&self, session: &LinuxSession, point: LogicalPoint) -> Result<()> {
        let mut guard = self.active.lock().await;
        if guard.is_none() {
            *guard = Some(open_remote_desktop_session(session).await?);
        }
        let active = guard.as_ref().expect("just initialized");
        let empty: HashMap<&str, Value<'_>> = HashMap::new();
        let res = active
            .conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.RemoteDesktop"),
                "NotifyPointerMotionAbsolute",
                &(
                    &active.session_handle,
                    empty,
                    active.stream_id,
                    point.x,
                    point.y,
                ),
            )
            .await;
        if let Err(e) = res {
            // Session may have been invalidated by screen lock; drop so next call reconnects cleanly.
            *guard = None;
            return Err(VisionError::Internal(format!(
                "RemoteDesktop NotifyPointerMotionAbsolute failed: {e}"
            )));
        }
        Ok(())
    }

    pub async fn pointer_button(
        &self,
        session: &LinuxSession,
        evdev_button: i32,
        pressed: bool,
    ) -> Result<()> {
        let mut guard = self.active.lock().await;
        if guard.is_none() {
            *guard = Some(open_remote_desktop_session(session).await?);
        }
        let active = guard.as_ref().expect("just initialized");
        let empty: HashMap<&str, Value<'_>> = HashMap::new();
        let state: u32 = u32::from(pressed);
        let res = active
            .conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.RemoteDesktop"),
                "NotifyPointerButton",
                &(&active.session_handle, empty, evdev_button, state),
            )
            .await;
        if let Err(e) = res {
            *guard = None;
            return Err(VisionError::Internal(format!(
                "RemoteDesktop NotifyPointerButton failed: {e}"
            )));
        }
        Ok(())
    }

    pub async fn pointer_axis_discrete(
        &self,
        session: &LinuxSession,
        axis: u32,
        steps: i32,
    ) -> Result<()> {
        let mut guard = self.active.lock().await;
        if guard.is_none() {
            *guard = Some(open_remote_desktop_session(session).await?);
        }
        let active = guard.as_ref().expect("just initialized");
        let empty: HashMap<&str, Value<'_>> = HashMap::new();
        let res = active
            .conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.RemoteDesktop"),
                "NotifyPointerAxisDiscrete",
                &(&active.session_handle, empty, axis, steps),
            )
            .await;
        if let Err(e) = res {
            *guard = None;
            return Err(VisionError::Internal(format!(
                "RemoteDesktop NotifyPointerAxisDiscrete failed: {e}"
            )));
        }
        Ok(())
    }

    pub async fn keyboard_keycode(
        &self,
        session: &LinuxSession,
        evdev_keycode: i32,
        pressed: bool,
    ) -> Result<()> {
        let mut guard = self.active.lock().await;
        if guard.is_none() {
            *guard = Some(open_remote_desktop_session(session).await?);
        }
        let active = guard.as_ref().expect("just initialized");
        let empty: HashMap<&str, Value<'_>> = HashMap::new();
        let state: u32 = u32::from(pressed);
        let res = active
            .conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.RemoteDesktop"),
                "NotifyKeyboardKeycode",
                &(&active.session_handle, empty, evdev_keycode, state),
            )
            .await;
        if let Err(e) = res {
            *guard = None;
            return Err(VisionError::Internal(format!(
                "RemoteDesktop NotifyKeyboardKeycode failed: {e}"
            )));
        }
        Ok(())
    }
}

fn restore_token_path() -> Option<PathBuf> {
    AppPaths::resolve()
        .ok()
        .map(|p| p.state_dir.join("portal_remote_desktop.token"))
}

fn load_restore_token() -> Option<String> {
    let path = restore_token_path()?;
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn save_restore_token(token: &str) {
    if let Some(path) = restore_token_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(&path, token).is_ok() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
    }
}

async fn portal_request(
    conn: &Connection,
    interface: &str,
    method: &str,
    build_and_call: impl std::future::Future<Output = zbus::Result<zbus::Message>>,
    expected_req_path: &str,
) -> Result<HashMap<String, OwnedValue>> {
    let match_rule = format!(
        "type='signal',interface='org.freedesktop.portal.Request',member='Response',path='{expected_req_path}'"
    );
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "AddMatch",
        &(&match_rule,),
    )
    .await
    .map_err(|e| VisionError::Internal(format!("portal AddMatch ({interface}.{method}): {e}")))?;

    let mut stream = MessageStream::from(conn);
    let reply = tokio::time::timeout(Duration::from_secs(5), build_and_call)
        .await
        .map_err(|_| VisionError::Timeout(format!("{interface}.{method} timed out")))?
        .map_err(|e| VisionError::PermissionDeniedAccessibility {
            message: format!("{interface}.{method} failed: {e}"),
            hint: Some("Ensure xdg-desktop-portal RemoteDesktop backend is available.".into()),
        })?;

    let actual_path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|e| VisionError::Internal(format!("portal handle decode: {e}")))?;
    let actual_str = actual_path.as_str().to_string();

    let result = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(msg_res) = stream.next().await {
            let Ok(msg) = msg_res else {
                continue;
            };
            let header = msg.header();
            let matches = header
                .path()
                .is_some_and(|p| p.as_str() == actual_str || p.as_str() == expected_req_path)
                && header
                    .interface()
                    .is_some_and(|i| i.as_str() == "org.freedesktop.portal.Request")
                && header.member().is_some_and(|m| m.as_str() == "Response");
            if !matches {
                continue;
            }
            let (code, map): (u32, HashMap<String, OwnedValue>) = msg
                .body()
                .deserialize()
                .map_err(|e| VisionError::Internal(format!("portal Response decode: {e}")))?;
            if code != 0 {
                return Err(VisionError::PermissionDeniedAccessibility {
                    message: format!("{interface}.{method} denied or cancelled (code={code})"),
                    hint: Some(
                        "Approve the Wayland Remote Desktop permission dialog once (token persists)."
                            .into(),
                    ),
                });
            }
            return Ok(map);
        }
        Err(VisionError::Internal(format!(
            "D-Bus stream closed waiting for {interface}.{method}"
        )))
    })
    .await
    .map_err(|_| VisionError::Timeout(format!("timed out waiting for {interface}.{method}")))?;

    let _ = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RemoveMatch",
            &(&match_rule,),
        )
        .await;

    result
}

async fn open_remote_desktop_session(session: &LinuxSession) -> Result<ActivePortalSession> {
    let conn = session.session_dbus().await?;
    let unique = conn
        .unique_name()
        .ok_or_else(|| VisionError::Internal("session bus missing unique name".into()))?
        .as_str()
        .to_string();
    let sender_token = unique.trim_start_matches(':').replace('.', "_");

    // 1. CreateSession
    let tok1 = format!("smv_rd_create_{}", Uuid::new_v4().simple());
    let sess_tok = format!("smv_rd_sess_{}", Uuid::new_v4().simple());
    let req1 = format!("/org/freedesktop/portal/desktop/request/{sender_token}/{tok1}");
    let mut opts1: HashMap<&str, Value<'_>> = HashMap::new();
    opts1.insert("handle_token", Value::from(tok1.as_str()));
    opts1.insert("session_handle_token", Value::from(sess_tok.as_str()));

    let create_reply = portal_request(
        &conn,
        "org.freedesktop.portal.RemoteDesktop",
        "CreateSession",
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "CreateSession",
            &(opts1,),
        ),
        &req1,
    )
    .await?;

    let sess_path_str = create_reply
        .get("session_handle")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| VisionError::Internal("CreateSession missing session_handle".into()))?;
    let session_handle: OwnedObjectPath = sess_path_str
        .try_into()
        .map_err(|e| VisionError::Internal(format!("invalid session_handle path: {e}")))?;

    // 2. SelectDevices (keyboard=1 | pointer=2 => 3, persist_mode=2)
    let tok2 = format!("smv_rd_dev_{}", Uuid::new_v4().simple());
    let req2 = format!("/org/freedesktop/portal/desktop/request/{sender_token}/{tok2}");
    let existing_restore = load_restore_token();
    let mut opts2: HashMap<&str, Value<'_>> = HashMap::new();
    opts2.insert("handle_token", Value::from(tok2.as_str()));
    opts2.insert("types", Value::from(3_u32));
    opts2.insert("persist_mode", Value::from(2_u32));
    if let Some(ref rt) = existing_restore {
        opts2.insert("restore_token", Value::from(rt.as_str()));
    }

    portal_request(
        &conn,
        "org.freedesktop.portal.RemoteDesktop",
        "SelectDevices",
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "SelectDevices",
            &(&session_handle, opts2),
        ),
        &req2,
    )
    .await?;

    // 3. Best-effort ScreenCast.SelectSources so NotifyPointerMotionAbsolute has a valid stream_id.
    let tok_sc = format!("smv_sc_src_{}", Uuid::new_v4().simple());
    let req_sc = format!("/org/freedesktop/portal/desktop/request/{sender_token}/{tok_sc}");
    let mut opts_sc: HashMap<&str, Value<'_>> = HashMap::new();
    opts_sc.insert("handle_token", Value::from(tok_sc.as_str()));
    opts_sc.insert("types", Value::from(1_u32)); // MONITOR
    opts_sc.insert("multiple", Value::from(false));
    opts_sc.insert("persist_mode", Value::from(2_u32));
    let _ = portal_request(
        &conn,
        "org.freedesktop.portal.ScreenCast",
        "SelectSources",
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.ScreenCast"),
            "SelectSources",
            &(&session_handle, opts_sc),
        ),
        &req_sc,
    )
    .await;

    // 4. Start
    let tok3 = format!("smv_rd_start_{}", Uuid::new_v4().simple());
    let req3 = format!("/org/freedesktop/portal/desktop/request/{sender_token}/{tok3}");
    let mut opts3: HashMap<&str, Value<'_>> = HashMap::new();
    opts3.insert("handle_token", Value::from(tok3.as_str()));

    let start_reply = portal_request(
        &conn,
        "org.freedesktop.portal.RemoteDesktop",
        "Start",
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "Start",
            &(&session_handle, "", opts3),
        ),
        &req3,
    )
    .await?;

    if let Some(new_token) = start_reply
        .get("restore_token")
        .and_then(|v| String::try_from(v.clone()).ok())
        .filter(|s| !s.is_empty())
    {
        save_restore_token(&new_token);
    }

    // Extract first stream node_id if returned by Start (`a(ua{sv})`).
    let stream_id = extract_first_stream_id(&start_reply).unwrap_or(0);

    Ok(ActivePortalSession {
        conn,
        session_handle,
        stream_id,
    })
}

fn extract_first_stream_id(results: &HashMap<String, OwnedValue>) -> Option<u32> {
    let val = results.get("streams")?;
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = val.clone().try_into().ok()?;
    streams.first().map(|(id, _)| *id)
}
