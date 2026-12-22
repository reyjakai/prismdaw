# PrismDAW

A lightweight, cross-platform (**Windows + Linux**) Rust DAW built for speed, low RAM usage (~17 MB idle), FL Studio workflow familiarity, and native VST3/VST2 plugin hosting:

- **FL Studio (`.flp`) Importer**: Parses patterns, playlist clips, notes, velocities, keyswitches, channel rack & mixer volumes/pans, Sampler paths, and Fruity Wrapper (`ev == 213`) VST3/VST2 plugin binaries and preset state blobs automatically.
- **Native VST3 & VST2 Hosting + Plugin GUI Windows**: Hosts 64-bit `.vst3` and `.dll`/`.so` instruments directly in-process, with live floating native plugin editor windows (`GUI` button on any VST track) and automatic preset state sync back into your project on close or save.
- **Built-In Linux Proton VST3/VST2 Bridge (Zero Yabridge / Zero Steam)**: Automatically runs 64-bit Windows `.vst3` and `.dll` plugins (including native plugin GUIs) inside a standalone `GE-Proton` runtime via PrismDAW's internal `prism-vst-bridge.exe` worker, with pipelined parallel real-time audio across CPU cores and clean auto-shutdown.
- **FL Studio-Style Piano Roll & Playlist**: Left-click paint notes (remembers last note length), right-click / right-drag erase, drag note edge to resize, **`Ctrl + Mouse Wheel`** cursor-anchored zoom (scales both time & note height), **`Alt + Mouse Wheel`** vertical zoom, middle-click pan, Ghost Notes, Scale Highlighting, `Ctrl+B` duplicate, clickable keyboard preview, and Velocity Lane.
- **Harmor-Inspired Additive Synth (`PrismSynth`)**: 64-partial alias-free additive engine with live spectrum visualizer, Timbre Morph, Even/Odd tilt, **Prism** inharmonic shimmer, **Harmonizer**, **Pluck**, **Spectral Filter**, **Spectral Phaser**, 1–7 voice **Unison**, **WAV Spectral Resynthesis**, plus built-in Drive, Chorus, and Reverb — including built-in `Cyber Lead` & `Cyber Bass` presets powering the bundled **Cyberspace (DP3Softworks)** example track.
- **Portable `.prismkit` Engine + Pure-Rust Guitar Amp**: Zero-dependency multisample archive player (velocity layers, round-robin, momentary keyswitches, release tails) plus a built-in pure-Rust dual-mono nonlinear tube preamp + UPOLS FFT speaker cabinet IR for portable/offline playback without Wine/Proton overhead.
- **Sampler / Drum Channel**: Loads `.wav` and `.ogg` samples (including FL Studio's OGG-in-WAV format) with synthesized drum fallbacks when external samples are unavailable.
- **Parallel Offline Export & MIDI**: Standard MIDI (`.mid`) import/export + multi-core parallel faster-than-realtime rendering to **WAV (24-bit)**, **OGG Vorbis**, and **MP3 (320 kbps)**.

## Quick Start

Download a prebuilt binary from [GitHub Releases](https://github.com/reyjakai/prismdaw/releases), or build from source:

```bash
cargo build --release --bin prismdaw
./target/release/prismdaw                   # opens built-in demo project
./target/release/prismdaw path/to/song.flp  # opens an FL Studio project directly
```

### Shortcuts
- `Space` — Play / Pause
- `Ctrl+N` / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` — New / Open / Save / Save As
- `Ctrl+I` — Import FL Studio Project (`.flp`)
- `Ctrl+Wheel` — Zoom in/out (Piano Roll & Playlist, anchored to cursor)
- `Alt+Wheel` — Adjust note/track height
- `Shift+Wheel` / Middle-Click Drag — Pan timeline
- `Ctrl+B` — Duplicate selected notes/pattern in Piano Roll
- `F2` (or Right-Click track) — Rename track

### Linux Dependencies (Zero OpenGL / GPU Required)
PrismDAW uses a custom pure-CPU `softbuffer` renderer (~17 MB UI RAM, no OpenGL/Vulkan driver required — works over X11, Wayland, and remote desktop).
- **Ubuntu / Debian / Linux Mint:** `sudo apt install libasound2-dev pkg-config`
- **Arch / CachyOS / Manjaro:** `sudo pacman -S alsa-lib pkgconf`
- **Fedora:** `sudo dnf install alsa-lib-devel pkgconf-pkg-config`

## Linux Proton VST3/VST2 Bridge

PrismDAW automatically discovers native Linux and Windows VST3/VST2 plugins in:
- `/usr/lib/vst3`, `/usr/local/lib/vst3`, `/usr/lib/vst`, `/usr/lib/lxvst`
- `~/.local/share/prism-proton/pfx/drive_c/Program Files/Common Files/VST3/` (and `VSTPlugins/`)
- `~/.wine/drive_c/Program Files/Common Files/VST3/` (and `VSTPlugins/`)
- `~/.vst3`, `~/.vst`, `~/.lxvst`, `~/.local/share/yabridge`

### Installing a Windows VST on Linux
1. Install or copy the Windows `.vst3` / `.dll` (and its library data) into your Proton prefix:
   ```bash
   WINEPREFIX=~/.local/share/prism-proton/pfx ~/.local/share/prism-proton/GE-Proton*/files/bin/wine installer.exe
   ```
2. Place `prism-vst-bridge.exe` next to `prismdaw` or in `~/.local/share/prism-proton/prism-vst-bridge.exe`.
3. Launch `prismdaw` — PrismDAW spawns the bridge automatically and shuts it down cleanly on exit.

### Cross-Compiling `prism-vst-bridge.exe` From Linux
```bash
sudo apt install gcc-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu -p prism-vst3 --bin prism-vst-bridge
cp target/x86_64-pc-windows-gnu/release/prism-vst-bridge.exe ~/.local/share/prism-proton/prism-vst-bridge.exe
```

### Environment Overrides (Optional)
- `PRISM_PROTON_DIR` — path to a custom Proton `files/` directory
- `PRISM_PROTON_PREFIX` — path to a custom Wine/Proton prefix
- `PRISM_VST_BRIDGE_EXE` — path to a custom `prism-vst-bridge.exe`

## CLI Utilities
- **Offline FLP render to WAV + MP3:**
  ```bash
  cargo run --release --example render_flp -- path/to/song.flp my_mix --mode native
  ```
- **Auto-sample an `.flp` project into portable `.prismkit` archives:**
  ```bash
  cargo run --release -p prism-vst3 --example capture_fl_kits -- path/to/song.flp kits
  ```
- **Single-VST probe render (test any `.vst3` or `.dll`):**
  ```bash
  cargo run --release -p prism-vst3 --example render_vst_probe -- "/path/to/Plugin.vst3" out.wav
  ```

## License

MIT — see [LICENSE](LICENSE).
