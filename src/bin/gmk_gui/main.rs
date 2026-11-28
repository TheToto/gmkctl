mod crop_preview;
mod i18n;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;
use chrono::Local;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use gmkctl::device::hidraw::{
    find_screen_device, find_via_device, install_udev_rules, needs_udev_setup, HidrawTransport,
    HidrawViaTransport,
};
use gmkctl::device::GMK104_WIRED;
use gmkctl::media::image::{
    blank_frame, default_dimensions, encode_raw_frames, load_raw_frames, CropRect, FitMode,
};
use gmkctl::protocol::config::{DisplaySlot, KeyboardTime};
use gmkctl::protocol::packet::FRAME_BLOCK_SIZE;
use gmkctl::protocol::rgb::{
    get_rgb_state, qmk_hs_to_rgb, rgb_to_qmk_hs, save_rgb, set_rgb_state, RgbPatch, RgbState,
    RGB_EFFECTS,
};
use gmkctl::protocol::transfer::{read_config, upload_frames, write_config, TransferOptions};
use gmkctl::storage::slots::{backup_config, load_slot, save_slot};

use crate::crop_preview::CropPreviewWidget;
use crate::i18n::tr;

const APP_ID: &str = "io.github.toto.GmkKeyboard";

enum WorkerCmd {
    Refresh,
    SetupUdev,
    SetShow(DisplaySlot),
    SetDelay(u16),
    SyncTime,
    Upload {
        path: PathBuf,
        slot: u8,
        crop: CropRect,
        max_frames: Option<usize>,
        delay_override: Option<u16>,
        show_after: bool,
    },
    SetRgb(RgbPatch),
    SaveRgb,
}

#[derive(Default)]
struct DeviceSnapshot {
    needs_udev: bool,
    screen_info: Option<ScreenSnapshot>,
    screen_error: Option<String>,
    rgb_state: Option<RgbState>,
    rgb_error: Option<String>,
}

struct ScreenSnapshot {
    active_slot: u8,
    slot1_frames: u8,
    slot2_frames: u8,
    frame_delay_ms: u16,
    clock: String,
}

enum UiEvent {
    StateLoaded(DeviceSnapshot),
    Progress(f64, String),
    Success(String),
    Error(String),
}

