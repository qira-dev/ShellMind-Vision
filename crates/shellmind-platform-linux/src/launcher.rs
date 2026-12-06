use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use shellmind_core::{AppInfo, Result, VisionError, WindowInfo};
use tokio::process::Command;

use crate::session::LinuxSession;
use crate::wm::list_windows;

#[derive(Debug, Clone)]
struct DesktopEntry {
    app_id: String,
    name: String,
    exec_argv: Vec<String>,
}

/// Scans standard XDG `.desktop` directories (user, system, Flatpak, Snap) to build a
/// strictly allowlisted catalog of installed GUI applications (zero arbitrary shell execution).
pub fn scan_installed_apps() -> Vec<AppInfo> {
    scan_desktop_entries()
        .into_iter()
        .map(|e| AppInfo {
            app_id: e.app_id,
            name: e.name,
            running: false,
            pid: None,
            executable: e.exec_argv.first().cloned(),
        })
        .collect()
}

/// Launches an allowlisted `.desktop` app directly (no `/bin/sh`), injects accessibility env
/// (`ACCESSIBILITY_ENABLED=1`), and polls until a new window appears or `timeout_ms` expires.
pub async fn launch_allowlisted_app(
    session: &LinuxSession,
    app_id: &str,
    timeout_ms: u64,
) -> Result<WindowInfo> {
    let entries = scan_desktop_entries();
    let entry = entries
        .into_iter()
        .find(|e| e.app_id.eq_ignore_ascii_case(app_id) || e.name.eq_ignore_ascii_case(app_id))
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;

    let Some((program, args)) = entry.exec_argv.split_first() else {
        return Err(VisionError::LaunchRefusedNotAllowlisted(app_id.into()));
    };

    let existing_ids: HashSet<String> = list_windows(session)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.window_id)
        .collect();

    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("ACCESSIBILITY_ENABLED", "1")
        .env("GTK_MODULES", "gail:atk-bridge");
    if let Some(d) = &session.x11_display {
        cmd.env("DISPLAY", d);
    }
    if let Some(w) = &session.wayland_display {
        cmd.env("WAYLAND_DISPLAY", w);
    }
    if let Some(b) = &session.dbus_address {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", b);
    }

    cmd.spawn()
        .map_err(|e| VisionError::Internal(format!("failed spawning '{}': {e}", entry.app_id)))?;

    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.max(500));
    while start.elapsed() < deadline {
        if let Ok(wins) = list_windows(session).await
            && let Some(new_win) = wins
                .into_iter()
                .find(|w| !existing_ids.contains(&w.window_id))
        {
            return Ok(new_win);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    Err(VisionError::LaunchTimeout(format!(
        "launched '{}' but no new window appeared within {}ms",
        entry.app_id, timeout_ms
    )))
}

fn scan_desktop_entries() -> Vec<DesktopEntry> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));

    let mut seen = HashSet::new();
    let mut entries = Vec::new();

    for dir in dirs {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for item in read.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(entry) = parse_desktop_file(&path)
                && seen.insert(entry.app_id.clone())
            {
                entries.push(entry);
            }
        }
    }

    entries.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    entries
}

fn parse_desktop_file(path: &Path) -> Option<DesktopEntry> {
    let raw = fs::read_to_string(path).ok()?;
    let app_id = path.file_stem()?.to_str()?.to_string();

    let mut in_main_section = false;
    let mut name: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut is_application = false;
    let mut no_display = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            in_main_section = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_main_section {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            match k.trim() {
                "Type" => is_application = v.trim() == "Application",
                "NoDisplay" => no_display = v.trim().eq_ignore_ascii_case("true"),
                "Name" => name = Some(v.trim().to_string()),
                "Exec" => exec_raw = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }

    if !is_application || no_display {
        return None;
    }

    let exec_argv = parse_exec_argv(&exec_raw?);
    if exec_argv.is_empty() {
        return None;
    }

    Some(DesktopEntry {
        app_id,
        name: name.unwrap_or_else(|| exec_argv[0].clone()),
        exec_argv,
    })
}

fn parse_exec_argv(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .filter(|tok| !tok.starts_with('%'))
        .map(|tok| tok.trim_matches('"').to_string())
        .filter(|tok| !tok.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_exec_and_strips_field_codes() {
        let argv = parse_exec_argv("/usr/bin/firefox --new-window %u");
        assert_eq!(argv, vec!["/usr/bin/firefox", "--new-window"]);
    }
}
