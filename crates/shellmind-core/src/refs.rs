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
}

/// Thread-safe, LRU-bounded registry mapping `@e1..@eN` handles to observed `UiElement`s.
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
            }),
        }
    }

    /// Stores a snapshot, indexes all its `@eN` elements, and evicts the oldest snapshot if over cap.
    pub fn register_snapshot(&self, snapshot: UiSnapshot) -> String {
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
        if !inner.snapshots.contains_key(&snap_id) {
            inner.order.push_back(snap_id.clone());
        }
        inner.snapshots.insert(snap_id.clone(), snapshot);
        inner.refs_by_snapshot.insert(snap_id.clone(), map);
        inner.latest_snapshot_id = Some(snap_id.clone());

        while inner.order.len() > inner.max_snapshots {
            if let Some(evicted) = inner.order.pop_front() {
                inner.snapshots.remove(&evicted);
                inner.refs_by_snapshot.remove(&evicted);
            }
        }

        snap_id
    }

    /// Resolves `@eN` in the specified snapshot (or the latest snapshot when `snapshot_id` is `None`).
    pub fn resolve(&self, ref_id: &str, snapshot_id: Option<&str>) -> Result<RefEntry> {
        let normalized = normalize_ref_id(ref_id);
        let inner = self.inner.read();
        let target_snap = match snapshot_id {
            Some(id) => id,
            None => inner.latest_snapshot_id.as_deref().ok_or_else(|| {
                VisionError::StaleElementRef(format!(
                    "no UI snapshot registered yet when resolving {normalized}"
                ))
            })?,
        };

        let table = inner.refs_by_snapshot.get(target_snap).ok_or_else(|| {
            VisionError::StaleElementRef(format!(
                "snapshot '{target_snap}' expired or unknown when resolving {normalized}"
            ))
        })?;

        table.get(&normalized).cloned().ok_or_else(|| {
            VisionError::StaleElementRef(format!(
                "element ref '{normalized}' not found in snapshot '{target_snap}'"
            ))
        })
    }

    /// Verifies that live node metadata matches the recorded fingerprint before silent invocation.
    pub fn verify_fingerprint(
        expected: &ElementFingerprint,
        actual_name: &str,
        actual_role: A11yRole,
    ) -> Result<()> {
        if expected.expected_role != actual_role || expected.expected_name != actual_name {
            return Err(VisionError::StaleElementRef(format!(
                "stale native node: expected ({:?}, {:?}), found ({:?}, {:?})",
                expected.expected_role, expected.expected_name, actual_role, actual_name
            )));
        }
        Ok(())
    }

    pub fn get_snapshot(&self, snapshot_id: &str) -> Option<UiSnapshot> {
        self.inner.read().snapshots.get(snapshot_id).cloned()
    }

    pub fn latest_snapshot(&self) -> Option<UiSnapshot> {
        let inner = self.inner.read();
        let id = inner.latest_snapshot_id.as_deref()?;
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
            truncated: false,
            timed_out: false,
        }
    }

    #[test]
    fn lru_eviction_and_ref_resolution() {
        let reg = RefRegistry::new(2);
        reg.register_snapshot(make_snap("s1", "First"));
        reg.register_snapshot(make_snap("s2", "Second"));
        reg.register_snapshot(make_snap("s3", "Third"));

        assert_eq!(reg.snapshot_count(), 2);
        assert!(reg.get_snapshot("s1").is_none());
        assert!(reg.resolve("@e1", Some("s1")).is_err());

        let latest = reg.resolve("e1", None).unwrap();
        assert_eq!(latest.element.name, "Third");
        assert_eq!(latest.snapshot_id, "s3");

        assert!(
            RefRegistry::verify_fingerprint(&latest.fingerprint, "Third", A11yRole::Button).is_ok()
        );
        assert!(
            RefRegistry::verify_fingerprint(&latest.fingerprint, "Changed", A11yRole::Button)
                .is_err()
        );
    }
}
