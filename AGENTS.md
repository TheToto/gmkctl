# agent.md — Guide pour les agents

## Objectif du projet

`gmkctl` est un outil CLI (et bibliothèque Rust) pour gérer l'écran LCD des claviers mécaniques **ZUOYA GMK104** (cible actuelle) et prochainement **GMK87**.
À terme, le projet est destiné à être distribué en **Flatpak** (via un dépôt GitHub Pages, sur le modèle de `olvid-flatpak` / `ai-overview-desktop`).

## Architecture

```text
src/
├── lib.rs              # Bibliothèque publique (réutilisable pour une future GUI/Flatpak)
├── main.rs             # CLI clap (list, info, sync-time, show, upload, upload-both)
├── device/
│   ├── mod.rs          # DeviceProfile (GMK104_WIRED, extensible GMK87) + trait Transport
│   └── hidraw.rs       # Découverte /sys/class/hidraw + I/O /dev/hidrawX via libc::poll
├── protocol/
│   ├── packet.rs       # Rapports HID 64B OUT / 8B IN, checksum LE16, validation ACK
│   ├── config.rs       # Config 48B (ScreenConfig) en read-modify-write + BCD
│   └── transfer.rs     # Séquences read_config, write_config, upload_frames
├── media/
│   └── image.rs        # Décodage images/GIF, resize (contain/cover/stretch), RGB565-BE
└── storage/
    └── slots.rs        # Backups JSON (0600) + cache local slot1/slot2 dans XDG_DATA_HOME
udev/
└── 70-gmk104.rules     # Règle uaccess (numéro < 73 obligatoire)
```

## Contraintes techniques & Packaging

- **Zéro dépendance C** : pas de `hidapi-sys` ni de `libudev-sys`. Tout passe par `/sys/class/hidraw` + `/dev/hidrawX` + `libc` pour garder un build simple et portable en Flatpak.
- **Stockage XDG** : utiliser `$XDG_DATA_HOME/gmkctl` (fallback `$HOME/.local/share/gmkctl`) pour les backups et le cache de slots.
- **Règle udev** : doit rester numérotée `< 73` (`70-gmk104.rules`) pour être traitée avant `73-seat-late.rules` de systemd qui applique `TAG+="uaccess"`.

## Protocole & Invariants matériel (GMK104)

- **Identifiants USB** : `VID=0x320F`, `PID=0x5055` (filaire), interface `03`, usage page `0xFF1C`, usage `0x92`, Report ID `0x04`.
- **Vérification stricte** : toujours vérifier le `report_descriptor` exact (`SCREEN_REPORT_DESCRIPTOR` dans `src/device/mod.rs`) et `bInterfaceNumber == 3` avant d'ouvrir le périphérique.
- **Format de trame** :
  - OUT : 64 octets (`[0x04, cksum_lo, cksum_hi, cmd, len, pos_le24(3), data(0..56)]`), `cksum = sum(bytes[3..64]) & 0xFFFF`.
  - IN : 8 octets.
  - `PrepRead (0x03)` retourne `aa 55` dans les octets `4..6` (écho sur `0..4` uniquement, utiliser `send_read`, pas `send_write`).
  - `Commit (0x02)` nécessite un délai de ~100 ms avant envoi sur matériel réel.
- **Config (48 octets)** : **toujours faire du read-modify-write** + **backup JSON avant écriture**. Ne jamais écraser les octets non mappés (éclairage/autres réglages).
  - `33` : `showImage` (`0` = horloge, `1` = slot 1, `2` = slot 2)
  - `34` : `image1Frames`
  - `35..41` : heure/date BCD (`sec, min, hour, isoweekday[1..7], day, month, year - 2000`)
  - `43..44` : `frameDurationMs` (`u16` little-endian)
  - `46` : `image2Frames`
- **Écran & Flash** :
  - Résolution **240×135**, RGB565 big-endian, bloc de **65 536 octets** par frame (`64 800` + `736` octets de padding à `0x00`).
  - L'upload écrit un flux continu `[slot1][slot2]` sans possibilité de relire la flash : d'où le cache local dans `storage/slots.rs`.

## Commandes de développement

```bash
cargo test
cargo build --release
```
