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
    find_screen_device, find_via_device, HidrawTransport, HidrawViaTransport,
};
use gmkctl::device::GMK104_WIRED;
use gmkctl::media::image::{blank_frame, default_dimensions, load_media, FitMode};
use gmkctl::protocol::config::{DisplaySlot, KeyboardTime};
use gmkctl::protocol::packet::FRAME_BLOCK_SIZE;
use gmkctl::protocol::rgb::{
    get_rgb_state, qmk_hs_to_rgb, rgb_to_qmk_hs, save_rgb, set_rgb_state, RgbPatch, RgbState,
    RGB_EFFECTS,
};
use gmkctl::protocol::transfer::{read_config, upload_frames, write_config, TransferOptions};
use gmkctl::storage::slots::{backup_config, load_slot, save_slot};

const APP_ID: &str = "io.github.toto.GmkKeyboard";

enum WorkerCmd {
    Refresh,
    SetShow(DisplaySlot),
    SyncTime,
    Upload {
        path: PathBuf,
        slot: u8,
        fit: FitMode,
        delay_override: Option<u16>,
        show_after: bool,
    },
    SetRgb(RgbPatch),
    SaveRgb,
}

#[derive(Default)]
struct DeviceSnapshot {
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
    let mut snap = DeviceSnapshot::default();

    match find_screen_device(None, None, None).and_then(HidrawTransport::open) {
        Ok(mut transport) => match read_config(&mut transport, TransferOptions::default()) {
            Ok(cfg) => {
                let clock = cfg
                    .time()
                    .map(|t| t.to_string())
                    .unwrap_or_else(|_| "invalide".to_string());
                snap.screen_info = Some(ScreenSnapshot {
                    active_slot: cfg.show_image_raw(),
                    slot1_frames: cfg.image1_frames(),
                    slot2_frames: cfg.image2_frames(),
                    frame_delay_ms: cfg.frame_duration_ms(),
                    clock,
                });
            }
            Err(e) => snap.screen_error = Some(format!("Lecture écran: {e:#}")),
        },
        Err(e) => snap.screen_error = Some(format!("{e:#}")),
    }

