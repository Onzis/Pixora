<div align="center">

<img src="assets/pixora_icon.png" width="132" height="132" alt="Pixora Icon" />

# Pixora

**GPU-Accelerated Screen Capture, Recording & Annotation Studio for Windows**

*Fast, native, offline-first desktop capture crafted in pure Rust & GPUI.*

[English](README.md) • [Русский](README.ru.md)

[![Language](https://img.shields.io/badge/Language-Rust%202024-orange.svg?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![UI Framework](https://img.shields.io/badge/UI-GPUI%20(DirectX)-blueviolet.svg?style=flat-square)](https://github.com/zed-industries/zed)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%26%2011-0078D6.svg?style=flat-square&logo=windows)](https://www.microsoft.com/windows)
[![Version](https://img.shields.io/badge/Version-0.23.0-8174FF.svg?style=flat-square)](https://github.com/Onzis/Pixora/releases)
[![Author](https://img.shields.io/badge/Author-Onzi-cyan.svg?style=flat-square)](https://github.com/Onzis)
[![License](https://img.shields.io/badge/License-Apache--2.0-green.svg?style=flat-square)](https://www.apache.org/licenses/LICENSE-2.0)

---

<img src="assets/interface.png" width="880" alt="Pixora Interface Screenshot" />

*Pixora in action: monochrome studio interface, smart element snapping, real-time pixel loupe, annotations, and native video/GIF recording.*

---

</div>

## Overview
**Pixora** is a native, high-performance screen capture, recording, and annotation studio built for **Windows 10 & 11**. Crafted with a clean monochrome Stoic design system, it combines pixel-accurate screenshots, vector annotations, pinned floating notes, local OCR, QR decoding, and hardware-accelerated **MP4 (up to 120 FPS)** and **GIF (25 FPS)** recording — including anti-cheat-safe **Borderless & Fullscreen Game Recording**.

Pixora runs **100% offline and local**. Zero telemetry, zero Electron/WebView bloat, zero background servers.

---

## Tech Stack
- **Language:** **Pure Rust (Edition 2024)** — memory-safe concurrency with zero GC pauses.
- **UI Framework:** **[GPUI](https://github.com/zed-industries/zed)** — GPU-accelerated DirectX 11/12 rendering engine with crisp vector SVG icons and sub-millisecond responsiveness.
- **Native Windows Layer (`windows-rs` 0.61):**
  - **Windows.Graphics.Capture (WGC) + GDI Fallback:** Borderless capture without the yellow border (`SetIsBorderRequired(false)`), multi-monitor virtual desktop capture, and `WDA_EXCLUDEFROMCAPTURE`.
  - **Windows Media Foundation (`IMFSinkWriter`):** Hardware-accelerated **`H.264`**, **`H.265 (HEVC)`**, and **`AV1`** encoding via native `NV12` frames (`30 / 60 / 120 FPS`, up to 50 Mbps) with GPU encoder detection (AMD AMF, NVIDIA NVENC, Intel QSV) and automatic fallback.
  - **WASAPI Audio + Process Loopback Self-Exclusion:** Mixes desktop audio and microphone into 48 kHz stereo AAC (192 kbps), using `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` on Windows 10 20348+ / Windows 11 so Pixora's own shutter sound is never recorded into the video while game audio stays 100% uninterrupted.
  - **Windows Runtime OCR (`Windows.Media.Ocr`):** Offline multilingual optical character recognition.
  - **Per-Monitor V2 HiDPI & Win32 Shell Integration:** Crisp rendering across 100%–300% DPI displays, negative multi-monitor coordinates, native tray (`NotifyIcon`), and global hotkeys (`RegisterHotKey`).
- **Footprint:** Single standalone binary (~40 MB idle RAM, zero external runtime dependencies).

---

## Key Features

### 1. Screen Capture & Game Recording
- **Custom Region (`PrintScreen`):** Pixel-accurate selection with 8 interactive resize handles, smart UI Automation & visual pane snapping, and live dimensions.
- **Fullscreen (`Shift + PrintScreen`) & Active Window (`Alt + PrintScreen`):** Instant one-key snapshots across single or multi-monitor setups.
- **MP4 Video Recording (`Ctrl + Shift + R`):** Hardware-accelerated recording at **30 / 60 / 120 FPS** (default **60 FPS**) with floating HUD controls (Pause/Resume, Stop, Cancel, live `MM:SS` timer, System Audio & Mic toggles) and 1 ms high-precision frame pacing.
- **Animated GIF Recording (`Ctrl + Shift + G`):** Smooth GIF89a capture at **15 / 20 / 25 FPS** (default **25 FPS** — exact 40 ms frame timing without 30 FPS rounding jitter).
- **Direct Game / Fullscreen Recording (`Ctrl + Alt + R`):** Captures active Borderless Windowed and Fullscreen games via WGC without DLL injection or focus stealing, dynamically adapts to resolution switches (`Alt + Enter` / menus via live `ContentSize` scaling), and toggles cleanly with `Ctrl + Alt + P` (Pause/Resume) and `Ctrl + Alt + R` (Stop).
- **Selectable Video Codecs:** Choose **`H.264`**, **`H.265 (HEVC)`**, or **`AV1`** directly in Settings with automatic GPU encoder detection.

### 2. Monochrome Overlay, Magnifier & Pinning
- **Stoic Monochrome UI (`#0A0A0B` / `#101012` / `#DDD7CA`):** High-contrast sharp geometry with adaptive toolbar clamping and hover tooltips.
- **Real-Time Pixel Loupe:** Zoomed pixel grid with live `(X, Y)` coordinates and eyedropper readout.
- **Pin to Screen (`Ctrl + P`):** Float any captured region on top of other windows as a draggable, scrollable-zoom, always-on-top reference note.
- **Background Beautify:** Quick padding and gradient framing presets for polished sharing.

### 3. Annotations & Privacy Tools
- **Drawing & Shapes:** Freehand Pencil, translucent Marker, Vector & Curved Bezier Arrows, Straight Line, Rectangle, Ellipse/Circle.
- **Text & Step Counters:** Inline text boxes with free transform resizing handles, Cyrillic/multilingual input, and auto-incrementing numeric (`1, 2, 3`) or alphabetical (`A, B, C`) step badges.
- **Blur, Pixelate & Spotlight:** Dual-pass Gaussian blur (`6px`–`36px`), configurable mosaic pixelation, and spotlight cutout dimming.
- **Color Studio & Non-Destructive History:** 24-bit spectrum picker (HEX, RGB, HSV, HSL), mouse-wheel stroke sizing (`1–48 px`), and unlimited Undo (`Ctrl + Z`) / Redo (`Ctrl + Y`).

### 4. Local OCR, QR Decoding & Instant Export
- **Offline OCR:** Recognizes Russian, English, and multilingual text, code indentation, and tables cleanly with 1-click clipboard copy.
- **Built-in QR Decoder:** Detects and parses QR URLs/payloads directly from captured regions.
- **Seamless Export:** Simultaneous `CF_DIBV5` + `PNG` clipboard writes (`Ctrl + C` / `Enter`), lossless PNG / configurable JPEG export (`Ctrl + S`), customizable filename patterns (`Pixora_%Y-%m-%d_%H-%M-%S`), native toast notifications, and error/crash-only `pixora.log`.

---

## Default Hotkeys

| Shortcut | Description | Configurable |
|---|---|:---:|
| `PrintScreen` | Capture selected region | Yes |
| `Shift + PrintScreen` | Capture entire virtual screen | Yes |
| `Alt + PrintScreen` | Capture current active window | Yes |
| `Ctrl + Shift + R` | Select area to record MP4 video | Yes |
| `Ctrl + Shift + G` | Select area to record GIF | Yes |
| `Ctrl + Alt + R` | Start / stop direct game or fullscreen capture | Yes |
| `Ctrl + Alt + P` | Pause / resume active recording | Yes |
| `Ctrl + C` / `Enter` | Copy screenshot to clipboard | No |
| `Ctrl + S` | Save screenshot to file | No |
| `Ctrl + P` | Pin selection floating on screen | No |
| `Ctrl + Z` / `Ctrl + Y` | Undo / Redo annotation | No |
| `Escape` | Cancel selection / Close overlay | No |
| `Mouse Wheel` | Adjust brush stroke width | No |

---

## Building from Source

### Prerequisites
- Windows 10 or 11 (x64)
- Rust toolchain (stable, Edition 2024)

### Build Commands

```powershell
# Clone the repository
git clone https://github.com/Onzis/Pixora.git
cd Pixora

# Lint and check types
cargo clippy --all-targets

# Run automated test suite (60 unit & integration tests)
cargo test --all-targets

# Build optimized standalone executable
cargo build --release
```

The standalone binary is generated at `target/release/Pixora.exe`.

---

## Author & License
- **Author:** **Onzi**
- **Project:** **Pixora**
- **License:** [Apache-2.0 License](https://www.apache.org/licenses/LICENSE-2.0)
