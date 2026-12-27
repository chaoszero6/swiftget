# Desktop app libraries plus a real browser, for testing the plugin end to end.
FROM swiftget-desktop-build
RUN apt-get update && apt-get install -y --no-install-recommends chromium ffmpeg dbus-x11 python3 xdotool \
 && rm -rf /var/lib/apt/lists/*
