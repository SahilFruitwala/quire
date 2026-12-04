#!/usr/bin/env bash
# Python package checks (#146, D149): build libquire, put it next to the
# package as a wheel would, and run the tests.
#
#   scripts/python-test.sh [pytest args]
#
# Needs Python 3.9+ with pytest (PYTHON, default python3).
set -euo pipefail
cd "$(dirname "$0")/.."

PYTHON=${PYTHON:-python3}

cargo build --quiet -p quire-ffi
case "$(uname -s)" in
  Darwin) lib=libquire.dylib ;;
  MINGW* | MSYS* | CYGWIN*) lib=quire.dll ;;
  *) lib=libquire.so ;;
esac
cp "target/debug/$lib" python/quire/
cd python
"$PYTHON" -m pytest -q "$@"
