# Win81DM

**Win81DM** is a fast, multi-threaded **Internet Download Manager** built in **Rust** inspired by [Mister Download Manager (MDM)](https://github.com/anefzaoui/misterdownloadmanager) and classic IDM — engineered to run **exclusively on Windows 8.1 (NT 6.3 Workstation, x64)**.

## Windows 8.1-Only Architecture

- **Strict OS Gate (`src/os_guard.rs`)**: Before initializing the async runtime, tray icon, or GUI, `Win81DM` calls `RtlGetVersion` directly from `ntdll.dll` (bypassing `GetVersionExW` compatibility shims) and verifies:
  - `dwMajorVersion == 6`
  - `dwMinorVersion == 3`
  - `wProductType == VER_NT_WORKSTATION (1)`
  - Any other OS (Windows 7, Windows 8.0, Server 2012 R2, Windows 10, Windows 11) displays a native Win32 error dialog and exits immediately with code `1`.
- **Rust Toolchain `1.77.2`**: Pinned via `rust-toolchain.toml` — the final official Rust release supporting Windows 8.1.
- **PE Subsystem `6.03` + Windows 8.1 Manifest**: Built with `/SUBSYSTEM:WINDOWS,6.03` and an embedded manifest declaring only the Windows 8.1 `supportedOS` GUID (`{1f676c76-80e1-4239-95bb-83d0f6d0da78}`) and per-monitor DPI awareness.
- **Static CRT (`+crt-static`)**: Links the C runtime statically so `Win81DM.exe` runs standalone on fresh Windows 8.1 installs without requiring VC++ Redistributable or KB2999226.
- **Modern HTTPS Without Outdated OS Schannel**: Uses `reqwest` with `rustls-tls-webpki-roots` (Mozilla bundled root certificates) so TLS 1.2 / 1.3 HTTPS downloads work reliably on Windows 8.1 even without updated system root stores.

## Features

- **Multi-threaded Segmented HTTP/HTTPS Engine**: Parallel byte-range downloads (1–32 connections per file) with automatic fallback to single-stream mode when servers do not support `Range` requests.
- **Pause & Resume Across Restarts**: Segment byte offsets are tracked on disk (`.win81dm_<id>/part_XXX.bin`) and reconciled cleanly when resuming.
- **Modern MDM/IDM-inspired GUI (`egui` / `eframe`)**:
  - Top action toolbar, category/status/queue sidebar, searchable download table, right-click context menu.
  - Per-download progress window with **segmented progress bar**, **live speed sparkline**, ETA, and **per-connection table**.
  - **3 themes**: Dark (MDM), Light, and Classic Blue (IDM).
- **Queues & Scheduler**: Multiple queues (Main, Synchronization, custom queues), concurrency limits, HH:MM start/stop windows with weekday toggles, and post-queue actions (notify / exit).
- **Speed Limiter**: Global and per-download async token-bucket rate limiters adjustable live.
- **Clipboard Monitor**: Detects copied direct file URLs matching configurable extensions and offers Download Now / Customize / Ignore.
- **Native Win32 System Tray Icon**: Minimize/close to tray with balloon completion notifications and quick menu (`Shell_NotifyIconW`).
- **Import Lists & IDM `.ef2`**: Paste URL lists or load `.ef2` export files with `referer`, `cookie`, and `user-agent` header preservation.
- **Categories & Subfolders**: Automatic categorization into Compressed, Documents, Music, Programs, Video, and General.
- **Chrome Browser Auto-Capture (`extension/` + `win81dm-nmh.exe`)**: Manifest V3 extension compatible with **Chrome 109+** (final Chrome release for Windows 8.1), bound to `Win81DM.exe` via a console-subsystem Native Messaging Host and token-authenticated localhost IPC.
- **Online Video & Audio Grabber (`yt-dlp`, non-DRM only)**: Probe and download non-DRM videos/audio from YouTube and supported web players with live progress and optional `ffmpeg` merging/MP3 extraction.

> **DRM & Copyright Policy**: `Win81DM` strictly refuses to bypass DRM (Widevine, PlayReady, FairPlay), defeat paywalls/copy protection, extract decryption keys, or download encrypted copyrighted content.

## Chrome Browser Integration Setup (Windows 8.1)

1. Extract `Win81DM-x64-win81.zip` so `Win81DM.exe`, `win81dm-nmh.exe`, and `extension\` are in the same folder.
2. Open Chrome (`109+`) → go to `chrome://extensions` → enable **Developer mode** → click **Load unpacked** → select the `extension` folder.
3. Copy the **32-letter Extension ID** shown under the **Win81DM Browser Integration** card.
4. Launch `Win81DM.exe` → click **Options** → paste the Extension ID under **Chrome Browser Integration** → click **Register Chrome Host** (registers under `HKCU\SOFTWARE\Google\Chrome\NativeMessagingHosts\com.win81dm.bridge`, no admin needed).
5. Reload the extension or click its toolbar icon — status will show **Connected**.

## Setting Up `yt-dlp` on Windows 8.1

Because recent standalone `yt-dlp.exe` builds require Windows 10+, the recommended way on Windows 8.1 is via **Python 3.11** (which supports Windows 8.1 natively):

```powershell
python -m pip install -U "yt-dlp[default]"
```

`Win81DM` auto-detects `yt-dlp.exe` (in its folder, Python `Scripts\`, or `PATH`), `python -m yt_dlp`, `py -3.11` / `py -3.12`, optional `ffmpeg.exe`, and optional `deno.exe` / `node.exe` JS runtime (used by modern `yt-dlp` for higher-resolution YouTube formats). Without `ffmpeg.exe`, `Win81DM` automatically falls back to single-file MP4 (`best[ext=mp4]/best`). You can also set custom paths in **Options**.

## Building & Downloading

Automated Windows 8.1 builds run on **GitHub Actions** (`.github/workflows/build-win81.yml`) using `windows-latest` with Rust `1.77.2` targeting `x86_64-pc-windows-msvc`.

- Download `Win81DM-x64-win81.exe` or `Win81DM-x64-win81.zip` from the latest **Actions** artifact or **Releases** page.
- Verify integrity using the bundled `Win81DM-x64-win81.sha256` checksum.

### Local Build (Windows x64)

```powershell
rustup toolchain install 1.77.2
rustup target add x86_64-pc-windows-msvc --toolchain 1.77.2
cargo +1.77.2 build --release --target x86_64-pc-windows-msvc
```

### Core Engine Tests (Cross-platform)

```bash
cargo test --lib
```

## Notes

- Because the GUI uses `eframe`/`egui` with the OpenGL (`glow`) backend, your Windows 8.1 machine needs graphics drivers supporting OpenGL 2.0+.
- Licensed under **GPL-3.0-or-later**.
