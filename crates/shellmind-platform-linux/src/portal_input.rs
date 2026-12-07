use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use shellmind_core::paths::write_restricted_file;
use shellmind_core::{AppPaths, LogicalPoint, LogicalRect, Result, VisionError};
use tokio::sync::Mutex;
use tokio_stream::StreamExt;
use uuid::Uuid;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MessageStream};

use crate::monitors::list_monitors;
use crate::session::LinuxSession;

/// Default idle timeout after which the RemoteDesktop portal session is reaped so the OS
/// "Screen Sharing / Remote Control Active" indicator disappears automatically.
pub const DEFAULT_PORTAL_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// How often the background reaper checks whether the portal session idled out.
const PORTAL_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Upper bound on `org.freedesktop.portal.Session.Close` so reaping can never wedge.
const PORTAL_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// Monotonic epoch identifying each opened portal session so stale reapers exit cleanly.
static PORTAL_SESSION_EPOCH: AtomicU64 = AtomicU64::new(0);

fn next_portal_epoch() -> u64 {
    PORTAL_SESSION_EPOCH.fetch_add(1, Ordering::Relaxed) + 1
}

/// Persistent XDG Desktop Portal `RemoteDesktop` session for native Wayland pointer & keyboard
/// injection (works on GNOME, KDE Plasma, Hyprland, Sway, COSMIC without XWayland/uinput).
#[derive(Debug, Clone, Default)]
pub struct PortalInputManager {
    active: Arc<Mutex<Option<ActivePortalSession>>>,
}

#[derive(Debug, Clone)]
struct PortalStream {
    node_id: u32,
    bounds: Option<LogicalRect>,
}

#[derive(Debug, Clone)]
struct ActivePortalSession {
    conn: Connection,
    session_handle: OwnedObjectPath,
    streams: Vec<PortalStream>,
    last_used: Instant,
    session_epoch: u64,
}