fn read_snapshot() -> DeviceSnapshot {
    let mut snap = DeviceSnapshot {
        needs_udev: needs_udev_setup(),
        ..Default::default()
    };

    match find_screen_device(None, None, None).and_then(HidrawTransport::open) {
        Ok(mut transport) => match read_config(&mut transport, TransferOptions::default()) {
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
            }
            Err(e) => snap.screen_error = Some(format!("{}: {e:#}", tr("Screen read", "Lecture écran"))),
        },
        Err(e) => snap.screen_error = Some(format!("{e:#}")),
    }

    match find_via_device(None, None, None).and_then(HidrawViaTransport::open) {
        Ok(mut via) => match get_rgb_state(&mut via, 800) {
            Ok(state) => snap.rgb_state = Some(state),
            Err(e) => snap.rgb_error = Some(format!("{}: {e:#}", tr("RGB read", "Lecture RGB"))),
        },
        Err(e) => snap.rgb_error = Some(format!("{e:#}")),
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
            Ok(tr(
                "udev permissions configured",
                "Permissions udev configurées",
            )
            .to_string())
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
            path,
            slot,
            crop,
            max_frames,
            delay_override,
            show_after,
        } => {
            let (w, h) = default_dimensions();
            let raw = load_raw_frames(&path)?;
            let anim = encode_raw_frames(&raw, w, h, Some(crop), FitMode::Stretch, max_frames);
            let frame_delay = delay_override.unwrap_or(anim.delay_ms).max(60);

            let vid = GMK104_WIRED.vid;
            let pid = GMK104_WIRED.pid;

            let (slot1_bytes, slot2_bytes) = if slot == 1 {
                let s2 = load_slot(vid, pid, 2)?.unwrap_or_else(blank_frame);
                (anim.data.clone(), s2)
            } else {
                let s1 = load_slot(vid, pid, 1)?.unwrap_or_else(blank_frame);
                (s1, anim.data.clone())
            };

            let s1_frames = slot1_bytes.len() / FRAME_BLOCK_SIZE;
            let s2_frames = slot2_bytes.len() / FRAME_BLOCK_SIZE;
            if s1_frames + s2_frames > GMK104_WIRED.max_total_frames {
                anyhow::bail!(
                    "{} ({} + {} > {})",
                    tr("Too many frames", "Trop de frames"),
                    s1_frames,
                    s2_frames,
                    GMK104_WIRED.max_total_frames
                );
            }

            let dev = find_screen_device(None, None, None)?;
            let mut transport = HidrawTransport::open(dev)?;
            let mut cfg = read_config(&mut transport, opts)?;
            let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
            cfg.set_image1_frames(s1_frames as u8);
            cfg.set_image2_frames(s2_frames as u8);
            cfg.set_frame_duration_ms(frame_delay);
            if show_after {
                cfg.set_show_image(if slot == 1 {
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

            save_slot(transport.device.vid, transport.device.pid, slot, &anim.data)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!(
                "{} {slot} ({} {})",
                tr("Upload complete on slot", "Upload terminé sur le slot"),
                anim.frame_count,
                tr("frame(s)", "image(s)")
            ))
        }
        WorkerCmd::SetRgb(patch) => {
            let dev = find_via_device(None, None, None)?;
            let mut via = HidrawViaTransport::open(dev)?;
            set_rgb_state(&mut via, &patch, 800)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(tr("RGB updated", "RGB mis à jour").to_string())
        }
        WorkerCmd::SaveRgb => {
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

fn update_upload_budget_ui(
    preview: &CropPreviewWidget,
    s1_btn: &gtk4::ToggleButton,
    upload_btn: &gtk4::Button,
    target_slot_row: &adw::ActionRow,
    slot_counts: (u8, u8),
    has_file: bool,
) {
    let target_slot = if s1_btn.is_active() { 1 } else { 2 };
    let other_frames = if target_slot == 1 {
        slot_counts.1 as usize
    } else {
        slot_counts.0 as usize
    };
    let available = GMK104_WIRED.max_total_frames.saturating_sub(other_frames);

    if has_file {
        let chosen = preview.selected_frame_count();
        let total_after = chosen + other_frames;
        if total_after > GMK104_WIRED.max_total_frames {
            target_slot_row.set_subtitle(&format!(
                "⚠ {} ({total_after} / {} — max {available} {})",
                tr("Total exceeds limit", "Total dépasse la limite"),
                GMK104_WIRED.max_total_frames,
                tr("for this slot", "pour ce slot")
            ));
            upload_btn.set_sensitive(false);
        } else {
            target_slot_row.set_subtitle(&format!(
                "{} : {other_frames} {} • {} {available} {} ({total_after}/{})",
                tr("Other slot", "Autre slot"),
                tr("frames", "img"),
                tr("max", "max"),
                tr("frames here", "img ici"),
                GMK104_WIRED.max_total_frames
            ));
            upload_btn.set_sensitive(true);
        }
    } else {
        target_slot_row.set_subtitle(&format!(
            "{} : {other_frames} {} • {} {available} {}",
            tr("Other slot", "Autre slot"),
            tr("frames", "img"),
            tr("max", "max"),
            tr("frames for this slot", "img pour ce slot")
        ));
        upload_btn.set_sensitive(false);
    }
}

fn spawn_worker() -> (mpsc::Sender<WorkerCmd>, mpsc::Receiver<UiEvent>) {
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

fn build_ui(app: &adw::Application) {
    let (cmd_tx, ui_rx) = spawn_worker();
    let syncing = Rc::new(Cell::new(false));
    let slot_counts = Rc::new(Cell::new((1u8, 1u8)));
    let selected_file: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let active_toast: Rc<RefCell<Option<adw::Toast>>> = Rc::new(RefCell::new(None));

    // --- Header & ViewSwitcher ---
    let view_stack = adw::ViewStack::new();
    let view_switcher = adw::ViewSwitcher::new();
    view_switcher.set_stack(Some(&view_stack));
    view_switcher.set_policy(adw::ViewSwitcherPolicy::Wide);

    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some(tr(
        "Refresh keyboard status",
        "Rafraîchir l'état du clavier",
    )));

    let header_bar = adw::HeaderBar::new();
    header_bar.set_title_widget(Some(&view_switcher));
    header_bar.pack_end(&refresh_btn);

    let banner = adw::Banner::new("");
    banner.set_revealed(false);

    // ======================== PAGE 1: SCREEN / ÉCRAN ========================
    let screen_page = adw::PreferencesPage::new();

    let display_group = adw::PreferencesGroup::new();
    display_group.set_title(tr("Display & Clock", "Affichage & Horloge"));

    let active_slot_row = adw::ActionRow::new();
    active_slot_row.set_title(tr("Active slot", "Slot actif"));
    active_slot_row.set_subtitle(tr(
        "Mode shown on the LCD screen",
        "Mode affiché sur l'écran LCD",
    ));
    let active_slot_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    active_slot_box.add_css_class("linked");
    active_slot_box.set_valign(gtk4::Align::Center);
    let show_time_btn = gtk4::ToggleButton::with_label(tr("Clock", "Horloge"));
    let show_s1_btn = gtk4::ToggleButton::with_label("Slot 1");
    let show_s2_btn = gtk4::ToggleButton::with_label("Slot 2");
    show_s1_btn.set_group(Some(&show_time_btn));
    show_s2_btn.set_group(Some(&show_time_btn));
    show_time_btn.set_active(true);
    active_slot_box.append(&show_time_btn);
    active_slot_box.append(&show_s1_btn);
    active_slot_box.append(&show_s2_btn);
    active_slot_row.add_suffix(&active_slot_box);

    let clock_row = adw::ActionRow::new();
    clock_row.set_title(tr("Keyboard clock", "Horloge du clavier"));
    clock_row.set_subtitle(tr("Loading…", "Chargement…"));
    let sync_time_btn = gtk4::Button::with_label(tr("Sync clock", "Synchroniser l'heure"));
    sync_time_btn.set_valign(gtk4::Align::Center);
    sync_time_btn.add_css_class("suggested-action");
    clock_row.add_suffix(&sync_time_btn);

    let memory_row = adw::ActionRow::new();
    memory_row.set_title(tr("Slot memory", "Mémoire des slots"));
    memory_row.set_subtitle(tr("Loading…", "Chargement…"));

    let active_delay_row = adw::SpinRow::with_range(60.0, 5000.0, 10.0);
    active_delay_row.set_title(tr(
        "Active animation speed (ms)",
        "Vitesse d'animation active (ms)",
    ));
    active_delay_row.set_subtitle(tr(
        "Shared by Slot 1 & Slot 2",
        "Commune au Slot 1 et Slot 2",
    ));
    active_delay_row.set_value(100.0);
    let apply_delay_btn = gtk4::Button::with_label(tr("Apply", "Appliquer"));
    apply_delay_btn.set_valign(gtk4::Align::Center);
    apply_delay_btn.add_css_class("suggested-action");
    active_delay_row.add_suffix(&apply_delay_btn);

    display_group.add(&active_slot_row);
    display_group.add(&clock_row);
    display_group.add(&memory_row);
    display_group.add(&active_delay_row);
    screen_page.add(&display_group);

    // ======================== PAGE 2: UPLOAD ========================
    let upload_page = adw::PreferencesPage::new();

    let upload_group = adw::PreferencesGroup::new();
    upload_group.set_title(tr(
        "Upload GIF or image (240×135)",
        "Uploader un GIF ou une image (240×135)",
    ));

    let target_slot_row = adw::ActionRow::new();
    target_slot_row.set_title(tr("Target slot", "Slot cible"));
    target_slot_row.set_subtitle(tr(
        "Shared memory (~90–120 frames max across Slot 1 + Slot 2)",
        "Mémoire partagée (~90–120 images max au total sur Slot 1 + Slot 2)",
    ));
    let target_slot_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    target_slot_box.add_css_class("linked");
    target_slot_box.set_valign(gtk4::Align::Center);
    let target_s1_btn = gtk4::ToggleButton::with_label("Slot 1");
    let target_s2_btn = gtk4::ToggleButton::with_label("Slot 2");
    target_s2_btn.set_group(Some(&target_s1_btn));
    target_s1_btn.set_active(true);
    target_slot_box.append(&target_s1_btn);
    target_slot_box.append(&target_s2_btn);
    target_slot_row.add_suffix(&target_slot_box);

    let file_row = adw::ActionRow::new();
    file_row.set_title(tr("Media file", "Fichier média"));
    file_row.set_subtitle(tr("No file selected", "Aucun fichier sélectionné"));
    let choose_btn = gtk4::Button::with_label(tr("Choose…", "Choisir…"));
    choose_btn.set_valign(gtk4::Align::Center);
    file_row.add_suffix(&choose_btn);

    let delay_row = adw::SpinRow::with_range(60.0, 5000.0, 10.0);
    delay_row.set_title(tr("Animation speed (ms)", "Vitesse d'animation (ms)"));
    delay_row.set_subtitle(tr(
        "Pause between frames (auto-filled from GIF, 60 to 5000 ms)",
        "Pause entre chaque image (rempli d'après le GIF, 60 à 5000 ms)",
    ));
    delay_row.set_value(100.0);

    let max_frames_row = adw::SpinRow::with_range(0.0, 120.0, 1.0);
    max_frames_row.set_title(tr("Limit frame count", "Limiter le nombre d'images"));
    max_frames_row.set_subtitle(tr(
        "0 = keep all (downsamples long GIFs to fit flash)",
        "0 = tout garder (réduit le GIF s'il est trop lourd pour la flash)",
    ));
    max_frames_row.set_value(0.0);

    let show_after_row = adw::SwitchRow::new();
    show_after_row.set_title(tr("Show after upload", "Afficher après l'upload"));
    show_after_row.set_active(true);

    let crop_preview = CropPreviewWidget::new();

    upload_group.add(&target_slot_row);
    upload_group.add(&file_row);
    upload_group.add(crop_preview.widget());
    upload_group.add(&delay_row);
    upload_group.add(&max_frames_row);
    upload_group.add(&show_after_row);

    let upload_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    upload_box.set_margin_top(14);
    let upload_btn = gtk4::Button::with_label(tr("Send to keyboard", "Envoyer sur le clavier"));
    upload_btn.add_css_class("suggested-action");
    upload_btn.add_css_class("pill");
    upload_btn.set_sensitive(false);

    let progress_bar = gtk4::ProgressBar::new();
    progress_bar.set_show_text(true);
    progress_bar.set_visible(false);

    upload_box.append(&upload_btn);
    upload_box.append(&progress_bar);
    upload_group.add(&upload_box);
    upload_page.add(&upload_group);

    // ======================== PAGE 2: RGB ========================
    let rgb_page = adw::PreferencesPage::new();

    let rgb_group = adw::PreferencesGroup::new();
    rgb_group.set_title(tr("RGB Matrix Lighting (VIA)", "Éclairage RGB Matrix (VIA)"));

    let effect_row = adw::ComboRow::new();
    effect_row.set_title(tr("Effect", "Effet"));
    let effect_labels: Vec<String> = RGB_EFFECTS
        .iter()
        .map(|(id, name)| format!("{id} — {name}"))
        .collect();
    let effect_refs: Vec<&str> = effect_labels.iter().map(String::as_str).collect();
    effect_row.set_model(Some(&gtk4::StringList::new(&effect_refs)));

    let brightness_row = adw::ActionRow::new();
    brightness_row.set_title(tr("Brightness", "Luminosité"));
    brightness_row.set_subtitle(tr("Range 0 to 4", "Plage 0 à 4"));
    let brightness_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 4.0, 1.0);
    brightness_scale.set_round_digits(0);
    brightness_scale.set_draw_value(true);
    brightness_scale.set_size_request(180, -1);
    brightness_scale.set_valign(gtk4::Align::Center);
    brightness_row.add_suffix(&brightness_scale);

    let speed_row = adw::ActionRow::new();
    speed_row.set_title(tr("Speed", "Vitesse"));
    speed_row.set_subtitle(tr("Range 0 to 4", "Plage 0 à 4"));
    let speed_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 4.0, 1.0);
    speed_scale.set_round_digits(0);
    speed_scale.set_draw_value(true);
    speed_scale.set_size_request(180, -1);
    speed_scale.set_valign(gtk4::Align::Center);
    speed_row.add_suffix(&speed_scale);

    let color_row = adw::ActionRow::new();
    color_row.set_title(tr("Color", "Couleur"));
    color_row.set_subtitle(tr(
        "Converted to QMK Hue / Saturation",
        "Convertie en Teinte / Saturation QMK",
    ));
    let color_dialog = gtk4::ColorDialog::builder().with_alpha(false).build();
    let color_btn = gtk4::ColorDialogButton::new(Some(color_dialog));
    color_btn.set_valign(gtk4::Align::Center);
    color_row.add_suffix(&color_btn);

    rgb_group.add(&effect_row);
    rgb_group.add(&brightness_row);
    rgb_group.add(&speed_row);
    rgb_group.add(&color_row);
    rgb_page.add(&rgb_group);

    let rgb_actions_group = adw::PreferencesGroup::new();
    rgb_actions_group.set_title("Actions");

    let rgb_off_row = adw::ActionRow::new();
    rgb_off_row.set_title(tr("Turn RGB off", "Éteindre le RGB"));
    let rgb_off_btn = gtk4::Button::with_label(tr("Turn off", "Éteindre"));
    rgb_off_btn.set_valign(gtk4::Align::Center);
    rgb_off_btn.add_css_class("destructive-action");
    rgb_off_row.add_suffix(&rgb_off_btn);

    let rgb_save_row = adw::ActionRow::new();
    rgb_save_row.set_title(tr("Flash memory", "Mémoire flash"));
    rgb_save_row.set_subtitle(tr(
        "Keep settings after unplugging",
        "Conserve les réglages après débranchement",
    ));
    let rgb_save_btn = gtk4::Button::with_label(tr("Save", "Sauvegarder"));
    rgb_save_btn.set_valign(gtk4::Align::Center);
    rgb_save_btn.add_css_class("suggested-action");
    rgb_save_row.add_suffix(&rgb_save_btn);

    rgb_actions_group.add(&rgb_off_row);
    rgb_actions_group.add(&rgb_save_row);
    rgb_page.add(&rgb_actions_group);

    // --- Assemble Window ---
    view_stack.add_titled_with_icon(
        &screen_page,
        Some("screen"),
        tr("Screen", "Écran"),
        "video-display-symbolic",
    );
    view_stack.add_titled_with_icon(
        &upload_page,
        Some("upload"),
        tr("Image / GIF", "Image / GIF"),
        "image-x-generic-symbolic",
    );
    view_stack.add_titled_with_icon(&rgb_page, Some("rgb"), "RGB", "preferences-color-symbolic");

    let root_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root_box.append(&banner);
    root_box.append(&view_stack);

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header_bar);
    toolbar_view.set_content(Some(&root_box));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("GMK Keyboard")
        .default_width(700)
        .default_height(820)
        .content(&toast_overlay)
        .build();

    // --- Signal wiring ---
    {
        let tx = cmd_tx.clone();
        refresh_btn.connect_clicked(move |_| {
            let _ = tx.send(WorkerCmd::Refresh);
        });
    }

    {
        let tx = cmd_tx.clone();
        banner.connect_button_clicked(move |_| {
            let _ = tx.send(WorkerCmd::SetupUdev);
        });
    }

    for (btn, slot) in [
        (&show_time_btn, DisplaySlot::Time),
        (&show_s1_btn, DisplaySlot::Slot1),
        (&show_s2_btn, DisplaySlot::Slot2),
    ] {
        let tx = cmd_tx.clone();
        let sync = syncing.clone();
        btn.connect_toggled(move |b| {
            if sync.get() || !b.is_active() {
                return;
            }
            let _ = tx.send(WorkerCmd::SetShow(slot));
        });
    }

    {
        let tx = cmd_tx.clone();
        sync_time_btn.connect_clicked(move |_| {
            let _ = tx.send(WorkerCmd::SyncTime);
        });
    }

    {
        let tx = cmd_tx.clone();
        let delay_r = active_delay_row.clone();
        apply_delay_btn.connect_clicked(move |_| {
            let ms = (delay_r.value() as u16).max(60);
            let _ = tx.send(WorkerCmd::SetDelay(ms));
        });
    }

    {
        let preview = crop_preview.clone();
        delay_row.connect_value_notify(move |row| {
            let val = (row.value() as u16).max(60);
            preview.set_delay_override(Some(val));
        });
    }

    {
        let preview = crop_preview.clone();
        let s1_btn = target_s1_btn.clone();
        let up_btn = upload_btn.clone();
        let row = target_slot_row.clone();
        let counts = slot_counts.clone();
        let f_ref = selected_file.clone();
        max_frames_row.connect_value_notify(move |spin| {
            let val = spin.value() as usize;
            preview.set_max_frames(if val == 0 { None } else { Some(val) });
            update_upload_budget_ui(
                &preview,
                &s1_btn,
                &up_btn,
                &row,
                counts.get(),
                f_ref.borrow().is_some(),
            );
        });
    }

    for btn in [&target_s1_btn, &target_s2_btn] {
        let preview = crop_preview.clone();
        let s1_btn = target_s1_btn.clone();
        let up_btn = upload_btn.clone();
        let row = target_slot_row.clone();
        let counts = slot_counts.clone();
        let f_ref = selected_file.clone();
        btn.connect_toggled(move |b| {
            if !b.is_active() {
                return;
            }
            update_upload_budget_ui(
                &preview,
                &s1_btn,
                &up_btn,
                &row,
                counts.get(),
                f_ref.borrow().is_some(),
            );
        });
    }

    {
        let win = window.clone();
        let file_ref = selected_file.clone();
        let row = file_row.clone();
        let btn = upload_btn.clone();
        let preview = crop_preview.clone();
        let delay_r = delay_row.clone();
        let max_outer = max_frames_row.clone();
        let s1_outer = target_s1_btn.clone();
        let t_row_outer = target_slot_row.clone();
        let counts_outer = slot_counts.clone();
        let toast = toast_overlay.clone();
        let toast_slot = active_toast.clone();
        let stack_ref = view_stack.clone();

        let load_path: Rc<dyn Fn(PathBuf)> = Rc::new(move |path: PathBuf| {
            match preview.load_file(&path) {
                Ok(()) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    row.set_subtitle(&name);
                    delay_r.set_value(preview.effective_delay_ms() as f64);

                    let src_frames = preview.source_frame_count();
                    let src_delay = preview.source_delay_ms();
                    if src_frames <= 1 {
                        delay_r.set_subtitle(tr(
                            "Static image (60 to 5000 ms)",
                            "Image fixe (60 à 5000 ms)",
                        ));
                        max_outer.set_range(0.0, 1.0);
                        max_outer.set_value(0.0);
                        max_outer.set_sensitive(false);
                        max_outer.set_subtitle(tr(
                            "Static image (1 frame)",
                            "Image fixe (1 image)",
                        ));
                    } else {
                        delay_r.set_subtitle(&format!(
                            "{} : {src_delay} ms (60 {} 5000 ms)",
                            tr("Source GIF", "GIF source"),
                            tr("to", "à")
                        ));
                        max_outer.set_range(0.0, src_frames as f64);
                        if (max_outer.value() as usize) > src_frames {
                            max_outer.set_value(0.0);
                        }
                        max_outer.set_sensitive(true);
                        max_outer.set_subtitle(&format!(
                            "{} : {src_frames} {} (0 = {})",
                            tr("Source GIF", "GIF source"),
                            tr("frames", "images"),
                            tr("keep all", "tout garder")
                        ));
                    }

                    *file_ref.borrow_mut() = Some(path);
                    update_upload_budget_ui(
                        &preview,
                        &s1_outer,
                        &btn,
                        &t_row_outer,
                        counts_outer.get(),
                        true,
                    );
                    stack_ref.set_visible_child_name("upload");
                }
                Err(e) => {
                    if let Some(prev) = toast_slot.borrow_mut().take() {
                        prev.dismiss();
                    }
                    let t = adw::Toast::new(&format!("{}: {e:#}", tr("Media error", "Erreur média")));
                    t.set_timeout(3);
                    toast.add_toast(t.clone());
                    *toast_slot.borrow_mut() = Some(t);
                }
            }
        });

        let open_chooser: Rc<dyn Fn()> = {
            let load_path = load_path.clone();
            let win = win.clone();
            Rc::new(move || {
                let filter = gtk4::FileFilter::new();
                filter.set_name(Some(tr("Images and GIFs", "Images et GIFs")));
                for pat in ["*.gif", "*.png", "*.jpg", "*.jpeg", "*.bmp", "*.webp"] {
                    filter.add_pattern(pat);
                }
                let filters = gio::ListStore::new::<gtk4::FileFilter>();
                filters.append(&filter);

                let dialog = gtk4::FileDialog::builder()
                    .title(tr("Choose an image or GIF", "Choisir une image ou un GIF"))
                    .filters(&filters)
                    .build();

                let load_path = load_path.clone();
                dialog.open(Some(&win), None::<&gio::Cancellable>, move |res| {
                    if let Ok(file) = res {
                        if let Some(path) = file.path() {
                            load_path(path);
                        }
                    }
                });
            })
        };

        let drop_target = gtk4::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        {
            let load_path = load_path.clone();
            drop_target.connect_drop(move |_, value, _, _| {
                if let Ok(file) = value.get::<gio::File>() {
                    if let Some(path) = file.path() {
                        load_path(path);
                        return true;
                    }
                }
                false
            });
        }
        window.add_controller(drop_target);

        {
            let cb = open_chooser.clone();
            choose_btn.connect_clicked(move |_| cb());
        }
        crop_preview.connect_choose_clicked(move || open_chooser());
    }

    {
        let tx = cmd_tx.clone();
        let file_ref = selected_file.clone();
        let s1_btn = target_s1_btn.clone();
        let delay_row = delay_row.clone();
        let max_row = max_frames_row.clone();
        let show_row = show_after_row.clone();
        let preview = crop_preview.clone();
        let prog = progress_bar.clone();
        let btn = upload_btn.clone();
        upload_btn.connect_clicked(move |_| {
            let Some(path) = file_ref.borrow().clone() else {
                return;
            };
            let slot = if s1_btn.is_active() { 1 } else { 2 };
            let delay_override = Some((delay_row.value() as u16).max(60));
            let max_val = max_row.value() as usize;
            let max_frames = if max_val == 0 { None } else { Some(max_val) };
            let show_after = show_row.is_active();
            let crop = preview.current_crop();

            btn.set_sensitive(false);
            prog.set_fraction(0.0);
            prog.set_text(Some(tr("Preparing…", "Préparation…")));
            prog.set_visible(true);

            let _ = tx.send(WorkerCmd::Upload {
                path,
                slot,
                crop,
                max_frames,
                delay_override,
                show_after,
            });
        });
    }

    {
        let tx = cmd_tx.clone();
        let sync = syncing.clone();
        effect_row.connect_selected_notify(move |row| {
            if sync.get() {
                return;
            }
            let idx = row.selected() as usize;
            if let Some(&(id, _)) = RGB_EFFECTS.get(idx) {
                let _ = tx.send(WorkerCmd::SetRgb(RgbPatch {
                    effect: Some(id),
                    ..Default::default()
                }));
            }
        });
    }

    {
        let tx = cmd_tx.clone();
        let sync = syncing.clone();
        brightness_scale.connect_value_changed(move |scale| {
            if sync.get() {
                return;
            }
            let val = scale.value().round().clamp(0.0, 4.0) as u8;
            let _ = tx.send(WorkerCmd::SetRgb(RgbPatch {
                brightness: Some(val),
                ..Default::default()
            }));
        });
    }

    {
        let tx = cmd_tx.clone();
        let sync = syncing.clone();
        speed_scale.connect_value_changed(move |scale| {
            if sync.get() {
                return;
            }
            let val = scale.value().round().clamp(0.0, 4.0) as u8;
            let _ = tx.send(WorkerCmd::SetRgb(RgbPatch {
                speed: Some(val),
                ..Default::default()
            }));
        });
    }

    {
        let tx = cmd_tx.clone();
        let sync = syncing.clone();
        color_btn.connect_rgba_notify(move |btn| {
            if sync.get() {
                return;
            }
            let rgba = btn.rgba();
            let r = (rgba.red().clamp(0.0, 1.0) * 255.0).round() as u8;
            let g = (rgba.green().clamp(0.0, 1.0) * 255.0).round() as u8;
            let b = (rgba.blue().clamp(0.0, 1.0) * 255.0).round() as u8;
            let (hue, sat) = rgb_to_qmk_hs(r, g, b);
            let _ = tx.send(WorkerCmd::SetRgb(RgbPatch {
                hue: Some(hue),
                sat: Some(sat),
                ..Default::default()
            }));
        });
    }

    {
        let tx = cmd_tx.clone();
        rgb_off_btn.connect_clicked(move |_| {
            let _ = tx.send(WorkerCmd::SetRgb(RgbPatch {
                effect: Some(0),
                ..Default::default()
            }));
        });
    }

    {
        let tx = cmd_tx.clone();
        rgb_save_btn.connect_clicked(move |_| {
            let _ = tx.send(WorkerCmd::SaveRgb);
        });
    }

    // --- Poll worker events on GTK main loop ---
    let toast_ref = toast_overlay.clone();
    let toast_slot = active_toast.clone();
    let banner_ref = banner.clone();
    let sync_ref = syncing.clone();
    let show_time_ref = show_time_btn.clone();
    let show_s1_ref = show_s1_btn.clone();
    let show_s2_ref = show_s2_btn.clone();
    let clock_ref = clock_row.clone();
    let memory_ref = memory_row.clone();
    let active_delay_ref = active_delay_row.clone();
    let effect_ref = effect_row.clone();
    let brightness_ref = brightness_scale.clone();
    let speed_ref = speed_scale.clone();
    let color_ref = color_btn.clone();
    let prog_ref = progress_bar.clone();
    let upload_btn_ref = upload_btn.clone();
    let file_ref = selected_file.clone();
    let preview_ref = crop_preview.clone();
    let target_s1_ref = target_s1_btn.clone();
    let target_row_ref = target_slot_row.clone();
    let counts_ref = slot_counts.clone();

    glib::timeout_add_local(Duration::from_millis(30), move || {
        while let Ok(ev) = ui_rx.try_recv() {
            match ev {
                UiEvent::StateLoaded(snap) => {
                    sync_ref.set(true);

                    if let Some(info) = snap.screen_info {
                        counts_ref.set((info.slot1_frames, info.slot2_frames));
                        update_upload_budget_ui(
                            &preview_ref,
                            &target_s1_ref,
                            &upload_btn_ref,
                            &target_row_ref,
                            counts_ref.get(),
                            file_ref.borrow().is_some(),
                        );
                        match info.active_slot {
                            0 => show_time_ref.set_active(true),
                            1 => show_s1_ref.set_active(true),
                            2 => show_s2_ref.set_active(true),
                            _ => {}
                        }
                        let total_frames = info.slot1_frames as usize + info.slot2_frames as usize;
                        let used_kb = (total_frames * FRAME_BLOCK_SIZE) / 1024;
                        clock_ref.set_subtitle(&info.clock);
                        memory_ref.set_subtitle(&format!(
                            "Slot 1 : {} {}\nSlot 2 : {} {}\n{} : {total_frames} / {} {} ({used_kb} KB)",
                            info.slot1_frames,
                            tr("frame(s)", "image(s)"),
                            info.slot2_frames,
                            tr("frame(s)", "image(s)"),
                            tr("Total used", "Total utilisé"),
                            GMK104_WIRED.max_total_frames,
                            tr("frames", "images"),
                        ));
                        active_delay_ref.set_value((info.frame_delay_ms as f64).clamp(60.0, 5000.0));
                    } else if let Some(err) = &snap.screen_error {
                        clock_ref.set_subtitle(tr("Keyboard not detected", "Clavier non détecté"));
                        memory_ref.set_subtitle("—");
                        if snap.needs_udev {
                            banner_ref.set_title(tr(
                                "Missing USB permissions for the keyboard (one-time udev setup required)",
                                "Permissions USB manquantes pour le clavier (configuration udev unique requise)",
                            ));
                            banner_ref.set_button_label(Some(tr(
                                "Setup permissions",
                                "Configurer les permissions",
                            )));
                        } else {
                            banner_ref.set_title(err);
                            banner_ref.set_button_label(None);
                        }
                        banner_ref.set_revealed(true);
                    }

                    if let Some(rgb) = snap.rgb_state {
                        if let Some(pos) = RGB_EFFECTS.iter().position(|(id, _)| *id == rgb.effect) {
                            effect_ref.set_selected(pos as u32);
                        }
                        brightness_ref.set_value(rgb.brightness as f64);
                        speed_ref.set_value(rgb.speed as f64);
                        let (r, g, b) = qmk_hs_to_rgb(rgb.hue, rgb.sat);
                        color_ref.set_rgba(&gdk::RGBA::new(
                            r as f32 / 255.0,
                            g as f32 / 255.0,
                            b as f32 / 255.0,
                            1.0,
                        ));
                    }

                    if snap.screen_error.is_none() && snap.rgb_error.is_none() {
                        banner_ref.set_revealed(false);
                    } else if snap.screen_error.is_none() && snap.needs_udev {
                        banner_ref.set_title(tr(
                            "Missing USB permissions for RGB (one-time udev setup required)",
                            "Permissions USB manquantes pour le RGB (configuration udev unique requise)",
                        ));
                        banner_ref.set_button_label(Some(tr(
                            "Setup permissions",
                            "Configurer les permissions",
                        )));
                        banner_ref.set_revealed(true);
                    }

                    sync_ref.set(false);
                }
                UiEvent::Progress(frac, text) => {
                    prog_ref.set_visible(true);
                    prog_ref.set_fraction(frac);
                    prog_ref.set_text(Some(&text));
                }
                UiEvent::Success(msg) => {
                    prog_ref.set_visible(false);
                    upload_btn_ref.set_sensitive(file_ref.borrow().is_some());
                    if let Some(prev) = toast_slot.borrow_mut().take() {
                        prev.dismiss();
                    }
                    let t = adw::Toast::new(&msg);
                    t.set_timeout(2);
                    toast_ref.add_toast(t.clone());
                    *toast_slot.borrow_mut() = Some(t);
                }
                UiEvent::Error(msg) => {
                    prog_ref.set_visible(false);
                    upload_btn_ref.set_sensitive(file_ref.borrow().is_some());
                    if let Some(prev) = toast_slot.borrow_mut().take() {
                        prev.dismiss();
                    }
                    let t = adw::Toast::new(&msg);
                    t.set_timeout(4);
                    toast_ref.add_toast(t.clone());
                    *toast_slot.borrow_mut() = Some(t);
                }
            }
        }
        glib::ControlFlow::Continue
    });

    // Initial hardware state fetch
    let _ = cmd_tx.send(WorkerCmd::Refresh);

    window.present();
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    app.run()
}
