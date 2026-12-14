//! "Add a Disk" picker: lists the drives and partitions the system already
//! knows about, so nobody has to browse for a mount point.
//!
//! The list refreshes by itself when a drive is plugged in or removed.
//! Unmounted partitions are mounted through udisks when picked.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::{list_filesystems, mount_device, DetectedFs, MediaKind};

use super::{choose_folder_manually, list_ui, name_and_scan, start_scan, Disks};
use crate::util::format_bytes;

struct Picker {
    ctx: Rc<Disks>,
    dialog: adw::Dialog,
    body: gtk::Box,
    /// Bumped per refresh so a slow, older listing never overwrites a newer one.
    generation: Cell<u64>,
}

pub(super) fn open(ctx: &Rc<Disks>) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
    body.set_margin_top(12);
    body.set_margin_bottom(18);
    body.set_margin_start(18);
    body.set_margin_end(18);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&body));

    let manual = gtk::Button::with_label("Choose a Folder Instead…");
    manual.add_css_class("flat");
    manual.set_tooltip_text(Some(
        "For a disk that is not listed, such as a network share",
    ));
    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bottom.set_halign(gtk::Align::Center);
    bottom.set_margin_top(6);
    bottom.set_margin_bottom(6);
    bottom.append(&manual);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scroll));
    toolbar.add_bottom_bar(&bottom);

    let dialog = adw::Dialog::builder()
        .title("Add a Disk")
        .content_width(540)
        .content_height(560)
        .child(&toolbar)
        .build();

    let picker = Rc::new(Picker {
        ctx: ctx.clone(),
        dialog: dialog.clone(),
        body,
        generation: Cell::new(0),
    });

    let p = picker.clone();
    manual.connect_clicked(move |_| {
        p.dialog.close();
        choose_folder_manually(&p.ctx);
    });

    // Plugging a drive in or out refreshes the list while the dialog is open.
    let monitor = gio::VolumeMonitor::get();
    let weak = Rc::downgrade(&picker);
    let on_change = move || {
        if let Some(p) = weak.upgrade() {
            refresh(&p, true);
        }
    };
    let ids = vec![
        monitor.connect_mount_added({
            let f = on_change.clone();
            move |_, _| f()
        }),
        monitor.connect_mount_removed({
            let f = on_change.clone();
            move |_, _| f()
        }),
        monitor.connect_volume_added({
            let f = on_change.clone();
            move |_, _| f()
        }),
        monitor.connect_volume_removed({
            let f = on_change;
            move |_, _| f()
        }),
    ];
    let ids = std::cell::RefCell::new(Some(ids));
    dialog.connect_closed(move |_| {
        if let Some(ids) = ids.borrow_mut().take() {
            for id in ids {
                monitor.disconnect(id);
            }
        }
    });

    show_message(&picker.body, "Looking for disks…", true);
    refresh(&picker, false);
    dialog.present(Some(&ctx.parent));
}

/// Re-list drives. `settle` waits a moment first, since udev and udisks are
/// still setting a freshly plugged drive up when the event arrives.
fn refresh(picker: &Rc<Picker>, settle: bool) {
    let generation = picker.generation.get() + 1;
    picker.generation.set(generation);
    let picker = picker.clone();
    glib::spawn_future_local(async move {
        if settle {
            glib::timeout_future(Duration::from_millis(700)).await;
        }
        let found = gio::spawn_blocking(list_filesystems)
            .await
            .unwrap_or_default();
        if picker.generation.get() == generation {
            rebuild(&picker, &found);
        }
    });
}

fn clear(body: &gtk::Box) {
    while let Some(child) = body.first_child() {
        body.remove(&child);
    }
}

fn show_message(body: &gtk::Box, text: &str, spinner: bool) {
    clear(body);
    let page = adw::StatusPage::new();
    if spinner {
        let s = adw::Spinner::new();
        s.set_halign(gtk::Align::Center);
        s.set_size_request(32, 32);
        page.set_child(Some(&s));
    } else {
        page.set_icon_name(Some("drive-removable-media-symbolic"));
    }
    page.set_title(text);
    page.set_vexpand(true);
    body.append(&page);
}

