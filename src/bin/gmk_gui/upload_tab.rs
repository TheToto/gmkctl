use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

use gtk4::prelude::*;
use gtk4::gio;
use libadwaita as adw;
use libadwaita::prelude::*;

use gmkctl::device::KeyboardModel;
use gmkctl::media::image::{load_raw_frames, subsample_indices, CropRect, FitMode};
use gmkctl::storage::slots::{clear_slot_draft, load_slot_draft, save_slot_draft};

use crate::crop_preview::CropPreviewWidget;
use crate::i18n::tr;
use crate::worker::{DeviceSnapshot, SlotUploadSpec, WorkerCmd};

#[derive(Clone)]
struct GuiSlotDraft {
    source_path: PathBuf,
    display_name: String,
    crop: Option<CropRect>,
    fit: FitMode,
    aspect_locked: bool,
    max_frames: Option<usize>,
    delay_override: Option<u16>,
    frame_count: usize,
}

fn draft_frames(drafts: &[Option<GuiSlotDraft>; 2]) -> (Option<usize>, Option<usize>) {
    (
        drafts[0].as_ref().map(|d| d.frame_count),
        drafts[1].as_ref().map(|d| d.frame_count),
    )
}

fn load_gui_slot_draft(slot: u8) -> Option<GuiSlotDraft> {
    let (draft, src_path) = load_slot_draft(slot).ok().flatten()?;
    let raw = load_raw_frames(&src_path).ok()?;
    let frame_count = subsample_indices(raw.frames.len(), draft.max_frames)
        .len()
        .max(1);
    Some(GuiSlotDraft {
        source_path: src_path,
        display_name: draft.display_name,
        crop: draft.crop,
        fit: draft.fit,
        aspect_locked: draft.aspect_locked,
        max_frames: draft.max_frames,
        delay_override: draft.delay_override,
        frame_count,
    })
}

fn update_upload_budget_ui(
    s1_btn: &gtk4::ToggleButton,
    upload_btn: &gtk4::Button,
    target_slot_row: &adw::ActionRow,
    slot_counts: (u8, u8),
    slot_drafts_frames: (Option<usize>, Option<usize>),
    max_total_frames: usize,
) {
    let target_slot = if s1_btn.is_active() { 1 } else { 2 };
    let other_slot = if target_slot == 1 { 2 } else { 1 };
    let (other_hw_frames, other_draft) = if target_slot == 1 {
        (slot_counts.1 as usize, slot_drafts_frames.1)
    } else {
        (slot_counts.0 as usize, slot_drafts_frames.0)
    };
    let cur_draft = if target_slot == 1 {
        slot_drafts_frames.0
    } else {
        slot_drafts_frames.1
    };

    let other_effective = other_draft.unwrap_or(1);
    let cur_effective = cur_draft.unwrap_or(1);
    let has_any_draft = slot_drafts_frames.0.is_some() || slot_drafts_frames.1.is_some();

    let other_note = if let Some(n) = other_draft {
        format!("{n} {} ({})", tr("frames", "img"), tr("ready", "prêt"))
    } else if other_hw_frames > 0 {
        format!(
            "⚠ {} ({other_hw_frames} {} — {})",
            tr("not cached", "non en cache"),
            tr("img", "img"),
            tr("1 black frame", "1 img noire")
        )
    } else {
        format!("1 {}", tr("blank frame", "img vide"))
    };

    let total_after = cur_effective + other_effective;
    let available = max_total_frames.saturating_sub(other_effective);
    if total_after > max_total_frames {
        target_slot_row.set_subtitle(&format!(
            "Slot {target_slot} : {cur_effective} {} | Slot {other_slot} : {other_note} • {} ({total_after}/{max_total_frames}, max {available})",
            tr("img", "img"),
            tr("Over limit", "Dépassement"),
        ));
        upload_btn.set_sensitive(false);
    } else {
        target_slot_row.set_subtitle(&format!(
            "Slot {target_slot} : {cur_effective} {} | Slot {other_slot} : {other_note} • Total {total_after}/{max_total_frames}",
            tr("img", "img"),
        ));
        upload_btn.set_sensitive(has_any_draft);
    }
}

