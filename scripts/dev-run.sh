#!/usr/bin/env bash
# Build then exec the desktop app, so bacon's job process *is* the app
# (exec, not `cargo run`: otherwise the old window survives every reload).
#
# Environment knobs:
#   CASCADE_HOME       data directory (default ~/.cascade)
#   CASCADE_DEBUG_VIEW open a view directly: dag|drawer|console|result|
#                      new-ticket|new-project|settings
#   CASCADE_NO_SEED=1  do not create the demo project
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -p cascade-app

BIN="./target/debug/cascade"
if [[ ! -x "$BIN" ]]; then
  echo "build produced no binary at $BIN" >&2
  exit 1
fi

exec "$BIN"
