#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
set -euo pipefail

# Pin the engine and toolchain; update only with a reviewed PR.
QUICKJS_NG_VERSION="${QUICKJS_NG_VERSION:-v0.10.1}"
EMSDK_VERSION="${EMSDK_VERSION:-3.1.64}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENDOR="$ROOT/vendor/quickjs-ng"
OUT="$ROOT/web/static/js/quickjs.wasm"

if ! command -v emcc >/dev/null 2>&1; then
  cat >&2 <<EOF
emsdk not found.

  1. install emsdk ${EMSDK_VERSION}
  2. source ./emsdk_env.sh
  3. re-run: $0

Planned output: $OUT
Planned engine: quickjs-ng ${QUICKJS_NG_VERSION} (MIT)
EOF
  exit 1
fi

if [ ! -d "$VENDOR" ]; then
  cat >&2 <<EOF
vendor/quickjs-ng is not initialized.
Add it as a pinned git submodule at ${QUICKJS_NG_VERSION}, then re-run.
EOF
  exit 1
fi

mkdir -p "$(dirname "$OUT")"
# The exact source list is pinned with the submodule; keep this script as the
# single build entry point so CI and local builds stay identical.
echo "quickjs build is intentionally gated until the M0.1 prototype lands." >&2
echo "expected output: $OUT" >&2
exit 1
