use std::fmt;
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

/// Callback invoked on [`InputGuard::release_all`] or [`Drop`] to release any held keys/buttons.
pub trait InputReleaseCallback: Send + Sync {
    fn release_mouse(&self, button: HeldMouseButton);
    fn release_key(&self, key: &HeldKey);
}

/// RAII guard guaranteeing that any held mouse buttons or modifier keys are always released
/// if an action fails, times out, or panics mid-flight.
pub struct InputGuard {
    held_buttons: Mutex<Vec<HeldMouseButton>>,
    held_keys: Mutex<Vec<HeldKey>>,
    callback: Arc<dyn InputReleaseCallback>,
}

impl fmt::Debug for InputGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputGuard")
            .field("held_buttons", &self.held_buttons.lock())
            .field("held_keys", &self.held_keys.lock())
            .finish_non_exhaustive()
    }
}

impl InputGuard {
    pub fn new(callback: Arc<dyn InputReleaseCallback>) -> Self {
        Self {
            held_buttons: Mutex::new(Vec::new()),
            held_keys: Mutex::new(Vec::new()),
            callback,
        }
    }

    pub fn track_mouse_down(&self, button: HeldMouseButton) {
        let mut buttons = self.held_buttons.lock();
        if !buttons.contains(&button) {
            buttons.push(button);
        }
    }

    pub fn track_mouse_up(&self, button: HeldMouseButton) {
        self.held_buttons.lock().retain(|b| *b != button);
    }

    pub fn track_key_down(&self, key: impl Into<String>) {
        let held = HeldKey(key.into());
        let mut keys = self.held_keys.lock();
        if !keys.contains(&held) {
            keys.push(held);
        }
    }

    pub fn track_key_up(&self, key: &str) {
        self.held_keys.lock().retain(|k| k.0 != key);
    }

    pub fn held_count(&self) -> usize {
        self.held_buttons.lock().len() + self.held_keys.lock().len()
    }

    /// Explicitly releases all held buttons and keys in LIFO order.
    pub fn release_all(&self) {
        let buttons: Vec<HeldMouseButton> = {
            let mut lock = self.held_buttons.lock();
            std::mem::take(&mut *lock)
        };
        for button in buttons.into_iter().rev() {
            self.callback.release_mouse(button);
        }

        let keys: Vec<HeldKey> = {
            let mut lock = self.held_keys.lock();
            std::mem::take(&mut *lock)
        };
        for key in keys.into_iter().rev() {
            self.callback.release_key(&key);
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

    #[test]
    fn drop_releases_stuck_modifiers_and_buttons_in_lifo_order() {
        let recorder = Arc::new(RecordingRelease {
            events: Mutex::new(Vec::new()),
        });
        {
            let guard = InputGuard::new(recorder.clone());
            guard.track_key_down("Ctrl");
            guard.track_key_down("Shift");
            guard.track_mouse_down(HeldMouseButton::Left);
            assert_eq!(guard.held_count(), 3);
            // Simulate early return / error without manual release
        }
        let events = recorder.events.lock().clone();
        assert_eq!(events, vec!["mouse:Left", "key:Shift", "key:Ctrl"]);
    }
}
