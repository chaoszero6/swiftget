#!/bin/bash
# Builds the Linux installer (.deb) and the AppImage into target/desktop/release/bundle.
set -eu
cd "$(dirname "$0")/.."
docker/fetch-tools.sh linux
docker/firefox-extension.sh
(cd apps/desktop && pnpm build)
# An AppImage must be readable by everyone, whatever default permissions this folder hands down.
A=target/desktop/release/bundle
mkdir -p "$A"
if command -v setfacl >/dev/null; then setfacl -k "$A"; fi
exec nice docker run --rm --ulimit core=0 -u "$(id -u):$(id -g)" -e HOME="$HOME" -e CARGO_TARGET_DIR="$PWD/target/desktop" \
  -e XDG_CACHE_HOME="$PWD/target/cache" -e PATH="$HOME/.cargo/bin:/usr/bin:/bin" -v "$HOME/.cargo:$HOME/.cargo" -v "$HOME/.rustup:$HOME/.rustup:ro" \
  -v "$(command -v node):/opt/node:ro" -v "$PWD:$PWD" -w "$PWD/apps/desktop" swiftget-desktop-build bash -euc '
    export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1
    J=$(( ($(nproc) + 1) / 2 ))
    cargo build --release -p swiftget-bridge -j $J
    /opt/node node_modules/@tauri-apps/cli/tauri.js build --bundles deb --config "{\"build\":{\"beforeBuildCommand\":\"\"}}" -- -j $J
    # linuxdeploy would rewrite the video tools, so they are added afterwards, untouched.
    /opt/node node_modules/@tauri-apps/cli/tauri.js build --bundles appimage \
      --config "{\"build\":{\"beforeBuildCommand\":\"\"},\"bundle\":{\"linux\":{\"deb\":{\"files\":null}}}}" -- -j $J
    cd ../../target/desktop/release/bundle/appimage
    D=SwiftGet.AppDir/usr
    mkdir -p $D/lib/swiftget $D/share/swiftget
    cp ../../swiftget-host $D/bin/
    cp -r ../../../../tools/linux $D/lib/swiftget/tools
    cp -r ../../../../../extension ../../../../extension-firefox $D/share/swiftget/
    find $D/share/swiftget -name "*.test.mjs" -delete
    chmod -R a+rX SwiftGet.AppDir
    LDAI_OUTPUT="$PWD/SwiftGet_0.1.0_amd64.AppImage" ARCH=x86_64 tools/linuxdeploy-plugin-appimage.AppImage --appdir SwiftGet.AppDir'
