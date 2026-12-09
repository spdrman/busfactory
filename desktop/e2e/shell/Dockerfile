# The desktop toolchain (desktop/Dockerfile.linux, or an image built from it) plus what tauri-driver
# needs to drive the real shell: WebKitGTK's WebDriver and tauri-driver itself.
ARG BASE=busfactory-desktop-linux
FROM ${BASE}
RUN apt-get update && apt-get install -y --no-install-recommends webkit2gtk-driver \
    && rm -rf /var/lib/apt/lists/* \
    && CARGO_TARGET_DIR=/tmp/driver-build cargo install tauri-driver --version 2.0.5 --locked --root /usr/local \
    && rm -rf /tmp/driver-build
