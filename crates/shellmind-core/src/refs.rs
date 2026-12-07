use std::collections::{HashMap, VecDeque};

use parking_lot::RwLock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Result, VisionError};
use crate::model::{A11yRole, UiElement, UiSnapshot};

/// Default LRU cap for retained snapshots in memory.
pub const DEFAULT_MAX_SNAPSHOTS: usize = 16;

/// Verification fingerprint used to guard against stale native element invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ElementFingerprint {
    pub expected_name: String,
    pub expected_role: A11yRole,
    pub pid: Option<u32>,
}

/// Registry entry mapping a short `@eN` handle to its resolved `UiElement` and snapshot metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RefEntry {
    pub snapshot_id: String,
    pub element: UiElement,
    pub fingerprint: ElementFingerprint,
}

#[derive(Debug)]
struct RegistryInner {
    max_snapshots: usize,
    order: VecDeque<String>,
    snapshots: HashMap<String, UiSnapshot>,
    refs_by_snapshot: HashMap<String, HashMap<String, RefEntry>>,
    latest_snapshot_id: Option<String>,
    latest_by_session: HashMap<String, String>,
}

/// Thread-safe, true-LRU-bounded registry mapping `@e1..@eN` handles to observed `UiElement`s,
/// with per-session latest-snapshot scoping so concurrent MCP clients never alias each other's refs.
#[derive(Debug)]
pub struct RefRegistry {
    inner: RwLock<RegistryInner>,
}

impl Default for RefRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_SNAPSHOTS)
    }
}

impl RefRegistry {
    pub fn new(max_snapshots: usize) -> Self {
        Self {
            inner: RwLock::new(RegistryInner {
                max_snapshots: max_snapshots.max(1),
                order: VecDeque::new(),
                snapshots: HashMap::new(),
                refs_by_snapshot: HashMap::new(),
                latest_snapshot_id: None,
                latest_by_session: HashMap::new(),
            }),
        }
    }

    /// Stores a snapshot in the default session scope, indexes all its `@eN` elements,
    /// and evicts the least-recently-used snapshot if over cap.
    pub fn register_snapshot(&self, snapshot: UiSnapshot) -> String {
        self.register_snapshot_for_session(None, snapshot)
    }

    /// Stores a snapshot scoped to `session_id` (or `"default"` when `None`),
    /// indexes all its `@eN` elements, and evicts the least-recently-used snapshot if over cap.
    pub fn register_snapshot_for_session(
        &self,
        session_id: Option<&str>,
        snapshot: UiSnapshot,
    ) -> String {
        let snap_id = snapshot.snapshot_id.clone();
        let pid = snapshot.window.as_ref().map(|w| w.pid);

        let mut map = HashMap::with_capacity(snapshot.elements.len());
        for el in &snapshot.elements {
            let entry = RefEntry {
                snapshot_id: snap_id.clone(),
                fingerprint: ElementFingerprint {
                    expected_name: el.name.clone(),
                    expected_role: el.role,
                    pid: el.native_handle.as_ref().map(|h| h.pid).or(pid),
                },
                element: el.clone(),
            };
            map.insert(el.ref_id.clone(), entry);
        }

        let mut inner = self.inner.write();
        if inner.snapshots.contains_key(&snap_id) {
            inner.order.retain(|id| id != &snap_id);
        }
        inner.order.push_back(snap_id.clone());
        inner.snapshots.insert(snap_id.clone(), snapshot);
        inner.refs_by_snapshot.insert(snap_id.clone(), map);
        inner.latest_snapshot_id = Some(snap_id.clone());
        if let Some(sid) = session_id {
            inner
                .latest_by_session
                .insert(sid.to_string(), snap_id.clone());
        } else {
            inner
                .latest_by_session
                .insert("default".to_string(), snap_id.clone());
        }

        while inner.order.len() > inner.max_snapshots {
            if let Some(evicted) = inner.order.pop_front() {
                inner.snapshots.remove(&evicted);
                inner.refs_by_snapshot.remove(&evicted);
                if inner.latest_snapshot_id.as_deref() == Some(evicted.as_str()) {
                    inner.latest_snapshot_id = inner.order.back().cloned();
                }
                inner.latest_by_session.retain(|_, v| v != &evicted);
            }
        }

        snap_id
    }

