# Builds the Windows app and installer from Linux with the open-source MinGW and NSIS tools.
FROM debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates cmake curl file nasm nsis pkg-config \
    gcc-mingw-w64-x86-64-posix g++-mingw-w64-x86-64-posix \
 && rm -rf /var/lib/apt/lists/*
# The packaging tool insists on finding a Linux tray library, even for a Windows installer.
RUN apt-get update && apt-get install -y --no-install-recommends libayatana-appindicator3-dev \
 && rm -rf /var/lib/apt/lists/*