    match find_via_device(None, None, None).and_then(HidrawViaTransport::open) {
        Ok(mut via) => match get_rgb_state(&mut via, 800) {
            Ok(state) => snap.rgb_state = Some(state),
            Err(e) => snap.rgb_error = Some(format!("Lecture RGB: {e:#}")),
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
        WorkerCmd::SetShow(slot) => {
            let dev = find_screen_device(None, None, None)?;
            let mut transport = HidrawTransport::open(dev)?;
            let mut cfg = read_config(&mut transport, opts)?;
            let _ = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
            cfg.set_show_image(slot);
            write_config(&mut transport, &cfg, opts)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!("Affichage basculé sur {slot}"))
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
            Ok(format!("Heure synchronisée ({now})"))
        }
        WorkerCmd::Upload {
            path,
            slot,
            fit,
            delay_override,
            show_after,
        } => {
            let (w, h) = default_dimensions();
            let anim = load_media(&path, w, h, fit, None)?;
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
                    "Trop de frames ({} + {} > {})",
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
                    let _ = tx.send(UiEvent::Progress(frac, format!("{cur}/{tot} paquets")));
                }
            })?;

            save_slot(transport.device.vid, transport.device.pid, slot, &anim.data)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok(format!(
                "Upload terminé sur le slot {slot} ({} frame(s))",
                anim.frame_count
            ))
        }
        WorkerCmd::SetRgb(patch) => {
            let dev = find_via_device(None, None, None)?;
            let mut via = HidrawViaTransport::open(dev)?;
            set_rgb_state(&mut via, &patch, 800)?;
            let _ = tx.send(UiEvent::StateLoaded(read_snapshot()));
            Ok("RGB mis à jour".to_string())
        }
        WorkerCmd::SaveRgb => {
            let dev = find_via_device(None, None, None)?;
            let mut via = HidrawViaTransport::open(dev)?;
            save_rgb(&mut via, 800)?;
            Ok("Réglages RGB sauvegardés en flash".to_string())
        }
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
    let selected_file: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));

    // --- Header & ViewSwitcher ---
    let view_stack = adw::ViewStack::new();
    let view_switcher = adw::ViewSwitcher::new();
    view_switcher.set_stack(Some(&view_stack));
    view_switcher.set_policy(adw::ViewSwitcherPolicy::Wide);

    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Rafraîchir l'état du clavier"));

    let header_bar = adw::HeaderBar::new();
    header_bar.set_title_widget(Some(&view_switcher));
    header_bar.pack_end(&refresh_btn);

    let banner = adw::Banner::new("");
    banner.set_revealed(false);

    // ======================== PAGE 1: ÉCRAN ========================
    let screen_page = adw::PreferencesPage::new();

    let display_group = adw::PreferencesGroup::new();
    display_group.set_title("Affichage & Horloge");

    let active_slot_row = adw::ComboRow::new();
    active_slot_row.set_title("Slot actif");
    active_slot_row.set_subtitle("Mode affiché sur l'écran LCD");
    let slot_model = gtk4::StringList::new(&["Horloge", "Slot 1", "Slot 2"]);
    active_slot_row.set_model(Some(&slot_model));

    let clock_row = adw::ActionRow::new();
    clock_row.set_title("Horloge & infos");
    clock_row.set_subtitle("Chargement…");
    let sync_time_btn = gtk4::Button::with_label("Synchroniser l'heure");
    sync_time_btn.set_valign(gtk4::Align::Center);
    sync_time_btn.add_css_class("suggested-action");
    clock_row.add_suffix(&sync_time_btn);

    display_group.add(&active_slot_row);
    display_group.add(&clock_row);
    screen_page.add(&display_group);

    let upload_group = adw::PreferencesGroup::new();
    upload_group.set_title("Uploader un GIF ou une image (240×135)");

    let target_slot_row = adw::ComboRow::new();
    target_slot_row.set_title("Slot cible");
    target_slot_row.set_model(Some(&gtk4::StringList::new(&["Slot 1", "Slot 2"])));

    let fit_row = adw::ComboRow::new();
    fit_row.set_title("Mise à l'échelle");
    fit_row.set_model(Some(&gtk4::StringList::new(&[
        "Contain (bandes noires)",
        "Cover (recadrer)",
        "Stretch (étirer)",
    ])));

    let delay_row = adw::SpinRow::with_range(0.0, 5000.0, 10.0);
    delay_row.set_title("Délai par frame (ms)");
    delay_row.set_subtitle("0 = automatique (d'après le GIF)");
    delay_row.set_value(0.0);

    let show_after_row = adw::SwitchRow::new();
    show_after_row.set_title("Afficher après l'upload");
    show_after_row.set_active(true);

    let file_row = adw::ActionRow::new();
    file_row.set_title("Fichier média");
    file_row.set_subtitle("Aucun fichier sélectionné");
    let choose_btn = gtk4::Button::with_label("Choisir…");
    choose_btn.set_valign(gtk4::Align::Center);
    file_row.add_suffix(&choose_btn);

    upload_group.add(&target_slot_row);
    upload_group.add(&fit_row);
    upload_group.add(&delay_row);
    upload_group.add(&show_after_row);
    upload_group.add(&file_row);

    let upload_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    upload_box.set_margin_top(14);
    let upload_btn = gtk4::Button::with_label("Envoyer sur le clavier");
    upload_btn.add_css_class("suggested-action");
    upload_btn.add_css_class("pill");
    upload_btn.set_sensitive(false);

    let progress_bar = gtk4::ProgressBar::new();
    progress_bar.set_show_text(true);
    progress_bar.set_visible(false);

    upload_box.append(&upload_btn);
    upload_box.append(&progress_bar);
    upload_group.add(&upload_box);
    screen_page.add(&upload_group);

    // ======================== PAGE 2: RGB ========================
    let rgb_page = adw::PreferencesPage::new();

    let rgb_group = adw::PreferencesGroup::new();
    rgb_group.set_title("Éclairage RGB Matrix (VIA)");

    let effect_row = adw::ComboRow::new();
    effect_row.set_title("Effet");
    let effect_labels: Vec<String> = RGB_EFFECTS
        .iter()
        .map(|(id, name)| format!("{id} — {name}"))
        .collect();
    let effect_refs: Vec<&str> = effect_labels.iter().map(String::as_str).collect();
    effect_row.set_model(Some(&gtk4::StringList::new(&effect_refs)));

    let brightness_row = adw::ActionRow::new();
    brightness_row.set_title("Luminosité");
    brightness_row.set_subtitle("Plage 0 à 4");
    let brightness_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 4.0, 1.0);
    brightness_scale.set_round_digits(0);
    brightness_scale.set_draw_value(true);
    brightness_scale.set_size_request(180, -1);
    brightness_scale.set_valign(gtk4::Align::Center);
    brightness_row.add_suffix(&brightness_scale);

    let speed_row = adw::ActionRow::new();
    speed_row.set_title("Vitesse");
    speed_row.set_subtitle("Plage 0 à 4");
    let speed_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 4.0, 1.0);
    speed_scale.set_round_digits(0);
    speed_scale.set_draw_value(true);
    speed_scale.set_size_request(180, -1);
    speed_scale.set_valign(gtk4::Align::Center);
    speed_row.add_suffix(&speed_scale);

    let color_row = adw::ActionRow::new();
    color_row.set_title("Couleur");
    color_row.set_subtitle("Convertie en Teinte / Saturation QMK");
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
    rgb_off_row.set_title("Éteindre le RGB");
    let rgb_off_btn = gtk4::Button::with_label("Éteindre");
    rgb_off_btn.set_valign(gtk4::Align::Center);
    rgb_off_btn.add_css_class("destructive-action");
    rgb_off_row.add_suffix(&rgb_off_btn);

    let rgb_save_row = adw::ActionRow::new();
    rgb_save_row.set_title("Mémoire flash");
    rgb_save_row.set_subtitle("Conserve les réglages après débranchement");
    let rgb_save_btn = gtk4::Button::with_label("Sauvegarder");
    rgb_save_btn.set_valign(gtk4::Align::Center);
    rgb_save_btn.add_css_class("suggested-action");
    rgb_save_row.add_suffix(&rgb_save_btn);

    rgb_actions_group.add(&rgb_off_row);
    rgb_actions_group.add(&rgb_save_row);
    rgb_page.add(&rgb_actions_group);

    // --- Assemble Window ---
    view_stack.add_titled_with_icon(&screen_page, Some("screen"), "Écran", "video-display-symbolic");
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
        .default_width(560)
        .default_height(640)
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
        let sync = syncing.clone();
        active_slot_row.connect_selected_notify(move |row| {
            if sync.get() {
                return;
            }
            let slot = match row.selected() {
                0 => DisplaySlot::Time,
                1 => DisplaySlot::Slot1,
                2 => DisplaySlot::Slot2,
                _ => return,
            };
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
        let win = window.clone();
        let file_ref = selected_file.clone();
        let row = file_row.clone();
        let btn = upload_btn.clone();
        choose_btn.connect_clicked(move |_| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Images et GIFs"));
            for pat in ["*.gif", "*.png", "*.jpg", "*.jpeg", "*.bmp", "*.webp"] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title("Choisir une image ou un GIF")
                .filters(&filters)
                .build();

            let file_ref = file_ref.clone();
            let row = row.clone();
            let btn = btn.clone();
            dialog.open(Some(&win), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        row.set_subtitle(&name);
                        *file_ref.borrow_mut() = Some(path);
                        btn.set_sensitive(true);
                    }
                }
            });
        });
    }

    {
        let tx = cmd_tx.clone();
        let file_ref = selected_file.clone();
        let target_row = target_slot_row.clone();
        let fit_row = fit_row.clone();
        let delay_row = delay_row.clone();
        let show_row = show_after_row.clone();
        let prog = progress_bar.clone();
        let btn = upload_btn.clone();
        upload_btn.connect_clicked(move |_| {
            let Some(path) = file_ref.borrow().clone() else {
                return;
            };
            let slot = if target_row.selected() == 0 { 1 } else { 2 };
            let fit = match fit_row.selected() {
                1 => FitMode::Cover,
                2 => FitMode::Stretch,
                _ => FitMode::Contain,
            };
            let delay_val = delay_row.value() as u16;
            let delay_override = if delay_val == 0 { None } else { Some(delay_val) };
            let show_after = show_row.is_active();

            btn.set_sensitive(false);
            prog.set_fraction(0.0);
            prog.set_text(Some("Préparation…"));
            prog.set_visible(true);

            let _ = tx.send(WorkerCmd::Upload {
                path,
                slot,
                fit,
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
    let banner_ref = banner.clone();
    let sync_ref = syncing.clone();
    let active_slot_ref = active_slot_row.clone();
    let clock_ref = clock_row.clone();
    let effect_ref = effect_row.clone();
    let brightness_ref = brightness_scale.clone();
    let speed_ref = speed_scale.clone();
    let color_ref = color_btn.clone();
    let prog_ref = progress_bar.clone();
    let upload_btn_ref = upload_btn.clone();
    let file_ref = selected_file.clone();

    glib::timeout_add_local(Duration::from_millis(30), move || {
        while let Ok(ev) = ui_rx.try_recv() {
            match ev {
                UiEvent::StateLoaded(snap) => {
                    sync_ref.set(true);

                    if let Some(info) = snap.screen_info {
                        if (info.active_slot as u32) < 3 {
                            active_slot_ref.set_selected(info.active_slot as u32);
                        }
                        clock_ref.set_subtitle(&format!(
                            "{}  •  Slot 1: {} fr  •  Slot 2: {} fr  •  {} ms",
                            info.clock, info.slot1_frames, info.slot2_frames, info.frame_delay_ms
                        ));
                    } else if let Some(err) = &snap.screen_error {
                        clock_ref.set_subtitle("Clavier non détecté");
                        banner_ref.set_title(err);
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
                    toast_ref.add_toast(adw::Toast::new(&msg));
                }
                UiEvent::Error(msg) => {
                    prog_ref.set_visible(false);
                    upload_btn_ref.set_sensitive(file_ref.borrow().is_some());
                    toast_ref.add_toast(adw::Toast::new(&msg));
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