pub struct UploadTab {
    pub page: adw::PreferencesPage,
    target_s1_btn: gtk4::ToggleButton,
    target_slot_row: adw::ActionRow,
    upload_btn: gtk4::Button,
    progress_bar: gtk4::ProgressBar,
    slot_counts: Rc<Cell<(u8, u8)>>,
    slot_drafts: Rc<RefCell<[Option<GuiSlotDraft>; 2]>>,
    load_path_cb: Rc<dyn Fn(PathBuf)>,
}

impl UploadTab {
    pub fn new(
        window: &adw::ApplicationWindow,
        view_stack: &adw::ViewStack,
        cmd_tx: mpsc::Sender<WorkerCmd>,
        current_model: Rc<Cell<KeyboardModel>>,
        debug_flag: Rc<Cell<bool>>,
        on_error: Rc<dyn Fn(String)>,
    ) -> Self {
        let page = adw::PreferencesPage::new();

        let upload_group = adw::PreferencesGroup::new();
        upload_group.set_title(tr(
            "Upload GIF or image (240×135)",
            "Uploader un GIF ou une image (240×135)",
        ));

        let target_slot_row = adw::ActionRow::new();
        target_slot_row.set_title(tr("Target slot", "Slot cible"));
        target_slot_row.set_subtitle(tr(
            "Shared memory (90 frames max across Slot 1 + Slot 2)",
            "Mémoire partagée (90 images max au total sur Slot 1 + Slot 2)",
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
        file_row.set_use_markup(false);
        file_row.set_title(tr("Media file", "Fichier média"));
        file_row.set_subtitle(tr("No file selected", "Aucun fichier sélectionné"));
        let clear_slot_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        clear_slot_btn.set_valign(gtk4::Align::Center);
        clear_slot_btn.set_tooltip_text(Some(tr("Clear this slot", "Vider ce slot")));
        clear_slot_btn.set_sensitive(false);
        let choose_btn = gtk4::Button::with_label(tr("Choose…", "Choisir…"));
        choose_btn.set_valign(gtk4::Align::Center);
        file_row.add_suffix(&clear_slot_btn);
        file_row.add_suffix(&choose_btn);

        let delay_row = adw::SpinRow::with_range(60.0, 5000.0, 10.0);
        delay_row.set_title(tr("Animation speed (ms)", "Vitesse d'animation (ms)"));
        delay_row.set_subtitle(tr(
            "Pause between frames (auto-filled from GIF, 60 to 5000 ms)",
            "Pause entre chaque image (rempli d'après le GIF, 60 à 5000 ms)",
        ));
        delay_row.set_value(100.0);

        let max_frames_row = adw::SpinRow::with_range(0.0, 90.0, 1.0);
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
        page.add(&upload_group);

        let syncing_slot = Rc::new(Cell::new(false));
        let slot_counts = Rc::new(Cell::new((1u8, 1u8)));
        let active_slot = Rc::new(Cell::new(1u8));
        let slot_drafts: Rc<RefCell<[Option<GuiSlotDraft>; 2]>> =
            Rc::new(RefCell::new([None, None]));

        let refresh_budget: Rc<dyn Fn()> = {
            let s1_btn = target_s1_btn.clone();
            let up_btn = upload_btn.clone();
            let row = target_slot_row.clone();
            let counts = slot_counts.clone();
            let drafts = slot_drafts.clone();
            let model = current_model.clone();
            let dbg = debug_flag.clone();
            Rc::new(move || {
                let max_total = if dbg.get() {
                    255
                } else {
                    model.get().profile().max_total_frames
                };
                update_upload_budget_ui(
                    &s1_btn,
                    &up_btn,
                    &row,
                    counts.get(),
                    draft_frames(&drafts.borrow()),
                    max_total,
                );
            })
        };

        let persist_slot: Rc<dyn Fn(u8)> = {
            let drafts = slot_drafts.clone();
            let preview = crop_preview.clone();
            let max_row = max_frames_row.clone();
            let delay_r = delay_row.clone();
            Rc::new(move |slot: u8| {
                let idx = (slot - 1) as usize;
                let current_opt = drafts.borrow()[idx].clone();
                let Some(mut d) = current_opt else {
                    return;
                };
                let max_val = max_row.value() as usize;
                let crop = preview.current_crop();
                d.crop = Some(crop);
                d.fit = FitMode::Stretch;
                d.aspect_locked = preview.aspect_locked();
                d.max_frames = if max_val == 0 { None } else { Some(max_val) };
                d.delay_override = Some((delay_r.value() as u16).max(60));
                d.frame_count = preview.selected_frame_count().max(1);
                if let Ok((_, stored_path)) = save_slot_draft(
                    slot,
                    &d.source_path,
                    &d.display_name,
                    d.crop,
                    d.fit,
                    d.aspect_locked,
                    d.max_frames,
                    d.delay_override,
                ) {
                    d.source_path = stored_path;
                }
                drafts.borrow_mut()[idx] = Some(d);
            })
        };

        let load_slot_into_ui: Rc<dyn Fn(u8)> = {
            let drafts = slot_drafts.clone();
            let preview = crop_preview.clone();
            let row = file_row.clone();
            let clear_btn = clear_slot_btn.clone();
            let delay_r = delay_row.clone();
            let max_outer = max_frames_row.clone();
            let sync_slot = syncing_slot.clone();
            let refresh = refresh_budget.clone();
            Rc::new(move |slot: u8| {
                sync_slot.set(true);
                let idx = (slot - 1) as usize;
                let mut draft_opt = drafts.borrow()[idx].clone();
                if draft_opt.is_none() {
                    if let Some(loaded) = load_gui_slot_draft(slot) {
                        drafts.borrow_mut()[idx] = Some(loaded.clone());
                        draft_opt = Some(loaded);
                    }
                }
                if let Some(d) = draft_opt {
                    if preview.load_file(&d.source_path).is_ok() {
                        if let Some(crop) = d.crop {
                            preview.set_crop_and_aspect(crop, d.aspect_locked);
                        }
                        preview.set_max_frames(d.max_frames);
                        let delay_ms = d
                            .delay_override
                            .unwrap_or_else(|| preview.effective_delay_ms())
                            .max(60);
                        preview.set_delay_override(Some(delay_ms));
                        row.set_subtitle(&d.display_name);
                        clear_btn.set_sensitive(true);
                        delay_r.set_value(delay_ms as f64);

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
                            max_outer.set_value(d.max_frames.unwrap_or(0) as f64);
                            max_outer.set_sensitive(true);
                            max_outer.set_subtitle(&format!(
                                "{} : {src_frames} {} (0 = {})",
                                tr("Source GIF", "GIF source"),
                                tr("frames", "images"),
                                tr("keep all", "tout garder")
                            ));
                        }
                        sync_slot.set(false);
                        refresh();
                        return;
                    }
                }
                preview.clear();
                row.set_subtitle(tr("No file selected", "Aucun fichier sélectionné"));
                clear_btn.set_sensitive(false);
                delay_r.set_value(100.0);
                delay_r.set_subtitle(tr(
                    "Pause between frames (auto-filled from GIF, 60 to 5000 ms)",
                    "Pause entre chaque image (rempli d'après le GIF, 60 à 5000 ms)",
                ));
                max_outer.set_range(0.0, 90.0);
                max_outer.set_value(0.0);
                max_outer.set_sensitive(false);
                max_outer.set_subtitle(tr(
                    "0 = keep all (downsamples long GIFs to fit flash)",
                    "0 = tout garder (réduit le GIF s'il est trop lourd pour la flash)",
                ));
                sync_slot.set(false);
                refresh();
            })
        };

        for slot in [1u8, 2u8] {
            if let Some(loaded) = load_gui_slot_draft(slot) {
                slot_drafts.borrow_mut()[(slot - 1) as usize] = Some(loaded);
            }
        }
        load_slot_into_ui(1);

        {
            let preview = crop_preview.clone();
            let sync_slot = syncing_slot.clone();
            let active = active_slot.clone();
            let persist = persist_slot.clone();
            delay_row.connect_value_notify(move |row| {
                let val = (row.value() as u16).max(60);
                preview.set_delay_override(Some(val));
                if !sync_slot.get() {
                    persist(active.get());
                }
            });
        }

        {
            let preview = crop_preview.clone();
            let sync_slot = syncing_slot.clone();
            let active = active_slot.clone();
            let persist = persist_slot.clone();
            let refresh = refresh_budget.clone();
            max_frames_row.connect_value_notify(move |spin| {
                if sync_slot.get() {
                    return;
                }
                let val = spin.value() as usize;
                preview.set_max_frames(if val == 0 { None } else { Some(val) });
                persist(active.get());
                refresh();
            });
        }

        {
            let sync_slot = syncing_slot.clone();
            let active = active_slot.clone();
            let persist = persist_slot.clone();
            crop_preview.connect_crop_changed(move || {
                if !sync_slot.get() {
                    persist(active.get());
                }
            });
        }

        for (btn, target) in [(&target_s1_btn, 1u8), (&target_s2_btn, 2u8)] {
            let active = active_slot.clone();
            let persist = persist_slot.clone();
            let load_ui = load_slot_into_ui.clone();
            btn.connect_toggled(move |b| {
                if !b.is_active() {
                    return;
                }
                let prev = active.get();
                if prev != target {
                    persist(prev);
                    active.set(target);
                    load_ui(target);
                }
            });
        }

        {
            let active = active_slot.clone();
            let drafts = slot_drafts.clone();
            let load_ui = load_slot_into_ui.clone();
            clear_slot_btn.connect_clicked(move |_| {
                let slot = active.get();
                let _ = clear_slot_draft(slot);
                drafts.borrow_mut()[(slot - 1) as usize] = None;
                load_ui(slot);
            });
        }

        let load_path_cb: Rc<dyn Fn(PathBuf)> = {
            let active = active_slot.clone();
            let drafts = slot_drafts.clone();
            let preview = crop_preview.clone();
            let load_ui = load_slot_into_ui;
            let stack_ref = view_stack.clone();
            Rc::new(move |path: PathBuf| match preview.load_file(&path) {
                Ok(()) => {
                    let slot = active.get();
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    let crop = preview.current_crop();
                    let aspect_locked = preview.aspect_locked();
                    let delay_override = Some(preview.source_delay_ms().max(60));
                    let frame_count = preview.selected_frame_count().max(1);
                    let stored_path = save_slot_draft(
                        slot,
                        &path,
                        &name,
                        Some(crop),
                        FitMode::Stretch,
                        aspect_locked,
                        None,
                        delay_override,
                    )
                    .map(|(_, p)| p)
                    .unwrap_or(path);
                    drafts.borrow_mut()[(slot - 1) as usize] = Some(GuiSlotDraft {
                        source_path: stored_path,
                        display_name: name,
                        crop: Some(crop),
                        fit: FitMode::Stretch,
                        aspect_locked,
                        max_frames: None,
                        delay_override,
                        frame_count,
                    });
                    load_ui(slot);
                    stack_ref.set_visible_child_name("upload");
                }
                Err(e) => on_error(format!("{e:#}")),
            })
        };

        {
            let win = window.clone();
            let load_path = load_path_cb.clone();
            let open_chooser: Rc<dyn Fn()> = Rc::new(move || {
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
            });

            let cb = open_chooser.clone();
            choose_btn.connect_clicked(move |_| cb());
            crop_preview.connect_choose_clicked(move || open_chooser());
        }

        {
            let tx = cmd_tx;
            let active = active_slot;
            let drafts = slot_drafts.clone();
            let persist = persist_slot;
            let delay_r = delay_row;
            let show_r = show_after_row;
            let prog = progress_bar.clone();
            let btn = upload_btn.clone();
            let dbg = debug_flag;
            let counts = slot_counts.clone();
            let win = window.clone();
            upload_btn.connect_clicked(move |_| {
                let slot = active.get();
                persist(slot);
                let pair = drafts.borrow().clone();
                if pair[0].is_none() && pair[1].is_none() {
                    return;
                }
                let spec1 = pair[0].as_ref().map(|d| SlotUploadSpec {
                    path: d.source_path.clone(),
                    crop: d.crop,
                    fit: d.fit,
                    max_frames: d.max_frames,
                });
                let spec2 = pair[1].as_ref().map(|d| SlotUploadSpec {
                    path: d.source_path.clone(),
                    crop: d.crop,
                    fit: d.fit,
                    max_frames: d.max_frames,
                });

                let other_slot = if slot == 1 { 2 } else { 1 };
                let (other_has_draft, other_hw_frames) = if slot == 1 {
                    (spec2.is_some(), counts.get().1)
                } else {
                    (spec1.is_some(), counts.get().0)
                };

                let delay_ms = (delay_r.value() as u16).max(60);
                let show_after = show_r.is_active();
                let raw_debug = dbg.get();

                let start_upload = {
                    let tx = tx.clone();
                    let btn = btn.clone();
                    let prog = prog.clone();
                    move || {
                        btn.set_sensitive(false);
                        prog.set_visible(true);
                        prog.set_fraction(0.0);
                        prog.set_text(Some(tr("Encoding…", "Encodage…")));

                        let _ = tx.send(WorkerCmd::Upload {
                            slot1: spec1.clone(),
                            slot2: spec2.clone(),
                            active_slot: slot,
                            delay_ms,
                            show_after,
                            raw_debug,
                        });
                    }
                };

                if !other_has_draft && other_hw_frames > 0 {
                    let heading = format!("Slot {other_slot} {}", tr("is empty", "est vide"));
                    let body = format!(
                        "{}\n\nSlot {other_slot} {} {other_hw_frames} {} — {}.",
                        tr(
                            "The keyboard firmware erases both slots during an upload and cannot read flash back.",
                            "Le firmware du clavier efface les deux slots lors d'un envoi et ne permet pas de relire la mémoire flash.",
                        ),
                        tr("currently has", "contient actuellement"),
                        tr("frame(s) on the keyboard", "image(s) sur le clavier"),
                        tr(
                            "continuing will replace it with 1 black frame",
                            "continuer le remplacera par 1 image noire",
                        ),
                    );
                    let alert = adw::AlertDialog::new(Some(&heading), Some(&body));
                    alert.add_response("cancel", tr("Cancel", "Annuler"));
                    alert.add_response(
                        "continue",
                        tr("Replace with black frame", "Remplacer par image noire"),
                    );
                    alert.set_response_appearance(
                        "continue",
                        adw::ResponseAppearance::Destructive,
                    );
                    alert.set_default_response(Some("cancel"));
                    alert.set_close_response("cancel");
                    alert.choose(Some(&win), None::<&gio::Cancellable>, move |resp| {
                        if resp == "continue" {
                            start_upload();
                        }
                    });
                } else {
                    start_upload();
                }
            });
        }

        Self {
            page,
            target_s1_btn,
            target_slot_row,
            upload_btn,
            progress_bar,
            slot_counts,
            slot_drafts,
            load_path_cb,
        }
    }

    pub fn load_path(&self, path: PathBuf) {
        (self.load_path_cb)(path);
    }

    pub fn apply_snapshot(&self, snap: &DeviceSnapshot, max_total_frames: usize) {
        if let Some(info) = &snap.screen_info {
            self.slot_counts
                .set((info.slot1_frames, info.slot2_frames));
            self.refresh_budget(max_total_frames);
        }
    }

    pub fn refresh_budget(&self, max_total_frames: usize) {
        update_upload_budget_ui(
            &self.target_s1_btn,
            &self.upload_btn,
            &self.target_slot_row,
            self.slot_counts.get(),
            draft_frames(&self.slot_drafts.borrow()),
            max_total_frames,
        );
    }

    pub fn set_progress(&self, frac: f64, text: &str) {
        self.progress_bar.set_visible(true);
        self.progress_bar.set_fraction(frac);
        self.progress_bar.set_text(Some(text));
    }

    pub fn finish_upload(&self, max_total_frames: usize) {
        self.progress_bar.set_visible(false);
        self.refresh_budget(max_total_frames);
    }
}
