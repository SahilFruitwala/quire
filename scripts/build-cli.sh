#!/usr/bin/env bash
# A download of the command-line tool (D302): build `quire` for release,
# pack it with its README and the licences into
# dist/quire-cli-<os>-<arch>.tar.gz (.zip on Windows), then unpack that and
# try the tool.
#
#   scripts/build-cli.sh           for this machine
#   scripts/build-cli.sh --macos   for macOS arm64 and x86_64, from Linux
#
# --macos needs cargo-zigbuild and Zig (pip install cargo-zigbuild ziglang),
# which bring the libraries to link with, so no Mac or Apple SDK is needed.
# What it builds can't be run here, so it isn't tried.
set -euo pipefail
cd "$(dirname "$0")/.."

macos=0
case "${1:-}" in
  "") ;;
  --macos) macos=1 ;;
  *) echo "unknown argument: $1" >&2; exit 2 ;;
esac

export CARGO_PROFILE_RELEASE_STRIP=symbols
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

pack() { # binary, name of the download
  local dir=$work/$2
  mkdir "$dir"
  cp "$1" LICENSE THIRD_PARTY_NOTICES THIRD_PARTY_LICENSES "$dir/"
  cp crates/cli/README.md "$dir/README.md"
  case "$2" in
    *-windows-*)
      archive=dist/$2.zip
      rm -f "$archive"
      (cd "$work" && 7z a -bso0 -tzip "$2.zip" "$2")
      mv "$work/$2.zip" "$archive" ;;
    *)
      archive=dist/$2.tar.gz
      tar -C "$work" -czf "$archive" "$2" ;;
  esac
  echo "built $archive ($(wc -c < "$archive") bytes)"
}

if [ "$macos" = 1 ]; then
  for arch in arm64 x86_64; do
    # The oldest macOS each runs on, as for the wheels.
    if [ "$arch" = arm64 ]; then target=aarch64-apple-darwin min=11.0; else target=x86_64-apple-darwin min=10.12; fi
    MACOSX_DEPLOYMENT_TARGET=$min cargo zigbuild --release --quiet --locked -p quire-cli --target "$target"
    pack "target/$target/release/quire" "quire-cli-macos-$arch"
  done
  exit
fi

case "$(uname -s)" in
  Darwin) os=macos exe=quire ;;
  MINGW* | MSYS* | CYGWIN*)
    os=windows exe=quire.exe
    # The C runtime goes inside, so the tool runs without Microsoft's
    # redistributable installed.
    export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" ;;
  *) os=linux exe=quire ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) arch=arm64 ;;
  *) arch=x86_64 ;;
esac
cargo build --release --quiet --locked -p quire-cli
name=quire-cli-$os-$arch
pack "target/release/$exe" "$name"

# Try the tool as someone who downloaded it gets it.
root=$PWD
mkdir "$work/try"
cd "$work/try"
case "$archive" in
  *.zip) 7z x -bso0 "$root/$archive" ;;
  *) tar -xzf "$root/$archive" ;;
esac
quire() { "./$name/$exe" "$@"; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
[ "$(quire --version | tr -d '\r')" = "quire $version" ]
cp "$root/tests/corpus/generated/classic.pdf" in.pdf
quire info in.pdf > /dev/null
quire merge in.pdf in.pdf -o merged.pdf
quire compress merged.pdf -o small.pdf
quire text small.pdf > small.txt
quire render small.pdf -o page.png --pages 1
[ -s small.txt ] && [ -s page.png ]
echo "download ok: $(quire --version)"