impl PortalInputManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Best-effort async release triggered from `InputGuard::Drop` when a Wayland Portal
    /// click/drag/key-chord future is cancelled or errors mid-flight.
    pub fn spawn_best_effort_release_button(&self, evdev_button: i32) {
        let active = self.active.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let guard = active.lock().await;
                if let Some(sess) = guard.as_ref() {
                    let empty: HashMap<&str, Value<'_>> = HashMap::new();
                    let _ = sess
                        .conn
                        .call_method(
                            Some("org.freedesktop.portal.Desktop"),
                            "/org/freedesktop/portal/desktop",
                            Some("org.freedesktop.portal.RemoteDesktop"),
                            "NotifyPointerButton",
                            &(&sess.session_handle, empty, evdev_button, 0_u32),
                        )
                        .await;
                }
            });
        }
    }

    /// Best-effort async key release triggered from `InputGuard::Drop` on cancellation/error.
    pub fn spawn_best_effort_release_key(&self, evdev_keycode: i32) {
        let active = self.active.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let guard = active.lock().await;
                if let Some(sess) = guard.as_ref() {
                    let empty: HashMap<&str, Value<'_>> = HashMap::new();
                    let _ = sess
                        .conn
                        .call_method(
                            Some("org.freedesktop.portal.Desktop"),
                            "/org/freedesktop/portal/desktop",
                            Some("org.freedesktop.portal.RemoteDesktop"),
                            "NotifyKeyboardKeycode",
                            &(&sess.session_handle, empty, evdev_keycode, 0_u32),
                        )
                        .await;
                }
            });
        }
    }

    /// Best-effort XKB keysym release triggered from `InputGuard::Drop` when a Wayland
    /// keysym-typed future is cancelled or errors between press and release.
    pub fn spawn_best_effort_release_keysym(&self, keysym: i32) {
        let active = self.active.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let guard = active.lock().await;
                if let Some(sess) = guard.as_ref() {
                    let empty: HashMap<&str, Value<'_>> = HashMap::new();
                    let _ = sess
                        .conn
                        .call_method(
                            Some("org.freedesktop.portal.Desktop"),
                            "/org/freedesktop/portal/desktop",
                            Some("org.freedesktop.portal.RemoteDesktop"),
                            "NotifyKeyboardKeysym",
                            &(&sess.session_handle, empty, keysym, 0_u32),
                        )
                        .await;
                }
            });
        }
    }

    /// Opens the persistent RemoteDesktop session on first use, refreshes the idle timer, and
    /// spawns the background idle reaper for that session epoch.
    async fn ensure_active(
        &self,
        session: &LinuxSession,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<ActivePortalSession>>> {
        let mut guard = self.active.lock().await;
        if guard.is_none() {
            let opened = open_remote_desktop_session(session).await?;
            spawn_idle_reaper(Arc::clone(&self.active), opened.session_epoch);
            *guard = Some(opened);
        }
        if let Some(active) = guard.as_mut() {
            active.last_used = Instant::now();
        }
        Ok(guard)
    }

    /// Closes and clears the active portal session when it has been idle for at least
    /// `idle_for`, so the compositor's remote-control indicator disappears. Returns `true`
    /// when a session was reaped; the local session is always invalidated even if the
    /// best-effort `Session.Close` call itself fails.
    pub async fn close_if_idle(&self, idle_for: Duration) -> bool {
        let mut guard = self.active.lock().await;
        let Some(active) = guard.as_ref() else {
            return false;
        };
        if !session_is_idle(active.last_used, idle_for) {
            return false;
        }
        close_portal_session(&active.conn, &active.session_handle).await;
        *guard = None;
        true
    }

    pub async fn move_pointer(&self, session: &LinuxSession, point: LogicalPoint) -> Result<()> {
        let mut guard = self.ensure_active(session).await?;
        let call_res = {
            let active = guard.as_ref().expect("just initialized");
            let (stream_id, local_x, local_y) = resolve_stream_coords(&active.streams, point)?;
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            active
                .conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.RemoteDesktop"),
                    "NotifyPointerMotionAbsolute",
                    &(&active.session_handle, empty, stream_id, local_x, local_y),
                )
                .await
        };
        if let Err(e) = call_res {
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
        let mut guard = self.ensure_active(session).await?;
        let call_res = {
            let active = guard.as_ref().expect("just initialized");
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            let state: u32 = u32::from(pressed);
            active
                .conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.RemoteDesktop"),
                    "NotifyPointerButton",
                    &(&active.session_handle, empty, evdev_button, state),
                )
                .await
        };
        if let Err(e) = call_res {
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
        let mut guard = self.ensure_active(session).await?;
        let call_res = {
            let active = guard.as_ref().expect("just initialized");
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            active
                .conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.RemoteDesktop"),
                    "NotifyPointerAxisDiscrete",
                    &(&active.session_handle, empty, axis, steps),
                )
                .await
        };
        if let Err(e) = call_res {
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
        let mut guard = self.ensure_active(session).await?;
        let call_res = {
            let active = guard.as_ref().expect("just initialized");
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            let state: u32 = u32::from(pressed);
            active
                .conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.RemoteDesktop"),
                    "NotifyKeyboardKeycode",
                    &(&active.session_handle, empty, evdev_keycode, state),
                )
                .await
        };
        if let Err(e) = call_res {
            *guard = None;
            return Err(VisionError::Internal(format!(
                "RemoteDesktop NotifyKeyboardKeycode failed: {e}"
            )));
        }
        Ok(())
    }

    /// Injects a raw XKB keysym through `NotifyKeyboardKeysym`, which lets the compositor map
    /// the symbol through the active keymap (layout-aware, no hard-coded keycodes).
    pub async fn keyboard_keysym(
        &self,
        session: &LinuxSession,
        keysym: i32,
        pressed: bool,
    ) -> Result<()> {
        let mut guard = self.ensure_active(session).await?;
        let call_res = {
            let active = guard.as_ref().expect("just initialized");
            let empty: HashMap<&str, Value<'_>> = HashMap::new();
            let state: u32 = u32::from(pressed);
            active
                .conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.RemoteDesktop"),
                    "NotifyKeyboardKeysym",
                    &(&active.session_handle, empty, keysym, state),
                )
                .await
        };
        if let Err(e) = call_res {
            *guard = None;
            return Err(VisionError::Internal(format!(
                "RemoteDesktop NotifyKeyboardKeysym failed: {e}"
            )));
        }
        Ok(())
    }
}