    /// Resolves `@eN` in the specified snapshot (or the default latest snapshot when `snapshot_id` is `None`).
    pub fn resolve(&self, ref_id: &str, snapshot_id: Option<&str>) -> Result<RefEntry> {
        self.resolve_for_session(None, ref_id, snapshot_id)
    }

    /// Resolves `@eN` in the specified snapshot (or the session's latest snapshot when `snapshot_id`
    /// is `None`), refreshing LRU recency so actively-referenced snapshots are retained.
    pub fn resolve_for_session(
        &self,
        session_id: Option<&str>,
        ref_id: &str,
        snapshot_id: Option<&str>,
    ) -> Result<RefEntry> {
        let normalized = normalize_ref_id(ref_id);
        let mut inner = self.inner.write();
        let target_snap = if let Some(id) = snapshot_id {
            id.to_string()
        } else {
            let scoped = session_id.and_then(|sid| inner.latest_by_session.get(sid).cloned());
            match scoped {
                Some(id) => id,
                None if session_id.is_some() => {
                    return Err(VisionError::StaleElementRef(format!(
                        "no UI snapshot registered in this MCP session yet when resolving {normalized}; call observe_ui first or pass snapshot_id"
                    )));
                }
                None => inner
                    .latest_by_session
                    .get("default")
                    .cloned()
                    .or_else(|| inner.latest_snapshot_id.clone())
                    .ok_or_else(|| {
                        VisionError::StaleElementRef(format!(
                            "no UI snapshot registered yet when resolving {normalized}"
                        ))
                    })?,
            }
        };

        let entry = {
            let table = inner.refs_by_snapshot.get(&target_snap).ok_or_else(|| {
                VisionError::StaleElementRef(format!(
                    "snapshot '{target_snap}' expired or unknown when resolving {normalized}"
                ))
            })?;

            table.get(&normalized).cloned().ok_or_else(|| {
                VisionError::StaleElementRef(format!(
                    "element ref '{normalized}' not found in snapshot '{target_snap}'"
                ))
            })?
        };

        // True LRU promotion: mark `target_snap` as most-recently-used.
        inner.order.retain(|id| id != &target_snap);
        inner.order.push_back(target_snap);

        Ok(entry)
    }

    /// Verifies that live node metadata matches the recorded fingerprint before silent invocation.
    pub fn verify_fingerprint(
        expected: &ElementFingerprint,
        actual_name: &str,
        actual_role: A11yRole,
    ) -> Result<()> {
        Self::verify_fingerprint_with_pid(expected, actual_name, actual_role, None)
    }

    /// Verifies live node `(name, role, pid)` against the recorded fingerprint before silent invocation.
    /// When both expected and actual PIDs are non-zero, a PID mismatch fails closed with `StaleElementRef`.
    pub fn verify_fingerprint_with_pid(
        expected: &ElementFingerprint,
        actual_name: &str,
        actual_role: A11yRole,
        actual_pid: Option<u32>,
    ) -> Result<()> {
        if let (Some(exp_pid), Some(act_pid)) = (expected.pid, actual_pid)
            && exp_pid != 0
            && act_pid != 0
            && exp_pid != act_pid
        {
            return Err(VisionError::StaleElementRef(format!(
                "stale native node PID mismatch: expected pid {exp_pid}, found pid {act_pid}"
            )));
        }
        if expected.expected_role != actual_role || expected.expected_name != actual_name {
            return Err(VisionError::StaleElementRef(format!(
                "stale native node: expected ({:?}, {:?}), found ({:?}, {:?})",
                expected.expected_role, expected.expected_name, actual_role, actual_name
            )));
        }
        Ok(())
    }

