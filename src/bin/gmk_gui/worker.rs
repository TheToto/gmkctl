use std::path::PathBuf;
use std::sync::mpsc;

use anyhow::Result;
use chrono::Local;

use gmkctl::device::hidraw::{
    find_screen_device, find_via_device, install_udev_rules, needs_udev_setup, HidrawTransport,
    HidrawViaTransport,
};
use gmkctl::device::KeyboardModel;
use gmkctl::media::image::{
    blank_frame, default_dimensions, encode_raw_frames, load_raw_frames, CropRect, FitMode,
};
use gmkctl::protocol::config::{DisplaySlot, KeyboardTime};
use gmkctl::protocol::packet::FRAME_BLOCK_SIZE;
use gmkctl::protocol::rgb::{
    get_rgb_state, qmk_hs_to_rgb, rgb_to_qmk_hs, save_rgb, set_rgb_state, RgbPatch,
};
use gmkctl::protocol::transfer::{read_config, upload_frames, write_config, TransferOptions};
use gmkctl::storage::slots::backup_config;

use crate::i18n::tr;

#[derive(Default)]
pub struct GuiRgbPatch {
    pub effect: Option<u8>,
    pub brightness: Option<u8>,
    pub speed: Option<u8>,
    pub rgb: Option<(u8, u8, u8)>,
    pub rainbow: Option<bool>,
    pub auto_save: bool,
    pub raw_debug: bool,
}

#[derive(Clone)]
pub struct SlotUploadSpec {
    pub path: PathBuf,
    pub crop: Option<CropRect>,
    pub fit: FitMode,
    pub max_frames: Option<usize>,
}

pub enum WorkerCmd {
    Refresh,
    SetupUdev,
    SetShow(DisplaySlot),
    SetDelay(u16),
    SyncTime,
    Upload {
        slot1: Option<SlotUploadSpec>,
        slot2: Option<SlotUploadSpec>,
        active_slot: u8,
        delay_ms: u16,
        show_after: bool,
        raw_debug: bool,
    },
    SetRgb(GuiRgbPatch),
    SaveRgb,
}

#[derive(Default)]
pub struct DeviceSnapshot {
    pub model: KeyboardModel,
    pub needs_udev: bool,
    pub screen_info: Option<ScreenSnapshot>,
    pub screen_error: Option<String>,
    pub rgb_state: Option<RgbSnapshot>,
    pub rgb_error: Option<String>,
}

pub struct RgbSnapshot {
    pub effect: u8,
    pub brightness: u8,
    pub speed: u8,
    pub rgb: (u8, u8, u8),
    pub rainbow: Option<bool>,
}

pub struct ScreenSnapshot {
    pub active_slot: u8,
    pub slot1_frames: u8,
    pub slot2_frames: u8,
    pub frame_delay_ms: u16,
    pub clock: String,
}

pub enum UiEvent {
    StateLoaded(DeviceSnapshot),
    Progress(f64, String),
    Success(String),
    Error(String),
}

pub fn read_snapshot() -> DeviceSnapshot {
    let mut snap = DeviceSnapshot {
        needs_udev: needs_udev_setup(),
        ..Default::default()
    };

    let mut gmk87_rgb: Option<RgbSnapshot> = None;

    match find_screen_device(None, None, None).and_then(HidrawTransport::open) {
        Ok(mut transport) => {
            snap.model = transport.device.model;
            match read_config(&mut transport, TransferOptions::default()) {
                Ok(cfg) => {
                    let clock = cfg
                        .time()
                        .map(|t| t.to_string())
                        .unwrap_or_else(|_| tr("invalid", "invalide").to_string());
                    snap.screen_info = Some(ScreenSnapshot {
                        active_slot: cfg.show_image_raw(),
                        slot1_frames: cfg.image1_frames(),
                        slot2_frames: cfg.image2_frames(),
                        frame_delay_ms: cfg.frame_duration_ms(),
                        clock,
                    });
                    if snap.model == KeyboardModel::Gmk87 {
                        gmk87_rgb = Some(RgbSnapshot {
                            effect: cfg.underglow_effect(),
                            brightness: cfg.underglow_brightness(),
                            speed: cfg.underglow_speed(),
                            rgb: cfg.underglow_rgb(),
                            rainbow: Some(cfg.underglow_rainbow()),
                        });
                    }
                }
                Err(e) => {
                    snap.screen_error =
                        Some(format!("{}: {e:#}", tr("Screen read", "Lecture écran")))
                }
            }
        }
        Err(e) => snap.screen_error = Some(format!("{e:#}")),
    }

    if let Some(rgb) = gmk87_rgb {
        snap.rgb_state = Some(rgb);
    } else if snap.model == KeyboardModel::Gmk87 {
        snap.rgb_error = snap.screen_error.clone();
    } else {
        match find_via_device(None, None, None).and_then(HidrawViaTransport::open) {
            Ok(mut via) => match get_rgb_state(&mut via, 800) {
                Ok(state) => {
                    snap.rgb_state = Some(RgbSnapshot {
                        effect: state.effect,
                        brightness: state.brightness,
                        speed: state.speed,
                        rgb: qmk_hs_to_rgb(state.hue, state.sat),
                        rainbow: None,
                    });
                }
                Err(e) => {
                    snap.rgb_error = Some(format!("{}: {e:#}", tr("RGB read", "Lecture RGB")))
                }
            },
            Err(e) => snap.rgb_error = Some(format!("{e:#}")),
        }
    }

    snap
}

