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

/// Scans standard XDG `.desktop` directories (user, system, Flatpak, Snap, `$XDG_DATA_DIRS`)
/// to build a strictly allowlisted catalog of installed GUI applications (zero arbitrary shell execution).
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

/// Lists installed allowlisted apps enriched with live `running` and `pid` status from open windows.
pub async fn list_installed_apps_with_status(session: &LinuxSession) -> Vec<AppInfo> {
    let windows = list_windows(session).await.unwrap_or_default();
    let mut apps = scan_installed_apps();
    for app in &mut apps {
        let app_lc = app.app_id.to_ascii_lowercase();
        let name_lc = app.name.to_ascii_lowercase();
        let exe_base = app
            .executable
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase);
        if let Some(win) = windows.iter().find(|w| {
            let wid_lc = w.app_id.to_ascii_lowercase();
            wid_lc == app_lc
                || wid_lc == name_lc
                || app_lc.ends_with(&format!(".{wid_lc}"))
                || exe_base.as_deref().is_some_and(|eb| wid_lc == eb)
        }) {
            app.running = true;
            if win.pid > 0 {
                app.pid = Some(win.pid);
            }
        }
    }
    apps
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

    let existing_wins = list_windows(session).await.unwrap_or_default();
    let existing_ids: HashSet<String> = existing_wins.iter().map(|w| w.window_id.clone()).collect();
    let app_lc = entry.app_id.to_ascii_lowercase();
    let name_lc = entry.name.to_ascii_lowercase();

    let mut cmd = Command::new(program);
    cmd.args(args).env("ACCESSIBILITY_ENABLED", "1");
    if let Some(d) = &session.x11_display {
        cmd.env("DISPLAY", d);
    }
    if let Some(w) = &session.wayland_display {
        cmd.env("WAYLAND_DISPLAY", w);
    }
    if let Some(b) = &session.dbus_address {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", b);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| VisionError::Internal(format!("failed spawning '{}': {e}", entry.app_id)))?;
    let spawned_pid = child.id().unwrap_or(0);
    // Reap the spawned child asynchronously so long-lived daemons never accumulate zombies.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.clamp(500, 60_000));
    while start.elapsed() < deadline {
        if let Ok(wins) = list_windows(session).await {
            if let Some(new_win) = wins
                .iter()
                .find(|w| !existing_ids.contains(&w.window_id))
                .cloned()
            {
                return Ok(new_win);
            }
            // Handle single-instance apps (e.g., Firefox / VS Code) that activate or open a tab in an existing window.
            if start.elapsed() >= Duration::from_millis(600)
                && let Some(existing_match) = wins.into_iter().find(|w| {
                    (spawned_pid > 0 && w.pid == spawned_pid)
                        || (w.focused
                            && (w.app_id.eq_ignore_ascii_case(&app_lc)
                                || w.app_id.eq_ignore_ascii_case(&name_lc)
                                || app_lc
                                    .ends_with(&format!(".{}", w.app_id.to_ascii_lowercase()))))
                })
            {
                return Ok(existing_match);
            }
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
    if let Some(xdg_home) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(xdg_home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        let home_path = PathBuf::from(home);
        dirs.push(home_path.join(".local/share/applications"));
        dirs.push(home_path.join(".local/share/flatpak/exports/share/applications"));
    }
    if let Some(xdg_dirs) = std::env::var_os("XDG_DATA_DIRS") {
        for base in std::env::split_paths(&xdg_dirs) {
            if !base.as_os_str().is_empty() {
                dirs.push(base.join("applications"));
            }
        }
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
    let mut hidden = false;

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
                "Hidden" => hidden = v.trim().eq_ignore_ascii_case("true"),
                "Name" => name = Some(v.trim().to_string()),
                "Exec" => exec_raw = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }

    if !is_application || no_display || hidden {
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

/// XDG Desktop Entry Spec `Exec=` tokenizer supporting double-quoted strings, backslash escapes,
/// and stripping desktop field codes (`%f`, `%F`, `%u`, `%U`, `%i`, `%c`, `%k`, etc.).
fn parse_exec_argv(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => in_quotes = false,
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                }
                other => current.push(other),
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                }
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                other => current.push(other),
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
        .into_iter()
        .filter(|tok| {
            !(tok.starts_with('%') && tok.len() == 2 && tok.as_bytes()[1].is_ascii_alphabetic())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_exec_quoted_paths_escapes_and_field_codes() {
        let argv = parse_exec_argv("/usr/bin/firefox --new-window %u");
        assert_eq!(argv, vec!["/usr/bin/firefox", "--new-window"]);

        let quoted = parse_exec_argv(r#""/opt/My App/bin/app" --title="Hello \"World\"" %U"#);
        assert_eq!(
            quoted,
            vec!["/opt/My App/bin/app", r#"--title=Hello "World""#]
        );
    }
}
