use std::fs;
use std::path::PathBuf;

use shellmind_mcp::all_tool_definitions;

const EXPECTED_RESOURCES: [&str; 5] = [
    "vision://monitors",
    "vision://windows",
    "vision://focused",
    "vision://snapshot/latest",
    "vision://capabilities",
];

#[test]
fn readme_and_mcp_docs_stay_synced_with_compiled_tool_and_resource_catalog() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");

    let readme = fs::read_to_string(workspace_root.join("README.md")).expect("read README.md");
    let mcp_doc = fs::read_to_string(workspace_root.join("docs/mcp.md")).expect("read docs/mcp.md");

    let tools = all_tool_definitions();
    assert_eq!(
        tools.len(),
        32,
        "expected 32 compiled MCP tools in shellmind-mcp"
    );

    for tool in &tools {
        let needle = format!("`{}`", tool.name);
        assert!(
            readme.contains(&needle),
            "README.md is missing compiled MCP tool {}",
            tool.name
        );
        assert!(
            mcp_doc.contains(&needle),
            "docs/mcp.md is missing compiled MCP tool {}",
            tool.name
        );
    }

    for uri in EXPECTED_RESOURCES {
        let needle = format!("`{uri}`");
        assert!(
            readme.contains(&needle),
            "README.md is missing MCP resource {uri}"
        );
        assert!(
            mcp_doc.contains(&needle),
            "docs/mcp.md is missing MCP resource {uri}"
        );
    }
}
