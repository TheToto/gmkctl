# gmkctl / GMK87 GMK104 Keyboard

Linux desktop app (`gmk-gui`) and CLI (`gmkctl`) for the **ZUOYA GMK87 (TODO) and GMK104** mechanical keyboards.

<p align="center">
  <img src="docs/screenshots/screen.png" alt="Screen & Clock tab" width="32%" />
  <img src="docs/screenshots/upload.png" alt="Image / GIF tab" width="32%" />
  <img src="docs/screenshots/rgb.png" alt="RGB tab" width="32%" />
</p>

## Features

- **Desktop app (`gmk-gui`)** (English / French):
  - **Screen**: switch between the clock and the two image slots, sync the keyboard clock, and adjust animation speed.
  - **Image / GIF**: pick or drag-and-drop an image/GIF, crop (`16:9` or free ratio) with a live preview, and adjust speed or frame count before uploading.
  - **RGB**: choose lighting effects, brightness, speed, and color, or save settings to the keyboard.
  - **Guided USB setup**: prompts once to grant device permissions if needed.
- **CLI (`gmkctl`)**: lightweight Rust command-line tool for scripting and quick actions.

## Install

### Flatpak (recommended, automatic updates via `flatpak update`)

[Download `io.github.toto.GmkKeyboard.flatpakref`](https://thetoto.github.io/gmkctl/io.github.toto.GmkKeyboard.flatpakref) and open it with GNOME Software, or run:

```bash
flatpak install --user https://thetoto.github.io/gmkctl/io.github.toto.GmkKeyboard.flatpakref
```

Or download the standalone `.flatpak` bundle from [GitHub Releases](https://github.com/TheToto/gmkctl/releases/latest).

### From source

```bash
cargo build --release
```

Binaries are built in `target/release/gmk-gui` and `target/release/gmkctl`.

## USB Permissions

On first launch, `gmk-gui` offers a one-click permission setup, or you can run:

```bash
gmkctl setup-udev
```

## CLI Usage

```bash
# List detected devices
gmkctl list

# Show current screen status & clock
gmkctl info

# Sync keyboard clock
gmkctl sync-time

# Switch active display (time, 1, or 2)
gmkctl show 1
gmkctl show 2
gmkctl show time

# Change animation speed (ms) without re-uploading
gmkctl set-delay 100

# Upload an image or GIF to slot 1 or 2
gmkctl upload animation.gif --slot 1 --show
gmkctl upload-both slot1.gif slot2.png --show 1

# Control RGB lighting
gmkctl rgb status
gmkctl rgb effects
gmkctl rgb set --effect wave --brightness 4 --speed 2
gmkctl rgb set --effect light --color "#ff0080" --save
gmkctl rgb off
```
