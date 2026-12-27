#!/bin/bash
# Real-browser test: Chromium + plugin + desktop app, with no outside network.
# Usage: tests/e2e/run.sh <results folder>. Run docker/build-desktop.sh and docker/fetch-tools.sh linux first.
set -eu
P=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$1"; OUT=$(cd "$1" && pwd)
NAME=swiftget-e2e-$$
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT
# The message bus looks its user up by number.
echo "tester:x:$(id -u):$(id -g)::/work/home:/bin/bash" > "$OUT/passwd"
TOOLS=target/desktop/lib/swiftget/tools
mkdir -p "$P/$TOOLS"
timeout 100 docker run --rm --init --name "$NAME" --network none --shm-size 512m -u "$(id -u):$(id -g)" \
  -e HOME=/work/home -e OUT=/out --tmpfs /work:exec,mode=1777 -v "$OUT:/out" -v "$OUT/passwd:/etc/passwd:ro" -v "$P:$P:ro" -w "$P" \
  -v "$(command -v node):/opt/node:ro" -v "$P/target/tools/linux:$P/$TOOLS:ro" swiftget-browser-test \
  dbus-run-session -- xvfb-run -a -s "-screen 0 1100x760x24" /opt/node tests/e2e/plugin.mjs
