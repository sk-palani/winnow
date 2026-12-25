//! The start screen: two ways in (the disk catalog and the duplicate finder), a
//! search across every disk, the disks that are plugged in now, and the setups
//! and scans from before.
//!
//! The catalog numbers are read on a worker thread each time the page is shown,
//! so a disk plugged in or synced meanwhile is there when you come back.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::{list_filesystems, Catalog, DiskSummary};

use super::{disk_subtitle, kind_icon, scan_view, short_name, StartAt};
use crate::util::format_bytes;

/// Most plugged-in disks listed on the start screen; the rest are one click away.
const MAX_PLUGGED: usize = 5;

/// What the start screen shows about the catalog.
struct Facts {
    disks: Vec<DiskSummary>,
    plugged: Vec<DiskSummary>,
}

fn read_facts() -> Result<Facts, String> {
    let disks = Catalog::open_default()
        .and_then(|c| c.list_disks())
        .map_err(|e| e.to_string())?;
    let filesystems = list_filesystems();
    let mut plugged: Vec<DiskSummary> = disks
        .iter()
        .filter(|d| {
            d.identity.fs_uuid.as_deref().is_some_and(|u| {
                filesystems
                    .iter()
                    .any(|f| f.identity.fs_uuid.as_deref() == Some(u))
            })
        })
        .cloned()
        .collect();
    plugged.sort_by_key(|d| short_name(&d.label).to_lowercase());
    Ok(Facts { disks, plugged })
}

/// Build the Home page. `open` goes to the Disks page (see `StartAt`); `find`
/// opens the duplicate finder's start page. The saved-session and recent-scan lists
/// belong to the window, which keeps them up to date; they are shown here.
pub fn build_home(
    saved_list: &gtk::ListBox,
    recent_list: &gtk::ListBox,
    open: Rc<dyn Fn(StartAt)>,
    find: Rc<dyn Fn()>,
) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let menu = gio::Menu::new();
    menu.append(Some("Preferences"), Some("win.preferences"));
    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.set_menu_model(Some(&menu));
    menu_btn.set_primary(true);
    menu_btn.set_tooltip_text(Some("Main menu"));
    menu_btn.update_property(&[gtk::accessible::Property::Label("Main menu")]);
    header.pack_end(&menu_btn);
    toolbar.add_top_bar(&header);

    let col = gtk::Box::new(gtk::Orientation::Vertical, 14);
    col.set_margin_top(20);
    col.set_margin_bottom(28);
    col.set_margin_start(24);
    col.set_margin_end(24);

    // Two entry points. They wrap under each other in a narrow window.
    let cards = gtk::FlowBox::new();
    cards.set_selection_mode(gtk::SelectionMode::None);
    cards.set_homogeneous(true);
    cards.set_min_children_per_line(1);
    cards.set_max_children_per_line(2);
    cards.set_column_spacing(16);
    cards.set_row_spacing(16);
    let catalog_lines = [gtk::Label::new(None), gtk::Label::new(None)];
    let catalog_btn = gtk::Button::with_label("Open Catalog");
    catalog_btn.add_css_class("pill");
    catalog_btn.add_css_class("suggested-action");
    let o = open.clone();
    catalog_btn.connect_clicked(move |_| o(StartAt::Top));
    cards.append(&entry_card(
        "drive-harddisk-symbolic",
        "Disk Catalog",
        &catalog_lines,
        &catalog_btn,
    ));
    let find_lines = [
        gtk::Label::new(Some("Identical files and similar photos")),
        gtk::Label::new(Some(
            "Choose folders, review the groups, move extras to the Trash",
        )),
    ];
    let find_btn = gtk::Button::with_label("Start");
    find_btn.add_css_class("pill");
    find_btn.connect_clicked(move |_| find());
    cards.append(&entry_card(
        "edit-copy-symbolic",
        "Find Duplicates",
        &find_lines,
        &find_btn,
    ));
    col.append(&cards);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(
        "Search every disk by name, or paste a hash to find all copies",
    ));
    search.update_property(&[gtk::accessible::Property::Label("Search all disks")]);
    let o = open.clone();
    search.connect_activate(move |e| {
        let text = e.text().trim().to_string();
        if !text.is_empty() {
            e.set_text("");
            o(StartAt::Search(text));
        }
    });
    col.append(&search);

    let plugged_head = heading("Plugged In Now");
    let plugged_list = gtk::ListBox::new();
    plugged_list.add_css_class("boxed-list");
    plugged_list.set_selection_mode(gtk::SelectionMode::None);
    let hint = gtk::Label::new(None);
    hint.add_css_class("dim-label");
    hint.set_halign(gtk::Align::Start);
    hint.set_wrap(true);
    col.append(&plugged_head);
    col.append(&plugged_list);
    col.append(&hint);

    let saved_head = heading("Saved Sessions");
    let saved_hint = dim("Open a setup you reuse: folders, roles and exclude patterns.");
    let recent_head = heading("Recent Scans");
    let recent_hint = dim("Restore puts files back from the Trash.");
    col.append(&saved_head);
    col.append(&saved_hint);
    col.append(saved_list);
    col.append(&recent_head);
    col.append(&recent_hint);
    col.append(recent_list);

    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(900);
    clamp.set_child(Some(&col));
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&clamp));
    toolbar.set_content(Some(&scroll));

    let page = adw::NavigationPage::builder()
        .child(&toolbar)
        .title("Winnow")
        .tag("home")
        .build();

    // Read the catalog each time the page comes into view, newest answer wins.
    let ticket = Rc::new(std::cell::Cell::new(0u64));
    let refresh = {
        let (catalog_lines, plugged_head, plugged_list, hint) = (
            catalog_lines.clone(),
            plugged_head.clone(),
            plugged_list.clone(),
            hint.clone(),
        );
        move || {
            let id = ticket.get() + 1;
            ticket.set(id);
            let (ticket, catalog_lines, plugged_head, plugged_list, hint, open) = (
                ticket.clone(),
                catalog_lines.clone(),
                plugged_head.clone(),
                plugged_list.clone(),
                hint.clone(),
                open.clone(),
            );
            glib::spawn_future_local(async move {
                let facts = gio::spawn_blocking(read_facts).await;
                if ticket.get() != id {
                    return;
                }
                match facts {
                    Ok(Ok(f)) => show_facts(
                        &f,
                        &catalog_lines,
                        &plugged_head,
                        &plugged_list,
                        &hint,
                        &open,
                    ),
                    _ => {
                        catalog_lines[0].set_text("The catalog could not be read");
                        catalog_lines[1].set_text("");
                    }
                }
            });
        }
    };
    refresh();
    page.connect_showing(move |_| refresh());
    page
}