fn rebuild(picker: &Rc<Picker>, found: &[DetectedFs]) {
    if found.is_empty() {
        clear(&picker.body);
        let page = adw::StatusPage::new();
        page.set_icon_name(Some("drive-removable-media-symbolic"));
        page.set_title("No Disks Found");
        page.set_description(Some(
            "Plug in a drive and it appears here by itself. \
             Drives that are not listed can be added by choosing their folder.",
        ));
        page.set_vexpand(true);
        picker.body.append(&page);
        return;
    }
    clear(&picker.body);
    let of = |k: MediaKind| -> Vec<&DetectedFs> {
        found.iter().filter(|f| f.identity.kind() == k).collect()
    };
    for (title, group) in [
        ("Phones", of(MediaKind::Phone)),
        ("SD Cards", of(MediaKind::SdCard)),
        ("USB Flash Drives", of(MediaKind::UsbStick)),
        ("External Drives", of(MediaKind::External)),
        ("Internal Drives", of(MediaKind::Internal)),
    ] {
        if group.is_empty() {
            continue;
        }
        let prefs = adw::PreferencesGroup::new();
        prefs.set_title(title);
        // Disks not yet in the catalog first: that is usually what you came for.
        let mut group = group;
        group.sort_by_key(|fs| known_label(picker, fs).is_some());
        for fs in group {
            prefs.add(&disk_row(picker, fs));
        }
        picker.body.append(&prefs);
    }
}

/// A disk already in the catalog is matched by filesystem UUID and resynced
/// under its existing name.
fn known_label(picker: &Rc<Picker>, fs: &DetectedFs) -> Option<String> {
    fs.identity.fs_uuid.as_deref().and_then(|uuid| {
        // Removed disks count too: adding one again resyncs it under its old name.
        let find = |list: &[winnow_core::DiskSummary]| {
            list.iter()
                .find(|d| d.identity.fs_uuid.as_deref() == Some(uuid))
                .map(|d| d.label.clone())
        };
        find(&picker.ctx.disks.borrow()).or_else(|| find(&picker.ctx.removed.borrow()))
    })
}

fn disk_row(picker: &Rc<Picker>, fs: &DetectedFs) -> adw::ActionRow {
    let known_label = known_label(picker, fs);

    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(&fs.display_name());
    let mut parts = vec![fs.identity.describe()];
    match (fs.used_bytes, fs.capacity_bytes, fs.partition_bytes) {
        (Some(used), Some(total), _) => {
            parts.push(format!(
                "{} used of {}",
                format_bytes(used),
                format_bytes(total)
            ));
        }
        (_, _, Some(bytes)) => parts.push(format_bytes(bytes)),
        _ => {}
    }
    if let Some(t) = &fs.identity.fs_type {
        parts.push(t.clone());
    }
    if let Some(m) = &fs.identity.model {
        parts.push(m.clone());
    }
    parts.push(fs.device.clone());
    if fs.mountpoint.is_none() {
        parts.push("not mounted".into());
    }
    let mut subtitle = parts.join(" · ");
    if let Some(label) = &known_label {
        // On its own line: a long name beside the button squeezes the title to nothing.
        subtitle.push_str(&format!("\nIn catalog as “{label}”"));
    }
    row.set_subtitle(&subtitle);
    row.set_subtitle_lines(3);
    row.add_prefix(&gtk::Image::from_icon_name(super::kind_icon(&fs.identity)));

    let text = match (&known_label, fs.mountpoint.is_some()) {
        (Some(_), true) => "Resync",
        (Some(_), false) => "Mount & Resync",
        (None, true) => "Add",
        (None, false) => "Mount & Add",
    };
    let button = gtk::Button::with_label(text);
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(&format!(
        "Scan {} into the catalog",
        fs.display_name()
    )));
    if let (Some(used), Some(total)) = (fs.used_bytes, fs.capacity_bytes) {
        row.add_suffix(&super::usage_bar(used, total, ""));
    }
    let (p, fs, known) = (picker.clone(), fs.clone(), known_label);
    button.connect_clicked(move |_| pick(&p, fs.clone(), known.clone()));
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    row
}

fn pick(picker: &Rc<Picker>, fs: DetectedFs, known_label: Option<String>) {
    picker.dialog.close();
    let ctx = picker.ctx.clone();
    glib::spawn_future_local(async move {
        let mount = match fs.mountpoint.clone() {
            Some(m) => m,
            None => {
                (ctx.toast)(&format!("Mounting {}…", fs.display_name()));
                let device = fs.device.clone();
                match gio::spawn_blocking(move || mount_device(&device)).await {
                    Ok(Ok(path)) => path,
                    Ok(Err(e)) => {
                        (ctx.toast)(&format!("Could not mount {}: {e}", fs.display_name()));
                        return;
                    }
                    Err(_) => {
                        (ctx.toast)("Mounting failed unexpectedly");
                        return;
                    }
                }
            }
        };
        match known_label {
            Some(label) => {
                let id = ctx
                    .disks
                    .borrow()
                    .iter()
                    .chain(ctx.removed.borrow().iter())
                    .find(|d| d.label == label)
                    .map(|d| d.id);
                if let Some(id) = id {
                    super::adopt_stored_mode(&ctx, id);
                }
                start_scan(&ctx, list_ui(&ctx), label, mount, fs.identity, false)
            }
            None => name_and_scan(&ctx, mount),
        }
    });
}
