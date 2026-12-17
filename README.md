# TurboStream

Low-latency, end-to-end encrypted remote desktop and game streaming written in Rust.

## Key Features

- **GUI Launchers for Host & Client (`egui`)**:
  - Save multiple host profiles with custom LAN / VPN / Tailscale IPs.
  - Live hot-swap for **audio output (wired, speakers, Bluetooth)**, **microphone**, **display monitor**, **FPS**, and **bitrate** without restarting your stream.
  - Automatic audio device follow mode when plugging/unplugging headphones.
- **Multi-Codec & Hardware Auto-Detection**:
  - **Host (Windows)**: Hardware **NVENC** (`AV1`, `HEVC/H.265`, `H.264`) with automatic fallback to **Windows Media Foundation** (`AMD AMF`, `Intel QuickSync`, or software MFT) when no NVIDIA GPU is installed.
  - **Client (Linux & Windows)**: Automatically probes `NVDEC (CUDA)` → `VA-API` → `Vulkan Video` → CPU on Linux, and `Media Foundation (D3D11/DXVA2)` on Windows, selecting an optimal preset (`Legacy`, `Balanced`, or `Ultra`) for your hardware.
- **Full Windows UAC & Lock Screen Control**:
  - Runs the Windows Host as an `NT AUTHORITY\SYSTEM` service (`TurboStreamHost`) launching a Session-1 desktop worker, allowing full interaction with UAC admin prompts, Task Manager, and the Windows Lock Screen.
- **Security by Default**:
  - **6-digit One-Time PIN Pairing** (encrypted per-client token exchange with rate-limiting).
  - Mutual **HMAC-SHA256** challenge-response authentication (`PROTOCOL_VERSION = 3`).
  - End-to-end **ChaCha20-Poly1305 AEAD** encryption on every UDP packet with AAD verification, source IP validation, and a 1024-packet anti-replay window.
  - Secured Host IPC via Named Pipe restricted to `SYSTEM` + `Administrators`.

## Installation

### Windows (Host & Client)
Download `TurboStream-Setup.exe` from the latest GitHub Release and run it as Administrator.
The installer installs both Host and Client into `C:\Program Files\TurboStream\`, registers the
`TurboStreamHost` Windows `SYSTEM` service, adds Firewall rules (`TCP 9870`, `UDP 9871`),
and creates Desktop and Start Menu shortcuts.

### Linux (Client — Arch, Debian/Ubuntu, Fedora, Void)
```bash
tar -xzf TurboStream-Linux.tar.gz
cd turbostream-linux
./install.sh
```
The installer detects the package manager, installs runtime dependencies (`SDL2`, `FFmpeg`,
`ALSA`, VA-API and X11 libraries), installs `/usr/local/bin/turbostream-client`, and adds a
desktop entry. Run `./install.sh --no-deps` to skip dependency installation or
`./install.sh --uninstall` to remove the Client.

## Quick Pairing
1. Open **TurboStream Host** on Windows → **Security & Pairing** → **Generate 6-Digit Pairing PIN**.
2. Open **TurboStream Client** on your laptop/PC → enter your Host IP (LAN or Tailscale) and the 6-digit PIN → **Pair by PIN** → **Connect**.

## Stream Shortcuts
- `Ctrl+Alt+Q`: Exit stream
- `Shift+F11`: Toggle fullscreen / windowed
- `Ctrl+Alt+M`: Toggle relative / absolute mouse
- `Ctrl+Alt+G`: Toggle keyboard grab
- `Ctrl+Alt+U`: Mute / unmute microphone
