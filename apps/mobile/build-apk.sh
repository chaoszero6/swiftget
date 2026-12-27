#!/bin/bash
# Builds a test APK, or an unsigned release APK for sign-apk.sh.
# Usage: build-apk.sh [aarch64|x86_64] [release]
set -eu
cd "$(dirname "$0")"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export NDK_HOME="${NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}"
export JAVA_HOME="${JAVA_HOME:-/usr/lib/jvm/java-21-openjdk-amd64}"
export CARGO_TARGET_DIR="$PWD/../../target/android" CARGO_BUILD_JOBS="$(( ($(nproc) + 1) / 2 ))"
if [ "${2:-}" = release ]; then
  export CARGO_PROFILE_RELEASE_STRIP=symbols
  . "$HOME/.cargo/env"
  rm -f src-tauri/gen/android/app/build/outputs/apk/universal/release/*.apk
  exec nice pnpm tauri android build --apk --target "${1:-aarch64}" --ci
fi
# A test build with a test signature, but optimised and without debugging data.
export CARGO_PROFILE_DEV_DEBUG=false CARGO_PROFILE_DEV_STRIP=symbols CARGO_PROFILE_DEV_OPT_LEVEL=2
. "$HOME/.cargo/env"
# Updating an old APK in place leaves large gaps in it.
rm -f src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
exec nice pnpm tauri android build --debug --apk --target "${1:-aarch64}" --ci
