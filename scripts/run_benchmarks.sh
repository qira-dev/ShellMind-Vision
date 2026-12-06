#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

BIN="${SHELLMIND_VISION_BIN:-$ROOT_DIR/target/release/shellmind-vision}"
OUT_DIR="$ROOT_DIR/target/benchmarks"
mkdir -p "$OUT_DIR"

if [ ! -x "$BIN" ]; then
  echo "Building release binary..."
  cargo build --release --locked -p shellmind-cli
fi

# 1. Stripped binary size guardrail (<= 20 MiB)
BIN_BYTES=$(wc -c < "$BIN" | tr -d ' ')
BIN_MIB=$(python3 -c "print(f'{$BIN_BYTES / 1048576:.2f}')")
MAX_BYTES=20971520
if [ "$BIN_BYTES" -gt "$MAX_BYTES" ]; then
  echo "ERROR: release binary size ${BIN_BYTES} bytes (${BIN_MIB} MiB) exceeds 20 MiB SLO!" >&2
  exit 1
fi

# 2. Run built-in Rust micro-benchmarks (SVG, contour, SoM, token compaction)
BENCH_JSON="$("$BIN" --mock bench)"

# 3. Run offline MCP JSON-RPC protocol & SVG dogfood benchmark over stdio --in-process
MCP_TELEMETRY="$(python3 - "$BIN" "$ROOT_DIR" <<'PY'
import json, subprocess, sys, time

bin_path, root = sys.argv[1], sys.argv[2]
requests = [
    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "ci-bench", "version": "2.0"}}},
    {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
    {"jsonrpc": "2.0", "id": 3, "method": "resources/list", "params": {}},
    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "inspect_svg", "arguments": {"file_path": f"{root}/assets/wordmark-dark.svg", "include_shapes": True}}},
]
payload = "\n".join(json.dumps(r) for r in requests) + "\n"

t0 = time.perf_counter()
proc = subprocess.run(
    [bin_path, "--mock", "stdio", "--in-process"],
    input=payload,
    text=True,
    capture_output=True,
    check=True,
)
elapsed_ms = (time.perf_counter() - t0) * 1000.0

responses = {}
for line in proc.stdout.splitlines():
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if "id" in msg:
        responses[msg["id"]] = msg

server_name = responses[1]["result"]["serverInfo"]["name"]
tool_count = len(responses[2]["result"]["tools"])
resource_count = len(responses[3]["result"]["resources"])
svg_res = responses[4]["result"]["structuredContent"]

assert server_name == "shellmind-vision", f"unexpected serverInfo.name: {server_name}"
assert tool_count == 32, f"expected 32 MCP tools, got {tool_count}"
assert resource_count == 5, f"expected 5 MCP resources, got {resource_count}"
assert svg_res.get("ok") is True, f"inspect_svg failed: {svg_res}"

svg_payload = svg_res.get("svg", {})
svg_texts = len(svg_payload.get("texts", []))
svg_shapes = len(svg_payload.get("shapes", []))
assert svg_texts >= 2 and svg_shapes >= 5, f"unexpected svg dogfood counts: texts={svg_texts}, shapes={svg_shapes}"

print(json.dumps({
    "mcp_batch_4rpc_ms": round(elapsed_ms, 2),
    "server_name": server_name,
    "tool_count": tool_count,
    "resource_count": resource_count,
    "svg_dogfood_text_nodes": svg_texts,
    "svg_dogfood_shapes": svg_shapes,
}))
PY
)"

# 4. Enforce latency, contour, and token-compaction SLO gates & emit JSON + Markdown scorecard
python3 - "$OUT_DIR" "$BIN_BYTES" "$BIN_MIB" "$BENCH_JSON" "$MCP_TELEMETRY" <<'PY'
import json, platform, sys, datetime
from pathlib import Path

out_dir = Path(sys.argv[1])
bin_bytes = int(sys.argv[2])
bin_mib = float(sys.argv[3])
bench = json.loads(sys.argv[4])
mcp = json.loads(sys.argv[5])

svg_ms = float(bench["svg_1000_elements"]["elapsed_ms"])
svg_shapes = int(bench["svg_1000_elements"]["shapes_parsed"])
contour_boxes = int(bench["contour_1280x720"]["boxes_detected"])
contour_ms = float(bench["contour_1280x720"]["elapsed_ms"])
som_ms = float(bench["som_overlay_1280x720"]["elapsed_ms"])
reduction_pct = float(bench["snapshot_compaction"]["reduction_pct"])
mcp_ms = float(mcp["mcp_batch_4rpc_ms"])

# Hard SLO assertions so regressions fail CI instead of passing silently.
assert svg_shapes == 1000, f"expected 1000 SVG shapes parsed, got {svg_shapes}"
assert svg_ms <= 50.0, f"SVG 1000-element parse {svg_ms}ms exceeded 50ms CI SLO"
assert contour_boxes >= 12, f"expected >= 12 contour boxes detected, got {contour_boxes}"
assert contour_ms <= 250.0, f"contour 1280x720 {contour_ms}ms exceeded 250ms CI SLO"
assert som_ms <= 500.0, f"SoM PNG render {som_ms}ms exceeded 500ms CI SLO"
assert reduction_pct >= 50.0, f"snapshot YAML compaction {reduction_pct}% below 50% SLO"
assert mcp_ms <= 2000.0, f"4-RPC cold stdio batch {mcp_ms}ms exceeded 2000ms CI SLO"

metrics = {
    "timestamp_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "platform": f"{platform.system().lower()}-{platform.machine()}",
    "binary_bytes": bin_bytes,
    "binary_mib": bin_mib,
    "binary_slo_mib": 20.0,
    "slos_passed": True,
    "rust_microbench": bench,
    "mcp_stdio_gate": mcp,
}

(out_dir / "benchmark-metrics.json").write_text(json.dumps(metrics, indent=2) + "\n")

md = f"""# ShellMind Vision — Benchmark Scorecard

- **Timestamp (UTC):** `{metrics['timestamp_utc']}`
- **Runner Platform:** `{metrics['platform']}`
- **Release Binary Size:** **`{bin_mib:.2f} MiB`** (`{bin_bytes:,}` bytes — SLO `<= 20.0 MiB`: **PASS**)
- **SVG 1,000-Element Parse:** **`{svg_ms:.2f} ms`** (`{svg_shapes}` shapes — CI SLO `<= 50 ms`: **PASS**)
- **Contour UI Detection (1280x720):** **`{contour_ms:.2f} ms`** (`{contour_boxes}` boxes — CI SLO `<= 250 ms`: **PASS**)
- **Set-of-Mark PNG Render (1280x720):** **`{som_ms:.2f} ms`** (CI SLO `<= 500 ms`: **PASS**)
- **Snapshot YAML Token Compaction:** **`{reduction_pct:.1f}%`** reduction (SLO `>= 50%`: **PASS**)
- **MCP Protocol Gate (`stdio --in-process`):** **`{mcp['tool_count']}` tools**, **`{mcp['resource_count']}` resources**, 4-RPC cold batch in **`{mcp_ms:.2f} ms`** (**PASS**)
- **SVG Dogfood (`assets/wordmark-dark.svg`):** `{mcp['svg_dogfood_text_nodes']}` text nodes, `{mcp['svg_dogfood_shapes']}` geometric shapes

## Rust Vision Core Micro-Benchmarks

```json
{json.dumps(bench, indent=2)}
```
"""
(out_dir / "benchmark-report.md").write_text(md)
print(md)
PY
