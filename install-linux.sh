#!/usr/bin/env bash
set -euo pipefail

echo "========================================================"
echo "  TurboStream Client Installer (Linux)"
echo "========================================================"

install_deps() {
    if command -v xbps-install >/dev/null 2>&1; then
        echo "[1/4] Detected Void Linux (xbps). Installing dependencies..."
        sudo xbps-install -Sy base-devel pkg-config curl openssl-devel \
            alsa-lib-devel SDL2-devel ffmpeg-devel clang libX11-devel \
            libXcursor-devel libXrandr-devel libXi-devel MesaLib-devel libva-utils
    elif command -v pacman >/dev/null 2>&1; then
        echo "[1/4] Detected Arch Linux (pacman). Installing dependencies..."
        sudo pacman -S --needed --noconfirm base-devel pkgconf curl openssl \
            alsa-lib sdl2 ffmpeg clang libx11 libxcursor libxrandr libxi mesa libva-utils
    elif command -v apt-get >/dev/null 2>&1; then
        echo "[1/4] Detected Debian/Ubuntu (apt). Installing dependencies..."
        sudo apt-get update
        sudo apt-get install -y build-essential pkg-config curl libssl-dev \
            libasound2-dev libsdl2-dev libavcodec-dev libavformat-dev \
            libavutil-dev libavdevice-dev libavfilter-dev libswresample-dev \
            libswscale-dev libclang-dev libx11-dev libxcursor-dev \
            libxrandr-dev libxi-dev libgl1-mesa-dev libva-dev vainfo
    elif command -v dnf >/dev/null 2>&1; then
        echo "[1/4] Detected Fedora (dnf). Installing dependencies..."
        sudo dnf install -y gcc gcc-c++ pkg-config curl openssl-devel \
            alsa-lib-devel SDL2-devel ffmpeg-free-devel clang libX11-devel \
            libXcursor-devel libXrandr-devel libXi-devel mesa-libGL-devel libva-utils
    else
        echo "[!] Unknown package manager. Ensure SDL2, FFmpeg (dev), ALSA, and OpenGL dev packages are installed."
    fi
}

install_rust_if_missing() {
    if ! command -v cargo >/dev/null 2>&1; then
        echo "[2/4] Rust not found. Installing via rustup..."
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
        # shellcheck disable=SC1091
        source "$HOME/.cargo/env"
    else
        echo "[2/4] Rust toolchain found: $(rustc --version)"
    fi
}

build_and_install() {
    SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    cd "$SCRIPT_DIR"

    echo "[3/4] Building TurboStream Client (release)..."
    cargo build --release -p ts-client

    echo "[4/4] Installing binary and desktop entry..."
    INSTALL_BIN="$HOME/.local/bin/turbostream-client"
    mkdir -p "$HOME/.local/bin"
    cp -f "$SCRIPT_DIR/target/release/ts-client" "$INSTALL_BIN"
    chmod +x "$INSTALL_BIN"

    mkdir -p "$HOME/.local/share/applications"
    cat > "$HOME/.local/share/applications/turbostream-client.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=TurboStream Client
Comment=Low-latency encrypted remote desktop & game streaming client
Exec=$INSTALL_BIN
Terminal=false
Categories=Network;AudioVideo;
EOF

    echo ""
    echo "========================================================"
    echo "  SUCCESS! TurboStream Client installed!"
    echo "  Binary:   $INSTALL_BIN"
    echo "  Shortcut: TurboStream Client (in your app menu)"
    echo "========================================================"
    echo "Note: Make sure ~/.local/bin is in your PATH, or launch from the app menu."
}

install_deps
install_rust_if_missing
build_and_install
