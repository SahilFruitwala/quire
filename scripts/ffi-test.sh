#!/usr/bin/env bash
# C ABI checks (#145, D148):
#
#   scripts/ffi-test.sh           check include/quire.h is current, build
#                                 the library, run the C smoke test
#   scripts/ffi-test.sh --update  regenerate include/quire.h first
#
# The smoke test runs twice: linked statically under AddressSanitizer and
# LeakSanitizer (where the compiler supports them), and linked against the
# shared library. The header must also compile as C++. Needs cbindgen
# (CBINDGEN_VERSION), a C compiler (CC, default cc) and a C++ compiler
# (CXX, default c++).
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD

CBINDGEN_VERSION=0.29.2 # keep in step with ci.yml and ci-local.sh
CC=${CC:-cc}
CXX=${CXX:-c++}
ffi=crates/ffi
header=$ffi/include/quire.h
out=target/ffi-test
mkdir -p "$out"

step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }

if ! cbindgen --version 2>/dev/null | grep -q "$CBINDGEN_VERSION"; then
  step "install cbindgen $CBINDGEN_VERSION"
  cargo install --locked --quiet cbindgen --version "$CBINDGEN_VERSION"
fi

if [[ ${1:-} == --update ]]; then
  step "regenerate $header"
  (cd "$ffi" && cbindgen --quiet --config cbindgen.toml --output include/quire.h)
else
  step "check $header is current"
  (cd "$ffi" && cbindgen --quiet --config cbindgen.toml --output include/quire.h --verify) || {
    echo "$header is out of date: run scripts/ffi-test.sh --update" >&2
    exit 1
  }
fi

step "build libquire"
cargo build --quiet -p quire-ffi
lib=$root/target/debug
case "$(uname -s)" in
  Darwin) sys_libs=(-framework CoreFoundation -framework Security -lm) ;;
  *) sys_libs=(-lpthread -ldl -lm) ;;
esac

cflags=(-std=c99 -Wall -Wextra -Wpedantic -Werror -I"$ffi/include")
fixtures=$root/tests/corpus/generated

step "header compiles as C++"
printf '#include "quire.h"\n' >"$out/cxx.cpp"
"$CXX" -std=c++11 -Wall -Wextra -Werror -I"$ffi/include" -fsyntax-only "$out/cxx.cpp"

step "smoke test, static, with sanitizers"
if "$CC" -fsanitize=address,undefined -x c /dev/null -c -o /dev/null 2>/dev/null; then
  san=(-fsanitize=address,undefined -fno-omit-frame-pointer)
else
  san=()
  echo "(no sanitizer support in $CC; running without)"
fi
"$CC" "${cflags[@]}" -g "${san[@]}" "$ffi/tests/c/smoke.c" "$lib/libquire.a" "${sys_libs[@]}" -o "$out/smoke-static"
# LeakSanitizer exists on Linux only; Apple's ASan aborts if asked for it.
case "$(uname -s)" in
  Linux) export ASAN_OPTIONS=detect_leaks=1 ;;
esac
"$out/smoke-static" "$fixtures"

step "smoke test, shared"
"$CC" "${cflags[@]}" "$ffi/tests/c/smoke.c" -L"$lib" -lquire -o "$out/smoke-shared"
LD_LIBRARY_PATH="$lib" DYLD_LIBRARY_PATH="$lib" "$out/smoke-shared" "$fixtures"
