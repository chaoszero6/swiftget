#!/bin/bash
# Signs the APK from "build-apk.sh <target> release".
# Usage: sign-apk.sh <key folder> <new APK>. The folder holds keystore.properties with storeFile, storePassword,
# keyAlias and keyPassword. Keep it out of the project and backed up: updates must be signed with the same key.
set -eu
KEYS="${1:?key folder}/keystore.properties"; OUT=${2:?new APK}
IN="$(dirname "$0")/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk"
TOOLS=$(ls -d "${ANDROID_HOME:-$HOME/Android/Sdk}"/build-tools/* | sort -V | tail -1)
get() { sed -n "s/^$1=//p" "$KEYS"; }
STORE_PASS=$(get storePassword); KEY_PASS=$(get keyPassword); export STORE_PASS KEY_PASS
"$TOOLS/zipalign" -f -P 16 4 "$IN" "$OUT"
"$TOOLS/apksigner" sign --ks "$(get storeFile)" --ks-key-alias "$(get keyAlias)" \
  --ks-pass env:STORE_PASS --key-pass env:KEY_PASS --v4-signing-enabled false "$OUT"
"$TOOLS/apksigner" verify "$OUT"
