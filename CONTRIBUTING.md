# Contributing to ShellMind Vision

Thank you for contributing to **ShellMind Vision**. This project is built as a single-binary, 100% Pure-Rust cross-platform desktop vision and automation engine with strict equal parity across **Linux**, **Windows**, and **macOS**.

---

## Development Prerequisites

- **Rust `>= 1.92`** (`edition = "2024"`) with `rustfmt` and `clippy` components.
- Zero external Node.js or Python build dependencies.

## Standard Verification Checklist

Before opening a pull request, every change must pass:

```bash
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
bash -n install.sh
bash -n scripts/run_benchmarks.sh
```

## Architectural Invariants (Non-Negotiable)

1. **Zero External Runtimes:** Never add Node.js, Python, PowerShell, `osascript`, or `screencapture` CLI subprocesses. All OS integrations belong in native Rust crates (`shellmind-platform-linux`, `shellmind-platform-windows`, `shellmind-platform-macos`).
2. **Zero-Disk-Write Live Capture:** Live desktop screenshots and Set-of-Mark overlays must stay strictly in RAM (`CapturedFrame`).
3. **RAII Input Safety:** Every physical mouse drag or keyboard chord must run inside `InputGuard` so held modifiers/buttons release in LIFO order on error or panic.
4. **Script-Aware OCR Guard:** Never route non-Latin scripts (e.g., Bengali `ben`, Hindi `hin`, Arabic `ara`, Japanese `jpn`) to an English-only native or ONNX model without checking script coverage first.
5. **Silent Background Control First:** Prefer native Accessibility (`AT-SPI2` / `UIA` / `AXUIElement`) over physical pointer/keyboard injection, and preserve the zero-capture A11y fast path when `include_ocr == false`.
6. **Strict `SafetyPolicy`:** Never relax password masking (`••••••••`), blocked password-manager checks, localhost `Origin`/`Host`/Bearer gates, or `.desktop`/app allowlisting.
7. **Pedantic Rust Hygiene:** Workspace lints enforce `clippy::pedantic`, `rust_2018_idioms`, and `unsafe_code = "warn"` (confined strictly to FFI modules with `#![allow(unsafe_code)]`).

## Pull Request Workflow

1. Fork and create a focused branch (`feat/...`, `fix/...`, `docs/...`).
2. Add unit or integration tests covering new behavior or bug fixes (use `MockPlatformBackend` for OS-agnostic MCP/vision tests).
3. Update `CHANGELOG.md` under `[Unreleased]` for user-visible changes.
4. Ensure all 3-OS CI checks (`ubuntu-latest`, `windows-latest`, `macos-latest`) and `Benchmarks` pass cleanly.
