#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SOURCE_BIN="$SCRIPT_DIR/turbostream-client"
INSTALL_BIN="/usr/local/bin/turbostream-client"
DESKTOP_FILE="/usr/local/share/applications/turbostream-client.desktop"

run_as_root() {
    if [[ "$EUID" -eq 0 ]]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        echo "Administrator privileges are required. Install sudo or run this script as root." >&2
        exit 1
    fi
}

install_runtime_dependencies() {
    echo "Installing TurboStream runtime dependencies..."

    if command -v apt-get >/dev/null 2>&1; then
        run_as_root apt-get update
        local alsa_pkg="libasound2"
        if apt-cache show libasound2t64 >/dev/null 2>&1; then
            alsa_pkg="libasound2t64"
        fi
        run_as_root apt-get install -y --no-install-recommends \
            libsdl2-2.0-0 "$alsa_pkg" ffmpeg libva2 libva-drm2 vainfo \
            libx11-6 libxcursor1 libxrandr2 libxi6 libxkbcommon0 \
            libwayland-client0 libwayland-egl1 libgl1 libgl1-mesa-dri
        # Best-effort VA-API drivers for Intel/AMD hardware decoding
        run_as_root apt-get install -y --no-install-recommends intel-media-va-driver mesa-va-drivers || true
    elif command -v dnf >/dev/null 2>&1; then
        run_as_root dnf install -y \
            SDL2 alsa-lib ffmpeg-free-libs libva libva-utils \
            libX11 libXcursor libXrandr libXi libxkbcommon \
            wayland-client wayland-egl mesa-libGL mesa-va-drivers
    elif command -v pacman >/dev/null 2>&1; then
        run_as_root pacman -S --needed --noconfirm \
            sdl2 alsa-lib ffmpeg libva libva-utils \
            libx11 libxcursor libxrandr libxi libxkbcommon \
            wayland mesa
    elif command -v xbps-install >/dev/null 2>&1; then
        run_as_root xbps-install -Sy \
            SDL2 alsa-lib ffmpeg libva libva-utils \
            libX11 libXcursor libXrandr libXi libxkbcommon \
            wayland MesaLib mesa-vaapi
    else
        echo "No supported package manager found; skipping runtime dependency installation." >&2
    fi
}

verify_binary() {
    if [[ ! -f "$SOURCE_BIN" ]]; then
        echo "TurboStream Client binary is missing from the installer archive." >&2
        exit 1
    fi

    if [[ ! -x "$SOURCE_BIN" ]]; then
        chmod +x "$SOURCE_BIN"
    fi

    if command -v ldd >/dev/null 2>&1; then
        local missing
        missing="$(ldd "$SOURCE_BIN" | grep "not found" || true)"
        if [[ -n "$missing" ]]; then
            echo "TurboStream Client has unresolved runtime libraries:" >&2
            echo "$missing" >&2
            if echo "$missing" | grep -q "libav"; then
                echo "" >&2
                echo "This prebuilt binary was linked against a different FFmpeg SONAME than your distro provides." >&2
                echo "Download the matching TurboStream-Linux-*.tar.gz release archive (e.g. ubuntu22.04 vs ubuntu24.04)," >&2
                echo "or build locally against your system FFmpeg using ./install-linux.sh from the repository." >&2
            fi
            exit 1
        fi
    fi
}

install_client() {
    echo "Installing TurboStream Client..."
    run_as_root install -Dm755 "$SOURCE_BIN" "$INSTALL_BIN"
    run_as_root mkdir -p "$(dirname "$DESKTOP_FILE")"

    cat <<EOF | run_as_root tee "$DESKTOP_FILE" >/dev/null
[Desktop Entry]
Type=Application
Name=TurboStream Client
Comment=Low-latency encrypted remote desktop and game streaming client
Exec=$INSTALL_BIN
TryExec=$INSTALL_BIN
Terminal=false
Categories=Network;AudioVideo;
StartupNotify=true
EOF

    if command -v update-desktop-database >/dev/null 2>&1; then
        if ! run_as_root update-desktop-database "$(dirname "$DESKTOP_FILE")"; then
            echo "Warning: desktop database refresh failed; the desktop entry is still installed." >&2
        fi
    fi

    echo "TurboStream Client installed at $INSTALL_BIN"
}

uninstall_client() {
    echo "Removing TurboStream Client..."
    run_as_root rm -f "$INSTALL_BIN" "$DESKTOP_FILE"
    echo "TurboStream Client removed."
}

case "${1:-}" in
    --uninstall)
        uninstall_client
        ;;
    --no-deps)
        verify_binary
        install_client
        ;;
    --help|-h)
        echo "Usage: $0 [--no-deps|--uninstall]"
        ;;
    "")
        install_runtime_dependencies
        verify_binary
        install_client
        ;;
    *)
        echo "Unknown option: $1" >&2
        echo "Usage: $0 [--no-deps|--uninstall]" >&2
        exit 1
        ;;
esac
