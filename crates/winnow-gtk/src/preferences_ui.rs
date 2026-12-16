//! The Preferences dialog: defaults that new scans start from.
//!
//! Every change is saved at once (GNOME style, no Save button). A scan that is
//! already set up, or restored from the last session, keeps its own settings.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use winnow_core::{FingerprintDefault, Preferences, PreferencesStore};

/// The saved preferences, or the defaults.
pub fn load() -> Preferences {
    PreferencesStore::default_location()
        .map(|s| s.load())
        .unwrap_or_default()
}

struct State {
    prefs: RefCell<Preferences>,
    store: Option<PreferencesStore>,
    toast: Rc<dyn Fn(&str)>,
    excludes_group: adw::PreferencesGroup,
    exclude_rows: RefCell<Vec<adw::ActionRow>>,
}

impl State {
    fn save(&self) {
        let Some(store) = &self.store else {
            (self.toast)("Could not find a place to keep preferences");
            return;
        };
        if let Err(e) = store.save(&self.prefs.borrow()) {
            (self.toast)(&format!("Could not save preferences: {e}"));
        }
    }

    fn rebuild_excludes(self: &Rc<Self>) {
        for row in self.exclude_rows.borrow_mut().drain(..) {
            self.excludes_group.remove(&row);
        }
        let patterns = self.prefs.borrow().excludes.clone();
        for pattern in patterns {
            let row = adw::ActionRow::new();
            row.set_title(&glib::markup_escape_text(&pattern));
            let remove = gtk::Button::from_icon_name("window-close-symbolic");
            remove.add_css_class("flat");
            remove.set_valign(gtk::Align::Center);
            remove.set_tooltip_text(Some("Remove this pattern"));
            remove.update_property(&[gtk::accessible::Property::Label("Remove pattern")]);
            let (state, p) = (self.clone(), pattern.clone());
            remove.connect_clicked(move |_| {
                state.prefs.borrow_mut().excludes.retain(|x| x != &p);
                state.save();
                state.rebuild_excludes();
            });
            row.add_suffix(&remove);
            self.excludes_group.add(&row);
            self.exclude_rows.borrow_mut().push(row);
        }
    }
}

pub fn show(parent: &gtk::Window, toast: Rc<dyn Fn(&str)>) {
    let store = PreferencesStore::default_location().ok();
    let prefs = store.as_ref().map(|s| s.load()).unwrap_or_default();

    let dialog = adw::PreferencesDialog::new();
    dialog.set_title("Preferences");
    let page = adw::PreferencesPage::new();
    page.set_title("Scanning");
    page.set_icon_name(Some("system-search-symbolic"));

    let state = Rc::new(State {
        prefs: RefCell::new(prefs.clone()),
        store,
        toast,
        excludes_group: adw::PreferencesGroup::new(),
        exclude_rows: RefCell::new(Vec::new()),
    });

    // New duplicate scans
    let scans = adw::PreferencesGroup::new();
    scans.set_title("New Duplicate Scans");
    scans.set_description(Some(
        "Where a new scan starts. A scan you restore or load keeps its own settings.",
    ));
    let min = adw::SpinRow::with_range(0.0, 1_000_000_000.0, 1.0);
    min.set_title("Ignore Files Smaller Than");
    min.set_subtitle("In kilobytes. Tiny files are rarely worth reviewing.");
    min.set_value((prefs.min_size / 1024) as f64);
    let s = state.clone();
    min.connect_value_notify(move |row| {
        s.prefs.borrow_mut().min_size = (row.value().max(0.0) as u64).saturating_mul(1024);
        s.save();
    });
    scans.add(&min);
    let hidden = adw::SwitchRow::new();
    hidden.set_title("Include Hidden Files");
    hidden.set_active(prefs.include_hidden);
    let s = state.clone();
    hidden.connect_active_notify(move |row| {
        s.prefs.borrow_mut().include_hidden = row.is_active();
        s.save();
    });
    scans.add(&hidden);
    let cross = adw::SwitchRow::new();
    cross.set_title("Scan Across Filesystems");
    cross.set_subtitle("Also look inside other disks mounted within a folder.");
    cross.set_active(prefs.cross_filesystems);
    let s = state.clone();
    cross.connect_active_notify(move |row| {
        s.prefs.borrow_mut().cross_filesystems = row.is_active();
        s.save();
    });
    scans.add(&cross);
    page.add(&scans);

    // Excludes
    let ex = &state.excludes_group;
    ex.set_title("Skip These");
    ex.set_description(Some(
        "Folders and files matching these patterns are left out, like .gitignore lines.",
    ));
    let add = adw::EntryRow::new();
    add.set_title("Add a Pattern, Then Press Enter");
    add.set_show_apply_button(true);
    let s = state.clone();
    add.connect_apply(move |row| {
        let text = row.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        {
            let mut p = s.prefs.borrow_mut();
            if !p.excludes.contains(&text) {
                p.excludes.push(text);
            }
        }
        row.set_text("");
        s.save();
        s.rebuild_excludes();
    });
    ex.add(&add);
    page.add(ex);
    state.rebuild_excludes();

    // Disks
    let disks = adw::PreferencesGroup::new();
    disks.set_title("Adding a Disk");
    disks.set_description(Some("Where the Add Disk window starts."));
    let names = gtk::StringList::new(&["Every byte", "Fast", "Names only"]);
    let mode = adw::ComboRow::new();
    mode.set_title("Fingerprinting");
    mode.set_subtitle(
        "Every byte proves copies identical. Use the same mode on every disk, or fingerprints will not match.",
    );
    mode.set_model(Some(&names));
    mode.set_selected(prefs.fingerprint.index());
    let s = state.clone();
    mode.connect_selected_notify(move |row| {
        s.prefs.borrow_mut().fingerprint = FingerprintDefault::from_index(row.selected());
        s.save();
    });
    disks.add(&mode);
    let photos = adw::SwitchRow::new();
    photos.set_title("Also Fingerprint Photos");
    photos.set_subtitle("Slower, but finds resized or re-saved copies on other disks.");
    photos.set_active(prefs.fingerprint_photos);
    let s = state.clone();
    photos.connect_active_notify(move |row| {
        s.prefs.borrow_mut().fingerprint_photos = row.is_active();
        s.save();
    });
    disks.add(&photos);
    #[cfg(feature = "elevated")]
    if crate::elevated::available() {
        let admin = adw::SwitchRow::new();
        admin.set_title("Read Folders I Cannot Open");
        admin.set_subtitle("Read-only. Winnow still asks for your password each time.");
        admin.set_active(prefs.admin_scan);
        let s = state.clone();
        admin.connect_active_notify(move |row| {
            s.prefs.borrow_mut().admin_scan = row.is_active();
            s.save();
        });
        disks.add(&admin);
    }
    page.add(&disks);

    dialog.add(&page);
    dialog.present(Some(parent));
}