    pub fn get_snapshot(&self, snapshot_id: &str) -> Option<UiSnapshot> {
        let mut inner = self.inner.write();
        let snap = inner.snapshots.get(snapshot_id).cloned()?;
        inner.order.retain(|id| id != snapshot_id);
        inner.order.push_back(snapshot_id.to_string());
        Some(snap)
    }

    pub fn latest_snapshot(&self) -> Option<UiSnapshot> {
        self.latest_snapshot_for_session(None)
    }

    pub fn latest_snapshot_for_session(&self, session_id: Option<&str>) -> Option<UiSnapshot> {
        let inner = self.inner.read();
        let id = match session_id {
            Some(sid) => inner.latest_by_session.get(sid).map(String::as_str)?,
            None => inner
                .latest_by_session
                .get("default")
                .map(String::as_str)
                .or(inner.latest_snapshot_id.as_deref())?,
        };
        inner.snapshots.get(id).cloned()
    }

    pub fn snapshot_count(&self) -> usize {
        self.inner.read().snapshots.len()
    }
}

fn normalize_ref_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('@') {
        trimmed.to_string()
    } else {
        format!("@{trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::coords::{CaptureTransform, LogicalPoint, LogicalRect};
    use crate::model::{A11yState, ElementSource};

    fn make_snap(id: &str, name: &str) -> UiSnapshot {
        UiSnapshot {
            snapshot_id: id.into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(1920, 1080),
            elements: vec![UiElement {
                ref_id: "@e1".into(),
                source: ElementSource::A11y,
                role: A11yRole::Button,
                name: name.into(),
                value: None,
                states: A11yState {
                    enabled: true,
                    visible: true,
                    ..Default::default()
                },
                logical_bbox: LogicalRect::new(10.0, 20.0, 100.0, 40.0),
                logical_center: LogicalPoint::new(60.0, 40.0),
                window_bbox: None,
                image_bbox: None,
                confidence: 1.0,
                native_handle: None,
            }],
            ocr_blocks: vec![],
            frame_sha256: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
            frame_thumb: None,
        }
    }

    #[test]
    fn lru_eviction_session_scoping_and_pid_fingerprint() {
        let reg = RefRegistry::new(2);
        reg.register_snapshot_for_session(Some("sess-a"), make_snap("s1", "First"));
        reg.register_snapshot_for_session(Some("sess-b"), make_snap("s2", "Second"));

        // Touching s1 refreshes LRU recency, so s2 is evicted when s3 arrives.
        let a_ref = reg
            .resolve_for_session(Some("sess-a"), "@e1", None)
            .unwrap();
        assert_eq!(a_ref.element.name, "First");
        assert_eq!(a_ref.snapshot_id, "s1");

        reg.register_snapshot_for_session(Some("sess-b"), make_snap("s3", "Third"));

        assert_eq!(reg.snapshot_count(), 2);
        assert!(reg.get_snapshot("s2").is_none());
        assert!(reg.get_snapshot("s1").is_some());
        assert_eq!(
            reg.resolve_for_session(Some("sess-a"), "@e1", None)
                .unwrap()
                .element
                .name,
            "First"
        );
        assert_eq!(
            reg.resolve_for_session(Some("sess-b"), "e1", None)
                .unwrap()
                .element
                .name,
            "Third"
        );
        // Session with no snapshot registered must not alias another session's snapshot.
        assert!(
            reg.resolve_for_session(Some("sess-c"), "@e1", None)
                .is_err()
        );

        let fp = ElementFingerprint {
            expected_name: "Delete".into(),
            expected_role: A11yRole::Button,
            pid: Some(1234),
        };
        assert!(
            RefRegistry::verify_fingerprint_with_pid(&fp, "Delete", A11yRole::Button, Some(1234))
                .is_ok()
        );
        assert!(
            RefRegistry::verify_fingerprint_with_pid(&fp, "Delete", A11yRole::Button, Some(9999))
                .is_err()
        );
        assert!(
            RefRegistry::verify_fingerprint_with_pid(&fp, "Changed", A11yRole::Button, Some(1234))
                .is_err()
        );
    }
}
