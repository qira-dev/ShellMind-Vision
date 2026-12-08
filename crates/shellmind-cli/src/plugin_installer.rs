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
    /// Visual Studio Code user-level `mcp.json` (native MCP support).
    Vscode,
    /// Cline (VS Code extension) MCP settings + `.clinerules`.
    Cline,
    /// OpenCode (`~/.config/opencode/opencode.json`).
    Opencode,
    /// Universal fallback: print JSON + TOML snippets without touching disk.
    PrintMcp,
    All,
}

impl PluginHost {
    /// All real on-disk hosts (excludes the `All` selector and the disk-free `PrintMcp`).
    pub const fn all_hosts() -> [Self; 9] {
        [
            Self::Antigravity,
            Self::Claude,
            Self::Cursor,
            Self::Windsurf,
            Self::Zed,
            Self::Codex,
            Self::Vscode,
            Self::Cline,
            Self::Opencode,
        ]
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
            Self::Windsurf => "windsurf",
            Self::Zed => "zed",
            Self::Codex => "codex",
            Self::Vscode => "vscode",
            Self::Cline => "cline",
            Self::Opencode => "opencode",
            Self::PrintMcp => "print-mcp",
            Self::All => "all",
        }
    }
}

/// VS Code user config directory (platform-correct; deterministic under a test `home`).
fn vscode_user_dir(home: &Path, use_env_overrides: bool) -> PathBuf {
    if use_env_overrides {
        #[cfg(target_os = "windows")]
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("Code").join("User");
        }
        #[cfg(target_os = "macos")]
        {
            return home
                .join("Library")
                .join("Application Support")
                .join("Code")
                .join("User");
        }
    }
    home.join(".config").join("Code").join("User")
}

/// Cline MCP settings path inside VS Code's extension global storage.
fn cline_mcp_path(home: &Path, use_env_overrides: bool) -> PathBuf {
    vscode_user_dir(home, use_env_overrides)
        .join("globalStorage")
        .join("saoudrizwan.claude-dev")
        .join("settings")
        .join("cline_mcp_settings.json")
}

fn opencode_config_path(home: &Path, use_env_overrides: bool) -> PathBuf {
    if use_env_overrides
        && let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("opencode").join("opencode.json");
    }
    home.join(".config").join("opencode").join("opencode.json")
}

