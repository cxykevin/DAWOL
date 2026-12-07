#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! rustup target list --installed | grep -qx 'wasm32-unknown-unknown'; then
  echo "missing wasm target: rustup target add wasm32-unknown-unknown" >&2
  exit 1
fi

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "missing wasm-bindgen: cargo install wasm-bindgen-cli" >&2
  exit 1
fi

cargo build -p daw-app --target wasm32-unknown-unknown --release
wasm-bindgen \
  --target web \
  --out-dir pkg \
  --out-name daw_app \
  target/wasm32-unknown-unknown/release/daw_app.wasm

echo "built: pkg/daw_app.js + pkg/daw_app_bg.wasm"
echo "serve: python3 -m http.server 8080 --directory web"
