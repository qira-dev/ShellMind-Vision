//! Universal multi-host MCP plugin, skill, and rule installer with compile-time embedded assets
//! and safe non-destructive atomic JSON/JSONC/TOML merging across all 6 major AI coding hosts.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use serde_json::{Map, Value, json};
use uuid::Uuid;

const MASTER_SKILL_MD: &str = include_str!("../../../skills/shellmind-vision/SKILL.md");
const VISION_CONTROL_SKILL_MD: &str = include_str!("../../../skills/vision-control/SKILL.md");
const VISION_INSPECT_SKILL_MD: &str = include_str!("../../../skills/vision-inspect/SKILL.md");
const AGENTS_RULES_MD: &str = include_str!("../../../rules/AGENTS.md");
const ANTIGRAVITY_PLUGIN_JSON: &str = include_str!("../../../plugins/antigravity/plugin.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PluginHost {
    Claude,
    Cursor,
    Antigravity,
    Windsurf,
    Zed,
    Codex,
    All,
}

fn embedded_skills() -> [(&'static str, &'static str); 3] {
    [
        ("shellmind-vision", MASTER_SKILL_MD),
        ("vision-control", VISION_CONTROL_SKILL_MD),
        ("vision-inspect", VISION_INSPECT_SKILL_MD),
    ]
}

