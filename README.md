# gmkctl

CLI et interface GTK4/Libadwaita en Rust pour gérer l'écran LCD et le RGB du clavier **ZUOYA GMK104** sous Linux.

## Compilation

```bash
cargo build --release
```

Les binaires sont générés dans `target/release/gmkctl` (CLI) et `target/release/gmk-gui` (interface graphique).

## Permissions Linux (`udev`)

Pour utiliser `gmkctl` sans `sudo` :

```bash
sudo cp udev/70-gmk104.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=hidraw
```

## Utilisation

```bash
# Lister les interfaces détectées
gmkctl list

# Afficher la configuration actuelle de l'écran
gmkctl info

# Synchroniser l'heure du clavier
gmkctl sync-time

# Changer le slot affiché (time, 1 ou 2)
gmkctl show 1
gmkctl show 2
gmkctl show time

# Uploader une image ou un GIF dans le slot 1 ou 2
gmkctl upload image.gif --slot 1 --show

# Uploader les deux slots en une fois
gmkctl upload-both slot1.gif slot2.png --show 1

# Contrôler le RGB (VIA)
gmkctl rgb status
gmkctl rgb effects
gmkctl rgb set --effect wave --brightness 4 --speed 2
gmkctl rgb set --effect light --color "#ff0080" --save
gmkctl rgb off
```
