# Build environment for the Linux desktop app, so its libraries stay off the host.
FROM debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl file pkg-config cmake nodejs npm xvfb xauth \
    libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
    libxdo-dev libdbus-1-dev libssl-dev \
 && rm -rf /var/lib/apt/lists/*
