use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use gmkctl::device::KeyboardModel;
use gmkctl::protocol::rgb::effects_for_model;

use crate::i18n::tr;
use crate::shortcuts::show_shortcuts_dialog;
use crate::worker::{DeviceSnapshot, GuiRgbPatch, WorkerCmd};

fn connect_debounced_scale<F>(
    scale: &gtk4::Scale,
    sync: Rc<Cell<bool>>,
    dragging: Rc<Cell<bool>>,
    on_commit: F,
) where
    F: Fn(f64) + 'static,
{
    let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let on_commit = Rc::new(on_commit);

    scale.connect_value_changed(move |s| {
        if sync.get() {
            return;
        }
        if let Some(id) = pending.borrow_mut().take() {
            id.remove();
        }
        dragging.set(true);
        let val = s.value().round();
        let sync_inner = sync.clone();
        let drag_inner = dragging.clone();
        let pending_inner = pending.clone();
        let cb = on_commit.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
            *pending_inner.borrow_mut() = None;
            drag_inner.set(false);
            if !sync_inner.get() {
                cb(val);
            }
        });
        *pending.borrow_mut() = Some(id);
    });
}

pub struct RgbTab {
    pub page: adw::PreferencesPage,
    rgb_group: adw::PreferencesGroup,
    effect_row: adw::ComboRow,
    brightness_row: adw::ActionRow,
    brightness_scale: gtk4::Scale,
    speed_row: adw::ActionRow,
    speed_scale: gtk4::Scale,
    color_row: adw::ActionRow,
    color_btn: gtk4::ColorDialogButton,
    rainbow_row: adw::SwitchRow,
    auto_persist_row: adw::ActionRow,
    auto_persist_check: gtk4::CheckButton,
    rgb_save_row: adw::ActionRow,
    last_effect_model: Rc<Cell<Option<KeyboardModel>>>,
    brightness_dragging: Rc<Cell<bool>>,
    speed_dragging: Rc<Cell<bool>>,
}

impl RgbTab {
    pub fn new(
        window: &adw::ApplicationWindow,
        cmd_tx: mpsc::Sender<WorkerCmd>,
        syncing: Rc<Cell<bool>>,
        current_model: Rc<Cell<KeyboardModel>>,
        debug_flag: Rc<Cell<bool>>,
    ) -> Self {
        let page = adw::PreferencesPage::new();

        let rgb_group = adw::PreferencesGroup::new();
        rgb_group.set_title(tr("RGB Matrix Lighting (VIA)", "Éclairage RGB Matrix (VIA)"));

        let effect_row = adw::ComboRow::new();
        effect_row.set_title(tr("Effect", "Effet"));
        let effect_labels: Vec<String> = effects_for_model(KeyboardModel::Gmk104)
            .iter()
            .map(|(id, name)| format!("{id} — {name}"))
            .collect();
        let effect_refs: Vec<&str> = effect_labels.iter().map(String::as_str).collect();
        effect_row.set_model(Some(&gtk4::StringList::new(&effect_refs)));

        let brightness_row = adw::ActionRow::new();
        brightness_row.set_title(tr("Brightness", "Luminosité"));
        brightness_row.set_subtitle(tr("Range 0 to 4", "Plage 0 à 4"));
        let brightness_scale =
            gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 4.0, 1.0);
        brightness_scale.set_digits(0);
        brightness_scale.set_round_digits(0);
        brightness_scale.set_draw_value(true);
        brightness_scale.set_size_request(180, -1);
        brightness_scale.set_valign(gtk4::Align::Center);
        brightness_row.add_suffix(&brightness_scale);