fn show_facts(
    f: &Facts,
    lines: &[gtk::Label; 2],
    head: &gtk::Label,
    list: &gtk::ListBox,
    hint: &gtk::Label,
    open: &Rc<dyn Fn(StartAt)>,
) {
    for l in lines {
        l.remove_css_class("warning");
        l.add_css_class("dim-label");
    }
    if f.disks.is_empty() {
        lines[0].set_text("No disks yet");
        lines[1].set_text("Add a disk to record what is on it, even when it is on the shelf");
    } else {
        let files: u64 = f.disks.iter().map(|d| d.file_count).sum();
        let bytes: u64 = f.disks.iter().map(|d| d.total_bytes).sum();
        lines[0].set_text(&format!(
            "{} disk{} · {} recorded · {} files",
            f.disks.len(),
            if f.disks.len() == 1 { "" } else { "s" },
            format_bytes(bytes),
            scan_view::group(files)
        ));
        let partial = f.disks.iter().filter(|d| d.incomplete).count();
        let mut line = format!("{} plugged in", f.plugged.len());
        if partial > 0 {
            line.push_str(&format!(" · {partial} not fully synced"));
            lines[1].remove_css_class("dim-label");
            lines[1].add_css_class("warning");
        }
        lines[1].set_text(&line);
    }

    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
    let has = !f.plugged.is_empty();
    head.set_visible(has);
    list.set_visible(has);
    hint.set_visible(!f.disks.is_empty());
    hint.set_text(if has {
        "All disks, their health and verification are in the catalog."
    } else {
        "No catalogued disk is plugged in. Your disks and what is on them are in the catalog."
    });
    for disk in f.plugged.iter().take(MAX_PLUGGED) {
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(short_name(&disk.label));
        row.set_subtitle(&disk_subtitle(disk));
        row.set_subtitle_lines(1);
        row.add_prefix(&gtk::Image::from_icon_name(kind_icon(&disk.identity)));
        for (text, tip, sync) in [
            (
                "Browse",
                "Look through what is recorded on this disk",
                false,
            ),
            ("Sync", "Bring this disk's record up to date", true),
        ] {
            let btn = gtk::Button::with_label(text);
            btn.set_valign(gtk::Align::Center);
            btn.set_tooltip_text(Some(tip));
            let (open, label) = (open.clone(), disk.label.clone());
            btn.connect_clicked(move |_| {
                open(if sync {
                    StartAt::Sync(label.clone())
                } else {
                    StartAt::Browse(label.clone())
                })
            });
            row.add_suffix(&btn);
        }
        list.append(&row);
    }
    if f.plugged.len() > MAX_PLUGGED {
        let row = adw::ActionRow::new();
        row.set_title(&format!(
            "And {} more in the catalog",
            f.plugged.len() - MAX_PLUGGED
        ));
        row.set_activatable(true);
        let open = open.clone();
        row.connect_activated(move |_| open(StartAt::Top));
        list.append(&row);
    }
}

fn entry_card(icon: &str, title: &str, lines: &[gtk::Label; 2], button: &gtk::Button) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("card");
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
    inner.set_margin_top(18);
    inner.set_margin_bottom(18);
    inner.set_margin_start(18);
    inner.set_margin_end(18);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(32);
    img.set_accessible_role(gtk::AccessibleRole::Presentation);
    let t = gtk::Label::new(Some(title));
    t.add_css_class("title-3");
    t.set_xalign(0.0);
    top.append(&img);
    top.append(&t);
    inner.append(&top);
    for l in lines {
        l.add_css_class("dim-label");
        l.set_xalign(0.0);
        l.set_wrap(true);
        // A narrow natural width lets two cards sit side by side in a wide window.
        l.set_max_width_chars(30);
        inner.append(l);
    }
    button.set_halign(gtk::Align::Start);
    button.set_margin_top(10);
    inner.append(button);
    card.append(&inner);
    card
}

fn heading(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("heading");
    l.set_halign(gtk::Align::Start);
    l.set_margin_top(10);
    l
}

fn dim(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("dim-label");
    l.set_halign(gtk::Align::Start);
    l.set_wrap(true);
    l
}