/// Returns true when the portal session has been idle for at least `idle_for`.
fn session_is_idle(last_used: Instant, idle_for: Duration) -> bool {
    last_used.elapsed() >= idle_for
}

/// Spawns the lightweight idle reaper for one portal session epoch. It exits cleanly as soon
/// as that session is replaced or cleared, and always uses the epoch it was created with.
fn spawn_idle_reaper(active: Arc<Mutex<Option<ActivePortalSession>>>, epoch: u64) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PORTAL_IDLE_CHECK_INTERVAL).await;
            let guard = active.lock().await;
            let Some(session) = guard.as_ref() else {
                return;
            };
            if session.session_epoch != epoch {
                return;
            }
            if !session_is_idle(session.last_used, DEFAULT_PORTAL_IDLE_TIMEOUT) {
                continue;
            }
            let conn = session.conn.clone();
            let handle = session.session_handle.clone();
            drop(guard);
            close_portal_session(&conn, &handle).await;

            let mut guard = active.lock().await;
            if guard
                .as_ref()
                .is_some_and(|session| session.session_epoch == epoch)
            {
                *guard = None;
            }
            return;
        }
    });
}

/// Best-effort `org.freedesktop.portal.Session.Close` bounded by a hard 500 ms timeout so the
/// compositor drops its "remote control active" indicator immediately.
async fn close_portal_session(conn: &Connection, session_handle: &OwnedObjectPath) {
    let _ = tokio::time::timeout(
        PORTAL_CLOSE_TIMEOUT,
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            session_handle.as_str(),
            Some("org.freedesktop.portal.Session"),
            "Close",
            &(),
        ),
    )
    .await;
}

fn restore_token_path() -> Option<PathBuf> {
    AppPaths::resolve()
        .ok()
        .map(|p| p.portal_restore_token_file())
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
        let _ = write_restricted_file(&path, token.as_bytes());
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
        "type='signal',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.portal.Request',member='Response',path='{expected_req_path}'"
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
    let outcome = async {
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

        tokio::time::timeout(Duration::from_secs(20), async {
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
        .map_err(|_| VisionError::Timeout(format!("timed out waiting for {interface}.{method}")))?
    }
    .await;

    // Always clean up D-Bus match rule even on error or timeout.
    let _ = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RemoveMatch",
            &(&match_rule,),
        )
        .await;

    outcome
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

    // 3. Request all monitor streams via ScreenCast.SelectSources (`multiple: true`) so
    //    NotifyPointerMotionAbsolute receives valid per-stream node_ids and local coordinates.
    let tok_sc = format!("smv_sc_src_{}", Uuid::new_v4().simple());
    let req_sc = format!("/org/freedesktop/portal/desktop/request/{sender_token}/{tok_sc}");
    let mut opts_sc: HashMap<&str, Value<'_>> = HashMap::new();
    opts_sc.insert("handle_token", Value::from(tok_sc.as_str()));
    opts_sc.insert("types", Value::from(1_u32)); // MONITOR
    opts_sc.insert("multiple", Value::from(true));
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

    let mut streams = extract_portal_streams(&start_reply);
    if streams.len() == 1
        && streams[0].bounds.is_none()
        && let Ok(mons) = list_monitors(session).await
        && let Some(primary) = mons.iter().find(|m| m.primary).or_else(|| mons.first())
    {
        streams[0].bounds = Some(primary.logical_bounds);
    }

    Ok(ActivePortalSession {
        conn,
        session_handle,
        streams,
        last_used: Instant::now(),
        session_epoch: next_portal_epoch(),
    })
}

fn extract_portal_streams(results: &HashMap<String, OwnedValue>) -> Vec<PortalStream> {
    let Some(val) = results.get("streams") else {
        return Vec::new();
    };
    let Ok(raw_streams): std::result::Result<Vec<(u32, HashMap<String, OwnedValue>)>, _> =
        val.clone().try_into()
    else {
        return Vec::new();
    };
    raw_streams
        .into_iter()
        .map(|(node_id, props)| {
            let pos = props
                .get("position")
                .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok());
            let size = props
                .get("size")
                .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok());
            let bounds = match (pos, size) {
                (Some((x, y)), Some((w, h))) if w > 0 && h > 0 => Some(LogicalRect::new(
                    f64::from(x),
                    f64::from(y),
                    f64::from(w),
                    f64::from(h),
                )),
                (None, Some((w, h))) if w > 0 && h > 0 => {
                    Some(LogicalRect::new(0.0, 0.0, f64::from(w), f64::from(h)))
                }
                _ => None,
            };
            PortalStream { node_id, bounds }
        })
        .collect()
}