/// Atomically writes `content` to `path` using a unique temp file + `sync_all` + rename,
/// preserving existing Unix file permissions (e.g. `0600`) and optionally creating a one-time
/// `.shellmind.bak` backup of pre-existing user configuration files.
fn atomic_write_file(path: &Path, content: &str, backup_existing: bool) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let existing_perms = if path.is_file() {
        fs::metadata(path).ok().map(|m| m.permissions())
    } else {
        None
    };

    if backup_existing && path.is_file() {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config");
        let bak_path = path.with_file_name(format!("{file_name}.shellmind.bak"));
        if !bak_path.exists() {
            let _ = fs::copy(path, &bak_path);
        }
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(ref perms) = existing_perms {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            opts.mode(perms.mode() & 0o777);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        if let Some(perms) = existing_perms {
            let _ = fs::set_permissions(&tmp, perms);
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Strips JSONC `//` line comments, `/* ... */` block comments, and trailing commas before
/// `}` / `]` outside string literals so Zed's `settings.json` parses cleanly.
fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut no_comments = String::with_capacity(len);
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < len {
        let ch = input[i..].chars().next().unwrap_or('\0');
        let ch_len = ch.len_utf8();

        if in_string {
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch_len;
            continue;
        }

        if ch == '"' {
            in_string = true;
            no_comments.push(ch);
            i += ch_len;
            continue;
        }

        if ch == '/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        if ch == '/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    no_comments.push('\n');
                }
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            }
            continue;
        }

        no_comments.push(ch);
        i += ch_len;
    }

    // Second pass: drop trailing commas before `}` or `]` outside strings.
    let chars: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
    let mut in_str = false;
    let mut esc = false;
    for idx in 0..chars.len() {
        let c = chars[idx];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            continue;
        }
        if c == ',' {
            let mut look = idx + 1;
            while look < chars.len() && chars[look].is_whitespace() {
                look += 1;
            }
            if look < chars.len() && matches!(chars[look], '}' | ']') {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Non-destructively merges `root[top_key]["shellmind-vision"] = entry` into an existing JSON/JSONC
/// file, preserving all other user MCP servers and editor settings.
fn merge_json_mcp_entry(
    path: &Path,
    top_key: &str,
    entry: &Value,
    allow_jsonc: bool,
    dry_run: bool,
) -> Result<(bool, String), String> {
    let mut root: Value = if path.is_file() {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
        let cleaned = if allow_jsonc { strip_jsonc(&raw) } else { raw };
        if cleaned.trim().is_empty() {
            Value::Object(Map::new())
        } else {
            serde_json::from_str(&cleaned).map_err(|e| {
                format!(
                    "refusing to overwrite invalid JSON in '{}': {e}",
                    path.display()
                )
            })?
        }
    } else {
        Value::Object(Map::new())
    };

    let root_obj = root.as_object_mut().ok_or_else(|| {
        format!(
            "refusing to overwrite non-object JSON root in '{}'",
            path.display()
        )
    })?;
    let servers_val = root_obj
        .entry(top_key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let servers_obj = servers_val.as_object_mut().ok_or_else(|| {
        format!(
            "expected JSON object at '{top_key}' in '{}'",
            path.display()
        )
    })?;
    servers_obj.insert("shellmind-vision".to_string(), entry.clone());

    let serialized = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize JSON for '{}': {e}", path.display()))?;

    if !dry_run {
        atomic_write_file(path, &format!("{serialized}\n"), true)
            .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
        return Ok((true, serialized));
    }
    Ok((false, serialized))
}

/// Non-destructively merges `[mcp_servers.shellmind-vision]` into `~/.codex/config.toml` via
/// `toml_edit`, preserving all user comments, formatting, and other Codex MCP servers.
fn merge_codex_toml_entry(
    path: &Path,
    bin_path: &str,
    args: &[&str],
    dry_run: bool,
) -> Result<(bool, String), String> {
    let mut doc: toml_edit::DocumentMut = if path.is_file() {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
        if raw.trim().is_empty() {
            toml_edit::DocumentMut::new()
        } else {
            raw.parse::<toml_edit::DocumentMut>().map_err(|e| {
                format!(
                    "refusing to overwrite invalid TOML in '{}': {e}",
                    path.display()
                )
            })?
        }
    } else {
        toml_edit::DocumentMut::new()
    };

    if !doc.contains_key("mcp_servers") {
        let mut tbl = toml_edit::Table::new();
        tbl.set_implicit(true);
        doc["mcp_servers"] = toml_edit::Item::Table(tbl);
    }

    let servers_table = doc["mcp_servers"].as_table_like_mut().ok_or_else(|| {
        format!(
            "expected TOML table at [mcp_servers] in '{}'",
            path.display()
        )
    })?;

    let mut entry = toml_edit::Table::new();
    entry["command"] = toml_edit::value(bin_path);
    let mut arr = toml_edit::Array::new();
    for arg in args {
        arr.push(*arg);
    }
    entry["args"] = toml_edit::value(arr);
    servers_table.insert("shellmind-vision", toml_edit::Item::Table(entry));

    let serialized = doc.to_string();
    if !dry_run {
        atomic_write_file(path, &serialized, true)
            .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
        return Ok((true, serialized));
    }
    Ok((false, serialized))
}

fn write_skills_bundle(skills_root: &Path, dry_run: bool) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for (name, body) in embedded_skills() {
        let dest = skills_root.join(name).join("SKILL.md");
        if !dry_run {
            atomic_write_file(&dest, body, false)
                .map_err(|e| format!("failed writing skill '{}': {e}", dest.display()))?;
        }
        out.push(json!({
            "kind": "skill",
            "name": name,
            "path": dest.display().to_string(),
            "written": !dry_run
        }));
    }
    Ok(out)
}

fn resolve_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

fn zed_settings_path(home: &Path, use_env_overrides: bool) -> PathBuf {
    if use_env_overrides {
        #[cfg(target_os = "windows")]
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("Zed").join("settings.json");
        }
        #[cfg(not(target_os = "windows"))]
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("zed").join("settings.json");
        }
    }
    home.join(".config").join("zed").join("settings.json")
}

fn codex_config_path(home: &Path, use_env_overrides: bool) -> PathBuf {
    if use_env_overrides
        && let Some(codex_home) = std::env::var_os("CODEX_HOME")
        && !codex_home.is_empty()
    {
        return PathBuf::from(codex_home).join("config.toml");
    }
    home.join(".codex").join("config.toml")
}

