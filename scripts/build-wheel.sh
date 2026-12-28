#!/usr/bin/env bash
# A Python wheel with libquire inside (#146, D157): build the release
# library, put it in the package, build a py3-none-<platform> wheel into
# dist/, then install it in a fresh venv and run the Python tests against
# it (not against the source tree).
#
#   scripts/build-wheel.sh [--target <rust triple>] [--no-test]
#   scripts/build-wheel.sh --test-only <wheel>
#
# The platform tag: on Linux manylinux_2_<N>_<arch>, N being the newest
# glibc symbol version the library uses (it links nothing else); on macOS
# macosx_<MACOSX_DEPLOYMENT_TARGET>_<arch> (default 11.0 for arm64, 10.12
# for x86_64); on Windows win_amd64 or win_arm64. QUIRE_WHEEL_PLAT
# overrides it. Needs Python 3.9+ with pip and venv (PYTHON, default
# python3), and objdump on Linux.
#
# A macOS target can be built on Linux (D304), without a test, as it can't
# run there. It needs the ziglang package (pip install ziglang) in PYTHON,
# only for its list of what macOS's libSystem exports: rustup's own lld links.
set -euo pipefail
cd "$(dirname "$0")/.."

PYTHON=${PYTHON:-python3}
test_wheel() { # wheel
  local venv vpy
  venv=$(mktemp -d)
  "$PYTHON" -m venv "$venv"
  if [ -x "$venv/bin/python" ]; then vpy=$venv/bin/python; else vpy=$venv/Scripts/python.exe; fi
  "$vpy" -m pip install --quiet "$1" pytest
  # From the repository root with importlib mode, so `import quire` finds
  # the installed wheel, not python/quire.
  QUIRE_LIBRARY= "$vpy" -m pytest -q -p no:cacheprovider --import-mode=importlib \
    -c python/pyproject.toml python/tests
  "$vpy" -c 'import quire, quire._lib as l; assert "site-packages" in l._find(), l._find(); print("wheel ok:", quire.version())'
  rm -rf "$venv"
}

target="" test=1
while [ $# -gt 0 ]; do
  case "$1" in
    --target) target=$2; shift 2 ;;
    --no-test) test=0; shift ;;
    --test-only) test_wheel "$2"; exit ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

os=$(uname -s) mac_cross=0
case "$os/$target" in
  Darwin/*) ;;
  */*-apple-darwin) os=Darwin mac_cross=1 test=0 ;;
esac
case "$os" in
  Darwin) lib=libquire.dylib ;;
  MINGW* | MSYS* | CYGWIN*) lib=quire.dll ;;
  *) lib=libquire.so ;;
esac
if [ -n "$target" ]; then
  arch=${target%%-*}
  out=target/$target/release
else
  arch=$(uname -m)
  out=target/release
fi
case "$arch" in arm64) arch=aarch64 ;; AMD64 | amd64) arch=x86_64 ;; esac

if [ "$os" = Darwin ]; then
  if [ "$arch" = aarch64 ]; then default=11.0; else default=10.12; fi
  export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-$default}
fi
if [ "$mac_cross" = 1 ]; then
  # What the linker needs of an SDK: stubs that name the system libraries and
  # their symbols. Any other library fails to link.
  sdk=$(mktemp -d)
  trap 'rm -rf "$sdk"' EXIT
  mkdir -p "$sdk/usr/lib"
  zig=$("$PYTHON" -c 'import os, ziglang; print(os.path.dirname(ziglang.__file__))')
  # lld doesn't know the arm64e.x1 targets, and takes arm64e as another
  # machine than arm64, which Apple's linker doesn't.
  sed 's/arm64e\.x1-[a-z]*,\{0,1\}//g; s/arm64e-/arm64-/g' \
    "$zig/lib/libc/darwin/libSystem.tbd" > "$sdk/usr/lib/libSystem.tbd"
  ln -s libSystem.tbd "$sdk/usr/lib/libc.tbd"
  ln -s libSystem.tbd "$sdk/usr/lib/libm.tbd"
  # Rust's std asks for libiconv but uses nothing from it.
  cat > "$sdk/usr/lib/libiconv.tbd" <<'EOF'
--- !tapi-tbd
tbd-version: 4
targets: [ x86_64-macos, arm64-macos ]
install-name: /usr/lib/libiconv.2.dylib
current-version: 7
compatibility-version: 7
...
EOF
  # rustc strips it, as Linux's strip can't. lld signs the arm64 library ad
  # hoc, without which macOS wouldn't load it.
  SDKROOT=$sdk CARGO_PROFILE_RELEASE_STRIP=symbols \
    cargo rustc --release --quiet -p quire-ffi --lib --crate-type cdylib --target "$target" \
    -- -C linker=rust-lld -C linker-flavor=ld64.lld
else
  cargo build --release --quiet -p quire-ffi ${target:+--target "$target"}
fi

rm -f python/quire/libquire.so python/quire/libquire.dylib python/quire/quire.dll
cp "$out/$lib" python/quire/
case "$os" in
  Darwin) [ "$mac_cross" = 1 ] || strip -x python/quire/$lib ;;
  MINGW* | MSYS* | CYGWIN*) ;;
  *) strip --strip-unneeded python/quire/$lib ;;
esac

if [ -z "${QUIRE_WHEEL_PLAT:-}" ]; then
  case "$os" in
    Darwin)
      mac=${MACOSX_DEPLOYMENT_TARGET//./_}
      [ "$arch" = aarch64 ] && march=arm64 || march=$arch
      QUIRE_WHEEL_PLAT=macosx_${mac}_$march ;;
    MINGW* | MSYS* | CYGWIN*)
      [ "$arch" = aarch64 ] && QUIRE_WHEEL_PLAT=win_arm64 || QUIRE_WHEEL_PLAT=win_amd64 ;;
    *)
      # The newest GLIBC_2.N the library needs; anything but glibc is an error.
      needed=$(objdump -p "python/quire/$lib" | awk '/NEEDED/ {print $2}')
      for n in $needed; do
        case "$n" in libc.so.* | libm.so.* | libdl.so.* | libpthread.so.* | librt.so.* | libgcc_s.so.* | ld-linux*) ;;
          *) echo "libquire links $n, which a manylinux wheel can't assume" >&2; exit 1 ;;
        esac
      done
      minor=$(objdump -T "python/quire/$lib" | grep -o 'GLIBC_2\.[0-9]*' | cut -d. -f2 | sort -n | tail -1)
      QUIRE_WHEEL_PLAT=manylinux_2_${minor}_$arch ;;
  esac
fi
export QUIRE_WHEEL_PLAT
echo "platform tag: $QUIRE_WHEEL_PLAT"

cp LICENSE THIRD_PARTY_NOTICES THIRD_PARTY_LICENSES python/
rm -rf python/build python/quire.egg-info
mkdir -p dist
"$PYTHON" -m pip wheel --quiet --no-deps --wheel-dir dist ./python
rm -rf python/build python/quire.egg-info
rm -f python/LICENSE python/THIRD_PARTY_NOTICES python/THIRD_PARTY_LICENSES
wheel=$(ls -t dist/quire_pdf_engine-*-py3-none-"$QUIRE_WHEEL_PLAT".whl | head -1)
echo "built $wheel ($(wc -c < "$wheel") bytes)"

if [ "$test" = 1 ]; then test_wheel "$wheel"; fi
