# TurboStream

Low-latency, end-to-end encrypted remote desktop and game streaming written in Rust.

## Key Features

- **GUI Launchers for Host & Client (`egui`)**:
  - Save multiple host profiles with custom LAN / VPN / Tailscale IPs.
  - Clean separation between **Auto**, **Presets** (`Compatibility`, `Balanced`, `Ultra`), and **Custom (Manual)** controls.
  - Unified parameter bounds across protocol, host, and client (`2–150 Mbps`, `15–240 fps`), with resolution-aware bitrate recommendations.
  - Live hot-swap for **audio output (wired, speakers, Bluetooth)**, **microphone**, **display monitor**, **FPS**, and **bitrate** without restarting your stream.
- **Dynamic Resolution & Virtual Monitor (`SudoVDA`)**:
  - Client detects its real display resolution & refresh rate (`Match Client Screen`, `Keep Host Native`, or `Custom`).
  - **Host (Windows)** natively integrates with **SudoVDA** (`SudoMaker/SudoVDA`, MIT/CC0) via IOCTL to spin up a virtual monitor matching the connecting client's exact resolution and Hz, with a watchdog ping loop that tears it down cleanly on disconnect or crash.
  - Optional fallback to temporarily switching the host's physical monitor resolution (auto-restored on disconnect).
- **Multi-Codec & Hardware Auto-Detection**:
  - **Host (Windows)**: Dynamically loads **NVENC** (`nvEncodeAPI64.dll` at runtime — `AV1`, `HEVC/H.265`, `H.264`), so PCs without NVIDIA GPUs/drivers still start cleanly and fall back to synchronous **Windows Media Foundation** (`AMD`, `Intel`, or software MFT).
  - **Client (Linux & Windows)**: Separates **hardware-decoded codecs** from software fallbacks so `Auto` never forces slow CPU AV1/HEVC decoding on older laptops.
- **Full Windows UAC & Lock Screen Control**:
  - Runs the Windows Host as an `NT AUTHORITY\SYSTEM` service (`TurboStreamHost`) launching a Session-1 desktop worker for UAC admin prompts, Task Manager, and the Windows Lock Screen.
  - `PromptOnSecureDesktop` is **no longer** modified silently; it is an explicit opt-in checkbox in Host Security settings.
- **Security by Default**:
  - **6-digit One-Time PIN Pairing** (encrypted per-client token exchange with rate-limiting).
  - Mutual **HMAC-SHA256** challenge-response authentication (`PROTOCOL_VERSION = 4`).
  - End-to-end **ChaCha20-Poly1305 AEAD** encryption on every UDP packet with AAD verification, source IP validation, and a 1024-packet anti-replay window.
  - Secured Host IPC via Named Pipe restricted to `SYSTEM`, `Administrators`, and the active interactive console user.

## Installation

### Windows (Host & Client)
Download `TurboStream-Setup.exe` from the latest GitHub Release and run it as Administrator.
The installer lets you choose components:
- **Visual C++ Runtime (x64)** — bundled offline and installed automatically if `vcruntime140.dll` is missing.
- **TurboStream Host** — stops any old service/process cleanly, installs into your chosen directory (`--in-place`), registers the `TurboStreamHost` `SYSTEM` service, and adds Firewall rules (`TCP 9870`, `UDP 9871`).
- **TurboStream Client** — installs the GUI & low-latency streaming viewer.

> **Optional: Dynamic Virtual Monitor (SudoVDA)**
> For automatic virtual monitors matching any client's screen resolution/Hz without changing your physical monitor, install **SudoVDA** (`SudoMaker/SudoVDA`, bundled with Apollo). TurboStream Host detects it automatically.
>
> **Optional: Client Microphone Forwarding (VB-CABLE)**
> To forward your client microphone to games/Discord on the Windows host, install **VB-CABLE** (`CABLE Input`) or select another virtual audio output in Host settings.

### Linux (Client)
Download the release archive matching your system FFmpeg version (`TurboStream-Linux-ubuntu22.04.tar.gz` for FFmpeg 4.4 / `libavcodec.so.58`, or `TurboStream-Linux-ubuntu24.04.tar.gz` for FFmpeg 6 / `libavcodec.so.60`):
```bash
tar -xzf TurboStream-Linux-ubuntu24.04.tar.gz
cd turbostream-linux
./install.sh
```
The installer installs runtime dependencies (`SDL2`, `FFmpeg`, `ALSA`, `libva`, `vainfo`, VA-API drivers, X11/Wayland/xkbcommon), verifies shared libraries with `ldd`, installs `/usr/local/bin/turbostream-client`, and adds a desktop entry.

On other distros (Arch, Fedora, Debian 12/13, Void) with a different FFmpeg SONAME, build directly against your system libraries:
```bash
./install-linux.sh
```

## Quick Pairing
1. Open **TurboStream Host** on Windows → **Security & Pairing** → **Generate 6-Digit Pairing PIN**.
2. Open **TurboStream Client** on your laptop/PC → enter your Host IP (LAN or Tailscale) and the 6-digit PIN → **Pair by PIN** → **Connect**.

## Stream Shortcuts
- `Ctrl+Alt+Q`: Exit stream
- `Shift+F11` (or `Ctrl+F11`): Toggle fullscreen / windowed
- `Ctrl+Alt+M`: Toggle relative / absolute mouse
- `Ctrl+Alt+G`: Toggle keyboard grab
- `Ctrl+Alt+U`: Mute / unmute microphone
