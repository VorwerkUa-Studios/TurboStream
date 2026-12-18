<div align="center">
  <h1>TurboStream</h1>
  <p><i>Low-latency, end-to-end encrypted remote desktop &amp; game streaming written in Rust</i></p>

  [![Build installers](https://github.com/VorwerkUa-Studios/TurboStream/actions/workflows/build-installers.yml/badge.svg)](https://github.com/VorwerkUa-Studios/TurboStream/actions)
  [![Release](https://img.shields.io/github/v/release/VorwerkUa-Studios/TurboStream?label=Latest&color=2ecc71)](https://github.com/VorwerkUa-Studios/TurboStream/releases/latest)
  [![Rust](https://img.shields.io/badge/Built%20with-Rust-orange?logo=rust)](https://www.rust-lang.org/)
  [![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux-blue)](#installation)
</div>

<hr>

## Language / Мова
[English](#-english) | [Українська](#-українська)

<hr>

## English

**TurboStream** is a lightweight, secure, low-latency remote desktop and game streaming solution for **Windows (Host & Client)** and **Linux (Client)** built in Rust.

### Key Features
- **Clean GUI Launchers (`egui`)**:
  - Save multiple host profiles (LAN / VPN / Tailscale).
  - Clearly separated **Auto**, **Presets** (`Compatibility`, `Balanced`, `Ultra`), and **Custom (Manual)** modes.
  - Client-first negotiation with unified bounds (`2–150 Mbps`, `15–240 fps`) and resolution-aware bitrate recommendations.
  - Live hot-swap for **audio output**, **microphone**, **monitor**, **FPS**, and **bitrate** with zero-stutter NVENC live reconfiguration.
- **Dynamic Resolution & Virtual Monitor (`SudoVDA`)**:
  - Client detects its real screen resolution and refresh rate (`Match Client Screen`, `Keep Host Native`, or `Custom`).
  - **Windows Host** integrates with **SudoVDA** (`SudoMaker/SudoVDA`, MIT/CC0) via IOCTL to create a virtual display matching the client's exact resolution and Hz, and removes it automatically on disconnect or crash (with optional physical display fallback).
- **Multi-Codec & Hardware Auto-Detection**:
  - **Host (Windows)**: Dynamically loads **NVENC** (`nvEncodeAPI64.dll` at runtime: `AV1`, `HEVC/H.265`, `H.264`) and seamlessly falls back to synchronous **Windows Media Foundation** on AMD/Intel/non-NVIDIA PCs.
  - **Client (Linux & Windows)**: Separates true **hardware-decoded codecs** (`NVDEC/CUDA`, `VA-API`, `Vulkan Video`, `Media Foundation`) from software fallback so `Auto` never forces slow CPU decoding on older laptops.
- **Stability & Smoothness**:
  - Strict CBR rate control with tight VBV buffers, drift-free monotonic frame pacing, deduped NACK recovery, XOR audio FEC, high-polling-rate mouse coalescing, recycled decoder buffers, and device-rate audio resampling.
- **Full Windows UAC & Lock Screen Control**:
  - Runs as an `NT AUTHORITY\SYSTEM` service (`TurboStreamHost`) spawning a Session-1 worker for UAC prompts, Task Manager, and Lock Screen.
  - `PromptOnSecureDesktop` is **never** modified silently (explicit opt-in checkbox in Host Security settings).
- **Security by Default**:
  - **6-digit One-Time PIN Pairing** with rate-limiting and encrypted per-client token exchange.
  - Mutual **HMAC-SHA256** challenge-response handshake (`PROTOCOL_VERSION = 4`).
  - End-to-end **ChaCha20-Poly1305 AEAD** on every UDP packet with AAD verification, source IP validation, and a 1024-packet anti-replay window.
  - Restricted Host IPC Named Pipe (`SYSTEM`, `Administrators`, active interactive console user).

### Installation

#### Windows (Host & Client)
Download `TurboStream-Setup.exe` from [**GitHub Releases**](https://github.com/VorwerkUa-Studios/TurboStream/releases/latest) and run it as Administrator.
Choose the components you need:
- **Visual C++ Runtime (x64)** — bundled offline and installed automatically if `vcruntime140.dll` is missing.
- **TurboStream Host** — stops any old service/processes cleanly, installs into your chosen directory (`--in-place`), registers the `TurboStreamHost` `SYSTEM` service, and adds Firewall rules (`TCP 9870`, `UDP 9871`).
- **TurboStream Client** — installs the GUI & low-latency streaming viewer.

> **Optional: Dynamic Virtual Monitor (SudoVDA)**
> Install [SudoVDA](https://github.com/SudoMaker/SudoVDA) (also bundled with Apollo) so TurboStream Host can automatically create virtual displays matching any client's screen resolution and refresh rate.
>
> **Optional: Client Microphone Forwarding (VB-CABLE)**
> Install **VB-CABLE** (`CABLE Input`) on the Windows host to forward your client microphone to games and Discord.

#### Linux (Client)
Download the archive matching your system FFmpeg version from [**GitHub Releases**](https://github.com/VorwerkUa-Studios/TurboStream/releases/latest):
- `TurboStream-Linux-ubuntu22.04.tar.gz` — FFmpeg 4.4 (`libavcodec.so.58`)
- `TurboStream-Linux-ubuntu24.04.tar.gz` — FFmpeg 6 (`libavcodec.so.60`)

```bash
tar -xzf TurboStream-Linux-ubuntu24.04.tar.gz
cd turbostream-linux
./install.sh
```
The installer installs runtime dependencies (`SDL2`, `FFmpeg`, `ALSA`, `libva`, `vainfo`, VA-API drivers, X11/Wayland/xkbcommon), verifies libraries with `ldd`, installs `/usr/local/bin/turbostream-client`, and creates a desktop entry.

For Arch, Fedora, Debian 12/13, Void, or any distro with a different FFmpeg SONAME, build locally against your system libraries:
```bash
./install-linux.sh
```

### Quick Pairing
1. Open **TurboStream Host** on Windows → **Security & Pairing** → **Generate 6-Digit Pairing PIN**.
2. Open **TurboStream Client** → enter Host IP (LAN or Tailscale) and the 6-digit PIN → **Pair by PIN** → **Connect**.

### Stream Shortcuts
| Shortcut | Action |
| --- | --- |
| `Ctrl+Alt+Q` | Exit stream |
| `Shift+F11` / `Ctrl+F11` | Toggle fullscreen / windowed |
| `Ctrl+Alt+M` | Toggle relative / absolute mouse |
| `Ctrl+Alt+G` | Toggle keyboard grab |
| `Ctrl+Alt+U` | Mute / unmute microphone |

<hr>

## Українська

**TurboStream** — легка, захищена програма для віддаленого робочого столу та ігрового стрімінгу з мінімальною затримкою, написана на Rust. Підтримує **Windows (Host & Client)** та **Linux (Client)**.

### Основні можливості
- **Зручний GUI (`egui`)**: збереження профілів хостів (LAN / VPN / Tailscale), розділені режими **Auto**, **Presets** (`Compatibility`, `Balanced`, `Ultra`) та **Custom (Manual)**, жива зміна аудіо, мікрофона, монітора, FPS і бітрейту.
- **Віртуальний монітор (`SudoVDA`)**: клієнт автоматично визначає реальну роздільну здатність і частоту свого екрана, а хост створює віртуальний монітор під потрібні `WxH@Hz` (з автовидаленням після відключення) або може тимчасово змінити фізичний монітор.
- **Робота на будь-якому залізі**: `nvEncodeAPI64.dll` завантажується динамічно (хост стартує на AMD/Intel без драйверів NVIDIA через Windows MFT), а режим `Auto` обирає лише реально апаратні кодеки клієнта.
- **Стабільність і плавність**: строгий CBR для NVENC, live reconfigure без фризів, монотонний frame pacing, виправлений аудіо-FEC, коалесценція миші 1000+ Гц, перевикористання буферів декодера та ресемплінг аудіо під частоту пристрою.
- **Безпека**: одноразовий 6-значний PIN-парінг, взаємна HMAC-SHA256 автентифікація (`PROTOCOL_VERSION = 4`), шифрування ChaCha20-Poly1305 AEAD з anti-replay вікном, і опційна сумісність з UAC (`PromptOnSecureDesktop` не змінюється без згоди).

### Встановлення
- **Windows**: завантажте `TurboStream-Setup.exe` з [**GitHub Releases**](https://github.com/VorwerkUa-Studios/TurboStream/releases/latest). Інсталер дозволяє вибрати компоненти (**VC++ x64 Runtime**, **Host**, **Client**), зупиняє старий сервіс перед оновленням і коректно встановлює програму у вибрану папку.
- **Linux**: завантажте `TurboStream-Linux-ubuntu22.04.tar.gz` (FFmpeg 4 / `.58`) або `TurboStream-Linux-ubuntu24.04.tar.gz` (FFmpeg 6 / `.60`) і запустіть `./install.sh`. Для інших дистрибутивів (Arch, Fedora, Debian 12/13, Void) запустіть `./install-linux.sh` із репозиторію.

<hr>

<div align="center">
  <p>Made with ❤️ by <b>VorwerkUa Studios</b></p>
</div>
