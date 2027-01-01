#!/usr/bin/env bash
# Build the npm package into crates/wasm/pkg.
set -euo pipefail
cd "$(dirname "$0")/.."

BINDGEN_VERSION=0.2.130
if ! wasm-bindgen --version 2>/dev/null | grep -q "$BINDGEN_VERSION"; then
  echo "wasm-bindgen-cli $BINDGEN_VERSION required (cargo install --locked wasm-bindgen-cli --version $BINDGEN_VERSION)" >&2
  exit 1
fi

# The core is built with WebAssembly SIMD (D158): every current browser has
# it (Chrome and Firefox since 2021, Safari since 16.4), and the package
# needs it to load. The codecs module has it too since D170, for the
# JPEG 2000 decoder's SIMD paths.
# LLVM's inliner threshold is 100 here, not the opt-level 2 default of 225
# (D130, D275): the default inlines every feature into its callers' giant
# functions, and 100 is over 100 KB smaller with render, text, save, merge
# and compress times unchanged within noise.
# Panic messages name dependencies' source files by their full path. Cutting
# the registry directory off saves 1.2 KB and keeps the builder's home
# directory out of the published file (D275). The fetch makes sure the
# directory is there to be found; rustflags can't hold a path with a space.
cargo fetch --locked --target wasm32-unknown-unknown
REMAP=""
for dir in "${CARGO_HOME:-${HOME:-}/.cargo}"/registry/src/*/; do
  if [[ -d $dir && $dir != *[[:space:]]* ]]; then
    REMAP="$REMAP --remap-path-prefix=$dir="
  fi
done
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128 -C llvm-args=-inline-threshold=100$REMAP" \
  cargo build -p quire-pdf-wasm --profile wasm-release --target wasm32-unknown-unknown
rm -rf crates/wasm/pkg
wasm-bindgen --target web --out-dir crates/wasm/pkg --out-name quire \
  target/wasm32-unknown-unknown/wasm-release/quire_pdf_wasm.wasm
# V8 compiles a function when it is first called (D195, #267), so a feature
# that is inlined into a function every call runs is compiled by the first
# call. wasm-opt inlines every function that has one caller, whatever its
# size, and undoes `#[inline(never)]`: the functions below (the save
# options' planners, merge, the other formats, the xref rebuild, the
# encryption code) are kept apart. Patterns match the demangled names
# wasm-bindgen leaves in the name section; one that matches nothing is
# silently ignored, so check with `node --trace-wasm-compilation-times`
# that a first `open` + `save` compiles about 150 KB of function bodies.
# From `cmyk8_to_srgb8` on they are loops over an image's pixels: V8 optimizes a function once
# it has been called a few times, so a loop in one that runs once an image
# stays slow (D261).
# --merge-similar-functions, after -O3, keeps one body for functions that
# differ only in constants: 10 KB smaller, speed unchanged (D260).
KEEP_APART=(
  '*::merge::merge_with' '*::formats::open_as' '*::xref::reconstruct' '*::xref::scan'
  '*::clean::plan' '*::fontsubset::plan' '*::recolor::plan' '*::vectors::plan'
  '*::images::placements' '*::images::matte_plan' '*::images::finish' '*::images::recompress'
  '*::writer::trimmed_stream' '*Document>::save_incremental' '*Document>::mend_*' '*::compress::dedup'
  '*::crypt::Crypt>::new' '*::encrypt::Encrypter>::new'
  '*::colour::cmyk8_to_srgb8' '*::image::masked_cmyk*' '*::image::ycck_to_cmyk'
  '*::filters::undo_row'
  '*::image::rgb_row' '*::image::unpack' '*::image::known_blocks' '*::image::masked_blocks*'
  '*::image::add_*' '*::image::average*' '*::image::levels' '*::draw::turn_band*'
  '*::image::byte_row' '*::image::bit_row'
)
NO_INLINE=()
for p in "${KEEP_APART[@]}"; do NO_INLINE+=("--no-inline=$p"); done
# --reorder-functions, after -O3, numbers the most-called functions first, so
# most calls name theirs in one byte, not two: 22 KB smaller, with the same
# function bodies (D244).
# The producers section says which tools built the file; nothing reads it
# (D275). The target-features one stays: a wasm-opt run on the package does.
wasm-opt "${NO_INLINE[@]}" -O3 --merge-similar-functions --reorder-functions --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd --strip-producers \
  crates/wasm/pkg/quire_bg.wasm -o crates/wasm/pkg/quire_bg.wasm
cp crates/wasm/js/*.js crates/wasm/js/*.d.ts crates/wasm/js/package.json crates/wasm/js/README.md crates/wasm/pkg/
cp LICENSE THIRD_PARTY_NOTICES THIRD_PARTY_LICENSES crates/wasm/pkg/

size=$(wc -c < crates/wasm/pkg/quire_bg.wasm | tr -d ' ')
echo "quire_bg.wasm: $size bytes"
if [ "$size" -gt 2752512 ]; then echo "WASM exceeds 2.625 MiB budget (D6, D130, D213, D242, D307)" >&2; exit 1; fi

# The optional codecs module (D68, D112) into crates/codecs/pkg.
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128$REMAP" \
  cargo build -p quire-codecs-wasm --profile wasm-release --target wasm32-unknown-unknown
rm -rf crates/codecs/pkg
wasm-bindgen --target web --out-dir crates/codecs/pkg --out-name quire_codecs \
  target/wasm32-unknown-unknown/wasm-release/quire_codecs_wasm.wasm
wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  crates/codecs/pkg/quire_codecs_bg.wasm -o crates/codecs/pkg/quire_codecs_bg.wasm
cp crates/codecs/js/*.js crates/codecs/js/*.d.ts crates/codecs/js/package.json crates/codecs/js/README.md crates/codecs/pkg/

# The optional shaping module (D273), a second module of the codecs package,
# built for size.
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128$REMAP" \
  cargo build -p quire-shaping-wasm --profile wasm-size --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir crates/codecs/pkg --out-name quire_shaping \
  target/wasm32-unknown-unknown/wasm-size/quire_shaping_wasm.wasm
wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  crates/codecs/pkg/quire_shaping_bg.wasm -o crates/codecs/pkg/quire_shaping_bg.wasm
cp crates/shaping/js/*.js crates/shaping/js/*.d.ts crates/codecs/pkg/
cp LICENSE THIRD_PARTY_NOTICES THIRD_PARTY_LICENSES crates/codecs/pkg/
echo "quire_codecs_bg.wasm: $(wc -c < crates/codecs/pkg/quire_codecs_bg.wasm | tr -d ' ') bytes"
echo "quire_shaping_bg.wasm: $(wc -c < crates/codecs/pkg/quire_shaping_bg.wasm | tr -d ' ') bytes"

# The optional TrueType instructions module (D303), into crates/codecs/pkg
# too, built for size as the shaping module is.
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128$REMAP" \
  cargo build -p quire-instructions-wasm --profile wasm-size --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir crates/codecs/pkg --out-name quire_instructions \
  target/wasm32-unknown-unknown/wasm-size/quire_instructions_wasm.wasm
wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  crates/codecs/pkg/quire_instructions_bg.wasm -o crates/codecs/pkg/quire_instructions_bg.wasm
cp crates/instructions/js/*.js crates/instructions/js/*.d.ts crates/codecs/pkg/
echo "quire_instructions_bg.wasm: $(wc -c < crates/codecs/pkg/quire_instructions_bg.wasm | tr -d ' ') bytes"

# The optional signature verification module (D279) into crates/codecs/pkg
# too, so this must run after the codecs module, which empties that directory.
# It has its own profile (opt-level "s", the hashes at 3) and -Oz, so none of
# this reaches the other modules.
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128" \
  cargo build -p quire-signatures-wasm --profile wasm-signatures --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir crates/codecs/pkg --out-name quire_signatures \
  target/wasm32-unknown-unknown/wasm-signatures/quire_signatures_wasm.wasm
wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  crates/codecs/pkg/quire_signatures_bg.wasm -o crates/codecs/pkg/quire_signatures_bg.wasm
cp crates/signatures/js/*.js crates/signatures/js/*.d.ts crates/codecs/pkg/
size=$(wc -c < crates/codecs/pkg/quire_signatures_bg.wasm | tr -d ' ')
echo "quire_signatures_bg.wasm: $size bytes"
if [ "$size" -gt 750000 ]; then echo "signatures WASM exceeds its 750,000-byte budget (D279)" >&2; exit 1; fi

# The optional barcode module (D298), into crates/codecs/pkg too. Built for
# speed, not as signatures are: reading is 1.7 times as fast as at opt-level
# "s", for 45 KB more compressed.
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128$REMAP" \
  cargo build -p quire-barcodes-wasm --profile wasm-release --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir crates/codecs/pkg --out-name quire_barcodes \
  target/wasm32-unknown-unknown/wasm-release/quire_barcodes_wasm.wasm
wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  crates/codecs/pkg/quire_barcodes_bg.wasm -o crates/codecs/pkg/quire_barcodes_bg.wasm
cp crates/barcodes/js/*.js crates/barcodes/js/*.d.ts crates/codecs/pkg/
size=$(wc -c < crates/codecs/pkg/quire_barcodes_bg.wasm | tr -d ' ')
echo "quire_barcodes_bg.wasm: $size bytes"
if [ "$size" -gt 1450000 ]; then echo "barcodes WASM exceeds its 1,450,000-byte budget (D298)" >&2; exit 1; fi

# The optional Word module (D315), into crates/codecs/pkg too. Built as
# signatures is: "z" is 130 KB smaller but 1.7 times as slow on pages with
# pictures, and speed-first is 265 KB larger for half as fast again.
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS:-} -C target-feature=+simd128$REMAP" \
  cargo build -p quire-word-wasm --profile wasm-signatures --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir crates/codecs/pkg --out-name quire_word \
  target/wasm32-unknown-unknown/wasm-signatures/quire_word_wasm.wasm
wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  crates/codecs/pkg/quire_word_bg.wasm -o crates/codecs/pkg/quire_word_bg.wasm
cp crates/word/js/*.js crates/word/js/*.d.ts crates/codecs/pkg/
size=$(wc -c < crates/codecs/pkg/quire_word_bg.wasm | tr -d ' ')
echo "quire_word_bg.wasm: $size bytes"
if [ "$size" -gt 2010000 ]; then echo "Word WASM exceeds its 2,010,000-byte budget (D315)" >&2; exit 1; fi
