# clipr

Lightweight instant-replay recorder for Windows 11 + NVIDIA. Keeps the last N seconds
of your screen and system audio in RAM and saves them as MP4 on a hotkey, without re-encoding.
Includes a clip library (thumbnails, play, rename, delete, lossless trim, and settings).

## How it works

```
ddagrab (GPU capture) -> h264_nvenc -> MPEG-TS on stdout ─┐
WASAPI loopback (cpal) -> f32 PCM on stdin ───────────────┤ ffmpeg.exe (child process)
                                                          v
                         clipr: keyframe-aligned RAM ring buffer
                                  hotkey -> ffmpeg -c copy -> clip.mp4
```

Frames never touch the CPU: capture and encoding stay on the GPU. clipr only stores the
encoded packets (about `bitrate x seconds`, 60 s at 15 Mbit/s is roughly 110 MB).

## Requirements

- Windows 10/11, NVIDIA GPU with NVENC
- `ffmpeg.exe` 6+ with `ddagrab` and `h264_nvenc` (e.g. the gyan.dev full build) on `PATH`,
  or set `ffmpeg = "C:\\path\\ffmpeg.exe"` in the config
- Rust (stable) to build

## Build and run

```
cargo build --release
target\release\clipr.exe             # tray + hotkey (default F8)
target\release\clipr.exe library     # clip library window (also in the tray menu)
target\release\clipr.exe --save-after 20   # test: record 20 s, save, exit
cargo test
$env:CLIPR_SHOTS = "folder"; cargo test shots -- --ignored   # pictures of every view
```

## Config

`%APPDATA%\clipr\config.toml` (created on first run):

```toml
hotkey = "F8"            # e.g. "ctrl+shift+KeyS"
buffer_seconds = 60
fps = 60
bitrate_mbps = 15
encoder = "h264_nvenc"   # or hevc_nvenc
monitor = 0              # DXGI output index, picked from a picture of your monitors in Settings
audio = true             # system audio via WASAPI loopback, false = clips without sound
volume = 100             # loudness in clips, 0 to 100 percent
other_apps = true        # record every app except skip_apps, false = only record_apps
record_apps = []         # used when other_apps = false, e.g. ["game.exe", "Discord.exe"]
skip_apps = []           # used when other_apps = true, e.g. ["Discord.exe"]
clips_dir = 'C:\Users\you\Videos\clipr'
ffmpeg = "ffmpeg"
light_theme = false      # library window: light instead of dark
```

The ffmpeg log is at `%APPDATA%\clipr\ffmpeg.log`, thumbnails in `%APPDATA%\clipr\thumbs`.
The library Settings view edits the same `config.toml`; sound and monitor settings apply
while recording, restart clipr for the other recorder changes. Switching sound on or off, changing apps or
the monitor starts the replay buffer again.
The sun or moon button in the library switches between dark and light and applies at once.
Fonts: Gabarito (headings) and Onest (text), both under the OFL, in `assets/fonts`.
App, tray, and window icons use `assets/icon-B.svg` / `assets/clipr.ico`.
Save clip in the library asks the tray process to dump the RAM buffer (same as the hotkey).

## Measured (RTX 5070 Ti, 1080p60, 15 Mbit/s, 16 threads)

| Process | RAM | CPU |
|---|---|---|
| clipr (tray, full 60 s buffer) | 130 MB | < 0.1 % |
| ffmpeg child | 104 MB | 0.1 % |
| library window (on demand) | 139 MB | 0 % idle |

## Limits (v1)

- Trim cuts on keyframes (1 s GOP), so it is accurate to about 1 second.
- Microphone is not recorded, only system audio. Loopback must be 32-bit float (Windows default).
- Choosing apps needs Windows 11 (process loopback). An app that starts playing sound is picked up within a second.
  When only some apps are recorded, Windows system sounds are not. Windows captures an app together with the
  apps it started, so an app is left silent when that would let in the sound of one you switched off.
- Captures a whole monitor (no per-window capture). Exclusive-fullscreen games may need borderless mode.
- `av1_nvenc` is not supported by the TS ring buffer (h264/hevc only).
- If ffmpeg dies, the tray keeps running but saving fails; restart clipr (see ffmpeg.log).

## Why not an existing project?

Checked veyzyn/bufferless, alonsy/klipp, malinoskj2/hindsight, BioBuch/Rewind and blancodagoat/DejaVu.
All are very new and low-adoption, either GPL or large unsafe Media Foundation code, and none has a
clip library. Using ffmpeg's ddagrab + NVENC path kept this under 900 lines of Rust including tests.