        let speed_row = adw::ActionRow::new();
        speed_row.set_title(tr("Speed", "Vitesse"));
        speed_row.set_subtitle(tr("Range 0 to 4", "Plage 0 à 4"));
        let speed_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 4.0, 1.0);
        speed_scale.set_digits(0);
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

        let rainbow_row = adw::SwitchRow::new();
        rainbow_row.set_title(tr("Rainbow mode", "Mode arc-en-ciel"));
        rainbow_row.set_subtitle(tr(
            "Cycle rainbow colors instead of a solid color",
            "Cycle arc-en-ciel au lieu d'une couleur fixe",
        ));
        rainbow_row.set_visible(false);

        rgb_group.add(&effect_row);
        rgb_group.add(&brightness_row);
        rgb_group.add(&speed_row);
        rgb_group.add(&color_row);
        rgb_group.add(&rainbow_row);
        page.add(&rgb_group);

        let rgb_actions_group = adw::PreferencesGroup::new();
        rgb_actions_group.set_title("Actions");

        let rgb_off_row = adw::ActionRow::new();
        rgb_off_row.set_title(tr("Turn RGB off", "Éteindre le RGB"));
        let rgb_off_btn = gtk4::Button::with_label(tr("Turn off", "Éteindre"));
        rgb_off_btn.set_valign(gtk4::Align::Center);
        rgb_off_btn.add_css_class("destructive-action");
        rgb_off_row.add_suffix(&rgb_off_btn);

        let auto_persist_row = adw::ActionRow::new();
        auto_persist_row.set_title(tr("Auto-save to flash", "Sauvegarde auto en flash"));
        auto_persist_row.set_subtitle(tr(
            "Persist each change automatically",
            "Enregistre automatiquement chaque modification",
        ));
        let auto_persist_check = gtk4::CheckButton::new();
        auto_persist_check.set_active(true);
        auto_persist_check.set_valign(gtk4::Align::Center);
        auto_persist_row.add_suffix(&auto_persist_check);
        auto_persist_row.set_activatable_widget(Some(&auto_persist_check));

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
        rgb_save_row.set_visible(false);

        let debug_row = adw::ActionRow::new();
        debug_row.set_title(tr("Debug mode", "Mode debug"));
        debug_row.set_subtitle(tr(
            "Allow unclamped RGB/frame values (for testing)",
            "Autorise les valeurs RGB/images non bornées (test)",
        ));
        let debug_check = gtk4::CheckButton::new();
        let initial_debug = std::env::var("GMKCTL_DEBUG")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        debug_check.set_active(initial_debug);
        debug_flag.set(initial_debug);
        debug_check.set_valign(gtk4::Align::Center);
        debug_row.add_suffix(&debug_check);
        debug_row.set_activatable_widget(Some(&debug_check));

        let rgb_shortcuts_row = adw::ActionRow::new();
        rgb_shortcuts_row.set_title(tr("Keyboard shortcuts", "Raccourcis clavier"));
        rgb_shortcuts_row.set_subtitle(tr(
            "View Fn key combinations (click Refresh after editing on keyboard)",
            "Voir les raccourcis Fn (cliquez sur Rafraîchir après modification au clavier)",
        ));
        rgb_shortcuts_row.set_activatable(true);
        let shortcuts_icon =
            gtk4::Image::from_icon_name("preferences-desktop-keyboard-shortcuts-symbolic");
        rgb_shortcuts_row.add_prefix(&shortcuts_icon);
        let shortcuts_arrow = gtk4::Image::from_icon_name("go-next-symbolic");
        shortcuts_arrow.add_css_class("dim-label");
        rgb_shortcuts_row.add_suffix(&shortcuts_arrow);

        rgb_actions_group.add(&rgb_off_row);
        rgb_actions_group.add(&auto_persist_row);
        rgb_actions_group.add(&rgb_save_row);
        rgb_actions_group.add(&debug_row);
        rgb_actions_group.add(&rgb_shortcuts_row);
        page.add(&rgb_actions_group);

        let last_effect_model: Rc<Cell<Option<KeyboardModel>>> = Rc::new(Cell::new(None));
        let brightness_dragging = Rc::new(Cell::new(false));
        let speed_dragging = Rc::new(Cell::new(false));

        {
            let tx = cmd_tx.clone();
            let sync = syncing.clone();
            let model = current_model.clone();
            let auto_save = auto_persist_check.clone();
            effect_row.connect_selected_notify(move |row| {
                if sync.get() {
                    return;
                }
                let idx = row.selected() as usize;
                if let Some(&(id, _)) = effects_for_model(model.get()).get(idx) {
                    let _ = tx.send(WorkerCmd::SetRgb(GuiRgbPatch {
                        effect: Some(id),
                        auto_save: auto_save.is_active(),
                        ..Default::default()
                    }));
                }
            });
        }

        {
            let tx = cmd_tx.clone();
            let model = current_model.clone();
            let auto_save = auto_persist_check.clone();
            let dbg = debug_flag.clone();
            connect_debounced_scale(
                &brightness_scale,
                syncing.clone(),
                brightness_dragging.clone(),
                move |val| {
                    let is_dbg = dbg.get();
                    let max_b = if is_dbg {
                        25.0
                    } else {
                        model.get().profile().rgb_max_brightness as f64
                    };
                    let v = val.round().clamp(0.0, max_b) as u8;
                    let _ = tx.send(WorkerCmd::SetRgb(GuiRgbPatch {
                        brightness: Some(v),
                        auto_save: auto_save.is_active(),
                        raw_debug: is_dbg,
                        ..Default::default()
                    }));
                },
            );
        }

        {
            let tx = cmd_tx.clone();
            let model = current_model.clone();
            let auto_save = auto_persist_check.clone();
            let dbg = debug_flag.clone();
            connect_debounced_scale(
                &speed_scale,
                syncing.clone(),
                speed_dragging.clone(),
                move |val| {
                    let is_dbg = dbg.get();
                    let max_s = if is_dbg {
                        25.0
                    } else {
                        model.get().profile().rgb_max_speed as f64
                    };
                    let v = val.round().clamp(0.0, max_s) as u8;
                    let _ = tx.send(WorkerCmd::SetRgb(GuiRgbPatch {
                        speed: Some(v),
                        auto_save: auto_save.is_active(),
                        raw_debug: is_dbg,
                        ..Default::default()
                    }));
                },
            );
        }

        {
            let tx = cmd_tx.clone();
            let sync = syncing.clone();
            let auto_save = auto_persist_check.clone();
            color_btn.connect_rgba_notify(move |btn| {
                if sync.get() {
                    return;
                }
                let rgba = btn.rgba();
                let r = (rgba.red().clamp(0.0, 1.0) * 255.0).round() as u8;
                let g = (rgba.green().clamp(0.0, 1.0) * 255.0).round() as u8;
                let b = (rgba.blue().clamp(0.0, 1.0) * 255.0).round() as u8;
                let _ = tx.send(WorkerCmd::SetRgb(GuiRgbPatch {
                    rgb: Some((r, g, b)),
                    auto_save: auto_save.is_active(),
                    ..Default::default()
                }));
            });
        }

        {
            let tx = cmd_tx.clone();
            let sync = syncing.clone();
            rainbow_row.connect_active_notify(move |row| {
                if sync.get() {
                    return;
                }
                let _ = tx.send(WorkerCmd::SetRgb(GuiRgbPatch {
                    rainbow: Some(row.is_active()),
                    ..Default::default()
                }));
            });
        }

        {
            let tx = cmd_tx.clone();
            let auto_save = auto_persist_check.clone();
            rgb_off_btn.connect_clicked(move |_| {
                let _ = tx.send(WorkerCmd::SetRgb(GuiRgbPatch {
                    effect: Some(0),
                    auto_save: auto_save.is_active(),
                    ..Default::default()
                }));
            });
        }

        {
            let save_row = rgb_save_row.clone();
            let model = current_model.clone();
            auto_persist_check.connect_toggled(move |chk| {
                let is_gmk87 = model.get() == KeyboardModel::Gmk87;
                save_row.set_visible(!is_gmk87 && !chk.is_active());
            });
        }

        {
            let tx = cmd_tx.clone();
            let dbg = debug_flag.clone();
            debug_check.connect_toggled(move |chk| {
                dbg.set(chk.is_active());
                let _ = tx.send(WorkerCmd::Refresh);
            });
        }

        {
            let win = window.clone();
            let model = current_model;
            rgb_shortcuts_row.connect_activated(move |_| {
                show_shortcuts_dialog(&win, model.get());
            });
        }

        {
            let tx = cmd_tx;
            rgb_save_btn.connect_clicked(move |_| {
                let _ = tx.send(WorkerCmd::SaveRgb);
            });
        }

        Self {
            page,
            rgb_group,
            effect_row,
            brightness_row,
            brightness_scale,
            speed_row,
            speed_scale,
            color_row,
            color_btn,
            rainbow_row,
            auto_persist_row,
            auto_persist_check,
            rgb_save_row,
            last_effect_model,
            brightness_dragging,
            speed_dragging,
        }
    }

    pub fn apply_snapshot(&self, snap: &DeviceSnapshot, is_dbg: bool) {
        let profile = snap.model.profile();
        let is_gmk87 = snap.model == KeyboardModel::Gmk87;

        self.rgb_group.set_title(if is_gmk87 {
            tr(
                "RGB Underglow Lighting (GMK87)",
                "Éclairage RGB Underglow (GMK87)",
            )
        } else {
            tr("RGB Matrix Lighting (VIA)", "Éclairage RGB Matrix (VIA)")
        });
        self.color_row.set_subtitle(if is_gmk87 {
            tr("Direct RGB color", "Couleur RGB directe")
        } else {
            tr(
                "Converted to QMK Hue / Saturation",
                "Convertie en Teinte / Saturation QMK",
            )
        });
        self.rainbow_row.set_visible(is_gmk87);
        self.auto_persist_row.set_visible(!is_gmk87);
        self.rgb_save_row
            .set_visible(!is_gmk87 && !self.auto_persist_check.is_active());

        let max_b = if is_dbg { 25 } else { profile.rgb_max_brightness };
        let max_s = if is_dbg { 25 } else { profile.rgb_max_speed };

        self.brightness_row
            .set_subtitle(&format!("{} {}", tr("Range 0 to", "Plage 0 à"), max_b));
        self.brightness_scale.set_range(0.0, max_b as f64);
        self.speed_row
            .set_subtitle(&format!("{} {}", tr("Range 0 to", "Plage 0 à"), max_s));
        self.speed_scale.set_range(0.0, max_s as f64);

        if self.last_effect_model.get() != Some(snap.model) {
            let labels: Vec<String> = effects_for_model(snap.model)
                .iter()
                .map(|(id, name)| format!("{id} — {name}"))
                .collect();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.effect_row
                .set_model(Some(&gtk4::StringList::new(&refs)));
            self.last_effect_model.set(Some(snap.model));
        }

        if let Some(rgb) = &snap.rgb_state {
            if let Some(pos) = effects_for_model(snap.model)
                .iter()
                .position(|(id, _)| *id == rgb.effect)
            {
                self.effect_row.set_selected(pos as u32);
            }
            if !self.brightness_dragging.get() {
                self.brightness_scale.set_value(rgb.brightness as f64);
            }
            if !self.speed_dragging.get() {
                self.speed_scale.set_value(rgb.speed as f64);
            }
            let (r, g, b) = rgb.rgb;
            self.color_btn.set_rgba(&gdk::RGBA::new(
                r as f32 / 255.0,
                g as f32 / 255.0,
                b as f32 / 255.0,
                1.0,
            ));
            if let Some(rb) = rgb.rainbow {
                self.rainbow_row.set_active(rb);
            }
        }
    }
}
