#!/usr/bin/env bash
set -euo pipefail

REPO="${SHELLMIND_VISION_REPO:-qira-dev/ShellMind-Vision}"
VERSION="${SHELLMIND_VISION_VERSION:-latest}"
INSTALL_DIR="${SHELLMIND_VISION_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Linux)  OS_TAG="unknown-linux-gnu" ;;
  Darwin) OS_TAG="apple-darwin" ;;
  *) echo "Unsupported OS: $OS" >&2; exit 1 ;;
esac

case "$ARCH" in
  x86_64|amd64)  ARCH_TAG="x86_64" ;;
  arm64|aarch64) ARCH_TAG="aarch64" ;;
  *) echo "Unsupported arch: $ARCH" >&2; exit 1 ;;
esac

TARGET="${ARCH_TAG}-${OS_TAG}"

if [ "$VERSION" = "latest" ]; then
  # Resolve via web redirect first (avoids unauthenticated GitHub REST API 403 rate limits).
  VERSION="$(curl -fsSI --proto '=https' --tlsv1.2 "https://github.com/${REPO}/releases/latest" \
    | tr -d '\r' \
    | sed -n 's|^[Ll]ocation: .*/releases/tag/\([^/?#]*\).*|\1|p' \
    | head -n1)"
  if [ -z "$VERSION" ]; then
    VERSION="$(curl -fsSL --proto '=https' --tlsv1.2 "https://api.github.com/repos/${REPO}/releases/latest" \
      | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' \
      | head -n1)"
  fi
fi

if [ -z "$VERSION" ]; then
  echo "Failed to resolve latest release tag for ${REPO}" >&2
  exit 1
fi

ARCHIVE="shellmind-vision-${VERSION}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading ${ARCHIVE}..."
curl -fsSL --proto '=https' --tlsv1.2 "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL --proto '=https' --tlsv1.2 "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

echo "Verifying SHA-256 checksum..."
SUM_LINE="$(awk -v target="${ARCHIVE}" '$2 == target || $2 == "*" target { print; exit }' "${TMP_DIR}/SHA256SUMS.txt")"
if [ -z "$SUM_LINE" ]; then
  echo "ERROR: checksum entry for '${ARCHIVE}' not found in SHA256SUMS.txt" >&2
  exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && printf '%s\n' "$SUM_LINE" | sha256sum -c -)
else
  (cd "$TMP_DIR" && printf '%s\n' "$SUM_LINE" | shasum -a 256 -c -)
fi

mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$INSTALL_DIR"
chmod +x "${INSTALL_DIR}/shellmind-vision"

BIN="${INSTALL_DIR}/shellmind-vision"
echo "Installed shellmind-vision to ${BIN}"

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo ""
    echo "NOTE: ${INSTALL_DIR} is not currently on your PATH. Add it with:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac

# Pre-warm default English OCR model on Linux (macOS uses Apple Vision natively for English).
if [ "$OS" = "Linux" ]; then
  echo "Provisioning default English (eng) OCR model..."
  "$BIN" lang add eng >/dev/null 2>&1 || true
  if ! command -v tesseract >/dev/null 2>&1; then
    echo "NOTE: 'tesseract' binary not found on PATH. For 124-language OCR on Linux, install it:"
    echo "  sudo apt install tesseract-ocr   # or dnf/pacman equivalent (or run 'shellmind-vision engine install')"
  fi
fi

# Start singleton daemon and print live diagnostics.
"$BIN" up || true
"$BIN" doctor || true

echo ""
echo "Next step — install MCP + Skills + Rules into your AI coding host:"
echo "  ${BIN} install-plugin --target antigravity   # or claude | cursor | windsurf | zed | codex | all"
echo "Add any secondary OCR language on demand (124 catalog models supported):"
echo "  ${BIN} lang add ben   # Bengali (auto-activates ben+eng)"
