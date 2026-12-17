#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SOURCE_BIN="$SCRIPT_DIR/turbostream-client"
INSTALL_BIN="/usr/local/bin/turbostream-client"
DESKTOP_FILE="/usr/local/share/applications/turbostream-client.desktop"

if [[ ! -x "$SOURCE_BIN" ]]; then
    echo "TurboStream Client binary is missing from the installer archive." >&2
    exit 1
fi

run_as_root() {
    if [[ "$EUID" -eq 0 ]]; then
        "$@"
    else
        sudo "$@"
    fi
}

echo "Installing TurboStream Client..."
run_as_root install -Dm755 "$SOURCE_BIN" "$INSTALL_BIN"
run_as_root mkdir -p "$(dirname "$DESKTOP_FILE")"

cat <<EOF | run_as_root tee "$DESKTOP_FILE" >/dev/null
[Desktop Entry]
Type=Application
Name=TurboStream Client
Comment=Low-latency encrypted remote desktop and game streaming client
Exec=$INSTALL_BIN
Terminal=false
Categories=Network;AudioVideo;
EOF

echo "TurboStream Client installed at $INSTALL_BIN"
