#!/usr/bin/env bash
# Run the CI workflow (.github/workflows/ci.yml) on this machine.
#
#   scripts/ci-local.sh            all three jobs: rust, wasm, fuzz
#   scripts/ci-local.sh rust wasm  only the jobs named
#
# Tools are pinned to the versions ci.yml uses and installed once into
# .tools/ (gitignored): cargo-deny, wasm-bindgen-cli, cargo-fuzz (via
# cargo install), binaryen, qpdf, a Python venv with pyHanko, fontTools and pytest,
# and Node 24 when PATH has an older one. On macOS, qpdf comes from PATH
# (brew install qpdf).
#
# FUZZ_SECONDS (default 60) sets each fuzz target's run time and FUZZ_JOBS
# (default: half the cores) how many run at once. Not covered: the Version
# workflow's PR-body marker check, which needs a PR.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD

# Keep these in step with ci.yml.
QPDF_VERSION=12.4.2
BINARYEN_VERSION=133
WASM_BINDGEN_VERSION=0.2.130
CARGO_DENY_VERSION=0.20.2
CBINDGEN_VERSION=0.29.2 # also in scripts/ffi-test.sh
CARGO_FUZZ_VERSION=0.13.2
PYHANKO_VERSION=0.38.1
FONTTOOLS_VERSION=4.60.1
PYTEST_VERSION=9.1.1
NODE_MAJOR=24
FUZZ_TARGETS=(parse_object xref document save merge inflate content render text font draw vectors clean wire formats signatures extract partial barcode docx)

tools=$root/.tools
mkdir -p "$tools/bin"
export PATH="$tools/venv/bin:$tools/node/bin:$tools/bin:$PATH"
os=$(uname -s)
arch=$(uname -m)

step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }

cargo_tool() { # crate version binary
  if ! "$tools/bin/$3" --version 2>/dev/null | grep -q "$2"; then
    step "install $1 $2"
    cargo install --locked --quiet --root "$tools" "$1" --version "$2"
  fi
}

setup_binaryen() {
  if wasm-opt --version 2>/dev/null | grep -q "version $BINARYEN_VERSION"; then return; fi
  case "$os-$arch" in
    Linux-x86_64) plat=x86_64-linux ;;
    Linux-aarch64) plat=aarch64-linux ;;
    Darwin-arm64) plat=arm64-macos ;;
    Darwin-x86_64) plat=x86_64-macos ;;
    *) echo "no binaryen build for $os-$arch; put wasm-opt $BINARYEN_VERSION on PATH" >&2; exit 1 ;;
  esac
  step "install binaryen $BINARYEN_VERSION"
  rm -rf "$tools/binaryen"
  mkdir -p "$tools/binaryen"
  curl -fsSL --retry 4 --retry-all-errors "https://github.com/WebAssembly/binaryen/releases/download/version_${BINARYEN_VERSION}/binaryen-version_${BINARYEN_VERSION}-${plat}.tar.gz" \
    | tar xz -C "$tools/binaryen" --strip-components 1
  ln -sf "$tools/binaryen/bin/wasm-opt" "$tools/bin/wasm-opt"
}

setup_qpdf() {
  if qpdf --version 2>/dev/null | grep -q "$QPDF_VERSION"; then return; fi
  if [ "$os-$arch" != Linux-x86_64 ]; then
    if command -v qpdf >/dev/null; then
      echo "note: using $(qpdf --version | head -1); CI uses $QPDF_VERSION" >&2
      return
    fi
    echo "qpdf not found; install it (brew install qpdf)" >&2
    exit 1
  fi
  step "install qpdf $QPDF_VERSION"
  rm -rf "$tools/qpdf" && mkdir -p "$tools/qpdf"
  curl -fsSL --retry 4 --retry-all-errors -o "$tools/qpdf.zip" "https://github.com/qpdf/qpdf/releases/download/v${QPDF_VERSION}/qpdf-${QPDF_VERSION}-bin-linux-x86_64.zip"
  unzip -q "$tools/qpdf.zip" -d "$tools/qpdf" && rm "$tools/qpdf.zip"
  ln -sf "$(find "$tools/qpdf" -type f -name qpdf -path '*/bin/*' | head -1)" "$tools/bin/qpdf"
}

setup_python() {
  if [ ! -x "$tools/venv/bin/python3" ]; then
    step "create Python venv"
    python3 -m venv "$tools/venv"
    hash -r # bash cached the system python3; use the venv's from here on
  fi
  if ! python3 -c "import pyhanko, fontTools, pytest, sys; from importlib.metadata import version as v; sys.exit(v('pyhanko') != '$PYHANKO_VERSION' or v('fonttools') != '$FONTTOOLS_VERSION' or v('pytest') != '$PYTEST_VERSION')" 2>/dev/null; then
    step "install pyHanko $PYHANKO_VERSION, fontTools $FONTTOOLS_VERSION, pytest $PYTEST_VERSION"
    python3 -m pip install --quiet "pyhanko==$PYHANKO_VERSION" "fonttools==$FONTTOOLS_VERSION" "pytest==$PYTEST_VERSION"
  fi
}

