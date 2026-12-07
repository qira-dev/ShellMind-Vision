use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_shellmind-vision")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn direct_cli_windows_observe_and_inspect_svg_work_without_mcp_boilerplate() {
    // 1. `shellmind-vision --mock windows`
    let win_out = Command::new(bin_path())
        .args(["--mock", "windows"])
        .output()
        .expect("run windows");
    assert!(
        win_out.status.success(),
        "windows failed: {}",
        String::from_utf8_lossy(&win_out.stderr)
    );
    let win_json: Value = serde_json::from_slice(&win_out.stdout).expect("valid windows json");
    assert_eq!(win_json["ok"], Value::Bool(true));
    assert!(win_json["windows"].is_array());

    // 2. `shellmind-vision --mock observe --format json`
    let obs_out = Command::new(bin_path())
        .args(["--mock", "observe", "--format", "json"])
        .output()
        .expect("run observe");
    assert!(
        obs_out.status.success(),
        "observe failed: {}",
        String::from_utf8_lossy(&obs_out.stderr)
    );
    let obs_json: Value = serde_json::from_slice(&obs_out.stdout).expect("valid observe json");
    assert_eq!(obs_json["ok"], Value::Bool(true));
    assert!(obs_json["snapshot_id"].is_string());

    // 3. `shellmind-vision inspect assets/logo.svg --include-shapes`
    let svg_path = repo_root().join("assets/logo.svg");
    let svg_out = Command::new(bin_path())
        .arg("inspect")
        .arg(&svg_path)
        .arg("--include-shapes")
        .output()
        .expect("run inspect svg");
    assert!(
        svg_out.status.success(),
        "inspect svg failed: {}",
        String::from_utf8_lossy(&svg_out.stderr)
    );
    let svg_json: Value = serde_json::from_slice(&svg_out.stdout).expect("valid svg json");
    assert_eq!(svg_json["ok"], Value::Bool(true));
    assert!(svg_json["svg"]["total_elements"].as_u64().unwrap_or(0) >= 1);
}
