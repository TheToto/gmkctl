# gmkctl / GMK Keyboard

Native Linux **GTK4 / Libadwaita GUI** (`gmk-gui`) and **Rust CLI** (`gmkctl`) for the **ZUOYA GMK104** mechanical keyboard (LCD screen, GIF/image uploads, clock sync, and VIA RGB Matrix lighting).

<p align="center">
  <img src="docs/screenshots/screen.png" alt="Screen & Clock tab" width="32%" />
  <img src="docs/screenshots/upload.png" alt="Image / GIF crop & preview tab" width="32%" />
  <img src="docs/screenshots/rgb.png" alt="VIA RGB Matrix tab" width="32%" />
</p>

## Features

- **GUI (`gmk-gui`)** (EN / FR auto-detected):
  - **Screen**: switch active display (`Clock` / `Slot 1` / `Slot 2`), sync clock, inspect slot memory, change global animation speed (`60–5000 ms`) without re-uploading.
  - **Image / GIF**: drag-and-drop or file picker, interactive crop (`16:9` locked or free stretch), live `240×135` RGB565 preview with Play/Pause, speed & frame-count limiter (`<= 120` frames total across both slots).
  - **RGB**: control VIA RGB Matrix (`19` effects, brightness `0–4`, speed `0–4`, color picker, turn off, save to flash).
  - **One-time USB setup**: detects missing `udev` permissions and installs `/etc/udev/rules.d/70-gmk104.rules` via `pkexec` (Flatpak-aware).
- **CLI (`gmkctl`)**: pure Rust (no C `hidapi`/`libudev` dependencies), automatic JSON config backup before every write, local slot cache in `$XDG_DATA_HOME/gmkctl`.

## Install (Flatpak)

```bash
flatpak install --user https://thetoto.github.io/gmkctl/io.github.toto.GmkKeyboard.flatpakref
```

Or build from source:

```bash
cargo build --release
```

Binaries are generated in `target/release/gmk-gui` and `target/release/gmkctl`.

## USB Permissions (`udev`)

On first launch, `gmk-gui` offers a one-click **Setup permissions** button, or you can run:

```bash
gmkctl setup-udev
```

## CLI Usage

```bash
# List detected HID interfaces & permissions
gmkctl list

# Read current screen config (active slot, frame counts, delay, clock)
gmkctl info

# Sync keyboard clock (read-modify-write)
gmkctl sync-time

# Switch active display (time, 1, or 2)
gmkctl show 1
gmkctl show 2
gmkctl show time

# Change global animation delay (ms, min 60) without re-uploading
gmkctl set-delay 100

# Upload an image or GIF to slot 1 or 2
gmkctl upload animation.gif --slot 1 --show
gmkctl upload-both slot1.gif slot2.png --show 1

# Control VIA RGB Matrix
gmkctl rgb status
gmkctl rgb effects
gmkctl rgb set --effect wave --brightness 4 --speed 2
gmkctl rgb set --effect light --color "#ff0080" --save
gmkctl rgb off
```