fn handle_cmd(cmd: WorkerCmd, tx: &mpsc::Sender<UiEvent>) -> Result<String> {
    let opts = TransferOptions::default();
    match cmd {
        WorkerCmd::Refresh => {
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(String::new())
        }
        WorkerCmd::SetupUdev => {
            install_udev_rules()?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(tr("udev permissions configured", "Permissions udev configurées").to_string())
        }
        WorkerCmd::SetShow(slot) => {
            let dev = find_screen_device(None, None, None)?;
            let mut transport = HidrawTransport::open(dev)?;
            let mut cfg = read_config(&mut transport, opts)?;
            let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
            cfg.set_show_image(slot);
            write_config(&mut transport, &cfg, opts)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!("{} {slot}", tr("Display switched to", "Affichage basculé sur")))
        }
        WorkerCmd::SetDelay(ms) => {
            let ms = ms.max(60);
            let dev = find_screen_device(None, None, None)?;
            let mut transport = HidrawTransport::open(dev)?;
            let mut cfg = read_config(&mut transport, opts)?;
            let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
            cfg.set_frame_duration_ms(ms);
            write_config(&mut transport, &cfg, opts)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!(
                "{} {ms} ms",
                tr("Animation speed set to", "Vitesse d'animation réglée sur")
            ))
        }
        WorkerCmd::SyncTime => {
            let dev = find_screen_device(None, None, None)?;
            let mut transport = HidrawTransport::open(dev)?;
            let mut cfg = read_config(&mut transport, opts)?;
            let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
            let now = KeyboardTime::from_local(&Local::now());
            cfg.set_time(&now)?;
            write_config(&mut transport, &cfg, opts)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!("{} ({now})", tr("Clock synchronized", "Heure synchronisée")))
        }
        WorkerCmd::Upload {
            slot1,
            slot2,
            active_slot,
            delay_ms,
            show_after,
            raw_debug,
        } => {
            let dev = find_screen_device(None, None, None)?;
            let model = dev.model;
            let (w, h) = default_dimensions();

            let encode_spec = |spec: &SlotUploadSpec| -> Result<Vec<u8>> {
                let raw = load_raw_frames(&spec.path)?;
                Ok(encode_raw_frames(&raw, w, h, spec.crop, spec.fit, spec.max_frames).data)
            };

            let slot1_bytes = match slot1.as_ref().map(encode_spec).transpose()? {
                Some(data) => data,
                None => blank_frame(),
            };
            let slot2_bytes = match slot2.as_ref().map(encode_spec).transpose()? {
                Some(data) => data,
                None => blank_frame(),
            };

            let frame_delay = delay_ms.max(60);
            let max_total_frames = if raw_debug {
                255
            } else {
                model.profile().max_total_frames
            };
            let s1_frames = slot1_bytes.len() / FRAME_BLOCK_SIZE;
            let s2_frames = slot2_bytes.len() / FRAME_BLOCK_SIZE;
            if s1_frames + s2_frames > max_total_frames {
                anyhow::bail!(
                    "{} ({} + {} > {})",
                    tr("Too many frames", "Trop de frames"),
                    s1_frames,
                    s2_frames,
                    max_total_frames
                );
            }

            let mut transport = HidrawTransport::open(dev)?;
            let mut cfg = read_config(&mut transport, opts)?;
            let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
            cfg.set_image1_frames(s1_frames as u8);
            cfg.set_image2_frames(s2_frames as u8);
            cfg.set_frame_duration_ms(frame_delay);
            if show_after {
                cfg.set_show_image(if active_slot == 1 {
                    DisplaySlot::Slot1
                } else {
                    DisplaySlot::Slot2
                });
            }

            upload_frames(&mut transport, &cfg, &slot1_bytes, &slot2_bytes, opts, |cur, tot| {
                if tot > 0 && (cur % 25 == 0 || cur == tot) {
                    let frac = cur as f64 / tot as f64;
                    let _ = tx.send(UiEvent::Progress(
                        frac,
                        format!("{cur}/{tot} {}", tr("packets", "paquets")),
                    ));
                }
            })?;

            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!(
                "{} (Slot 1: {s1_frames}, Slot 2: {s2_frames})",
                tr("Upload complete", "Upload terminé"),
            ))
        }
        WorkerCmd::SetRgb(patch) => {
            if let Ok(dev) = find_screen_device(None, None, None) {
                if dev.model == KeyboardModel::Gmk87 {
                    let mut transport = HidrawTransport::open(dev)?;
                    let mut cfg = read_config(&mut transport, opts)?;
                    let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
                    if let Some(e) = patch.effect {
                        cfg.set_underglow_effect(e);
                    }
                    if let Some(b) = patch.brightness {
                        if patch.raw_debug {
                            cfg.set_underglow_brightness_raw(b);
                        } else {
                            cfg.set_underglow_brightness(b);
                        }
                    }
                    if let Some(s) = patch.speed {
                        if patch.raw_debug {
                            cfg.set_underglow_speed_raw(s);
                        } else {
                            cfg.set_underglow_speed(s);
                        }
                    }
                    if let Some((r, g, b)) = patch.rgb {
                        cfg.set_underglow_rgb(r, g, b);
                        if patch.rainbow.is_none() {
                            cfg.set_underglow_rainbow(false);
                        }
                    }
                    if let Some(rb) = patch.rainbow {
                        cfg.set_underglow_rainbow(rb);
                    }
                    write_config(&mut transport, &cfg, opts)?;
                    let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
                    return Ok(tr("RGB updated", "RGB mis à jour").to_string());
                }
            }

            let dev = find_via_device(None, None, None)?;
            let mut via = HidrawViaTransport::open(dev)?;
            let (hue, sat) = match patch.rgb {
                Some((r, g, b)) => {
                    let (h, s) = rgb_to_qmk_hs(r, g, b);
                    (Some(h), Some(s))
                }
                None => (None, None),
            };
            let via_patch = RgbPatch {
                brightness: patch.brightness,
                effect: patch.effect,
                speed: patch.speed,
                hue,
                sat,
            };
            set_rgb_state(&mut via, &via_patch, 800)?;
            if patch.auto_save {
                save_rgb(&mut via, 800)?;
            }
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(if patch.auto_save {
                tr("RGB updated and saved", "RGB mis à jour et sauvegardé").to_string()
            } else {
                tr("RGB updated (RAM only)", "RGB mis à jour (RAM uniquement)").to_string()
            })
        }
        WorkerCmd::SaveRgb => {
            if let Ok(dev) = find_screen_device(None, None, None) {
                if dev.model == KeyboardModel::Gmk87 {
                    return Ok(tr(
                        "GMK87 settings are already saved in device config",
                        "Les réglages GMK87 sont déjà enregistrés dans la config du clavier",
                    )
                    .to_string());
                }
            }
            let dev = find_via_device(None, None, None)?;
            let mut via = HidrawViaTransport::open(dev)?;
            save_rgb(&mut via, 800)?;
            Ok(tr(
                "RGB settings saved to flash",
                "Réglages RGB sauvegardés en flash",
            )
            .to_string())
        }
    }
}

pub fn spawn_worker() -> (mpsc::Sender<WorkerCmd>, mpsc::Receiver<UiEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>();

    std::thread::spawn(move || {
        while let Ok(cmd) = cmd_rx.recv() {
            let is_refresh = matches!(cmd, WorkerCmd::Refresh);
            match handle_cmd(cmd, &ui_tx) {
                Ok(msg) if !is_refresh && !msg.is_empty() => {
                    let _ = ui_tx.send(UiEvent::Success(msg));
                }
                Ok(_) => {}
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::Error(format!("{err:#}")));
                }
            }
        }
    });

    (cmd_tx, ui_rx)
}
