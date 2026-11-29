use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use gmkctl::device::KeyboardModel;

use crate::i18n::tr;

fn keycap_combo_widget(parts: &[&str]) -> gtk4::Box {
    let bx = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    bx.set_valign(gtk4::Align::Center);
    for &part in parts {
        if part == "+" || part == "/" {
            let sep = gtk4::Label::new(Some(part));
            sep.add_css_class("dim-label");
            bx.append(&sep);
        } else {
            let cap = gtk4::Label::new(Some(part));
            cap.add_css_class("gmk-keycap");
            bx.append(&cap);
        }
    }
    bx
}

fn add_shortcut_row(
    group: &adw::PreferencesGroup,
    icon_name: &str,
    title: &str,
    keys: &[&str],
) {
    let row = adw::ActionRow::new();
    row.set_title(title);
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.add_css_class("dim-label");
    row.add_prefix(&icon);
    row.add_suffix(&keycap_combo_widget(keys));
    group.add(&row);
}

pub fn show_shortcuts_dialog(parent: &adw::ApplicationWindow, model: KeyboardModel) {
    let dialog = adw::PreferencesDialog::new();
    dialog.set_title(tr("Keyboard Shortcuts", "Raccourcis clavier"));
    dialog.set_content_width(500);
    dialog.set_content_height(520);

    let page = adw::PreferencesPage::new();
    let rgb_group = adw::PreferencesGroup::new();

    add_shortcut_row(
        &rgb_group,
        "weather-clear-symbolic",
        tr("Next lighting effect", "Effet suivant"),
        &["Fn", "+", "\\"],
    );
    add_shortcut_row(
        &rgb_group,
        "display-brightness-symbolic",
        tr("Brightness + / −", "Luminosité + / −"),
        &["Fn", "+", "↑", "/", "↓"],
    );
    add_shortcut_row(
        &rgb_group,
        "media-seek-forward-symbolic",
        tr("Effect speed − / +", "Vitesse − / +"),
        &["Fn", "+", "-", "/", "="],
    );
    add_shortcut_row(
        &rgb_group,
        "preferences-color-symbolic",
        tr("Hue (color) − / +", "Teinte (couleur) − / +"),
        &["Fn", "+", "←", "/", "→"],
    );
    add_shortcut_row(
        &rgb_group,
        "applications-graphics-symbolic",
        tr("Saturation − / +", "Saturation − / +"),
        &["Fn", "+", "[", "/", "]"],
    );

    if model == KeyboardModel::Gmk87 {
        add_shortcut_row(
            &rgb_group,
            "system-shutdown-symbolic",
            tr("Backlight on / off", "Rétroéclairage on / off"),
            &["Fn", "+", "Bksp"],
        );
        add_shortcut_row(
            &rgb_group,
            "starred-symbolic",
            tr("Strip light mode / color (GMK87)", "Mode / couleur du bandeau (GMK87)"),
            &["Fn", "+", "PgUp", "/", "PgDn"],
        );
    } else {
        add_shortcut_row(
            &rgb_group,
            "system-shutdown-symbolic",
            tr("Backlight on / off", "Rétroéclairage on / off"),
            &["Fn", "+", "|"],
        );
    }
    page.add(&rgb_group);

    let screen_group = adw::PreferencesGroup::new();
    screen_group.set_title(tr("Screen &amp; System", "Écran &amp; système"));
    add_shortcut_row(
        &screen_group,
        "video-display-symbolic",
        tr(
            "Switch screen page (Clock / Slot 1 / Slot 2)",
            "Changer la page écran (Horloge / Slot 1 / Slot 2)",
        ),
        &["Fn", "+", "Enter"],
    );
    if model == KeyboardModel::Gmk87 {
        add_shortcut_row(
            &screen_group,
            "preferences-desktop-display-symbolic",
            tr("Screen on / off (GMK87)", "Écran on / off (GMK87)"),
            &["Fn", "+", "X"],
        );
    }
    add_shortcut_row(
        &screen_group,
        "edit-undo-symbolic",
        tr("Factory reset (hold 3s)", "Réinitialisation usine (maintenir 3s)"),
        &["Fn", "+", "Space"],
    );
    page.add(&screen_group);

    dialog.add(&page);
    dialog.present(Some(parent));
}
