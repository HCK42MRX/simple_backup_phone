#!/usr/bin/env bash
set -euo pipefail

# Cross-compile universal-phone-switch for Windows (x86_64) and Linux (x86_64).
# Run from the project root on a Linux host.
#
# Prerequisites:
#   - Rust toolchain (rustup)
#   - For Windows target: mingw-w64 toolchain and the rust target installed:
#       sudo apt install mingw-w64
#       rustup target add x86_64-pc-windows-gnu
#   - For Linux target:
#       rustup target add x86_64-unknown-linux-gnu
#   - Linux GUI deps for native build (eframe/glow/glutin):
#       sudo apt install libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev \
#         libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libasound2-dev

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

DIST_DIR="$ROOT_DIR/dist"
mkdir -p "$DIST_DIR"

echo "==> Building Linux binary (x86_64-unknown-linux-gnu)..."
rustup target add x86_64-unknown-linux-gnu >/dev/null 2>&1 || true
cargo build --release --target x86_64-unknown-linux-gnu
cp -f "target/x86_64-unknown-linux-gnu/release/universal-phone-switch" \
      "$DIST_DIR/universal-phone-switch-linux-x64"
chmod +x "$DIST_DIR/universal-phone-switch-linux-x64"
echo "    -> $DIST_DIR/universal-phone-switch-linux-x64"

echo ""
echo "==> Building Windows binary (x86_64-pc-windows-gnu)..."
rustup target add x86_64-pc-windows-gnu >/dev/null 2>&1 || true
if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
  echo "ERROR: x86_64-w64-mingw32-gcc not found. Install mingw-w64 (e.g. sudo apt install mingw-w64)." >&2
  echo "Skipping Windows build."
else
  cargo build --release --target x86_64-pc-windows-gnu
  cp -f "target/x86_64-pc-windows-gnu/release/universal-phone-switch.exe" \
        "$DIST_DIR/universal-phone-switch-windows-x64.exe"
  echo "    -> $DIST_DIR/universal-phone-switch-windows-x64.exe"
fi

echo ""
echo "==> Done. Artifacts in $DIST_DIR:"
ls -lh "$DIST_DIR"