/// Installs (or previews with `dry_run = true`) the full ShellMind Vision MCP server entry,
/// skills (`shellmind-vision`, `vision-control`, `vision-inspect`), and rules for the chosen host(s).
pub fn install_for_host(host: PluginHost, dry_run: bool, in_process: bool) -> Value {
    let bin_path = std::env::current_exe().ok().map_or_else(
        || "shellmind-vision".to_string(),
        |p| p.display().to_string(),
    );
    let home = resolve_home_dir();
    install_for_host_with_env(&home, &bin_path, host, dry_run, in_process, true)
}

/// Deterministic, testable implementation rooted at `home` (ignores external `XDG_CONFIG_HOME`/`CODEX_HOME`).
#[cfg(test)]
pub fn install_for_host_in(
    home: &Path,
    bin_path: &str,
    host: PluginHost,
    dry_run: bool,
    in_process: bool,
) -> Value {
    install_for_host_with_env(home, bin_path, host, dry_run, in_process, false)
}

fn install_for_host_with_env(
    home: &Path,
    bin_path: &str,
    host: PluginHost,
    dry_run: bool,
    in_process: bool,
    use_env_overrides: bool,
) -> Value {
    let args: Vec<&str> = if in_process {
        vec!["stdio", "--in-process"]
    } else {
        vec!["stdio"]
    };

    let mcp_entry = json!({
        "command": bin_path,
        "args": args
    });

    let hosts: Vec<PluginHost> = match host {
        PluginHost::All => vec![
            PluginHost::Antigravity,
            PluginHost::Claude,
            PluginHost::Cursor,
            PluginHost::Windsurf,
            PluginHost::Zed,
            PluginHost::Codex,
        ],
        single => vec![single],
    };

    let mut target_reports = Vec::new();
    let mut all_ok = true;

    for target in hosts {
        let report = match target {
            PluginHost::Antigravity => {
                let plugin_dir = home
                    .join(".gemini")
                    .join("config")
                    .join("plugins")
                    .join("shellmind-vision");
                let mut files = Vec::new();
                let mut err: Option<String> = None;

                let manifest_path = plugin_dir.join("plugin.json");
                if !dry_run
                    && let Err(e) =
                        atomic_write_file(&manifest_path, ANTIGRAVITY_PLUGIN_JSON, false)
                {
                    err = Some(format!("write plugin.json: {e}"));
                }
                files.push(json!({
                    "kind": "plugin_manifest",
                    "path": manifest_path.display().to_string(),
                    "written": !dry_run && err.is_none()
                }));

                let mcp_path = plugin_dir.join("mcp_config.json");
                if err.is_none() {
                    match merge_json_mcp_entry(&mcp_path, "mcpServers", &mcp_entry, false, dry_run)
                    {
                        Ok((written, _)) => files.push(json!({
                            "kind": "mcp_config",
                            "path": mcp_path.display().to_string(),
                            "written": written
                        })),
                        Err(e) => err = Some(e),
                    }
                }

                let rules_path = plugin_dir.join("rules").join("AGENTS.md");
                if err.is_none() {
                    if !dry_run
                        && let Err(e) = atomic_write_file(&rules_path, AGENTS_RULES_MD, false)
                    {
                        err = Some(format!("write rules/AGENTS.md: {e}"));
                    }
                    files.push(json!({
                        "kind": "rules",
                        "path": rules_path.display().to_string(),
                        "written": !dry_run && err.is_none()
                    }));
                }

                if err.is_none() {
                    match write_skills_bundle(&plugin_dir.join("skills"), dry_run) {
                        Ok(skill_files) => files.extend(skill_files),
                        Err(e) => err = Some(e),
                    }
                }

                if err.is_some() {
                    all_ok = false;
                }
                json!({
                    "host": "antigravity",
                    "ok": err.is_none(),
                    "plugin_dir": plugin_dir.display().to_string(),
                    "files": files,
                    "error": err
                })
            }
            PluginHost::Claude => {
                let mcp_path = home.join(".claude.json");
                let skills_root = home.join(".claude").join("skills");
                install_standard_json_host(
                    "claude",
                    &mcp_path,
                    "mcpServers",
                    &mcp_entry,
                    &skills_root,
                    false,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Cursor => {
                let mcp_path = home.join(".cursor").join("mcp.json");
                let skills_root = home.join(".cursor").join("skills");
                install_standard_json_host(
                    "cursor",
                    &mcp_path,
                    "mcpServers",
                    &mcp_entry,
                    &skills_root,
                    false,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Windsurf => {
                let mcp_path = home
                    .join(".codeium")
                    .join("windsurf")
                    .join("mcp_config.json");
                let skills_root = home.join(".codeium").join("windsurf").join("skills");
                install_standard_json_host(
                    "windsurf",
                    &mcp_path,
                    "mcpServers",
                    &mcp_entry,
                    &skills_root,
                    false,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Zed => {
                let mcp_path = zed_settings_path(home, use_env_overrides);
                let skills_root = home.join(".agents").join("skills");
                install_standard_json_host(
                    "zed",
                    &mcp_path,
                    "context_servers",
                    &mcp_entry,
                    &skills_root,
                    true,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Codex => {
                let config_path = codex_config_path(home, use_env_overrides);
                let skills_root = home.join(".agents").join("skills");
                let mut files = Vec::new();
                let mut err: Option<String> = None;

                match merge_codex_toml_entry(&config_path, bin_path, &args, dry_run) {
                    Ok((written, _)) => files.push(json!({
                        "kind": "mcp_config",
                        "path": config_path.display().to_string(),
                        "written": written
                    })),
                    Err(e) => err = Some(e),
                }

                if err.is_none() {
                    match write_skills_bundle(&skills_root, dry_run) {
                        Ok(skill_files) => files.extend(skill_files),
                        Err(e) => err = Some(e),
                    }
                }

                if err.is_some() {
                    all_ok = false;
                }
                json!({
                    "host": "codex",
                    "ok": err.is_none(),
                    "files": files,
                    "error": err
                })
            }
            PluginHost::All => unreachable!(),
        };
        target_reports.push(report);
    }

    json!({
        "ok": all_ok,
        "dry_run": dry_run,
        "mcp_entry": mcp_entry,
        "embedded_skills": ["shellmind-vision", "vision-control", "vision-inspect"],
        "targets": target_reports
    })
}

#[allow(clippy::too_many_arguments)]
fn install_standard_json_host(
    host_name: &str,
    mcp_path: &Path,
    top_key: &str,
    mcp_entry: &Value,
    skills_root: &Path,
    allow_jsonc: bool,
    dry_run: bool,
    all_ok: &mut bool,
) -> Value {
    let mut files = Vec::new();
    let mut err: Option<String> = None;

    match merge_json_mcp_entry(mcp_path, top_key, mcp_entry, allow_jsonc, dry_run) {
        Ok((written, _)) => files.push(json!({
            "kind": "mcp_config",
            "path": mcp_path.display().to_string(),
            "top_key": top_key,
            "written": written
        })),
        Err(e) => err = Some(e),
    }

    if err.is_none() {
        match write_skills_bundle(skills_root, dry_run) {
            Ok(skill_files) => files.extend(skill_files),
            Err(e) => err = Some(e),
        }
    }

    if err.is_some() {
        *all_ok = false;
    }

    json!({
        "host": host_name,
        "ok": err.is_none(),
        "files": files,
        "error": err
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_destructive_jsonc_and_toml_install_preserves_comments_permissions_and_backups() {
        let home = std::env::temp_dir().join(format!("smv-plugin-inst-{}", Uuid::new_v4()));
        fs::create_dir_all(&home).unwrap();

        // Pre-seed existing Cursor (0600), Zed (JSONC with comments & trailing comma), and Codex (with comments)
        let cursor_cfg = home.join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_cfg.parent().unwrap()).unwrap();
        fs::write(
            &cursor_cfg,
            r#"{"mcpServers":{"existing-db":{"command":"db-mcp"}}}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cursor_cfg, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let zed_cfg = zed_settings_path(&home, false);
        fs::create_dir_all(zed_cfg.parent().unwrap()).unwrap();
        fs::write(
            &zed_cfg,
            r#"{
  // User comment with https://example.com URL
  "theme": "One Dark",
  /* Multi-line block comment */
  "context_servers": {
    "existing": { "command": "foo", },
  },
}"#,
        )
        .unwrap();

        let codex_cfg = codex_config_path(&home, false);
        fs::create_dir_all(codex_cfg.parent().unwrap()).unwrap();
        fs::write(
            &codex_cfg,
            "# User comment must survive!\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other-bin\"\n",
        )
        .unwrap();

        // Install for all 6 hosts into isolated temp home!
        let res = install_for_host_in(
            &home,
            "/usr/local/bin/shellmind-vision",
            PluginHost::All,
            false,
            false,
        );
        assert_eq!(res["ok"], Value::Bool(true), "install failed: {res}");

        // 1. Antigravity plugin bundle complete
        let agy_dir = home.join(".gemini/config/plugins/shellmind-vision");
        assert!(agy_dir.join("plugin.json").is_file());
        assert!(agy_dir.join("mcp_config.json").is_file());
        assert!(agy_dir.join("rules/AGENTS.md").is_file());
        assert!(agy_dir.join("skills/shellmind-vision/SKILL.md").is_file());
        assert!(agy_dir.join("skills/vision-control/SKILL.md").is_file());
        assert!(agy_dir.join("skills/vision-inspect/SKILL.md").is_file());

        // 2. Cursor preserved existing server + 0600 perms + created .bak
        let cursor_json: Value =
            serde_json::from_str(&fs::read_to_string(&cursor_cfg).unwrap()).unwrap();
        assert_eq!(
            cursor_json["mcpServers"]["existing-db"]["command"],
            "db-mcp"
        );
        assert_eq!(
            cursor_json["mcpServers"]["shellmind-vision"]["args"],
            json!(["stdio"])
        );
        assert!(
            cursor_cfg
                .with_file_name("mcp.json.shellmind.bak")
                .is_file()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&cursor_cfg).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "existing 0600 permissions must be preserved");
        }

        // 3. Zed JSONC parsed cleanly, preserved theme & existing context_server
        let zed_json: Value = serde_json::from_str(&fs::read_to_string(&zed_cfg).unwrap()).unwrap();
        assert_eq!(zed_json["theme"], "One Dark");
        assert_eq!(zed_json["context_servers"]["existing"]["command"], "foo");
        assert_eq!(
            zed_json["context_servers"]["shellmind-vision"]["command"],
            "/usr/local/bin/shellmind-vision"
        );

        // 4. Codex preserved comments + model + other server + added [mcp_servers.shellmind-vision]
        let codex_raw = fs::read_to_string(&codex_cfg).unwrap();
        assert!(
            codex_raw.contains("# User comment must survive!"),
            "toml_edit must preserve user comments! got:\n{codex_raw}"
        );
        let codex_toml: toml::Table = toml::from_str(&codex_raw).unwrap();
        assert_eq!(codex_toml["model"].as_str(), Some("o3"));
        assert!(
            codex_toml["mcp_servers"]
                .as_table()
                .unwrap()
                .contains_key("other")
        );
        assert!(
            codex_toml["mcp_servers"]
                .as_table()
                .unwrap()
                .contains_key("shellmind-vision")
        );

        let _ = fs::remove_dir_all(&home);
    }
}
