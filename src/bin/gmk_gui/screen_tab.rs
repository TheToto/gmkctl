use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use gmkctl::protocol::config::DisplaySlot;
use gmkctl::protocol::packet::FRAME_BLOCK_SIZE;

use crate::i18n::tr;
use crate::worker::{DeviceSnapshot, WorkerCmd};

pub struct ScreenTab {
    pub page: adw::PreferencesPage,
    show_time_btn: gtk4::ToggleButton,
    show_s1_btn: gtk4::ToggleButton,
    show_s2_btn: gtk4::ToggleButton,
    clock_row: adw::ActionRow,
    memory_row: adw::ActionRow,
    active_delay_row: adw::SpinRow,
}

impl ScreenTab {
    pub fn new(cmd_tx: mpsc::Sender<WorkerCmd>, syncing: Rc<Cell<bool>>) -> Self {
        let page = adw::PreferencesPage::new();

        let display_group = adw::PreferencesGroup::new();
        display_group.set_title(tr("Display &amp; Clock", "Affichage &amp; Horloge"));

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
            "Shared by Slot 1 &amp; Slot 2",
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
        page.add(&display_group);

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
            let delay_r = active_delay_row.clone();
            apply_delay_btn.connect_clicked(move |_| {
                let ms = (delay_r.value() as u16).max(60);
                let _ = cmd_tx.send(WorkerCmd::SetDelay(ms));
            });
        }

        Self {
            page,
            show_time_btn,
            show_s1_btn,
            show_s2_btn,
            clock_row,
            memory_row,
            active_delay_row,
        }
    }

    pub fn apply_snapshot(&self, snap: &DeviceSnapshot) {
        let profile = snap.model.profile();
        if let Some(info) = &snap.screen_info {
            match info.active_slot {
                0 => self.show_time_btn.set_active(true),
                1 => self.show_s1_btn.set_active(true),
                2 => self.show_s2_btn.set_active(true),
                _ => {}
            }
            let total_frames = info.slot1_frames as usize + info.slot2_frames as usize;
            let used_kb = (total_frames * FRAME_BLOCK_SIZE) / 1024;
            self.clock_row.set_subtitle(&info.clock);
            self.memory_row.set_subtitle(&format!(
                "Slot 1 : {} {}\nSlot 2 : {} {}\n{} : {total_frames} / {} {} ({used_kb} KB)",
                info.slot1_frames,
                tr("frame(s)", "image(s)"),
                info.slot2_frames,
                tr("frame(s)", "image(s)"),
                tr("Total used", "Total utilisé"),
                profile.max_total_frames,
                tr("frames", "images"),
            ));
            self.active_delay_row
                .set_value((info.frame_delay_ms as f64).clamp(60.0, 5000.0));
        } else if snap.screen_error.is_some() {
            self.clock_row
                .set_subtitle(tr("Keyboard not detected", "Clavier non détecté"));
            self.memory_row.set_subtitle("—");
        }
    }
}
