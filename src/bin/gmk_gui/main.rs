mod crop_preview;
mod i18n;
mod rgb_tab;
mod screen_tab;
mod shortcuts;
mod upload_tab;
mod worker;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use libadwaita as adw;

use gmkctl::device::KeyboardModel;

use crate::i18n::tr;
use crate::rgb_tab::RgbTab;
use crate::screen_tab::ScreenTab;
use crate::upload_tab::UploadTab;
use crate::worker::{spawn_worker, UiEvent, WorkerCmd};

const APP_ID: &str = "io.github.toto.GmkKeyboard";

fn show_toast(
    overlay: &adw::ToastOverlay,
    slot: &RefCell<Option<adw::Toast>>,
    msg: &str,
    timeout_secs: u32,
) {
    if let Some(prev) = slot.borrow_mut().take() {
        prev.dismiss();
    }
    let toast = adw::Toast::new(msg);
    toast.set_timeout(timeout_secs);
    overlay.add_toast(toast.clone());
    *slot.borrow_mut() = Some(toast);
}

fn build_ui(app: &adw::Application) {
    if let Some(display) = gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(
            "label.gmk-keycap {
                background-color: alpha(currentColor, 0.10);
                border: 1px solid alpha(currentColor, 0.16);
                box-shadow: inset 0 -2px alpha(currentColor, 0.12);
                border-radius: 6px;
                padding: 4px 9px;
                min-width: 14px;
                font-size: 0.85em;
                font-weight: 500;
            }",
        );
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let (cmd_tx, ui_rx) = spawn_worker();
    let syncing = Rc::new(Cell::new(false));
    let current_model = Rc::new(Cell::new(KeyboardModel::Gmk104));
    let debug_flag = Rc::new(Cell::new(false));
    let active_toast: Rc<RefCell<Option<adw::Toast>>> = Rc::new(RefCell::new(None));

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

    let on_error: Rc<dyn Fn(String)> = {
        let overlay = toast_overlay.clone();
        let slot = active_toast.clone();
        Rc::new(move |msg: String| {
            show_toast(&overlay, &slot, &msg, 4);
        })
    };

    let screen_tab = Rc::new(ScreenTab::new(cmd_tx.clone(), syncing.clone()));
    let upload_tab = Rc::new(UploadTab::new(
        &window,
        &view_stack,
        cmd_tx.clone(),
        current_model.clone(),
        debug_flag.clone(),
        on_error,
    ));
    let rgb_tab = Rc::new(RgbTab::new(
        &window,
        cmd_tx.clone(),
        syncing.clone(),
        current_model.clone(),
        debug_flag.clone(),
    ));

    view_stack.add_titled_with_icon(
        &screen_tab.page,
        Some("screen"),
        tr("Screen", "Écran"),
        "video-display-symbolic",
    );
    view_stack.add_titled_with_icon(
        &upload_tab.page,
        Some("upload"),
        tr("Image / GIF", "Image / GIF"),
        "image-x-generic-symbolic",
    );
    view_stack.add_titled_with_icon(
        &rgb_tab.page,
        Some("rgb"),
        "RGB",
        "preferences-color-symbolic",
    );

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

    {
        let drop_target = gtk4::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        let upload = upload_tab.clone();
        drop_target.connect_drop(move |_, value, _, _| {
            if let Ok(file) = value.get::<gio::File>() {
                if let Some(path) = file.path() {
                    upload.load_path(path);
                    return true;
                }
            }
            false
        });
        window.add_controller(drop_target);
    }

    glib::timeout_add_local(Duration::from_millis(30), move || {
        while let Ok(ev) = ui_rx.try_recv() {
            let max_frames_limit = if debug_flag.get() {
                255
            } else {
                current_model.get().profile().max_total_frames
            };
            match ev {
                UiEvent::StateLoaded(snap) => {
                    syncing.set(true);
                    current_model.set(snap.model);
                    let is_dbg = debug_flag.get();
                    let limit = if is_dbg {
                        255
                    } else {
                        snap.model.profile().max_total_frames
                    };

                    screen_tab.apply_snapshot(&snap);
                    upload_tab.apply_snapshot(&snap, limit);
                    rgb_tab.apply_snapshot(&snap, is_dbg);

                    if let Some(err) = &snap.screen_error {
                        if snap.needs_udev {
                            banner.set_title(tr(
                                "Missing USB permissions for the keyboard (one-time udev setup required)",
                                "Permissions USB manquantes pour le clavier (configuration udev unique requise)",
                            ));
                            banner.set_button_label(Some(tr(
                                "Setup permissions",
                                "Configurer les permissions",
                            )));
                        } else {
                            banner.set_title(&glib::markup_escape_text(err));
                            banner.set_button_label(None);
                        }
                        banner.set_revealed(true);
                    } else if snap.rgb_error.is_none() {
                        banner.set_revealed(false);
                    } else if snap.needs_udev {
                        banner.set_title(tr(
                            "Missing USB permissions for RGB (one-time udev setup required)",
                            "Permissions USB manquantes pour le RGB (configuration udev unique requise)",
                        ));
                        banner.set_button_label(Some(tr(
                            "Setup permissions",
                            "Configurer les permissions",
                        )));
                        banner.set_revealed(true);
                    }

                    syncing.set(false);
                }
                UiEvent::Progress(frac, text) => {
                    upload_tab.set_progress(frac, &text);
                }
                UiEvent::Success(msg) => {
                    upload_tab.finish_upload(max_frames_limit);
                    show_toast(&toast_overlay, &active_toast, &msg, 2);
                }
                UiEvent::Error(msg) => {
                    upload_tab.finish_upload(max_frames_limit);
                    show_toast(&toast_overlay, &active_toast, &msg, 4);
                }
            }
        }
        glib::ControlFlow::Continue
    });

    let _ = cmd_tx.send(WorkerCmd::Refresh);
    window.present();
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    app.run()
}