# The binding tests use `using` declarations, which need Node 24 (as CI).
setup_node() {
  if [ "$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)" -ge "$NODE_MAJOR" ]; then return; fi
  local plat ext name z
  case "$os-$arch" in
    Linux-x86_64) plat=linux-x64; ext=tar.xz; z=J ;;
    Linux-aarch64) plat=linux-arm64; ext=tar.xz; z=J ;;
    Darwin-arm64) plat=darwin-arm64; ext=tar.gz; z=z ;;
    Darwin-x86_64) plat=darwin-x64; ext=tar.gz; z=z ;;
    *) echo "put Node $NODE_MAJOR on PATH" >&2; exit 1 ;;
  esac
  local base="https://nodejs.org/dist/latest-v$NODE_MAJOR.x"
  name=$(curl -fsSL --retry 4 --retry-all-errors "$base/SHASUMS256.txt" | awk -v s="-$plat.$ext" 'index($2, s) { print $2; exit }')
  [ -n "$name" ] || { echo "no Node $NODE_MAJOR build for $plat" >&2; exit 1; }
  step "install ${name%-"$plat.$ext"}"
  rm -rf "$tools/node" && mkdir -p "$tools/node"
  curl -fsSL --retry 4 --retry-all-errors "$base/$name" | tar "x${z}f" - -C "$tools/node" --strip-components 1
  hash -r
}

job_rust() {
  step "rust: fmt"
  cargo fmt --all --check
  step "rust: clippy"
  cargo clippy --workspace --all-targets -- -D warnings
  step "rust: test"
  cargo test --workspace
  cargo_tool cargo-deny "$CARGO_DENY_VERSION" cargo-deny
  step "rust: deny"
  cargo deny check
  python3 scripts/gen-licenses.py --check
  cargo_tool cbindgen "$CBINDGEN_VERSION" cbindgen
  step "rust: C ABI"
  scripts/ffi-test.sh
  setup_python
  step "rust: Python package"
  scripts/python-test.sh
  step "rust: Python wheel"
  scripts/build-wheel.sh
}

job_wasm() {
  cargo_tool wasm-bindgen-cli "$WASM_BINDGEN_VERSION" wasm-bindgen
  setup_binaryen
  setup_qpdf
  setup_python
  setup_node
  qpdf --version | head -1 && wasm-opt --version && echo "node $(node --version)"

  step "wasm: build (2.625 MiB size gate)"
  scripts/build-wasm.sh
  step "wasm: smoke"
  node scripts/smoke.mjs
  step "wasm: binding tests"
  node --test crates/wasm/test/*.test.mjs
  step "wasm: OCR package tests"
  node scripts/build-ocr.mjs
  node --test ocr/test/*.test.mjs
  step "wasm: fetch tier-B corpus"
  node scripts/fetch-corpus.mjs
  (cd tests/harness && npm ci --silent)
  python3 scripts/build-fonts.py --latin-only
  local gate
  for gate in run redact outline links labels attachments annotations encrypt pages layout write-text overlays vectors objects clean gray vector render; do
    step "wasm: gate $gate.mjs"
    (cd tests/harness && node "$gate.mjs")
  done
}

job_fuzz() {
  local host jobs secs t
  host=$(rustc -vV | sed -n 's/^host: //p')
  secs=${FUZZ_SECONDS:-60}
  jobs=${FUZZ_JOBS:-$(( ( $(getconf _NPROCESSORS_ONLN) + 1 ) / 2 ))}
  (cd fuzz && { rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install; })
  cargo_tool cargo-fuzz "$CARGO_FUZZ_VERSION" cargo-fuzz
  step "fuzz: build all targets"
  (cd fuzz && cargo fuzz build --target "$host")
  for t in "${FUZZ_TARGETS[@]}"; do
    mkdir -p "fuzz/corpus/$t" && cp tests/corpus/generated/*.pdf crates/core/tests/data/text-*.{tt?,otf} \
      crates/core/tests/data/images/*.{bmp,gif,tif,webp,cbz,cbt} "fuzz/corpus/$t/"
  done
  step "fuzz: ${#FUZZ_TARGETS[@]} targets, ${secs}s each, $jobs at a time (logs in fuzz/artifacts/logs)"
  mkdir -p fuzz/artifacts/logs
  printf '%s\n' "${FUZZ_TARGETS[@]}" | (cd fuzz && xargs -P "$jobs" -I{} sh -c \
    "cargo fuzz run --target '$host' {} -- -max_total_time=$secs > artifacts/logs/{}.log 2>&1 \
       && echo 'fuzz {}: ok' || { echo 'fuzz {}: FAILED (fuzz/artifacts/logs/{}.log)'; exit 1; }")
}

# Each job runs in its own process so `set -e` holds inside it.
if [ "${1:-}" = --job ]; then "job_$2"; exit; fi

jobs=("$@")
[ ${#jobs[@]} -gt 0 ] || jobs=(rust wasm fuzz)
for j in "${jobs[@]}"; do
  case "$j" in
    rust|wasm|fuzz) ;;
    *) echo "unknown job: $j (rust, wasm, fuzz)" >&2; exit 2 ;;
  esac
done
failed=()
for j in "${jobs[@]}"; do
  start=$SECONDS
  if bash "$0" --job "$j"; then
    printf '\n\033[32m%s: passed\033[0m (%ss)\n' "$j" $(( SECONDS - start ))
  else
    printf '\n\033[31m%s: FAILED\033[0m (%ss)\n' "$j" $(( SECONDS - start ))
    failed+=("$j")
  fi
done
[ ${#failed[@]} -eq 0 ] || { echo "failed: ${failed[*]}"; exit 1; }
echo "all passed: ${jobs[*]}"