/// Maps a global logical desktop point to the containing PipeWire stream's `(node_id, local_x, local_y)`.
/// Fails closed with `UnsupportedCapability` when no monitor stream was granted by the portal.
fn resolve_stream_coords(streams: &[PortalStream], point: LogicalPoint) -> Result<(u32, f64, f64)> {
    if streams.is_empty() {
        return Err(VisionError::UnsupportedCapability(
            "Wayland RemoteDesktop portal did not grant any monitor stream for absolute pointer motion"
                .into(),
        ));
    }

    // Prefer exact containing stream bounds.
    for stream in streams {
        if let Some(b) = stream.bounds
            && b.contains_point(point)
        {
            return Ok((stream.node_id, point.x - b.x, point.y - b.y));
        }
    }

    // If a single stream is granted with known bounds, fail explicitly when out-of-bounds
    // (if multiple streams exist, also report out-of-bounds rather than mis-clicking wrong monitor).
    if streams.iter().all(|s| s.bounds.is_some()) {
        return Err(VisionError::InvalidCoordinates(format!(
            "target logical point ({:.1}, {:.1}) falls outside all granted Wayland portal monitor stream(s)",
            point.x, point.y
        )));
    }

    // Fallback when portal omitted stream geometry metadata: use first stream with origin (0,0).
    let first = &streams[0];
    let (ox, oy) = first.bounds.map_or((0.0, 0.0), |b| (b.x, b.y));
    Ok((first.node_id, point.x - ox, point.y - oy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_multi_monitor_negative_origin_to_stream_local_coords() {
        let streams = vec![
            PortalStream {
                node_id: 41,
                bounds: Some(LogicalRect::new(-1920.0, 0.0, 1920.0, 1080.0)),
            },
            PortalStream {
                node_id: 42,
                bounds: Some(LogicalRect::new(0.0, 0.0, 2560.0, 1440.0)),
            },
        ];
        let (sid, lx, ly) = resolve_stream_coords(&streams, LogicalPoint::new(-1600.0, 300.0))
            .expect("left monitor match");
        assert_eq!(sid, 41);
        assert!((lx - 320.0).abs() < 1e-6);
        assert!((ly - 300.0).abs() < 1e-6);

        let (sid2, lx2, ly2) = resolve_stream_coords(&streams, LogicalPoint::new(500.0, 400.0))
            .expect("primary monitor match");
        assert_eq!(sid2, 42);
        assert!((lx2 - 500.0).abs() < 1e-6);
        assert!((ly2 - 400.0).abs() < 1e-6);

        assert!(resolve_stream_coords(&[], LogicalPoint::new(10.0, 10.0)).is_err());
    }

    #[tokio::test]
    async fn portal_idle_reap_respects_timeout_threshold() {
        // No session is open yet: reaping is a no-op regardless of the threshold.
        let portal = PortalInputManager::new();
        assert!(!portal.close_if_idle(Duration::ZERO).await);

        let now = Instant::now();
        // Fresh session (just used) is never idle, even with the default 5-minute timeout.
        assert!(!session_is_idle(now, DEFAULT_PORTAL_IDLE_TIMEOUT));
        // Below the threshold: not yet idle.
        assert!(!session_is_idle(
            now.checked_sub(Duration::from_secs(299)).unwrap(),
            DEFAULT_PORTAL_IDLE_TIMEOUT
        ));
        // Past the threshold: idle and therefore reapable.
        assert!(session_is_idle(
            now.checked_sub(Duration::from_secs(301)).unwrap(),
            DEFAULT_PORTAL_IDLE_TIMEOUT
        ));
        // Custom thresholds are honored independently of the default.
        assert!(session_is_idle(
            now.checked_sub(Duration::from_secs(2)).unwrap(),
            Duration::from_secs(1)
        ));
        assert_eq!(DEFAULT_PORTAL_IDLE_TIMEOUT, Duration::from_secs(300));
    }
}
