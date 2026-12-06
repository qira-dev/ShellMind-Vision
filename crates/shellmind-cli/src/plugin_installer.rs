//! Universal multi-host MCP plugin, skill, and rule installer with compile-time embedded assets
//! and safe non-destructive atomic JSON/TOML merging across all 6 major AI coding hosts.

use std::fs;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use serde_json::{Map, Value, json};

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

fn atomic_write_file(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!("{file_name}.shellmind.tmp"));
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Non-destructively merges `root[top_key]["shellmind-vision"] = entry` into an existing JSON file,
/// preserving all other user MCP servers and editor settings.
fn merge_json_mcp_entry(
    path: &Path,
    top_key: &str,
    entry: &Value,
    dry_run: bool,
) -> Result<(bool, String), String> {
    let mut root: Value = if path.is_file() {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
        if raw.trim().is_empty() {
            Value::Object(Map::new())
        } else {
            serde_json::from_str(&raw).map_err(|e| {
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
        atomic_write_file(path, &format!("{serialized}\n"))
            .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
        return Ok((true, serialized));
    }
    Ok((false, serialized))
}

/// Non-destructively merges `[mcp_servers.shellmind-vision]` into `~/.codex/config.toml`,
/// preserving all other Codex settings and MCP servers.
fn merge_codex_toml_entry(
    path: &Path,
    bin_path: &str,
    args: &[&str],
    dry_run: bool,
) -> Result<(bool, String), String> {
    let mut doc: toml::Table = if path.is_file() {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
        if raw.trim().is_empty() {
            toml::Table::new()
        } else {
            toml::from_str(&raw).map_err(|e| {
                format!(
                    "refusing to overwrite invalid TOML in '{}': {e}",
                    path.display()
                )
            })?
        }
    } else {
        toml::Table::new()
    };

    let mcp_servers = doc
        .entry("mcp_servers".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let servers_table = mcp_servers.as_table_mut().ok_or_else(|| {
        format!(
            "expected TOML table at [mcp_servers] in '{}'",
            path.display()
        )
    })?;

    let mut entry = toml::Table::new();
    entry.insert(
        "command".to_string(),
        toml::Value::String(bin_path.to_string()),
    );
    entry.insert(
        "args".to_string(),
        toml::Value::Array(
            args.iter()
                .map(|a| toml::Value::String((*a).to_string()))
                .collect(),
        ),
    );
    servers_table.insert("shellmind-vision".to_string(), toml::Value::Table(entry));

    let serialized = toml::to_string_pretty(&doc)
        .map_err(|e| format!("serialize TOML for '{}': {e}", path.display()))?;
    if !dry_run {
        atomic_write_file(path, &serialized)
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
            atomic_write_file(&dest, body)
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

fn zed_settings_path(home: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Zed").join("settings.json");
        }
    }
    home.join(".config").join("zed").join("settings.json")
}

fn codex_config_path(home: &Path) -> PathBuf {
    if let Some(codex_home) = std::env::var_os("CODEX_HOME") {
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
    install_for_host_in(&home, &bin_path, host, dry_run, in_process)
}

/// Deterministic, testable implementation rooted at `home`.
pub fn install_for_host_in(
    home: &Path,
    bin_path: &str,
    host: PluginHost,
    dry_run: bool,
    in_process: bool,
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
                    && let Err(e) = atomic_write_file(&manifest_path, ANTIGRAVITY_PLUGIN_JSON)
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
                    match merge_json_mcp_entry(&mcp_path, "mcpServers", &mcp_entry, dry_run) {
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
                    if !dry_run && let Err(e) = atomic_write_file(&rules_path, AGENTS_RULES_MD) {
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
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Zed => {
                let mcp_path = zed_settings_path(home);
                let skills_root = home.join(".agents").join("skills");
                install_standard_json_host(
                    "zed",
                    &mcp_path,
                    "context_servers",
                    &mcp_entry,
                    &skills_root,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Codex => {
                let config_path = codex_config_path(home);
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

fn install_standard_json_host(
    host_name: &str,
    mcp_path: &Path,
    top_key: &str,
    mcp_entry: &Value,
    skills_root: &Path,
    dry_run: bool,
    all_ok: &mut bool,
) -> Value {
    let mut files = Vec::new();
    let mut err: Option<String> = None;

    match merge_json_mcp_entry(mcp_path, top_key, mcp_entry, dry_run) {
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
    fn non_destructive_json_and_toml_install_preserves_existing_servers_and_writes_skills() {
        let home = std::env::temp_dir().join(format!(
            "smv-plugin-inst-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&home).unwrap();

        // Pre-seed existing Cursor, Zed, and Codex configs to prove we NEVER clobber them!
        let cursor_cfg = home.join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_cfg.parent().unwrap()).unwrap();
        fs::write(
            &cursor_cfg,
            r#"{"mcpServers":{"existing-db":{"command":"db-mcp"}}}"#,
        )
        .unwrap();

        let zed_cfg = zed_settings_path(&home);
        fs::create_dir_all(zed_cfg.parent().unwrap()).unwrap();
        fs::write(
            &zed_cfg,
            r#"{"theme":"One Dark","context_servers":{"existing":{"command":"foo"}}}"#,
        )
        .unwrap();

        let codex_cfg = home.join(".codex").join("config.toml");
        fs::create_dir_all(codex_cfg.parent().unwrap()).unwrap();
        fs::write(
            &codex_cfg,
            "model = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other-bin\"\n",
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

        // 2. Cursor preserved existing server + added shellmind-vision + skills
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
            home.join(".cursor/skills/vision-inspect/SKILL.md")
                .is_file()
        );

        // 3. Zed preserved theme & existing context_server + added shellmind-vision under context_servers
        let zed_json: Value = serde_json::from_str(&fs::read_to_string(&zed_cfg).unwrap()).unwrap();
        assert_eq!(zed_json["theme"], "One Dark");
        assert_eq!(zed_json["context_servers"]["existing"]["command"], "foo");
        assert_eq!(
            zed_json["context_servers"]["shellmind-vision"]["command"],
            "/usr/local/bin/shellmind-vision"
        );

        // 4. Codex preserved model & other server + added [mcp_servers.shellmind-vision]
        let codex_toml: toml::Table =
            toml::from_str(&fs::read_to_string(&codex_cfg).unwrap()).unwrap();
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
