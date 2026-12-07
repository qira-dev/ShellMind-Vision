use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;

use crate::error::{Result, VisionError};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// OS-standard directory layout for ShellMind Vision.
/// Never writes runtime files, logs, locks, or caches inside the source repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub runtime_dir: PathBuf,
    pub state_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl AppPaths {
    /// Resolves OS-standard paths:
    /// - Linux: `$XDG_RUNTIME_DIR`, `$XDG_STATE_HOME`, `$XDG_CACHE_HOME`, `$XDG_CONFIG_HOME`
    /// - Windows: `%LOCALAPPDATA%\ShellMindVision\{runtime,state,logs,cache,config}`
    /// - macOS: `~/Library/{Application Support,Caches,Logs}/ShellMindVision`
    pub fn resolve() -> Result<Self> {
        let dirs = ProjectDirs::from("com", "ShellMind", "ShellMindVision").ok_or_else(|| {
            VisionError::Internal("unable to resolve OS standard application directories".into())
        })?;

        let config_dir = dirs.config_dir().to_path_buf();
        let cache_dir = dirs.cache_dir().to_path_buf();

        #[cfg(target_os = "linux")]
        let (runtime_dir, state_dir, logs_dir) = {
            let state = dirs
                .state_dir()
                .map_or_else(|| dirs.data_local_dir().to_path_buf(), Path::to_path_buf);
            let runtime = dirs
                .runtime_dir()
                .map_or_else(|| state.join("runtime"), Path::to_path_buf);
            let logs = state.join("logs");
            (runtime, state, logs)
        };

        #[cfg(target_os = "macos")]
        let (runtime_dir, state_dir, logs_dir) = {
            let state = dirs.data_local_dir().to_path_buf();
            let runtime = state.join("runtime");
            let logs = directories::BaseDirs::new().map_or_else(
                || state.join("logs"),
                |base| {
                    base.home_dir()
                        .join("Library")
                        .join("Logs")
                        .join("ShellMindVision")
                },
            );
            (runtime, state, logs)
        };

        #[cfg(target_os = "windows")]
        let (runtime_dir, state_dir, logs_dir) = {
            let base = dirs.data_local_dir().to_path_buf();
            (base.join("runtime"), base.join("state"), base.join("logs"))
        };

        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let (runtime_dir, state_dir, logs_dir) = {
            let state = dirs.data_local_dir().to_path_buf();
            (state.join("runtime"), state.clone(), state.join("logs"))
        };

        Ok(Self {
            runtime_dir,
            state_dir,
            logs_dir,
            cache_dir,
            config_dir,
        })
    }

    /// Creates an isolated directory layout rooted at `base` (useful for tests).
    pub fn from_root(base: impl AsRef<Path>) -> Self {
        let base = base.as_ref();
        Self {
            runtime_dir: base.join("runtime"),
            state_dir: base.join("state"),
            logs_dir: base.join("logs"),
            cache_dir: base.join("cache"),
            config_dir: base.join("config"),
        }
    }

    /// Ensures all required directories exist on disk.
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.runtime_dir,
            &self.state_dir,
            &self.logs_dir,
            &self.cache_dir,
            &self.config_dir,
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn lock_file(&self) -> PathBuf {
        self.runtime_dir.join("daemon.lock")
    }

    pub fn startup_lock_file(&self) -> PathBuf {
        self.runtime_dir.join("startup.lock")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("daemon.pid")
    }

    pub fn auth_token_file(&self) -> PathBuf {
        self.state_dir.join("auth.token")
    }

    pub fn portal_restore_token_file(&self) -> PathBuf {
        self.state_dir.join("portal_restore.token")
    }

    pub fn policy_file(&self) -> PathBuf {
        self.config_dir.join("policy.toml")
    }

    /// Emergency kill-switch flag checked before every mutating tool call.
    pub fn pause_flag_file(&self) -> PathBuf {
        self.runtime_dir.join("paused.flag")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.cache_dir.join("models")
    }

    pub fn onnx_runtime_dir(&self) -> PathBuf {
        self.cache_dir.join("onnxruntime")
    }

    pub fn active_languages_file(&self) -> PathBuf {
        self.state_dir.join("active_languages.json")
    }
}

/// Writes a secret file atomically with restrictive permissions (`0600` on Unix) from creation,
/// eliminating any world-readable window before `chmod` and avoiding fixed `.tmp` collisions.
pub fn write_restricted_file(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| VisionError::InvalidInput("secret path has no parent directory".into()))?;
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = parent.join(format!(".{file_name}.{pid}.{nanos}.{seq}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(VisionError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(VisionError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_root_creates_expected_layout() {
        let base = std::env::temp_dir().join(format!("smv-paths-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(&base);
        paths.ensure_dirs().unwrap();
        assert!(paths.runtime_dir.is_dir());
        assert!(paths.state_dir.is_dir());
        assert!(paths.logs_dir.is_dir());
        assert!(paths.cache_dir.is_dir());
        assert!(paths.config_dir.is_dir());

        write_restricted_file(&paths.auth_token_file(), b"secret-token").unwrap();
        assert_eq!(
            fs::read_to_string(paths.auth_token_file()).unwrap(),
            "secret-token"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(paths.auth_token_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&base);
    }
}