/// Ready-to-paste MCP configuration snippets for arbitrary/unsupported agents.
pub fn print_mcp_snippets(bin_path: &str, in_process: bool) -> Value {
    let args = if in_process {
        json!(["stdio", "--in-process"])
    } else {
        json!(["stdio"])
    };
    let entry = json!({
        "shellmind-vision": { "command": bin_path, "args": args }
    });
    let servers = json!({ "mcpServers": entry });
    let context = json!({ "context_servers": entry });
    let toml_args = if in_process {
        "\"stdio\", \"--in-process\""
    } else {
        "\"stdio\""
    };
    json!({
        "host": "print-mcp",
        "json": serde_json::to_string_pretty(&servers).unwrap_or_default(),
        "toml": format!("[mcp_servers.shellmind-vision]\ncommand = \"{bin_path}\"\nargs = [{toml_args}]\n"),
        "zed_context_servers": serde_json::to_string_pretty(&context).unwrap_or_default(),
    })
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn prop_name_eq(prop: &jsonc_parser::ast::ObjectProp<'_>, name: &str) -> bool {
    match &prop.name {
        jsonc_parser::ast::ObjectPropName::String(lit) => lit.value == name,
        jsonc_parser::ast::ObjectPropName::Word(lit) => lit.value == name,
    }
}

/// Expands a JSON property range to include its separating comma and surrounding
/// whitespace so removal never leaves dangling commas, while comments elsewhere are byte
/// preserved (the text is spliced, never re-serialized).
fn expand_property_removal_range(raw: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = raw.as_bytes();
    let mut after = end;
    while after < bytes.len() && matches!(bytes[after], b' ' | b'\t' | b'\r' | b'\n') {
        after += 1;
    }
    if after < bytes.len() && bytes[after] == b',' {
        after += 1;
        while after < bytes.len() && matches!(bytes[after], b' ' | b'\t' | b'\r') {
            after += 1;
        }
        if after < bytes.len() && bytes[after] == b'\n' {
            after += 1;
        }
        return (start, after);
    }
    // Last property in the object: drop the preceding comma instead.
    let mut before = start;
    while before > 0 && matches!(bytes[before - 1], b' ' | b'\t' | b'\r' | b'\n') {
        before -= 1;
    }
    if before > 0 && bytes[before - 1] == b',' {
        before -= 1;
        while before > 0 && matches!(bytes[before - 1], b' ' | b'\t') {
            before -= 1;
        }
        return (before, end);
    }
    (start, end)
}

/// Removes one `{"<top_key>": {"<key>": ...}}` property from a JSON/JSONC file by splicing
/// the original text, so every other server entry AND every comment survives byte-for-byte.
/// Returns `(removed, written)`.
fn remove_jsonc_key(
    path: &Path,
    top_key: &str,
    key: &str,
    dry_run: bool,
) -> Result<(bool, bool), String> {
    if !path.is_file() {
        return Ok((false, false));
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok((false, false));
    }
    let parsed = jsonc_parser::parse_to_ast(
        &raw,
        &jsonc_parser::CollectOptions::default(),
        &jsonc_parser::ParseOptions::default(),
    )
    .map_err(|e| {
        format!(
            "refusing to rewrite invalid JSON/JSONC in '{}': {e}",
            path.display()
        )
    })?;
    let Some(jsonc_parser::ast::Value::Object(root)) = parsed.value else {
        return Err(format!(
            "refusing to rewrite non-object root in '{}'",
            path.display()
        ));
    };
    let Some(top) = root.properties.iter().find(|p| prop_name_eq(p, top_key)) else {
        return Ok((false, false));
    };
    let jsonc_parser::ast::Value::Object(container) = &top.value else {
        return Ok((false, false));
    };
    let Some(target) = container.properties.iter().find(|p| prop_name_eq(p, key)) else {
        return Ok((false, false));
    };
    let (start, end) = expand_property_removal_range(&raw, target.range.start, target.range.end);
    let mut updated = String::with_capacity(raw.len());
    updated.push_str(&raw[..start]);
    updated.push_str(&raw[end..]);
    if !dry_run {
        atomic_write_file(path, &updated, true)
            .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
    }
    Ok((true, !dry_run))
}

/// Removes `[mcp_servers.shellmind-vision]` from a Codex TOML config via `toml_edit`,
/// preserving all comments, formatting, and other MCP servers.
fn remove_codex_toml_key(path: &Path, dry_run: bool) -> Result<(bool, bool), String> {
    if !path.is_file() {
        return Ok((false, false));
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = raw.parse().map_err(|e| {
        format!(
            "refusing to rewrite invalid TOML in '{}': {e}",
            path.display()
        )
    })?;
    let mut removed = false;
    if let Some(servers) = doc
        .get_mut("mcp_servers")
        .and_then(toml_edit::Item::as_table_like_mut)
    {
        removed = servers.remove("shellmind-vision").is_some();
    }
    if removed && !dry_run {
        atomic_write_file(path, &doc.to_string(), true)
            .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
    }
    Ok((removed, removed && !dry_run))
}

/// Removes one directory tree non-destructively (through the OS trash is not used here; the
/// path is exclusively a ShellMind-owned directory).
fn remove_dir_if_exists(path: &Path, dry_run: bool) -> bool {
    if !path.exists() {
        return false;
    }
    if !dry_run {
        let _ = fs::remove_dir_all(path);
    }
    true
}

fn remove_file_if_exists(path: &Path, dry_run: bool) -> bool {
    if !path.is_file() {
        return false;
    }
    if !dry_run {
        let _ = fs::remove_file(path);
    }
    true
}

/// Non-destructively removes ONLY the `shellmind-vision` entries (MCP keys, skills, rules)
/// from all detected hosts, preserving every other MCP server and all comments. Optionally
/// purges the model cache. Returns a structured report.
pub fn uninstall_from_hosts_in(
    home: &Path,
    hosts: &[PluginHost],
    purge_cache: bool,
    dry_run: bool,
    use_env_overrides: bool,
    cache_dir: Option<&Path>,
) -> Value {
    let mut targets = Vec::new();
    let mut all_ok = true;

    for host in hosts {
        let mut files: Vec<Value> = Vec::new();
        let mut err: Option<String> = None;
        let mut removed_any = false;

        macro_rules! json_removal {
            ($path:expr, $top:expr) => {{
                let path = $path;
                match remove_jsonc_key(&path, $top, "shellmind-vision", dry_run) {
                    Ok((removed, written)) => {
                        removed_any |= removed;
                        files.push(json!({
                            "kind": "mcp_config",
                            "path": path.display().to_string(),
                            "removed": removed,
                            "written": written
                        }));
                    }
                    Err(e) => err = Some(e),
                }
            }};
        }

        match host {
            PluginHost::Antigravity => {
                let plugin_dir = home
                    .join(".gemini")
                    .join("config")
                    .join("plugins")
                    .join("shellmind-vision");
                let removed = remove_dir_if_exists(&plugin_dir, dry_run);
                removed_any |= removed;
                files.push(json!({
                    "kind": "plugin_dir",
                    "path": plugin_dir.display().to_string(),
                    "removed": removed
                }));
            }
            PluginHost::Claude => {
                json_removal!(home.join(".claude.json"), "mcpServers");
            }
            PluginHost::Cursor => {
                json_removal!(home.join(".cursor").join("mcp.json"), "mcpServers");
            }
            PluginHost::Windsurf => {
                json_removal!(
                    home.join(".codeium")
                        .join("windsurf")
                        .join("mcp_config.json"),
                    "mcpServers"
                );
            }
            PluginHost::Zed => {
                json_removal!(
                    zed_settings_path(home, use_env_overrides),
                    "context_servers"
                );
            }
            PluginHost::Codex => {
                let config_path = codex_config_path(home, use_env_overrides);
                match remove_codex_toml_key(&config_path, dry_run) {
                    Ok((removed, written)) => {
                        removed_any |= removed;
                        files.push(json!({
                            "kind": "mcp_config",
                            "path": config_path.display().to_string(),
                            "removed": removed,
                            "written": written
                        }));
                    }
                    Err(e) => err = Some(e),
                }
            }
            PluginHost::Vscode => {
                json_removal!(
                    vscode_user_dir(home, use_env_overrides).join("mcp.json"),
                    "servers"
                );
            }
            PluginHost::Cline => {
                json_removal!(cline_mcp_path(home, use_env_overrides), "mcpServers");
                let rules_path = home.join(".clinerules").join("shellmind-vision.md");
                let removed = remove_file_if_exists(&rules_path, dry_run);
                removed_any |= removed;
                files.push(json!({
                    "kind": "rules",
                    "path": rules_path.display().to_string(),
                    "removed": removed
                }));
            }
            PluginHost::Opencode => {
                json_removal!(opencode_config_path(home, use_env_overrides), "mcp");
            }
            PluginHost::PrintMcp | PluginHost::All => {}
        }

        // Remove the three embedded skills from every conventional skills root.
        for skills_root in [
            home.join(".agents").join("skills"),
            home.join(".claude").join("skills"),
            home.join(".cursor").join("skills"),
            home.join(".codeium").join("windsurf").join("skills"),
        ] {
            for skill in ["shellmind-vision", "vision-control", "vision-inspect"] {
                let dir = skills_root.join(skill);
                if remove_dir_if_exists(&dir, dry_run) {
                    removed_any = true;
                    files.push(json!({
                        "kind": "skill",
                        "path": dir.display().to_string(),
                        "removed": true
                    }));
                }
            }
        }

        if err.is_some() {
            all_ok = false;
        }
        targets.push(json!({
            "host": host.label(),
            "ok": err.is_none(),
            "removed_any": removed_any,
            "files": files,
            "error": err
        }));
    }

    let cache = cache_dir.map(|dir| {
        let removed = if purge_cache {
            remove_dir_if_exists(dir, dry_run)
        } else {
            false
        };
        json!({
            "kind": "cache",
            "path": dir.display().to_string(),
            "purged": removed && !dry_run,
            "dry_run": dry_run
        })
    });

    json!({
        "ok": all_ok,
        "dry_run": dry_run,
        "purge_cache": purge_cache,
        "targets": targets,
        "cache": cache
    })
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
    if allow_jsonc
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return merge_jsonc_mcp_entry(path, top_key, entry, dry_run);
    }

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

/// Returns the leading whitespace of the line containing byte `pos`.
fn line_indent(raw: &str, pos: usize) -> String {
    let line_start = raw[..pos].rfind('\n').map_or(0, |i| i + 1);
    raw[line_start..pos]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// Scans a JSON fragment for a top-level `,` outside strings and comments.
fn has_comma_outside_comments(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if c == b',' {
            return true;
        }
        i += 1;
    }
    false
}

/// Non-destructively merges the `shellmind-vision` entry into a JSON/JSONC config by
/// splicing the original text, preserving every user comment byte-for-byte (unlike a
/// strip-and-reserialize cycle).
fn merge_jsonc_mcp_entry(
    path: &Path,
    top_key: &str,
    entry: &Value,
    dry_run: bool,
) -> Result<(bool, String), String> {
    use jsonc_parser::ast::Value as JsoncValue;
    use jsonc_parser::common::Ranged;

    let entry_text =
        serde_json::to_string(entry).map_err(|e| format!("serialize MCP entry failed: {e}"))?;
    let raw = if path.is_file() {
        fs::read_to_string(path).map_err(|e| format!("failed reading '{}': {e}", path.display()))?
    } else {
        String::new()
    };

    // Fresh/empty file: no comments exist yet, so plain pretty JSON is correct.
    if raw.trim().is_empty() {
        let mut servers = Map::new();
        servers.insert("shellmind-vision".to_string(), entry.clone());
        let mut root = Map::new();
        root.insert(top_key.to_string(), Value::Object(servers));
        let serialized = serde_json::to_string_pretty(&Value::Object(root))
            .map_err(|e| format!("serialize JSON for '{}': {e}", path.display()))?;
        if !dry_run {
            atomic_write_file(path, &format!("{serialized}\n"), true)
                .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
        }
        return Ok((!dry_run, serialized));
    }

    let parsed = jsonc_parser::parse_to_ast(
        &raw,
        &jsonc_parser::CollectOptions::default(),
        &jsonc_parser::ParseOptions::default(),
    )
    .map_err(|e| {
        format!(
            "refusing to overwrite invalid JSONC in '{}': {e}",
            path.display()
        )
    })?;
    let Some(JsoncValue::Object(root)) = parsed.value else {
        return Err(format!(
            "refusing to overwrite non-object JSON root in '{}'",
            path.display()
        ));
    };

    let updated: String;
    if let Some(top) = root.properties.iter().find(|p| prop_name_eq(p, top_key)) {
        let JsoncValue::Object(container) = &top.value else {
            return Err(format!(
                "expected JSON object at '{top_key}' in '{}'",
                path.display()
            ));
        };
        if let Some(existing) = container
            .properties
            .iter()
            .find(|p| prop_name_eq(p, "shellmind-vision"))
        {
            // Replace only the existing entry's value text.
            let range = existing.value.range();
            updated = format!("{}{}{}", &raw[..range.start], entry_text, &raw[range.end..]);
        } else {
            // Insert a new property immediately before the container's closing brace.
            let close = container.range.end.saturating_sub(1);
            let close_indent = line_indent(&raw, close);
            let property_indent = container.properties.first().map_or_else(
                || format!("{close_indent}  "),
                |prop| line_indent(&raw, prop.range.start),
            );
            let trailing_comma = container
                .properties
                .last()
                .is_some_and(|prop| has_comma_outside_comments(&raw[prop.range.end..close]));
            let comma = if container.properties.is_empty() || trailing_comma {
                ""
            } else {
                ","
            };
            updated = format!(
                "{}{comma}\n{property_indent}\"shellmind-vision\": {entry_text}\n{close_indent}{}",
                &raw[..close],
                &raw[close..]
            );
        }
    } else {
        // Insert an entire `top_key` object before the root's closing brace.
        let close = root.range.end.saturating_sub(1);
        let close_indent = line_indent(&raw, close);
        let property_indent = root.properties.first().map_or_else(
            || format!("{close_indent}  "),
            |prop| line_indent(&raw, prop.range.start),
        );
        let trailing_comma = root
            .properties
            .last()
            .is_some_and(|prop| has_comma_outside_comments(&raw[prop.range.end..close]));
        let comma = if root.properties.is_empty() || trailing_comma {
            ""
        } else {
            ","
        };
        updated = format!(
            "{}{comma}\n{property_indent}\"{top_key}\": {{\n{property_indent}  \"shellmind-vision\": {entry_text}\n{property_indent}}}\n{close_indent}{}",
            &raw[..close],
            &raw[close..]
        );
    }

    if !dry_run {
        atomic_write_file(path, &updated, true)
            .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
    }
    Ok((!dry_run, updated))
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
        PluginHost::All => PluginHost::all_hosts().to_vec(),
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
            PluginHost::Vscode => {
                let mcp_path = vscode_user_dir(home, use_env_overrides).join("mcp.json");
                let skills_root = home.join(".agents").join("skills");
                install_standard_json_host(
                    "vscode",
                    &mcp_path,
                    "servers",
                    &mcp_entry,
                    &skills_root,
                    true,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::Cline => {
                let mcp_path = cline_mcp_path(home, use_env_overrides);
                let skills_root = home.join(".agents").join("skills");
                let rules_path = home.join(".clinerules").join("shellmind-vision.md");
                let mut report = install_standard_json_host(
                    "cline",
                    &mcp_path,
                    "mcpServers",
                    &mcp_entry,
                    &skills_root,
                    true,
                    dry_run,
                    &mut all_ok,
                );
                let mut rules_ok = true;
                if !dry_run && let Err(e) = atomic_write_file(&rules_path, AGENTS_RULES_MD, false) {
                    rules_ok = false;
                    all_ok = false;
                    report["error"] = json!(format!("write .clinerules: {e}"));
                }
                if let Some(files) = report.get_mut("files").and_then(Value::as_array_mut) {
                    files.push(json!({
                        "kind": "rules",
                        "path": rules_path.display().to_string(),
                        "written": !dry_run && rules_ok
                    }));
                }
                report["ok"] = json!(rules_ok && report["ok"].as_bool().unwrap_or(false));
                report
            }
            PluginHost::Opencode => {
                let mcp_path = opencode_config_path(home, use_env_overrides);
                let skills_root = home.join(".agents").join("skills");
                install_standard_json_host(
                    "opencode",
                    &mcp_path,
                    "mcp",
                    &mcp_entry,
                    &skills_root,
                    true,
                    dry_run,
                    &mut all_ok,
                )
            }
            PluginHost::PrintMcp => print_mcp_snippets(bin_path, in_process),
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

        // 3. Zed JSONC parsed cleanly, preserved comments, theme & existing context_server
        let zed_raw = fs::read_to_string(&zed_cfg).unwrap();
        let zed_json: Value = serde_json::from_str(&strip_jsonc(&zed_raw)).unwrap();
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

#[cfg(test)]
mod uninstall_tests {
    use super::*;

    const BIN: &str = "/usr/local/bin/shellmind-vision";

    #[test]
    fn install_and_uninstall_roundtrip_preserves_other_servers_and_comments_across_all_hosts() {
        let home = std::env::temp_dir().join(format!("smv-plugin-uninst-{}", Uuid::new_v4()));
        fs::create_dir_all(&home).unwrap();

        // ---- Pre-seed every host with an existing server + comments. ----
        let claude = home.join(".claude.json");
        fs::write(
            &claude,
            r#"{"mcpServers":{"other-claude":{"command":"a"}}}"#,
        )
        .unwrap();

        let cursor = home.join(".cursor/mcp.json");
        fs::create_dir_all(cursor.parent().unwrap()).unwrap();
        fs::write(
            &cursor,
            r#"{"mcpServers":{"other-cursor":{"command":"b"}}}"#,
        )
        .unwrap();

        let windsurf = home.join(".codeium/windsurf/mcp_config.json");
        fs::create_dir_all(windsurf.parent().unwrap()).unwrap();
        fs::write(
            &windsurf,
            r#"{"mcpServers":{"other-windsurf":{"command":"c"}}}"#,
        )
        .unwrap();

        let zed = zed_settings_path(&home, false);
        fs::create_dir_all(zed.parent().unwrap()).unwrap();
        fs::write(
            &zed,
            "{\n  // keep this comment\n  \"theme\": \"One Dark\",\n  \"context_servers\": {\n    \"other-zed\": { \"command\": \"d\" },\n  },\n}\n",
        )
        .unwrap();

        let codex = codex_config_path(&home, false);
        fs::create_dir_all(codex.parent().unwrap()).unwrap();
        fs::write(
            &codex,
            "# keep codex comment\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"e\"\n",
        )
        .unwrap();

        let vscode = vscode_user_dir(&home, false).join("mcp.json");
        fs::create_dir_all(vscode.parent().unwrap()).unwrap();
        fs::write(
            &vscode,
            "{\n  // keep vscode comment\n  \"servers\": {\n    \"other-vscode\": { \"command\": \"f\" },\n  },\n}\n",
        )
        .unwrap();

        let cline = cline_mcp_path(&home, false);
        fs::create_dir_all(cline.parent().unwrap()).unwrap();
        fs::write(&cline, r#"{"mcpServers":{"other-cline":{"command":"g"}}}"#).unwrap();

        let opencode = opencode_config_path(&home, false);
        fs::create_dir_all(opencode.parent().unwrap()).unwrap();
        fs::write(
            &opencode,
            "{\n  // keep opencode comment\n  \"mcp\": {\n    \"other-opencode\": { \"command\": \"h\" },\n  },\n}\n",
        )
        .unwrap();

        let agy_plugin = home.join(".gemini/config/plugins/shellmind-vision");
        fs::create_dir_all(&agy_plugin).unwrap();
        fs::write(agy_plugin.join("plugin.json"), "{}").unwrap();

        // ---- Install for every host. ----
        let install = install_for_host_in(&home, BIN, PluginHost::All, false, false);
        assert_eq!(
            install["ok"],
            Value::Bool(true),
            "install failed: {install}"
        );

        for path in [&claude, &cursor, &windsurf, &vscode, &cline, &opencode] {
            let text = fs::read_to_string(path).unwrap();
            assert!(
                text.contains("\"shellmind-vision\""),
                "missing shellmind entry in {}",
                path.display()
            );
        }
        assert!(
            fs::read_to_string(&zed)
                .unwrap()
                .contains("\"shellmind-vision\"")
        );
        assert!(
            fs::read_to_string(&codex)
                .unwrap()
                .contains("shellmind-vision")
        );
        assert!(home.join(".clinerules/shellmind-vision.md").is_file());
        assert!(
            home.join(".agents/skills/shellmind-vision/SKILL.md")
                .is_file()
        );

        // ---- Uninstall from every host (dry-run first must be side-effect free). ----
        let dry =
            uninstall_from_hosts_in(&home, &PluginHost::all_hosts(), false, true, false, None);
        assert_eq!(dry["ok"], Value::Bool(true));
        assert!(
            fs::read_to_string(&cursor)
                .unwrap()
                .contains("shellmind-vision"),
            "dry run must not modify files"
        );

        let report =
            uninstall_from_hosts_in(&home, &PluginHost::all_hosts(), false, false, false, None);
        assert_eq!(
            report["ok"],
            Value::Bool(true),
            "uninstall failed: {report}"
        );

        // ---- shellmind-vision keys are gone; other servers/comments survive byte-for-byte. ----
        let claude_text = fs::read_to_string(&claude).unwrap();
        assert!(!claude_text.contains("shellmind-vision"));
        assert!(claude_text.contains("other-claude"));

        let cursor_text = fs::read_to_string(&cursor).unwrap();
        assert!(!cursor_text.contains("shellmind-vision"));
        assert!(cursor_text.contains("other-cursor"));

        let windsurf_text = fs::read_to_string(&windsurf).unwrap();
        assert!(!windsurf_text.contains("shellmind-vision"));
        assert!(windsurf_text.contains("other-windsurf"));

        let zed_text = fs::read_to_string(&zed).unwrap();
        assert!(!zed_text.contains("shellmind-vision"));
        assert!(zed_text.contains("other-zed"));
        assert!(
            zed_text.contains("// keep this comment"),
            "Zed JSONC comments must be preserved: {zed_text}"
        );
        assert!(zed_text.contains("\"theme\": \"One Dark\""));

        let codex_text = fs::read_to_string(&codex).unwrap();
        assert!(!codex_text.contains("shellmind-vision"));
        assert!(codex_text.contains("[mcp_servers.other]"));
        assert!(
            codex_text.contains("# keep codex comment"),
            "Codex TOML comments must be preserved: {codex_text}"
        );

        let vscode_text = fs::read_to_string(&vscode).unwrap();
        assert!(!vscode_text.contains("shellmind-vision"));
        assert!(vscode_text.contains("other-vscode"));
        assert!(
            vscode_text.contains("// keep vscode comment"),
            "VS Code JSONC comments must be preserved: {vscode_text}"
        );

        let cline_text = fs::read_to_string(&cline).unwrap();
        assert!(!cline_text.contains("shellmind-vision"));
        assert!(cline_text.contains("other-cline"));

        let opencode_text = fs::read_to_string(&opencode).unwrap();
        assert!(!opencode_text.contains("shellmind-vision"));
        assert!(opencode_text.contains("other-opencode"));
        assert!(
            opencode_text.contains("// keep opencode comment"),
            "OpenCode JSONC comments must be preserved: {opencode_text}"
        );

        // ShellMind-owned skills/rules/plugin dirs are removed; unrelated ones are untouched.
        assert!(!home.join(".agents/skills/shellmind-vision").exists());
        assert!(!home.join(".agents/skills/vision-control").exists());
        assert!(!home.join(".clinerules/shellmind-vision.md").exists());
        assert!(!agy_plugin.exists());

        // Every JSON file still parses after comment-preserving splicing.
        for path in [&claude, &cursor, &windsurf, &vscode, &cline, &opencode] {
            let text = fs::read_to_string(path).unwrap();
            let cleaned = strip_jsonc(&text);
            serde_json::from_str::<Value>(&cleaned).unwrap_or_else(|e| {
                panic!("invalid JSON after uninstall in {}: {e}", path.display())
            });
        }
        // Zed JSONC still parses.
        serde_json::from_str::<Value>(&strip_jsonc(&fs::read_to_string(&zed).unwrap()))
            .expect("valid Zed JSONC after uninstall");
        // Codex TOML still parses.
        let _: toml_edit::DocumentMut = fs::read_to_string(&codex).unwrap().parse().unwrap();

        // PrintMcp never touches disk and yields ready-to-paste snippets.
        let snippets = print_mcp_snippets(BIN, false);
        assert!(snippets["json"].as_str().unwrap().contains("mcpServers"));
        assert!(
            snippets["toml"]
                .as_str()
                .unwrap()
                .contains("[mcp_servers.shellmind-vision]")
        );

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn uninstall_preserves_cache_dir_when_purge_cache_is_false() {
        let base =
            std::env::temp_dir().join(format!("smv-uninstall-cache-{}", uuid::Uuid::new_v4()));
        let home = base.join("home");
        let cache = base.join("cache");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let sentinel = cache.join("eng.traineddata");
        fs::write(&sentinel, b"model-bytes").unwrap();

        let report = uninstall_from_hosts_in(&home, &[], false, false, false, Some(&cache));
        assert!(
            sentinel.is_file(),
            "cache directory must NOT be deleted when purge_cache=false"
        );
        assert_eq!(report["cache"]["purged"], false);

        let purged = uninstall_from_hosts_in(&home, &[], true, false, false, Some(&cache));
        assert!(
            !cache.exists(),
            "cache directory must be deleted when purge_cache=true"
        );
        assert_eq!(purged["cache"]["purged"], true);

        let _ = fs::remove_dir_all(&base);
    }
}
