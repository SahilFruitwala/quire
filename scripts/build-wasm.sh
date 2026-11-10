#!/usr/bin/env bash
# Build the npm package into crates/wasm/pkg.
set -euo pipefail
cd "$(dirname "$0")/.."

BINDGEN_VERSION=0.2.130
if ! wasm-bindgen --version 2>/dev/null | grep -q "$BINDGEN_VERSION"; then
  echo "wasm-bindgen-cli $BINDGEN_VERSION required (cargo install --locked wasm-bindgen-cli --version $BINDGEN_VERSION)" >&2
  exit 1
fi

cargo build -p quire-pdf-wasm --profile wasm-release --target wasm32-unknown-unknown
rm -rf crates/wasm/pkg
wasm-bindgen --target web --out-dir crates/wasm/pkg --out-name quire \
  target/wasm32-unknown-unknown/wasm-release/quire_pdf_wasm.wasm
wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
  crates/wasm/pkg/quire_bg.wasm -o crates/wasm/pkg/quire_bg.wasm
cp crates/wasm/js/*.js crates/wasm/js/*.d.ts crates/wasm/js/package.json crates/wasm/pkg/

size=$(wc -c < crates/wasm/pkg/quire_bg.wasm | tr -d ' ')
echo "quire_bg.wasm: $size bytes"
if [ "$size" -gt 2097152 ]; then echo "WASM exceeds 2 MB budget (D6)" >&2; exit 1; fi
