## Summary

- What does this PR change and why?

## Affected Crates / Layers

- [ ] `shellmind-core` (coords, refs, diff, SafetyPolicy, InputGuard)
- [ ] `shellmind-vision` (SVG, 3-tier OCR, Gate-0 languages, contour, SoM, fusion)
- [ ] `shellmind-platform-linux`
- [ ] `shellmind-platform-windows`
- [ ] `shellmind-platform-macos`
- [ ] `shellmind-mcp` (32 tools / 5 resources / HTTP / SSE / stdio)
- [ ] `shellmind-cli` (daemon, plugin installer, bench, completions)
- [ ] Docs / CI / Packaging

## Verification Checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings` passes
- [ ] `cargo test --workspace --locked` passes
- [ ] Zero live screenshot disk writes & `SafetyPolicy` redaction preserved
- [ ] Updated `CHANGELOG.md` (if user-facing)
