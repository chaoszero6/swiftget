#!/bin/bash
# Builds the Windows installer into target/windows/x86_64-pc-windows-gnu/release/bundle/nsis.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/cache
docker/fetch-tools.sh windows
docker/firefox-extension.sh
(cd apps/desktop && pnpm build)
exec nice docker run --rm --ulimit core=0 -u "$(id -u):$(id -g)" -e HOME="$HOME" -e CARGO_TARGET_DIR="$PWD/target/windows" \
  -e XDG_CACHE_HOME="$PWD/target/cache" -e PATH="$HOME/.cargo/bin:/usr/bin:/bin" \
  -v "$HOME/.cargo:$HOME/.cargo" -v "$HOME/.rustup:$HOME/.rustup:ro" \
  -v "$(command -v node):/opt/node:ro" -v "$PWD:$PWD" -w "$PWD/apps/desktop" swiftget-windows-build bash -euc '
    J=$(( ($(nproc) + 1) / 2 )); T=x86_64-pc-windows-gnu
    cargo build --release -p swiftget-bridge --target $T -j $J
    /opt/node node_modules/@tauri-apps/cli/tauri.js build --target $T --bundles nsis --config "{\"build\":{\"beforeBuildCommand\":\"\"}}" -- -j $J'
