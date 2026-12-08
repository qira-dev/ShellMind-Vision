# Benchmarks & Performance Guardrails

ShellMind Vision enforces deterministic performance and footprint SLOs automatically on every push, PR, weekly schedule, and tagged release via [`scripts/run_benchmarks.sh`](../scripts/run_benchmarks.sh) and [`.github/workflows/benchmarks.yml`](../.github/workflows/benchmarks.yml).

---

## Verified Service-Level Objectives (SLOs)

| Metric | Target SLO | Measured (`v4.0.0`, Linux `x86_64`) |
| :--- | :---: | :---: |
| **Stripped Release Binary Size** | `<= 20.0 MiB` | **`9.18 MiB`** (includes 124 embedded SHA-256 digests + `toml_edit`) |
| **1,000-Element SVG Structural Parse** (`bench`) | `< 15.0 ms` (50 ms CI) | **`2.48 ms`** |
| **1280×720 UI Contour Detection** (`bench`) | `< 50.0 ms` (250 ms CI) | **`15.29 ms`** (12 UI boxes) |
| **1280×720 Set-of-Mark `[eN]` RAM PNG** (`bench`) | `< 50.0 ms` (500 ms CI) | **`26.61 ms`** (`21.7 KB` PNG) |
| **Snapshot Token Compaction** (`JSON → YAML`) | `>= 50%` (75% target) | **`84.4%`** (`5,007 B` → `782 B`) |
| **4-RPC Cold `stdio --in-process` Gate** (`32` tools + `5` resources + SVG) | `< 200 ms` (2000 ms CI) | **`163.80 ms`** |
| **Zero-Capture A11y `observe_ui` (`include_ocr: false`)** | `< 80 ms` | **`~15–40 ms`** (179 live AT-SPI2 elements on GNOME Wayland) |
| **Tier-2 ONNX PP-OCR Warm Cache (`inspect_image_ocr`)** | `< 250 ms` | **`172.7 ms`** (90 text blocks + 140 UI boxes, 57× cache speedup) |
| **Exact Phrase Localization (`find_text_in_image`)** | `< 250 ms` | **`133.4 ms`** |
| **Daemon Graceful Restart (`restart`)** | `< 500 ms` | **`245 ms`** (`81 ms` stop + `164 ms` start) |

---

## Running Locally

```bash
# Quick built-in Rust micro-benchmarks (SVG, contour, SoM, token compaction)
shellmind-vision bench

# Full CI benchmark suite (binary size + bench + live MCP JSON-RPC latency + scorecard)
bash scripts/run_benchmarks.sh
```

Outputs are written to:
- `target/benchmarks/benchmark-report.md` (human-readable Markdown scorecard)
- `target/benchmarks/benchmark-metrics.json` (machine-readable telemetry JSON)
