use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use parking_lot::Mutex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Mouse button tracked by [`InputGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HeldMouseButton {
    Left,
    Right,
    Middle,
}

/// Modifier or key tracked by [`InputGuard`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct HeldKey(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
enum HeldInput {
    Mouse(HeldMouseButton),
    Key(HeldKey),
}

/// Callback invoked on [`InputGuard::release_all`] or [`Drop`] to release any held keys/buttons.
pub trait InputReleaseCallback: Send + Sync {
    fn release_mouse(&self, button: HeldMouseButton);
    fn release_key(&self, key: &HeldKey);
}

/// RAII guard guaranteeing that any held mouse buttons or modifier keys are always released
/// in true LIFO order if an action fails, times out, or panics mid-flight.
pub struct InputGuard {
    held: Mutex<Vec<HeldInput>>,
    callback: Arc<dyn InputReleaseCallback>,
}

impl fmt::Debug for InputGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputGuard")
            .field("held", &self.held.lock())
            .finish_non_exhaustive()
    }
}

impl InputGuard {
    pub fn new(callback: Arc<dyn InputReleaseCallback>) -> Self {
        Self {
            held: Mutex::new(Vec::new()),
            callback,
        }
    }

    pub fn track_mouse_down(&self, button: HeldMouseButton) {
        let item = HeldInput::Mouse(button);
        let mut held = self.held.lock();
        if !held.contains(&item) {
            held.push(item);
        }
    }

    pub fn track_mouse_up(&self, button: HeldMouseButton) {
        self.held.lock().retain(|i| *i != HeldInput::Mouse(button));
    }

    pub fn track_key_down(&self, key: impl Into<String>) {
        let item = HeldInput::Key(HeldKey(key.into()));
        let mut held = self.held.lock();
        if !held.contains(&item) {
            held.push(item);
        }
    }

    pub fn track_key_up(&self, key: &str) {
        self.held
            .lock()
            .retain(|i| !matches!(i, HeldInput::Key(k) if k.0 == key));
    }

    pub fn held_count(&self) -> usize {
        self.held.lock().len()
    }

    /// Explicitly releases all held buttons and keys in true interleaved LIFO order.
    /// Pops one item at a time and isolates panics inside release callbacks so no remaining
    /// held OS keys or mouse buttons are ever stranded.
    pub fn release_all(&self) {
        while let Some(item) = { self.held.lock().pop() } {
            let _ = catch_unwind(AssertUnwindSafe(|| match &item {
                HeldInput::Mouse(button) => self.callback.release_mouse(*button),
                HeldInput::Key(key) => self.callback.release_key(key),
            }));
        }
    }
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingRelease {
        events: Mutex<Vec<String>>,
    }

    impl InputReleaseCallback for RecordingRelease {
        fn release_mouse(&self, button: HeldMouseButton) {
            self.events.lock().push(format!("mouse:{button:?}"));
        }

        fn release_key(&self, key: &HeldKey) {
            self.events.lock().push(format!("key:{}", key.0));
        }
    }

    struct PanickingRelease {
        events: Mutex<Vec<String>>,
    }

    impl InputReleaseCallback for PanickingRelease {
        fn release_mouse(&self, button: HeldMouseButton) {
            self.events.lock().push(format!("mouse:{button:?}"));
        }

        fn release_key(&self, key: &HeldKey) {
            self.events.lock().push(format!("key:{}", key.0));
            assert!(key.0 != "Shift", "simulated platform release panic");
        }
    }

    #[test]
    fn drop_releases_stuck_modifiers_and_buttons_in_true_lifo_order() {
        let recorder = Arc::new(RecordingRelease {
            events: Mutex::new(Vec::new()),
        });
        {
            let guard = InputGuard::new(recorder.clone());
            guard.track_key_down("Ctrl");
            guard.track_mouse_down(HeldMouseButton::Left);
            guard.track_key_down("Shift");
            assert_eq!(guard.held_count(), 3);
        }
        let events = recorder.events.lock().clone();
        assert_eq!(events, vec!["key:Shift", "mouse:Left", "key:Ctrl"]);
    }

    #[test]
    fn panicking_callback_still_releases_all_remaining_held_inputs() {
        let recorder = Arc::new(PanickingRelease {
            events: Mutex::new(Vec::new()),
        });
        {
            let guard = InputGuard::new(recorder.clone());
            guard.track_key_down("Ctrl");
            guard.track_mouse_down(HeldMouseButton::Left);
            guard.track_key_down("Shift");
        }
        let events = recorder.events.lock().clone();
        assert_eq!(events, vec!["key:Shift", "mouse:Left", "key:Ctrl"]);
    }
}
