#!/bin/bash
# Makes the Firefox build of the plugin: target/extension-firefox and target/swiftget-firefox.xpi.
set -eu
cd "$(dirname "$0")/.."
O=target/extension-firefox
rm -rf "$O" target/swiftget-firefox.xpi; cp -r extension "$O"; rm -f "$O"/*.test.mjs
python3 -I - "$O/manifest.json" <<'P'
import json, sys
m = json.load(open(sys.argv[1]))
for key in ("key", "minimum_chrome_version"):
    del m[key]
# Firefox runs background code as a page rather than a service worker.
m["background"] = {"scripts": [m["background"]["service_worker"]], "type": "module"}
m["browser_specific_settings"] = {"gecko": {
    "id": "plugin@swiftget.app", "strict_min_version": "128.0",
    "data_collection_permissions": {"required": ["none"]},
}}
json.dump(m, open(sys.argv[1], "w"), indent=2)
P
(cd "$O" && python3 -I -m zipfile -c ../swiftget-firefox.xpi ./*)
