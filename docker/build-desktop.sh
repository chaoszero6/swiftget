#!/bin/bash
# Compiles the Linux desktop app and browser helper into target/desktop. Extra arguments go to cargo.
set -eu
cd "$(dirname "$0")/.."
exec nice docker run --rm -u "$(id -u):$(id -g)" -e HOME="$HOME" -e CARGO_TARGET_DIR=target/desktop \
  -e PATH="$HOME/.cargo/bin:/usr/bin:/bin" -v "$HOME/.cargo:$HOME/.cargo" -v "$HOME/.rustup:$HOME/.rustup:ro" \
  -v "$PWD:$PWD" -w "$PWD" swiftget-desktop-build \
  cargo "${1:-build}" -p swiftget-bridge -p swiftget-desktop --features swiftget-desktop/custom-protocol \
  -j "$(( ($(nproc) + 1) / 2 ))" "${@:2}"
