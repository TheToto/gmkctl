# AGENTS.md

## Overview

`gmkctl` / **GMK Keyboard** is a Rust CLI (`gmkctl`) and GTK4 + Libadwaita desktop app (`gmk-gui`) for controlling the **ZUOYA GMK104** mechanical keyboard on Linux (LCD screen, GIF/image uploads, clock sync, and VIA RGB Matrix lighting), with future support planned for the **GMK87**.

It is packaged as a **Flatpak** (`io.github.toto.GmkKeyboard`) and published to GitHub Pages + GitHub Releases via GitHub Actions.

## Repository Map

```text
src/
├── lib.rs                      # Public library crate shared by CLI and GUI
├── main.rs                     # CLI entrypoint (clap)
├── bin/gmk_gui/
│   ├── main.rs                 # GTK4 + Libadwaita app (Screen, Image/GIF, RGB tabs)
│   ├── crop_preview.rs         # Interactive cropper (16:9 / free) + live 240×135 RGB565 preview
│   └── i18n.rs                 # Locale detection (EN / FR) via LC_ALL / LC_MESSAGES / LANG
├── device/
│   ├── mod.rs                  # DeviceProfile (GMK104_WIRED, extensible for GMK87) & transport traits
│   └── hidraw.rs               # Pure-Rust /sys/class/hidraw discovery, libc::poll I/O, pkexec udev setup
├── protocol/
│   ├── packet.rs               # 64B OUT / 8B IN HID framing, LE16 checksum, ACK validation
│   ├── config.rs               # 48B ScreenConfig (read-modify-write + BCD clock)
│   ├── transfer.rs             # Screen sequences: read_config, write_config, upload_frames
│   └── rgb.rs                  # VIA RGB Matrix protocol (0xFF60/0x61, channel 0x03)
├── media/
│   └── image.rs                # Image/GIF decoding, CropRect, Lanczos3 resize, RGB565-BE 65536B blocks
└── storage/
    └── slots.rs                # Private (0600) JSON config backups & local slot1/slot2 cache
data/                           # .desktop, .metainfo.xml, SVG icon
flatpak/                        # Flatpak manifest (GNOME 49 + rust-stable)
udev/70-gmk104.rules            # uaccess rule (numbered < 73)
.github/workflows/              # Signed Flatpak OSTree repo, GitHub Pages, and Release CI
```

## Build & Verify

```bash
cargo test
cargo check --all-targets
cargo build --release
```

Local Flatpak build:

```bash
desktop-file-validate data/io.github.toto.GmkKeyboard.desktop
appstreamcli validate --no-net --explain data/io.github.toto.GmkKeyboard.metainfo.xml
flatpak run org.flatpak.Builder --user --force-clean build-dir flatpak/io.github.toto.GmkKeyboard.json
```

## Packaging & Linux Constraints

- **Zero C HID/udev dependencies**: Do not add `hidapi-sys` or `libudev-sys`. HID discovery and I/O use `/sys/class/hidraw`, `/dev/hidrawX`, and `libc` for clean Flatpak builds.
- **XDG storage**: Store config backups and slot caches in `$XDG_DATA_HOME/gmkctl` (fallback `$HOME/.local/share/gmkctl`).
- **udev rule numbering**: Must remain `< 73` (`70-gmk104.rules`) so it runs before systemd's `73-seat-late.rules` applies `TAG+="uaccess"`.
- **Flatpak-aware udev setup**: `install_udev_rules()` uses `flatpak-spawn --host pkexec` when `/.flatpak-info` exists, and `pkexec` directly otherwise.
- **Locked Cargo builds**: Keep `Cargo.lock` tracked in git for `cargo build --release --locked` in Flatpak.

## Hardware & Protocol Invariants (GMK104)

- **USB IDs**: `VID=0x320F`, `PID=0x5055` (wired; `0x5088` for 2.4 GHz dongle). Always match the exact `report_descriptor` and `bInterfaceNumber` before opening `/dev/hidrawX`.
- **Screen channel (`0xFF1C / 0x92`, interface `03`, Report ID `0x04`)**:
  - **Packets**: 64B OUT (`[0x04, cksum_lo, cksum_hi, cmd, len, pos_le24(3), data(0..56)]`), `cksum = sum(bytes[3..64]) & 0xFFFF`; 8B IN.
  - `PrepRead (0x03)` returns `aa 55` in bytes `4..6` (only echoes `0..4`; use `send_read`, not `send_write`).
  - `Commit (0x02)` requires a ~100 ms delay before sending on real hardware.
  - **48B Config**: Always perform **read-modify-write** with a **JSON backup** before writing; preserve all unmapped bytes.
    - `33`: `showImage` (`0` = clock, `1` = slot 1, `2` = slot 2)
    - `34`: `image1Frames`
    - `35..41`: BCD clock (`sec, min, hour, isoweekday[1..7], day, month, year - 2000`)
    - `43..44`: `frameDurationMs` (`u16` little-endian, global for both slots, min 60 ms)
    - `46`: `image2Frames`
  - **Display & Flash**: **240×135**, RGB565 big-endian, **65,536 bytes** per frame (`64,800` + `736` zero-padding). Uploads write a contiguous `[slot1][slot2]` stream and flash cannot be read back, hence the local slot cache.
- **VIA / RGB channel (`0xFF60 / 0x61`, interface `01`)**:
  - 32-byte reports (prepend `0x00` report ID on Linux `hidraw` writes).
  - Commands `0x08` (`CUSTOM_GET_VALUE`), `0x07` (`CUSTOM_SET_VALUE`), `0x09` (`CUSTOM_SAVE`) on channel `0x03` (`1` = brightness `0..4`, `2` = effect `0..18`, `3` = speed `0..4`, `4` = color `[hue, sat]`).

## Git

- Never run `git push` automatically unless the user explicitly asks to push.
