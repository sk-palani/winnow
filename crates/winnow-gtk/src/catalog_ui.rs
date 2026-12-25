//! Disks screen: an offline catalog of every disk you own.
//!
//! Lists catalogued disks with their health and last verify, adds and resyncs
//! disks, runs SMART health checks and content verification, and searches all
//! disks at once (including "where are all copies of this file?").
//!
//! All catalog and disk work runs on worker threads (`gio::spawn_blocking`);
//! the main thread only reads results from a channel.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::{
    detect_drive_device, detect_identity, find_mount, health, list_filesystems, mount_device,
    suggest_label, Catalog, CatalogScanOptions, DiskIdentity, DiskSummary, DriveTech, HealthReport,
    MediaKind, ScanReport, SearchHit, TypeStat, Verdict, VerifyReport,
};

use crate::util::format_bytes;

mod browse;
mod filters;
mod home;
mod picker;
mod queue;
mod scan_view;
mod vault_ui;

pub use home::build_home;

/// Where the Disks page starts: at the top, or already doing something the Home
/// screen asked for (searching, browsing a disk, or syncing it).
#[derive(Debug, Clone)]
pub enum StartAt {
    Top,
    Search(String),
    Browse(String),
    Sync(String),
}

/// Shows a toast in the main window.
pub type Toast = Rc<dyn Fn(&str)>;

/// How many problem paths a verify result lists before "and N more".
const MAX_LISTED: usize = 20;

struct Disks {
    nav: adw::NavigationView,
    parent: gtk::Window,
    toast: Toast,
    find_duplicates: FindDuplicates,
    /// A health check or verify is running (one at a time; syncs are separate).
    busy: Cell<bool>,
    /// Syncs running or waiting their turn (see `queue`).
    scans: RefCell<Vec<queue::ScanJob>>,
    next_job: Cell<u64>,
    /// One row per sync on the Disks page.
    scan_list: gtk::ListBox,
    /// Also fingerprint photos during the next sync (remembered from the name dialog).
    similar: Cell<bool>,
    /// How files are fingerprinted: 0 every byte, 1 fast (5% from each end), 2 names
    /// and sizes only.
    mode: Cell<u32>,
    /// Preference: tick "read folders I cannot open" in the Add Disk window.
    #[cfg(feature = "elevated")]
    admin_default: bool,
    /// What to do once the disk list is on screen (from the Home screen), once.
    start: RefCell<Option<StartAt>>,
    search_gen: Cell<u64>,
    list_gen: Cell<u64>,
    /// Set to stop the search that is running when a newer one starts.
    search_cancel: RefCell<Arc<AtomicBool>>,
    filters: Rc<filters::Filters>,
    filter_box: RefCell<Option<gtk::ListBox>>,
    /// Labels of the disks plugged in right now; `None` until the check has run.
    plugged_now: RefCell<Option<std::collections::HashSet<String>>>,
    disks: RefCell<Vec<DiskSummary>>,
    /// Disks taken off the list; their records are kept and can be restored.
    removed: RefCell<Vec<DiskSummary>>,
    removed_list: gtk::ListBox,
    removed_row: adw::ExpanderRow,
    removed_rows: RefCell<Vec<adw::ActionRow>>,
    add_btn: gtk::Button,
    search: gtk::SearchEntry,
    /// Disks that are plugged in now, then the ones on the shelf (`list`).
    list_plugged: gtk::ListBox,
    plugged_head: gtk::Label,
    shelf_head: gtk::Label,
    /// How many rows `list_plugged` holds: `ctx.disks` lists those first.
    plugged_count: Cell<usize>,
    list: gtk::ListBox,
    /// Totals across all disks above the list: disks, files, size, plugged in.
    summary: gtk::Box,
    summary_values: [gtk::Label; 4],
    summary_note: gtk::Label,
    empty: adw::StatusPage,
    /// Shown instead of `empty` until the first read of the catalog has finished,
    /// so a slow load does not claim there are no disks.
    loading: adw::StatusPage,
    overview: gtk::Box,
    results_box: gtk::Box,
    results: gtk::ListBox,
    no_results: gtk::Label,
    bar: gtk::ProgressBar,
    status: gtk::Label,
    /// Open detail page, refreshed after each job.
    detail: RefCell<Option<Detail>>,
}

#[derive(Clone)]
struct Detail {
    label: String,
    /// "Connected at …" or the not-connected note, above the tabs.
    banner: gtk::Label,
    overview: gtk::Box,
    manage: gtk::Box,
    drive: gtk::Box,
    browse: Rc<browse::Browse>,
    bar: gtk::ProgressBar,
    status: gtk::Label,
}

/// Where a running job shows its progress.
#[derive(Clone)]
struct ProgressUi {
    bar: gtk::ProgressBar,
    status: gtk::Label,
}

enum Msg<T> {
    Progress(f64),
    Done(Result<T, String>),
}

/// Opens the duplicate finder's setup page with these folders filled in.
pub type FindDuplicates = Rc<dyn Fn(Vec<PathBuf>)>;

pub fn push_disks_page(
    nav: &adw::NavigationView,
    parent: &gtk::Window,
    toast: Toast,
    find_duplicates: FindDuplicates,
    start: StartAt,
) {
    let prefs = crate::preferences_ui::load();
    let ctx = Rc::new(Disks {
        nav: nav.clone(),
        parent: parent.clone(),
        toast,
        find_duplicates,
        busy: Cell::new(false),
        scans: RefCell::new(Vec::new()),
        next_job: Cell::new(1),
        scan_list: gtk::ListBox::new(),
        similar: Cell::new(prefs.fingerprint_photos),
        mode: Cell::new(prefs.fingerprint.index()),
        #[cfg(feature = "elevated")]
        admin_default: prefs.admin_scan,
        start: RefCell::new(match start {
            StartAt::Top => None,
            other => Some(other),
        }),
        search_gen: Cell::new(0),
        list_gen: Cell::new(0),
        search_cancel: RefCell::new(Arc::new(AtomicBool::new(false))),
        filters: filters::Filters::new(),
        filter_box: RefCell::new(None),
        plugged_now: RefCell::new(None),
        disks: RefCell::new(Vec::new()),
        removed: RefCell::new(Vec::new()),
        removed_list: gtk::ListBox::new(),
        removed_row: adw::ExpanderRow::new(),
        removed_rows: RefCell::new(Vec::new()),
        add_btn: gtk::Button::with_label("Add Disk…"),
        search: gtk::SearchEntry::new(),
        list_plugged: gtk::ListBox::new(),
        plugged_head: gtk::Label::new(Some("Plugged In")),
        shelf_head: gtk::Label::new(Some("On the Shelf")),
        plugged_count: Cell::new(0),
        list: gtk::ListBox::new(),
        summary: gtk::Box::new(gtk::Orientation::Vertical, 8),
        summary_values: std::array::from_fn(|_| gtk::Label::new(Some("–"))),
        summary_note: gtk::Label::new(None),
        empty: adw::StatusPage::new(),
        loading: adw::StatusPage::new(),
        overview: gtk::Box::new(gtk::Orientation::Vertical, 12),
        results_box: gtk::Box::new(gtk::Orientation::Vertical, 8),
        results: gtk::ListBox::new(),
        no_results: gtk::Label::new(Some("No files match.")),
        bar: gtk::ProgressBar::new(),
        status: gtk::Label::new(None),
        detail: RefCell::new(None),
    });

    let header = adw::HeaderBar::new();
    ctx.add_btn
        .set_tooltip_text(Some("Scan a plugged-in disk and add it to the catalog"));
    header.pack_end(&ctx.add_btn);
    header.pack_end(&transfer_menu(&ctx));
    let c = ctx.clone();
    ctx.add_btn.connect_clicked(move |_| choose_disk_folder(&c));

    ctx.search
        .set_placeholder_text(Some("Search all disks by name (-word leaves it out)"));
    ctx.search
        .update_property(&[gtk::accessible::Property::Label("Search all disks")]);
    let c = ctx.clone();
    ctx.search.connect_search_changed(move |_| run_search(&c));
    // Sliders fire many times a second: wait for a short pause before searching.
    let (c, pending) = (ctx.clone(), Rc::new(Cell::new(0u64)));
    ctx.filters.connect_changed(move || {
        let ticket = pending.get() + 1;
        pending.set(ticket);
        let (c, pending) = (c.clone(), pending.clone());
        glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            if pending.get() == ticket {
                run_search(&c);
            }
        });
    });

    ctx.status.add_css_class("dim-label");
    ctx.status.set_halign(gtk::Align::Start);
    ctx.status.set_visible(false);
    ctx.bar.set_visible(false);

    for (list, head) in [
        (&ctx.list_plugged, &ctx.plugged_head),
        (&ctx.list, &ctx.shelf_head),
    ] {
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        head.add_css_class("heading");
        head.set_halign(gtk::Align::Start);
        head.set_visible(false);
        list.set_visible(false);
    }
    // `ctx.disks` holds the plugged-in disks first, then the shelf.
    for shelf in [false, true] {
        let c = ctx.clone();
        let list = if shelf { &ctx.list } else { &ctx.list_plugged };
        list.connect_row_activated(move |_, row| {
            let offset = if shelf { c.plugged_count.get() } else { 0 };
            let disk = c.disks.borrow().get(offset + row.index() as usize).cloned();
            if let Some(disk) = disk {
                push_detail(&c, disk, None);
            }
        });
    }

    ctx.empty.set_icon_name(Some("drive-harddisk-symbolic"));
    ctx.empty.set_title("No Disks Yet");
    ctx.empty.set_description(Some(
        "Plug in a disk and add it. Winnow records what is on it, so you can search and compare \
         disks later, even when they are back on the shelf.",
    ));
    let empty_btn = gtk::Button::with_label("Add Disk…");
    empty_btn.add_css_class("pill");
    empty_btn.add_css_class("suggested-action");
    empty_btn.set_halign(gtk::Align::Center);
    let c = ctx.clone();
    empty_btn.connect_clicked(move |_| choose_disk_folder(&c));
    ctx.empty.set_child(Some(&empty_btn));

    build_summary(&ctx);
    ctx.overview.append(&ctx.summary);
    ctx.overview.append(&ctx.plugged_head);
    ctx.overview.append(&ctx.list_plugged);
    ctx.overview.append(&ctx.shelf_head);
    ctx.overview.append(&ctx.list);
    ctx.removed_list.add_css_class("boxed-list");
    ctx.removed_list
        .set_selection_mode(gtk::SelectionMode::None);
    ctx.removed_list.set_visible(false);
    ctx.removed_row.set_use_markup(false);
    ctx.removed_row.set_title("Removed Disks");
    ctx.removed_row
        .add_prefix(&gtk::Image::from_icon_name("user-trash-symbolic"));
    ctx.removed_list.append(&ctx.removed_row);
    ctx.overview.append(&ctx.removed_list);
    ctx.overview.append(&ctx.empty);
    ctx.empty.set_visible(false);
    let spinner = gtk::Spinner::new();
    spinner.set_spinning(true);
    spinner.set_size_request(48, 48);
    spinner.set_halign(gtk::Align::Center);
    ctx.loading.set_title("Reading the Catalog…");
    ctx.loading
        .set_description(Some("This can take a moment for a large catalog."));
    ctx.loading.set_child(Some(&spinner));
    ctx.overview.append(&ctx.loading);

    ctx.results.add_css_class("boxed-list");
    ctx.results.set_selection_mode(gtk::SelectionMode::None);
    ctx.no_results.add_css_class("dim-label");
    ctx.no_results.set_visible(false);
    ctx.results_box.append(&ctx.results);
    ctx.results_box.append(&ctx.no_results);
    ctx.results_box.set_visible(false);

    let col = gtk::Box::new(gtk::Orientation::Vertical, 12);
    col.set_margin_top(18);
    col.set_margin_bottom(24);
    col.set_margin_start(24);
    col.set_margin_end(24);
    col.append(&ctx.search);
    let filter_box = gtk::ListBox::new();
    filter_box.add_css_class("boxed-list");
    filter_box.set_selection_mode(gtk::SelectionMode::None);
    filter_box.append(&ctx.filters.root);
    filter_box.set_visible(false);
    ctx.filter_box.replace(Some(filter_box.clone()));
    col.append(&filter_box);
    col.append(&ctx.status);
    col.append(&ctx.bar);
    ctx.scan_list.add_css_class("boxed-list");
    ctx.scan_list.set_selection_mode(gtk::SelectionMode::None);
    ctx.scan_list.set_visible(false);
    col.append(&ctx.scan_list);
    col.append(&ctx.overview);
    col.append(&ctx.results_box);

    let page = scrolled_page("Disks", "disks", &header, &col);
    ctx.nav.push(&page);
    watch_drives(&ctx, &page);
    refresh_list(&ctx);
}

/// Keep the page current while it is open: a drive plugged in or taken out
/// changes the Plugged In list, the "Connected" banner and the search results'
/// badges, which would otherwise stay as they were when the page opened.
fn watch_drives(ctx: &Rc<Disks>, page: &adw::NavigationPage) {
    let monitor = gio::VolumeMonitor::get();
    let weak = Rc::downgrade(ctx);
    let generation = Rc::new(Cell::new(0u64));
    // What was plugged in at the last check, so events that change nothing
    // (a drive reporting new free space, say) do not rebuild the page.
    let known: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));
    let on_change = move || {
        let Some(ctx) = weak.upgrade() else { return };
        let id = generation.get() + 1;
        generation.set(id);
        let (generation, known) = (generation.clone(), known.clone());
        glib::spawn_future_local(async move {
            // udev and udisks are still setting a new drive up when the event
            // arrives; several events for one drive collapse into one check.
            glib::timeout_future(std::time::Duration::from_millis(700)).await;
            if generation.get() != id {
                return;
            }
            // In the sandbox this feeds the disk list `winnow-core` reads.
            crate::volumes::refresh();
            let now = gio::spawn_blocking(|| {
                let mut v: Vec<String> = list_filesystems()
                    .iter()
                    .filter_map(|f| {
                        let m = f.mountpoint.as_ref()?;
                        Some(format!(
                            "{}={}",
                            f.identity.fs_uuid.as_deref().unwrap_or_default(),
                            m.display()
                        ))
                    })
                    .collect();
                v.sort();
                v
            })
            .await
            .unwrap_or_default();
            if generation.get() != id {
                return;
            }
            let changed = known.borrow().as_ref() != Some(&now);
            known.replace(Some(now));
            if changed {
                refresh_all(&ctx);
            }
        });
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
    let ids = RefCell::new(Some(ids));
    page.connect_destroy(move |_| {
        if let Some(ids) = ids.borrow_mut().take() {
            for id in ids {
                monitor.disconnect(id);
            }
        }
    });
}

fn scrolled_page(
    title: &str,
    tag: &str,
    header: &adw::HeaderBar,
    content: &gtk::Box,
) -> adw::NavigationPage {
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(720);
    clamp.set_child(Some(content));
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&clamp));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(header);
    toolbar.set_content(Some(&scroll));
    adw::NavigationPage::builder()
        .child(&toolbar)
        .title(title)
        .tag(tag)
        .build()
}

/// What the Disks list shows beyond the catalog's per-disk summary.
#[derive(Default, Clone)]
struct RowInfo {
    types: Vec<TypeStat>,
    /// Size and free space of the filesystem at the last sync.
    fs_total: Option<u64>,
    fs_free: Option<u64>,
    fs_used: Option<u64>,
    /// (sample percent, names only) it was last scanned with.
    mode: Option<(u32, bool)>,
    /// Bytes inside encrypted folders (sized, not scanned).
    encrypted: u64,
}

type DiskRows = (Vec<(DiskSummary, RowInfo)>, Vec<DiskSummary>);

/// The quick part of the list: the per-disk summary and the size figures of the last
/// sync. What a disk holds (types, encrypted folders, mode) is read afterwards, one
/// disk at a time, by `read_detail`.
fn read_disks() -> Result<DiskRows, String> {
    let cat = Catalog::open_default().map_err(|e| e.to_string())?;
    let disks = cat.list_disks().map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(disks.len());
    for d in disks {
        let mut info = RowInfo::default();
        if let Ok(Some(scan)) = cat.latest_scan(d.id) {
            info.fs_total = scan.fs_total;
            info.fs_free = scan.fs_free;
            info.fs_used = scan.fs_used;
        }
        out.push((d, info));
    }
    let removed = cat.list_removed_disks().map_err(|e| e.to_string())?;
    Ok((out, removed))
}

/// The slow part for one disk: what it holds, its encrypted folders, how it was synced.
fn read_detail(cat: &Catalog, id: winnow_core::DiskId) -> RowInfo {
    RowInfo {
        types: cat.disk_types(id).unwrap_or_default(),
        mode: cat.disk_scan_mode(id).ok().flatten(),
        encrypted: cat
            .encrypted_folders(id)
            .map(|v| v.iter().map(|e| e.3).sum())
            .unwrap_or(0),
        ..RowInfo::default()
    }
}

/// Read the catalog off the main thread (a large one is slow to read from a cold
/// disk cache). The list appears as soon as the quick part is read; the figures
/// that take longer fill in row by row.
/// Export / Import menu for the header.
fn transfer_menu(ctx: &Rc<Disks>) -> gtk::MenuButton {
    let pop = gtk::Popover::new();
    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    col.set_margin_top(4);
    col.set_margin_bottom(4);
    col.set_margin_start(4);
    col.set_margin_end(4);
    let button = gtk::MenuButton::new();
    button.set_icon_name("document-send-symbolic");
    button.set_tooltip_text(Some("Export or import settings and disks"));
    button.update_property(&[gtk::accessible::Property::Label("Export or import")]);
    for (label, export) in [("Export…", true), ("Import…", false)] {
        let item = gtk::Button::with_label(label);
        item.add_css_class("flat");
        if let Some(child) = item.child().and_downcast::<gtk::Label>() {
            child.set_xalign(0.0);
        }
        let (c, pop) = (ctx.clone(), pop.clone());
        item.connect_clicked(move |_| {
            pop.popdown();
            if export {
                crate::transfer_ui::show_export(&c.parent, c.toast.clone());
            } else {
                let again = c.clone();
                crate::transfer_ui::show_import(
                    &c.parent,
                    c.toast.clone(),
                    Rc::new(move || refresh_list(&again)),
                );
            }
        });
        col.append(&item);
    }
    pop.set_child(Some(&col));
    button.set_popover(Some(&pop));
    button
}

fn refresh_list(ctx: &Rc<Disks>) {
    let generation = ctx.list_gen.get() + 1;
    ctx.list_gen.set(generation);
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        // `lsblk` is quick: asking now lets the list start out grouped.
        let (result, filesystems) = gio::spawn_blocking(|| (read_disks(), list_filesystems()))
            .await
            .unwrap_or_else(|_| (Err("the catalog reader stopped".into()), Vec::new()));
        // A newer refresh supersedes this answer.
        if ctx.list_gen.get() != generation {
            return;
        }
        let shown = apply_disks(&ctx, result, &filesystems);
        fill_details(&ctx, generation, shown).await;
    });
}

/// Do what the Home screen asked for, now that the disks are known. Only once.
fn run_start(ctx: &Rc<Disks>) {
    let Some(start) = ctx.start.borrow_mut().take() else {
        return;
    };
    let find = |label: &str| {
        ctx.disks
            .borrow()
            .iter()
            .find(|d| d.label == label)
            .cloned()
    };
    match start {
        StartAt::Top => {}
        StartAt::Search(text) => ctx.search.set_text(&text),
        StartAt::Browse(label) => match find(&label) {
            Some(disk) => push_detail(ctx, disk, None),
            None => (ctx.toast)("That disk is no longer in the catalog"),
        },
        StartAt::Sync(label) => match find(&label) {
            Some(disk) => {
                let (c, identity) = (ctx.clone(), disk.identity.clone());
                with_mount(ctx, None, disk.identity.fs_uuid.clone(), move |mount| {
                    queue::enqueue(&c, disk.label, mount, identity, false, false, None)
                });
            }
            None => (ctx.toast)("That disk is no longer in the catalog"),
        },
    }
}

/// A row on the page and what it was built from, so its details can be filled in later.
struct Shown {
    row: adw::ActionRow,
    disk: DiskSummary,
    info: RowInfo,
}

fn apply_disks(
    ctx: &Rc<Disks>,
    result: Result<DiskRows, String>,
    filesystems: &[winnow_core::DetectedFs],
) -> Vec<Shown> {
    let (rows, removed) = match result {
        Ok(d) => d,
        Err(e) => {
            (ctx.toast)(&format!("Could not read the catalog: {e}"));
            (Vec::new(), Vec::new())
        }
    };
    fill_removed(ctx, &removed);
    *ctx.removed.borrow_mut() = removed;
    for list in [&ctx.list_plugged, &ctx.list] {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
    }

    // Plugged in now (the filesystem is found by its UUID), and what that says about
    // the drive for entries recorded before it was known.
    let found_fs = |disk: &DiskSummary| {
        disk.identity.fs_uuid.as_deref().and_then(|u| {
            filesystems
                .iter()
                .find(|f| f.identity.fs_uuid.as_deref() == Some(u))
        })
    };
    let (mut plugged, mut shelved) = (Vec::new(), Vec::new());
    let mut backfill = Vec::new();
    for (mut disk, info) in rows {
        let fs = found_fs(&disk);
        if let Some(fs) = fs {
            if disk.identity.external.is_none()
                || disk.identity.media.is_none()
                || disk.identity.tech.is_none()
            {
                backfill.push((
                    disk.id,
                    disk.identity.external.is_none().then_some(fs.external),
                    disk.identity
                        .media
                        .is_none()
                        .then_some(fs.identity.media)
                        .flatten(),
                    disk.identity
                        .tech
                        .is_none()
                        .then_some(fs.identity.tech)
                        .flatten(),
                ));
            }
            disk.identity.external = disk.identity.external.or(Some(fs.external));
            disk.identity.media = disk.identity.media.or(fs.identity.media);
            disk.identity.tech = disk.identity.tech.or(fs.identity.tech);
            plugged.push((disk, info));
        } else {
            shelved.push((disk, info));
        }
    }
    if !backfill.is_empty() {
        glib::spawn_future_local(async move {
            let _ = gio::spawn_blocking(move || {
                if let Ok(cat) = Catalog::open_default() {
                    for (id, external, media, tech) in backfill {
                        if let Some(e) = external {
                            let _ = cat.set_disk_external(id, e);
                        }
                        if let Some(k) = media {
                            let _ = cat.fill_disk_media(id, k);
                        }
                        if let Some(t) = tech {
                            let _ = cat.fill_disk_tech(id, t);
                        }
                    }
                }
            })
            .await;
        });
    }

    // By the name the user gave, not the drive model that starts the label. Last
    // synced is on each row, and a list that reorders on every sync is hard to scan.
    let by_name = |a: &(DiskSummary, RowInfo), b: &(DiskSummary, RowInfo)| {
        short_name(&a.0.label)
            .to_lowercase()
            .cmp(&short_name(&b.0.label).to_lowercase())
            .then_with(|| a.0.label.cmp(&b.0.label))
    };
    plugged.sort_by(by_name);
    shelved.sort_by(by_name);
    let n_plugged = plugged.len();
    let mut shown = Vec::new();
    for (list, group, is_plugged) in [
        (&ctx.list_plugged, plugged, true),
        (&ctx.list, shelved, false),
    ] {
        for (disk, info) in group {
            let row = disk_row(&disk, &info, is_plugged);
            list.append(&row);
            shown.push(Shown { row, disk, info });
        }
    }
    ctx.plugged_count.set(n_plugged);
    let disks: Vec<DiskSummary> = shown.iter().map(|s| s.disk.clone()).collect();
    let has = !disks.is_empty();
    ctx.list_plugged.set_visible(n_plugged > 0);
    ctx.plugged_head.set_visible(n_plugged > 0);
    ctx.list.set_visible(disks.len() > n_plugged);
    // A second heading is only needed when there is something above it.
    ctx.shelf_head
        .set_visible(n_plugged > 0 && disks.len() > n_plugged);
    ctx.summary.set_visible(has);
    ctx.loading.set_visible(false);
    ctx.empty.set_visible(!has);
    // One suggested action per view: the status page owns it while empty.
    if has {
        ctx.add_btn.add_css_class("suggested-action");
    } else {
        ctx.add_btn.remove_css_class("suggested-action");
    }
    *ctx.plugged_now.borrow_mut() = Some(
        disks
            .iter()
            .take(n_plugged)
            .map(|d| d.label.clone())
            .collect(),
    );
    fill_summary(ctx, &disks, Some(n_plugged));
    *ctx.disks.borrow_mut() = disks.clone();
    ctx.filters.set_disks(
        &disks
            .iter()
            .map(|d| (d.id, d.label.clone()))
            .collect::<Vec<_>>(),
    );
    if let Some(b) = ctx.filter_box.borrow().as_ref() {
        b.set_visible(has);
    }
    run_start(ctx);
    // Search results shown before the check finished get their badge now.
    run_search(ctx);
    shown
}

/// Reads what each disk holds, plugged-in ones first, and shows it as it arrives.
async fn fill_details(ctx: &Rc<Disks>, generation: u64, mut shown: Vec<Shown>) {
    if shown.is_empty() {
        return;
    }
    let ids: Vec<_> = shown.iter().map(|s| s.disk.id).collect();
    let (tx, rx) = async_channel::unbounded::<(usize, RowInfo)>();
    let worker = gio::spawn_blocking(move || {
        let Ok(cat) = Catalog::open_default() else {
            return;
        };
        for (i, id) in ids.into_iter().enumerate() {
            if tx.send_blocking((i, read_detail(&cat, id))).is_err() {
                return;
            }
        }
    });
    while let Ok((i, detail)) = rx.recv().await {
        // Stop if the list was rebuilt meanwhile.
        if ctx.list_gen.get() != generation {
            break;
        }
        if let Some(item) = shown.get_mut(i) {
            item.info.types = detail.types;
            item.info.mode = detail.mode;
            item.info.encrypted = detail.encrypted;
            item.row.set_tooltip_text(Some(&format!(
                "{}\n{}",
                item.disk.label,
                disk_details(&item.disk, &item.info)
            )));
        }
    }
    let _ = worker.await;
}

/// The icon says what kind of source this is: a folder, an external or internal
/// drive, an SD card or a phone.
pub(crate) fn kind_icon(identity: &DiskIdentity) -> &'static str {
    let solid = matches!(identity.tech, Some(DriveTech::Ssd | DriveTech::Nvme));
    match identity.kind() {
        MediaKind::Folder => "folder-symbolic",
        MediaKind::External | MediaKind::Internal if solid => "drive-harddisk-solidstate-symbolic",
        MediaKind::UsbStick => "drive-removable-media-symbolic",
        MediaKind::External => "drive-harddisk-usb-symbolic",
        MediaKind::Internal => "drive-harddisk-system-symbolic",
        MediaKind::SdCard => "media-flash-symbolic",
        MediaKind::Phone => "phone-symbolic",
    }
}

fn set_kind_icon(image: &gtk::Image, identity: &DiskIdentity) {
    let (icon, what) = (kind_icon(identity), identity.describe());
    let what = what.as_str();
    image.set_pixel_size(24);
    image.set_icon_name(Some(icon));
    image.set_tooltip_text(Some(what));
    image.update_property(&[gtk::accessible::Property::Label(what)]);
}

fn build_summary(ctx: &Rc<Disks>) {
    let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    tiles.set_homogeneous(true);
    for (value, caption) in
        ctx.summary_values
            .iter()
            .zip(["Disks", "Files", "Recorded", "Plugged in"])
    {
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 2);
        tile.add_css_class("card");
        value.add_css_class("title-2");
        value.set_margin_top(12);
        let cap = gtk::Label::new(Some(caption));
        cap.add_css_class("dim-label");
        cap.add_css_class("caption");
        cap.set_margin_bottom(12);
        tile.append(value);
        tile.append(&cap);
        tiles.append(&tile);
    }
    ctx.summary_note.add_css_class("dim-label");
    ctx.summary_note.add_css_class("caption");
    ctx.summary_note.set_wrap(true);
    ctx.summary_note.set_xalign(0.0);
    ctx.summary.append(&tiles);
    ctx.summary.append(&ctx.summary_note);
    ctx.summary.set_visible(false);
}

fn fill_summary(ctx: &Rc<Disks>, disks: &[DiskSummary], plugged: Option<usize>) {
    let files: u64 = disks.iter().map(|d| d.file_count).sum();
    let bytes: u64 = disks.iter().map(|d| d.total_bytes).sum();
    let v = &ctx.summary_values;
    v[0].set_text(&disks.len().to_string());
    v[1].set_text(&scan_view::group(files));
    v[2].set_text(&format_bytes(bytes));
    v[3].set_text(&plugged.map_or("–".to_string(), |n| n.to_string()));

    // What still needs doing, so the page says more than "all fine".
    let count = |f: &dyn Fn(&DiskSummary) -> bool| disks.iter().filter(|d| f(d)).count();
    let mut notes = Vec::new();
    let partial = count(&|d| d.incomplete);
    if partial > 0 {
        notes.push(format!("{partial} not fully synced"));
    }
    let no_health = count(&|d| matches!(d.health, None | Some(Verdict::Unknown)));
    if no_health > 0 {
        notes.push(format!("{no_health} without a health check"));
    }
    let no_verify = count(&|d| d.last_verified.is_none());
    if no_verify > 0 {
        notes.push(format!("{no_verify} never verified"));
    }
    ctx.summary_note.set_visible(!notes.is_empty());
    ctx.summary_note.set_text(&notes.join(" · "));
}

/// The name the user gave the disk: a label reads "drive :: name".
pub(crate) fn short_name(label: &str) -> &str {
    label.rsplit_once(" :: ").map_or(label, |(_, name)| name)
}

/// The one line under a disk's name: which drive, how much is recorded, how stale.
/// Everything else is in the row's tooltip and on the disk's own page.
fn disk_subtitle(disk: &DiskSummary) -> String {
    let drive = disk
        .label
        .split_once(" :: ")
        .map(|(drive, _)| drive)
        .unwrap_or_else(|| disk.identity.model.as_deref().unwrap_or_default());
    // The serial tail "(0003)" only tells two identical drives apart.
    let drive = match drive.rfind(" (") {
        Some(i) if drive.ends_with(')') => &drive[..i],
        _ => drive,
    };
    let mut parts = Vec::new();
    if !drive.is_empty() {
        parts.push(drive.to_string());
    }
    parts.push(format!("{} files", scan_view::group(disk.file_count)));
    parts.push(format_bytes(disk.total_bytes));
    parts.push(match disk.last_scanned {
        Some(t) => format!("synced {}", ago(t)),
        None => "never synced".into(),
    });
    parts.join(" · ")
}

/// "today", "yesterday", "6 days ago", "3 months ago": how stale matters more than
/// the date here. The exact date is in the row's tooltip.
fn ago(ts: i64) -> String {
    ago_from(glib::real_time() / 1_000_000, ts)
}

fn ago_from(now: i64, ts: i64) -> String {
    let days = (now - ts).max(0) / 86_400;
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=59 => plural(days, "day"),
        60..=729 => plural(days / 30, "month"),
        _ => plural(days / 365, "year"),
    }
}

/// The full account of a disk, shown when the pointer rests on its row.
fn disk_details(disk: &DiskSummary, info: &RowInfo) -> String {
    // Line 1: what is recorded, against the size of the drive.
    let mut size = format_bytes(disk.total_bytes);
    if let Some(total) = info.fs_total {
        size.push_str(&format!(" of {}", format_bytes(total)));
    }
    let mut line1 = vec![
        disk.identity.describe(),
        format!("{} files", scan_view::group(disk.file_count)),
        size,
    ];
    if info.encrypted > 0 {
        line1.push(format!("{} encrypted", format_bytes(info.encrypted)));
    }
    if let Some(free) = info.fs_free {
        line1.push(format!("{} free", format_bytes(free)));
    }
    // Line 2: what is on it, biggest first.
    let total: u64 = info.types.iter().map(|t| t.bytes).sum();
    let line2 = info
        .types
        .iter()
        .filter(|t| t.bytes > 0)
        .take(3)
        .map(|t| {
            format!(
                "{} {} ({:.0}%)",
                t.category.label(),
                format_bytes(t.bytes),
                100.0 * t.bytes as f64 / total.max(1) as f64
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");
    // Line 3: how up to date and how trustworthy.
    let mut line3 = vec![match disk.last_scanned {
        Some(t) => format!("Synced {}", when(t)),
        None => "Never synced".into(),
    }];
    line3.push(
        match info.mode {
            Some((_, true)) => "names only",
            Some((p, false)) if p > 0 => "fast fingerprints",
            Some(_) => "full fingerprints",
            None => "not fingerprinted",
        }
        .to_string(),
    );
    line3.push(match disk.last_verified {
        Some(t) => format!("verified {}", when(t)),
        None => "never verified".into(),
    });
    if let Some(model) = &disk.identity.model {
        line3.push(model.clone());
    }
    let mut lines = vec![line1.join(" · ")];
    if !line2.is_empty() {
        lines.push(line2);
    }
    lines.push(line3.join(" · "));
    lines.join("\n")
}

fn disk_row(disk: &DiskSummary, info: &RowInfo, is_plugged: bool) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(short_name(&disk.label));
    row.set_activatable(true);
    row.set_subtitle(&disk_subtitle(disk));
    row.set_subtitle_lines(1);
    row.set_tooltip_text(Some(&format!(
        "{}\n{}",
        disk.label,
        disk_details(disk, info)
    )));
    let kind = gtk::Image::new();
    set_kind_icon(&kind, &disk.identity);
    row.add_prefix(&kind);

    let plugged = gtk::Image::from_icon_name("media-removable-symbolic");
    plugged.add_css_class("accent");
    plugged.set_pixel_size(20);
    plugged.set_valign(gtk::Align::Center);
    plugged.set_tooltip_text(Some("Plugged in"));
    plugged.update_property(&[gtk::accessible::Property::Label("Plugged in")]);
    plugged.set_visible(is_plugged);
    row.add_suffix(&plugged);
    if disk.incomplete {
        let badge = gtk::Label::new(Some("Partial"));
        badge.add_css_class("caption-heading");
        badge.add_css_class("warning");
        badge.set_valign(gtk::Align::Center);
        badge.set_tooltip_text(Some(
            "The last sync did not finish. Sync again to continue.",
        ));
        row.add_suffix(&badge);
    }
    // How full the drive was at the last sync (GNOME's own storage-bar widget).
    if let (Some(total), Some(used)) = (
        info.fs_total,
        info.fs_used
            .or_else(|| Some(info.fs_total?.saturating_sub(info.fs_free?))),
    ) {
        row.add_suffix(&usage_bar(used, total, " at the last sync"));
    }
    row.add_suffix(&verdict_icon(disk.health));
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

/// A slim bar of used against total capacity: a `GtkLevelBar`, the widget GNOME
/// Files, Disks and Settings use for storage. Its default offsets would turn it
/// green when "full", which is the wrong signal for used space, so they are removed
/// and the bar stays the accent colour; the exact figures are in the tooltip.
pub(crate) fn usage_bar(used: u64, total: u64, when: &str) -> gtk::LevelBar {
    let bar = gtk::LevelBar::for_interval(0.0, total.max(1) as f64);
    for name in ["low", "high", "full"] {
        bar.remove_offset_value(Some(name));
    }
    bar.set_value(used.min(total) as f64);
    bar.set_size_request(88, -1);
    bar.set_valign(gtk::Align::Center);
    let tip = format!(
        "{} used of {}{when}",
        format_bytes(used),
        format_bytes(total)
    );
    bar.set_tooltip_text(Some(&tip));
    bar.update_property(&[gtk::accessible::Property::Label(&tip)]);
    bar
}

fn verdict_icon(verdict: Option<Verdict>) -> gtk::Image {
    let (icon, class, what) = match verdict {
        // Shields read at a glance and ship with the Adwaita icon theme.
        Some(Verdict::Healthy) => ("security-high-symbolic", "success", "Healthy"),
        Some(Verdict::Warning) => ("security-medium-symbolic", "warning", "Health warning"),
        Some(Verdict::Failing) => ("security-low-symbolic", "error", "Drive failing"),
        Some(Verdict::Unknown) | None => (
            "security-medium-symbolic",
            "dim-label",
            "Health unknown: no health check yet",
        ),
    };
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(20);
    image.add_css_class(class);
    image.set_valign(gtk::Align::Center);
    image.set_tooltip_text(Some(what));
    image.update_property(&[gtk::accessible::Property::Label(what)]);
    image
}

/// The "Removed Disks" list: records kept, shown only when there are some.
fn fill_removed(ctx: &Rc<Disks>, removed: &[DiskSummary]) {
    ctx.removed_list.set_visible(!removed.is_empty());
    ctx.removed_row.set_subtitle(&format!(
        "{} kept in the catalog. Adding one again only reads what changed.",
        removed.len()
    ));
    for row in ctx.removed_rows.take() {
        ctx.removed_row.remove(&row);
    }
    let mut rows = Vec::new();
    for d in removed {
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(&d.label);
        row.set_subtitle(&format!(
            "{} files · {} · removed {}",
            scan_view::group(d.file_count),
            format_bytes(d.total_bytes),
            d.removed.map(when).unwrap_or_default()
        ));
        let btn = gtk::Button::with_label("Restore");
        btn.set_valign(gtk::Align::Center);
        btn.set_tooltip_text(Some("Put this disk back on the list"));
        let (c, id) = (ctx.clone(), d.id);
        btn.connect_clicked(move |_| {
            match Catalog::open_default().and_then(|cat| cat.restore_disk(id)) {
                Ok(()) => {
                    (c.toast)("Disk restored");
                    refresh_all(&c);
                }
                Err(e) => (c.toast)(&format!("Could not restore: {e}")),
            }
        });
        row.add_suffix(&btn);
        ctx.removed_row.add_row(&row);
        rows.push(row);
    }
    *ctx.removed_rows.borrow_mut() = rows;
}

fn verdict_badge(verdict: Option<Verdict>) -> gtk::Label {
    let (text, class) = match verdict {
        Some(Verdict::Healthy) => ("Healthy", "success"),
        Some(Verdict::Warning) => ("Warning", "warning"),
        Some(Verdict::Failing) => ("Failing", "error"),
        Some(Verdict::Unknown) | None => ("Health unknown", "dim-label"),
    };
    let label = gtk::Label::new(Some(text));
    label.add_css_class("caption-heading");
    label.add_css_class(class);
    label.set_valign(gtk::Align::Center);
    label
}

fn when(ts: i64) -> String {
    glib::DateTime::from_unix_local(ts)
        .ok()
        .and_then(|d| d.format("%-d %b %Y").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unknown date".into())
}

// ── jobs ────────────────────────────────────────────────────────────────────

/// Run `job` on a worker thread and call `done` on the main thread with its
/// result. Only one job runs at a time; the job reports progress as 0.0–1.0.
fn run_job<T: Send + 'static>(
    ctx: &Rc<Disks>,
    ui: ProgressUi,
    text: &str,
    job: impl FnOnce(&(dyn Fn(f64) + Sync)) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(Result<T, String>) + 'static,
) {
    if ctx.busy.get() || queue::any(ctx) {
        (ctx.toast)("Another disk job or sync is still running");
        return;
    }
    ctx.busy.set(true);
    ctx.add_btn.set_sensitive(false);
    ui.status.set_text(text);
    ui.status.set_visible(true);
    ui.bar.set_fraction(0.0);
    ui.bar.set_visible(true);

    let (tx, rx) = async_channel::unbounded::<Msg<T>>();
    gio::spawn_blocking(move || {
        let last = AtomicU32::new(u32::MAX);
        let report = |f: f64| {
            // At most ~1000 distinct updates, so the channel never floods.
            let step = (f.clamp(0.0, 1.0) * 1000.0) as u32;
            if last.swap(step, Ordering::Relaxed) != step {
                let _ = tx.try_send(Msg::Progress(f));
            }
        };
        let result = job(&report);
        let _ = tx.send_blocking(Msg::Done(result));
    });

    let ctx = ctx.clone();
    let mut done = Some(done);
    glib::spawn_future_local(async move {
        while let Ok(msg) = rx.recv().await {
            match msg {
                Msg::Progress(f) => ui.bar.set_fraction(f),
                Msg::Done(result) => {
                    ui.bar.set_visible(false);
                    ui.status.set_visible(false);
                    ctx.busy.set(false);
                    ctx.add_btn.set_sensitive(true);
                    if let Some(done) = done.take() {
                        done(result);
                    }
                    break;
                }
            }
        }
    });
}

fn list_ui(ctx: &Rc<Disks>) -> ProgressUi {
    ProgressUi {
        bar: ctx.bar.clone(),
        status: ctx.status.clone(),
    }
}

fn now() -> i64 {
    glib::real_time() / 1_000_000
}

fn folder_dialog(ctx: &Rc<Disks>, title: &str, on_pick: impl FnOnce(PathBuf) + 'static) {
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    let ctx = ctx.clone();
    let parent = ctx.parent.clone();
    dialog.select_folder(
        Some(&parent),
        gio::Cancellable::NONE,
        move |res| match res {
            Ok(file) => {
                if let Some(path) = file.path() {
                    on_pick(path);
                }
            }
            Err(err) => {
                if !err.matches(gio::IOErrorEnum::Cancelled) {
                    (ctx.toast)(&format!("Could not open the folder picker: {err}"));
                }
            }
        },
    );
}

// ── add / resync ────────────────────────────────────────────────────────────

/// The Add Disk button: offer the drives the system already detected.
fn choose_disk_folder(ctx: &Rc<Disks>) {
    picker::open(ctx);
}

/// Fallback for a disk that detection does not list (network share, odd mount).
fn choose_folder_manually(ctx: &Rc<Disks>) {
    let c = ctx.clone();
    folder_dialog(ctx, "Choose the Disk's Folder", move |path| {
        name_and_scan(&c, path)
    });
}

/// Ask for a name (defaulting to the filesystem label), then scan.
fn name_and_scan(ctx: &Rc<Disks>, mount: PathBuf) {
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let probe = mount.clone();
        let identity = gio::spawn_blocking(move || detect_identity(&probe))
            .await
            .unwrap_or_default();
        let folder = mount.file_name().map(|n| n.to_string_lossy().into_owned());
        let default = suggest_label(&identity, folder.as_deref()).unwrap_or_default();

        let dialog = adw::AlertDialog::new(
            Some("Name This Disk"),
            Some("Use a name you will recognise on the shelf, such as the sticker on the drive."),
        );
        let entry = gtk::Entry::new();
        entry.set_text(&default);
        entry.set_activates_default(true);
        let similar = gtk::CheckButton::with_label("Also fingerprint photos (slower)");
        similar.set_tooltip_text(Some(
            "Lets you later find resized or re-saved copies of a photo on other disks.",
        ));
        similar.set_active(ctx.similar.get());
        let names: Vec<&str> = MediaKind::ALL.iter().map(|k| k.label()).collect();
        let kind = gtk::DropDown::from_strings(&names);
        let detected = identity.kind();
        kind.set_selected(
            MediaKind::ALL
                .iter()
                .position(|k| *k == detected)
                .unwrap_or(0) as u32,
        );
        kind.set_tooltip_text(Some(
            "What this is. Detected when possible; change it if wrong.",
        ));
        kind.update_property(&[gtk::accessible::Property::Label("Type")]);
        let mode = gtk::DropDown::from_strings(MODE_NAMES);
        mode.set_selected(ctx.mode.get());
        mode.set_tooltip_text(Some(MODE_HELP));
        mode.update_property(&[gtk::accessible::Property::Label("Fingerprinting")]);
        let extra = gtk::Box::new(gtk::Orientation::Vertical, 12);
        extra.append(&entry);
        extra.append(&kind);
        extra.append(&mode);
        let help = gtk::Label::new(Some(MODE_HELP));
        help.add_css_class("caption");
        help.add_css_class("dim-label");
        help.set_wrap(true);
        help.set_xalign(0.0);
        help.set_max_width_chars(48);
        extra.append(&help);
        extra.append(&similar);
        #[cfg(feature = "elevated")]
        let admin = {
            let c = gtk::CheckButton::with_label(
                "Also read folders I cannot open (asks for your password)",
            );
            c.set_tooltip_text(Some(
                "Re-reads with permission to open any folder. Read-only: nothing on the disk is changed.",
            ));
            c.set_visible(crate::elevated::available());
            c.set_active(ctx.admin_default);
            extra.append(&c);
            c
        };
        dialog.set_extra_child(Some(&extra));
        dialog.add_responses(&[("cancel", "Cancel"), ("add", "Scan Disk")]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        if dialog.choose_future(Some(&ctx.parent)).await != "add" {
            return;
        }
        ctx.similar.set(similar.is_active());
        ctx.mode.set(mode.selected());
        let label = entry.text().trim().to_string();
        if label.is_empty() {
            (ctx.toast)("A disk needs a name");
            return;
        }
        let mut identity = identity;
        if let Some(k) = MediaKind::ALL.get(kind.selected() as usize) {
            identity.media = Some(*k);
        }
        #[cfg(feature = "elevated")]
        let elevated = admin.is_active();
        #[cfg(not(feature = "elevated"))]
        let elevated = false;
        start_scan(&ctx, list_ui(&ctx), label, mount, identity, elevated);
    });
}

/// Begin the scan in this process, or (PLUGGABLE: elevated) in the administrator helper.
type ScanStart = (
    winnow_core::CatalogScanHandle,
    async_channel::Receiver<winnow_core::CatalogEvent>,
);

fn begin_scan(
    cat: &Catalog,
    id: winnow_core::DiskId,
    mount: PathBuf,
    options: CatalogScanOptions,
    elevated: bool,
) -> Result<ScanStart, String> {
    #[cfg(feature = "elevated")]
    if elevated {
        return crate::elevated::start(cat, id, mount, options);
    }
    let _ = elevated;
    Ok(cat.start_scan(id, mount, options))
}

/// PLUGGABLE (elevated): explain, then run `then` when the user agrees. The
/// password prompt itself comes from the system.
#[cfg(feature = "elevated")]
fn confirm_admin(ctx: &Rc<Disks>, then: impl FnOnce() + 'static) {
    let dialog = adw::AlertDialog::new(
        Some("Read with Administrator Access?"),
        Some(
            "Winnow will ask for your password, then sync this disk again with permission to \
             open folders you cannot. It only reads: nothing on the disk is changed, and the \
             access ends when the sync does.",
        ),
    );
    dialog.add_responses(&[("cancel", "Cancel"), ("go", "Continue")]);
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("go"));
    dialog.set_close_response("cancel");
    let parent = ctx.parent.clone();
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&parent)).await == "go" {
            then();
        }
    });
}

/// Queue a sync of a disk. It starts at once when its drive and a slot are free,
/// otherwise it waits (see `queue`).
fn start_scan(
    ctx: &Rc<Disks>,
    _ui: ProgressUi,
    label: String,
    mount: PathBuf,
    identity: DiskIdentity,
    elevated: bool,
) {
    queue::enqueue(ctx, label, mount, identity, elevated, false, None);
}

/// Read one folder of a disk again (and the folders below it when `recursive`),
/// leaving the rest of the disk's record as it is.
fn start_folder_scan(
    ctx: &Rc<Disks>,
    label: String,
    mount: PathBuf,
    identity: DiskIdentity,
    folder: String,
    recursive: bool,
) {
    let scope = winnow_core::ScanScope { folder, recursive };
    queue::enqueue(ctx, label, mount, identity, false, false, Some(scope));
}

/// Like `start_scan`, but only looks in folders whose date changed since the last sync.
fn start_quick_scan(
    ctx: &Rc<Disks>,
    _ui: ProgressUi,
    label: String,
    mount: PathBuf,
    identity: DiskIdentity,
) {
    queue::enqueue(ctx, label, mount, identity, false, true, None);
}

/// "“Name”: 12 new, 3 changed, 0 removed" for a finished sync.
fn report_line(label: &str, report: &ScanReport) -> String {
    match report.state {
        winnow_core::RunState::Complete => format!(
            "“{label}”{}: {} new, {} changed, {} removed{}",
            match report.folder.as_deref() {
                Some("") => " (whole disk)".to_string(),
                Some(f) => format!(", folder “{f}”"),
                None => String::new(),
            },
            report.stats.added,
            report.stats.modified,
            report.stats.removed,
            if report.quick { " (quick sync)" } else { "" }
        ),
        winnow_core::RunState::Cancelled => format!("Sync of “{label}” stopped"),
        winnow_core::RunState::Interrupted => format!(
            "Sync of “{label}” interrupted{}",
            report
                .reason
                .as_deref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default()
        ),
    }
}

/// Desktop notification when a sync ends while the window is in the background.
fn notify_finished(ctx: &Rc<Disks>, label: &str, report: &ScanReport) {
    if ctx.parent.is_active() {
        return;
    }
    let Some(app) = ctx.parent.application() else {
        return;
    };
    let (title, body) = match report.state {
        winnow_core::RunState::Complete => (
            "Disk sync finished".to_string(),
            format!(
                "“{label}”: {} new, {} changed, {} removed",
                report.stats.added, report.stats.modified, report.stats.removed
            ),
        ),
        winnow_core::RunState::Cancelled => ("Disk sync stopped".to_string(), format!("“{label}”")),
        winnow_core::RunState::Interrupted => (
            "Disk sync interrupted".to_string(),
            format!("“{label}” stopped responding. Plug it in and sync again."),
        ),
    };
    let n = gio::Notification::new(&title);
    n.set_body(Some(&body));
    app.send_notification(Some("disk-sync"), &n);
}

fn refresh_all(ctx: &Rc<Disks>) {
    refresh_list(ctx);
    let detail = ctx.detail.borrow().clone();
    if let Some(d) = detail {
        fill_detail(ctx, &d);
    }
}

// ── search ──────────────────────────────────────────────────────────────────

fn run_search(ctx: &Rc<Disks>) {
    let generation = ctx.search_gen.get() + 1;
    ctx.search_gen.set(generation);
    let query = ctx.search.text().trim().to_string();
    let chosen = ctx.filters.chosen();
    // Which disks may be searched: the one picked, narrowed by plugged in / shelved.
    let disks = {
        let all = ctx.disks.borrow();
        let now = ctx.plugged_now.borrow();
        let wanted = |d: &DiskSummary| match (chosen.connection, now.as_ref()) {
            (filters::Connection::All, _) | (_, None) => true,
            (filters::Connection::PluggedIn, Some(n)) => n.contains(&d.label),
            (filters::Connection::Shelved, Some(n)) => !n.contains(&d.label),
        };
        let restricted = chosen.disk.is_some()
            || (chosen.connection != filters::Connection::All && now.is_some());
        restricted.then(|| {
            all.iter()
                .filter(|d| chosen.disk.is_none_or(|id| id == d.id) && wanted(d))
                .map(|d| d.id)
                .collect::<Vec<_>>()
        })
    };
    let filter = winnow_core::SearchFilter {
        query,
        min_size: chosen.min_size,
        max_size: chosen.max_size,
        extensions: chosen.extensions,
        exclude_extensions: chosen.exclude_extensions,
        disks,
        folder: None,
    };
    if filter.is_empty() {
        ctx.results_box.set_visible(false);
        ctx.overview.set_visible(true);
        return;
    }
    // A big catalog takes seconds to search: stop the older search, and say so.
    let cancel = Arc::new(AtomicBool::new(false));
    ctx.search_cancel
        .replace(cancel.clone())
        .store(true, Ordering::Relaxed);
    while let Some(child) = ctx.results.first_child() {
        ctx.results.remove(&child);
    }
    ctx.results.set_visible(false);
    ctx.no_results.set_text("Searching…");
    ctx.no_results.set_visible(true);
    ctx.overview.set_visible(false);
    ctx.results_box.set_visible(true);
    let (tx, rx) = async_channel::bounded::<Result<Vec<SearchHit>, String>>(1);
    gio::spawn_blocking(move || {
        let result = Catalog::open_default()
            .and_then(|c| c.search_cancellable(&filter, 200, &cancel))
            .map_err(|e| e.to_string());
        let _ = tx.send_blocking(result);
    });
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let Ok(result) = rx.recv().await else { return };
        // A newer keystroke supersedes this answer.
        if ctx.search_gen.get() != generation {
            return;
        }
        match result {
            Ok(hits) => show_results(&ctx, &hits),
            Err(e) => (ctx.toast)(&format!("Search failed: {e}")),
        }
    });
}

fn show_results(ctx: &Rc<Disks>, hits: &[SearchHit]) {
    while let Some(child) = ctx.results.first_child() {
        ctx.results.remove(&child);
    }
    for hit in hits {
        ctx.results.append(&hit_row(ctx, hit));
    }
    ctx.overview.set_visible(false);
    ctx.results_box.set_visible(true);
    ctx.results.set_visible(!hits.is_empty());
    ctx.no_results.set_text("No files match.");
    ctx.no_results.set_visible(hits.is_empty());
}

fn hit_row(ctx: &Rc<Disks>, hit: &SearchHit) -> adw::ActionRow {
    let path = Path::new(&hit.path);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| hit.path.clone());
    let dir = path
        .parent()
        .map(|p| p.display().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/".into());
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(&name);
    row.set_subtitle(&format!(
        "{} · {} · {}",
        hit.disk,
        dir,
        format_bytes(hit.size)
    ));
    row.set_subtitle_lines(0);

    row.add_prefix(&gtk::Image::from_icon_name(browse::file_icon(&hit.path)));
    row.set_activatable(true);
    let (c, label, path) = (ctx.clone(), hit.disk.clone(), hit.path.clone());
    row.connect_activated(move |_| open_disk_at(&c, &label, &path));

    let copies = gtk::Button::with_label("All Copies");
    copies.set_valign(gtk::Align::Center);
    copies.set_tooltip_text(Some("Show every copy of this exact file, on every disk"));
    let (c, hash) = (ctx.clone(), hit.blake3.clone());
    copies.connect_clicked(move |_| c.search.set_text(&hash));
    row.add_suffix(&copies);
    attach_hit_menu(ctx, &row, hit);
    // Plugged in now, or on the shelf: the main thing to know about a copy.
    let badge = gtk::Label::new(None);
    badge.set_valign(gtk::Align::Center);
    match ctx.plugged_now.borrow().as_ref() {
        Some(now) if now.contains(&hit.disk) => {
            badge.set_text("Plugged in");
            badge.add_css_class("accent");
        }
        Some(_) => {
            badge.set_text("Shelved");
            badge.add_css_class("dim-label");
        }
        None => badge.set_visible(false),
    }
    badge.add_css_class("caption-heading");
    row.add_suffix(&badge);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

/// Right-click menu for a search result.
fn attach_hit_menu(ctx: &Rc<Disks>, row: &adw::ActionRow, hit: &SearchHit) {
    let uuid = ctx
        .disks
        .borrow()
        .iter()
        .find(|d| d.label == hit.disk)
        .and_then(|d| d.identity.fs_uuid.clone());
    let plugged = ctx
        .plugged_now
        .borrow()
        .as_ref()
        .is_some_and(|n| n.contains(&hit.disk));
    let menu = gio::Menu::new();
    menu.append(Some("Show in Its Folder"), Some("hit.show"));
    menu.append(Some("Show All Copies"), Some("hit.copies"));
    menu.append(Some("Open Containing Folder in Files"), Some("hit.files"));
    menu.append(Some("Find Duplicates in These Folders…"), Some("hit.dups"));
    menu.append(Some("Copy Path"), Some("hit.copy"));
    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, enabled: bool, f: Box<dyn Fn()>| {
        let a = gio::SimpleAction::new(name, None);
        a.set_enabled(enabled);
        a.connect_activate(move |_, _| f());
        actions.add_action(&a);
    };
    let (c, label, path) = (ctx.clone(), hit.disk.clone(), hit.path.clone());
    add(
        "show",
        true,
        Box::new(move || open_disk_at(&c, &label, &path)),
    );
    let (c, hash) = (ctx.clone(), hit.blake3.clone());
    add("copies", true, Box::new(move || c.search.set_text(&hash)));
    // Only a disk that is plugged in has a folder to open.
    let (toast, path) = (ctx.toast.clone(), hit.path.clone());
    add(
        "files",
        plugged && uuid.is_some(),
        Box::new(move || browse::reveal_in_files(uuid.clone(), path.clone(), toast.clone())),
    );
    let (c, hash) = (ctx.clone(), hit.blake3.clone());
    add(
        "dups",
        true,
        Box::new(move || find_duplicates_of(&c, &hash)),
    );
    let (r, path) = (row.clone(), hit.path.clone());
    add(
        "copy",
        true,
        Box::new(move || r.clipboard().set_text(&path)),
    );
    row.insert_action_group("hit", Some(&actions));

    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_parent(row);
    let pop = popover.clone();
    row.connect_destroy(move |_| pop.unparent());
    let click = gtk::GestureClick::new();
    click.set_button(3);
    click.connect_pressed(move |g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.popup();
    });
    row.add_controller(click);
}

/// Open the duplicate finder on the folders that hold copies of one file, as
/// they are on the disks that are plugged in right now.
fn find_duplicates_of(ctx: &Rc<Disks>, hash: &str) {
    let hash = hash.to_string();
    let uuids: Vec<(String, Option<String>)> = ctx
        .disks
        .borrow()
        .iter()
        .map(|d| (d.label.clone(), d.identity.fs_uuid.clone()))
        .collect();
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let folders = gio::spawn_blocking(move || -> Result<Vec<PathBuf>, String> {
            let cat = Catalog::open_default().map_err(|e| e.to_string())?;
            let hits = cat.search(&hash, 500).map_err(|e| e.to_string())?;
            let mut out: Vec<PathBuf> = Vec::new();
            let mut mounts: std::collections::HashMap<String, Option<PathBuf>> = Default::default();
            for hit in hits {
                let mount = mounts
                    .entry(hit.disk.clone())
                    .or_insert_with(|| {
                        uuids
                            .iter()
                            .find(|(l, _)| *l == hit.disk)
                            .and_then(|(_, u)| u.as_deref())
                            .and_then(|u| {
                                // A folder catalogued below its mount keeps paths relative to it.
                                let rel = cat.root_rel_for_uuid(u).unwrap_or_default();
                                find_mount(u).map(|m| m.join(rel))
                            })
                    })
                    .clone();
                let Some(mount) = mount else { continue };
                let parent = Path::new(&hit.path).parent().unwrap_or(Path::new(""));
                let dir = mount.join(parent);
                if dir.is_dir() && !out.contains(&dir) {
                    out.push(dir);
                }
            }
            Ok(out)
        })
        .await
        .unwrap_or_else(|_| Err("the search stopped".into()));
        match folders {
            Ok(f) if f.is_empty() => (ctx.toast)(
                "None of the disks holding copies is plugged in, so there are no folders to scan",
            ),
            Ok(f) => (ctx.find_duplicates)(f),
            Err(e) => (ctx.toast)(&format!("Could not find the copies: {e}")),
        }
    });
}

/// Open a disk on its Browse tab at the folder holding `path`.
fn open_disk_at(ctx: &Rc<Disks>, label: &str, path: &str) {
    let disk = ctx
        .disks
        .borrow()
        .iter()
        .find(|d| d.label == label)
        .cloned();
    match disk {
        Some(d) => push_detail(ctx, d, Some(path.to_string())),
        None => (ctx.toast)("That disk is no longer in the catalog"),
    }
}

// ── disk detail ─────────────────────────────────────────────────────────────

/// Carry on in the fingerprinting mode a disk was last scanned with. It is saved with
/// the disk, so it survives restarts: a resync must not redo in another mode what an
/// earlier run already did.
fn adopt_stored_mode(ctx: &Rc<Disks>, disk: winnow_core::DiskId) {
    if let Some((pct, index_only)) = Catalog::open_default()
        .ok()
        .and_then(|c| c.disk_scan_mode(disk).ok().flatten())
    {
        ctx.mode
            .set(if index_only { 2 } else { u32::from(pct > 0) });
    }
}

/// Open a disk's page. `jump` is a file path to show in its folder on the Browse tab.
fn push_detail(ctx: &Rc<Disks>, disk: DiskSummary, jump: Option<String>) {
    adopt_stored_mode(ctx, disk.id);
    let tab = |content: &gtk::Box| -> gtk::ScrolledWindow {
        content.set_margin_top(18);
        content.set_margin_bottom(24);
        content.set_margin_start(24);
        content.set_margin_end(24);
        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(720);
        clamp.set_child(Some(content));
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&clamp));
        scroll
    };
    let new_box = || gtk::Box::new(gtk::Orientation::Vertical, 18);
    let (overview, manage, drive) = (new_box(), new_box(), new_box());

    let browse = browse::Browse::new(
        disk.id,
        &disk.label,
        disk.identity.fs_uuid.clone(),
        ctx.toast.clone(),
    );
    let browse_clamp = adw::Clamp::new();
    browse_clamp.set_maximum_size(720);
    browse_clamp.set_child(Some(&browse.widget));

    let stack = adw::ViewStack::new();
    stack.add_titled_with_icon(&browse_clamp, Some("browse"), "Browse", "folder-symbolic");
    stack.add_titled_with_icon(
        &tab(&overview),
        Some("overview"),
        "Overview",
        "view-list-symbolic",
    );
    stack.add_titled_with_icon(
        &tab(&manage),
        Some("manage"),
        "Manage",
        "preferences-system-symbolic",
    );
    stack.add_titled_with_icon(
        &tab(&drive),
        Some("drive"),
        "Drive",
        "drive-harddisk-symbolic",
    );
    let switcher = adw::ViewSwitcher::new();
    switcher.set_stack(Some(&stack));
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&switcher));
    // Deep in the browser the usual back arrow is withheld (Back steps through the
    // browser first), so offer a way straight out to the list of disks.
    let home = gtk::Button::from_icon_name("go-home-symbolic");
    home.set_tooltip_text(Some("Back to all disks"));
    home.update_property(&[gtk::accessible::Property::Label("Back to all disks")]);
    home.set_visible(false);
    let nav = ctx.nav.clone();
    home.connect_clicked(move |_| {
        nav.pop();
    });
    header.pack_start(&home);

    let banner = gtk::Label::new(None);
    banner.add_css_class("dim-label");
    // One line, shortened in the middle: a long mount path must not widen the page.
    banner.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    banner.set_max_width_chars(1);
    banner.set_hexpand(true);
    banner.set_xalign(0.0);
    banner.set_margin_top(10);
    banner.set_margin_start(24);
    banner.set_margin_end(24);

    let status = gtk::Label::new(None);
    status.add_css_class("dim-label");
    status.set_halign(gtk::Align::Start);
    status.set_margin_start(24);
    status.set_visible(false);
    let bar = gtk::ProgressBar::new();
    bar.set_margin_start(24);
    bar.set_margin_end(24);
    bar.set_visible(false);

    let outer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    outer.append(&banner);
    outer.append(&status);
    outer.append(&bar);
    stack.set_vexpand(true);
    outer.append(&stack);

    let detail = Detail {
        label: disk.label.clone(),
        banner,
        overview,
        manage,
        drive,
        browse: browse.clone(),
        bar,
        status,
    };
    fill_detail(ctx, &detail);
    if let Some(path) = jump {
        let dir = path.rsplit_once('/').map_or("", |p| p.0).to_string();
        browse.show(&dir, Some(path));
    }

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&outer));
    let page = adw::NavigationPage::builder()
        .child(&toolbar)
        .title(&disk.label)
        .tag("disk-detail")
        .build();
    // While the browser can step back itself, leave the mouse back button and
    // Alt+Left to it instead of leaving the disk.
    let weak = page.downgrade();
    browse.set_can_back_hook(Rc::new(move |can_back| {
        if let Some(page) = weak.upgrade() {
            page.set_can_pop(!can_back);
        }
        home.set_visible(can_back);
    }));
    {
        let (c, l, i) = (ctx.clone(), disk.label.clone(), disk.identity.clone());
        browse.set_rescan_hook(Rc::new(move |folder, recursive| {
            let (c, l, i) = (c.clone(), l.clone(), i.clone());
            let uuid = i.fs_uuid.clone();
            with_mount(&c.clone(), None, uuid, move |mount| {
                start_folder_scan(&c, l, mount, i, folder, recursive)
            });
        }));
    }
    #[cfg(feature = "elevated")]
    {
        let (c, l, i) = (ctx.clone(), disk.label.clone(), disk.identity.clone());
        browse.set_admin_hook(Rc::new(move || {
            let (c, l, i) = (c.clone(), l.clone(), i.clone());
            let again = c.clone();
            confirm_admin(&again, move || {
                let uuid = i.fs_uuid.clone();
                with_mount(&c.clone(), None, uuid, move |mount| {
                    start_scan(&c, list_ui(&c), l, mount, i, true)
                });
            });
        }));
    }
    // Forget the page only when it is popped, not when something (the live scan
    // page) is pushed over it: a sync that ends must still be able to refresh it.
    let (c, weak) = (ctx.clone(), page.downgrade());
    let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    let slot = handler.clone();
    let id = ctx.nav.connect_popped(move |nav, popped| {
        if weak.upgrade().as_ref() == Some(popped) {
            *c.detail.borrow_mut() = None;
            if let Some(id) = slot.borrow_mut().take() {
                nav.disconnect(id);
            }
        }
    });
    *handler.borrow_mut() = Some(id);
    *ctx.detail.borrow_mut() = Some(detail);
    ctx.nav.push(&page);
}

struct DiskFacts {
    disk: DiskSummary,
    health: Option<HealthReport>,
    verify: Option<(i64, VerifyReport)>,
    last_scan: Option<ScanReport>,
    types: Vec<TypeStat>,
    /// Encrypted folders: (path, tool, files, bytes).
    encrypted: Vec<(String, String, u64, u64)>,
}

fn read_facts(label: &str) -> Result<Option<DiskFacts>, String> {
    let cat = Catalog::open_default().map_err(|e| e.to_string())?;
    let Some(disk) = cat
        .list_disks()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|d| d.label == label)
    else {
        return Ok(None);
    };
    let health = cat.latest_health(disk.id).map_err(|e| e.to_string())?;
    let verify = cat.latest_verify(disk.id).map_err(|e| e.to_string())?;
    let last_scan = cat.latest_scan(disk.id).map_err(|e| e.to_string())?;
    let types = cat.disk_types(disk.id).map_err(|e| e.to_string())?;
    let encrypted = cat.encrypted_folders(disk.id).map_err(|e| e.to_string())?;
    Ok(Some(DiskFacts {
        disk,
        health,
        verify,
        last_scan,
        types,
        encrypted,
    }))
}

fn fill_detail(ctx: &Rc<Disks>, detail: &Detail) {
    for tab in [&detail.overview, &detail.manage, &detail.drive] {
        while let Some(child) = tab.first_child() {
            tab.remove(&child);
        }
    }
    let facts = match read_facts(&detail.label) {
        Ok(Some(f)) => f,
        Ok(None) => {
            detail
                .banner
                .set_text("This disk is gone from the catalog.");
            return;
        }
        Err(e) => {
            (ctx.toast)(&format!("Could not read the catalog: {e}"));
            return;
        }
    };
    let mount = facts.disk.identity.fs_uuid.as_deref().and_then(find_mount);
    detail
        .banner
        .set_tooltip_text(mount.as_ref().and_then(|m| m.to_str()));
    detail.banner.set_text(&match &mount {
        Some(m) => format!("Connected at {}", m.display()),
        None => "Not connected. You can still browse and search what is on it.".to_string(),
    });

    detail
        .overview
        .append(&health_group(ctx, detail, &facts, mount.clone()));
    detail.overview.append(&contents_group(&facts));
    if !facts.encrypted.is_empty() {
        detail.overview.append(&encrypted_group(&facts));
    }
    detail.overview.append(&sync_group(&facts));
    detail
        .manage
        .append(&actions_group(ctx, detail, &facts, mount));
    detail
        .manage
        .append(&eject_group(ctx, facts.disk.identity.fs_uuid.clone()));
    detail.manage.append(&verify_group(&facts));
    detail.manage.append(&entry_group(ctx, &facts));
    detail.drive.append(&drive_group(&facts.disk));
    detail.browse.reload();
}

/// Percent of a file read from each end in Fast mode.
const SAMPLE_PCT: u32 = 5;
const MODE_NAMES: &[&str] = &["Every byte", "Fast", "Names only"];
const MODE_HELP: &str = "Every byte proves copies identical. Fast reads only the first and last \
     5% of each file (at least 64 KB, at most 8 MB from each end), so it suggests copies rather \
     than proving them. Use the same mode on every disk, or their fingerprints will not match. \
     Names only reads nothing and fingerprints later.";
const MODE_SHORT: &str = "How much of each file is read. Only Every byte proves copies identical.";

/// Mount points Winnow will unmount: removable-media places only. The system's own
/// filesystems (/, /home, /boot …) are never offered, even if one is catalogued.
// DECISION: refuse anything outside the usual removable-media directories.
fn is_removable_mount(path: &std::path::Path) -> bool {
    ["/run/media/", "/media/", "/mnt/"]
        .iter()
        .any(|p| path.starts_with(p))
}

/// Lock any encrypted folders Winnow unlocked from this disk: their tools keep the
/// disk busy otherwise. False (after a toast) if one can't be locked.
async fn lock_vaults(ctx: &Rc<Disks>, uuid: &str) -> bool {
    let uuid = uuid.to_string();
    match gio::spawn_blocking(move || winnow_core::vault::lock_all_for_disk(&uuid)).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            (ctx.toast)(&format!("An unlocked encrypted folder is in use: {e}"));
            false
        }
        Err(_) => false,
    }
}

/// The desktop's volume for a block device such as `/dev/sda5`.
fn gio_volume_for(device: &std::path::Path) -> Option<gio::Volume> {
    let want = device.to_str()?;
    gio::VolumeMonitor::get().volumes().into_iter().find(|v| {
        v.identifier(gio::VOLUME_IDENTIFIER_KIND_UNIX_DEVICE)
            .is_some_and(|d| d == want)
    })
}

/// Unmount, or unmount and power off, a plugged-in disk. Nothing on it is changed.
/// The group is filled in once the disk is found: it may be plugged in but not mounted.
fn eject_group(ctx: &Rc<Disks>, fs_uuid: Option<String>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Disconnect");
    group.set_visible(false);
    let Some(uuid) = fs_uuid else {
        return group;
    };
    let vault_uuid = uuid.clone();
    let (ctx, g) = (ctx.clone(), group.clone());
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(move || {
            list_filesystems()
                .into_iter()
                .find(|f| f.identity.fs_uuid.as_deref() == Some(uuid.as_str()))
        })
        .await
        .ok()
        .flatten();
        let Some(fs) = found else { return };
        g.set_visible(true);
        let device = PathBuf::from(&fs.device);
        let mounted = fs.mountpoint.clone();
        if mounted.as_deref().is_some_and(|m| !is_removable_mount(m)) {
            g.set_description(Some(
                "This disk is part of the system (not under /run/media), so it can't be unmounted from here.",
            ));
            return;
        }
        let busy = |ctx: &Rc<Disks>| ctx.busy.get() || queue::any(ctx);

        let (c, d, u) = (ctx.clone(), device.clone(), vault_uuid.clone());
        let unmount = action_row(
            "Unmount",
            if mounted.is_some() {
                "Releases the filesystem so it can't be changed. The drive keeps spinning."
            } else {
                "Not mounted."
            },
            "Unmount",
            move || {
                if busy(&c) {
                    return (c.toast)("Wait for the running scan or job to finish first");
                }
                let (c, d, u) = (c.clone(), d.clone(), u.clone());
                glib::spawn_future_local(async move {
                    if !lock_vaults(&c, &u).await {
                        return;
                    }
                    let Some(mnt) = gio_volume_for(&d).and_then(|v| v.get_mount()) else {
                        return (c.toast)("The system doesn't list this disk as mounted");
                    };
                    match mnt
                        .unmount_with_operation_future(
                            gio::MountUnmountFlags::NONE,
                            gio::MountOperation::NONE,
                        )
                        .await
                    {
                        Ok(()) => {
                            (c.toast)("Unmounted");
                            refresh_all(&c);
                        }
                        Err(e) => (c.toast)(&format!("Could not unmount: {}", e.message())),
                    }
                });
            },
        );
        unmount.set_sensitive(mounted.is_some());
        g.add(&unmount);

        let (c, d, u) = (ctx.clone(), device, vault_uuid);
        g.add(&action_row(
            "Unmount and Power Off",
            "Unmounts every partition on the drive, then spins it down so it is safe to unplug.",
            "Power Off",
            move || {
                if busy(&c) {
                    return (c.toast)("Wait for the running scan or job to finish first");
                }
                let (c, d, u) = (c.clone(), d.clone(), u.clone());
                glib::spawn_future_local(async move {
                    let Some(drive) = gio_volume_for(&d).and_then(|v| v.drive()) else {
                        return (c.toast)("This disk can't be powered off from here");
                    };
                    // Active swap on the drive makes power off fail with "busy".
                    let whole = drive
                        .identifier(gio::DRIVE_IDENTIFIER_KIND_UNIX_DEVICE)
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let swap = std::fs::read_to_string("/proc/swaps")
                        .map(|t| winnow_core::vault::swap_on_drive(&t, &whole))
                        .unwrap_or_default();
                    if let Some(dev) = swap.first() {
                        return (c.toast)(&format!(
                            "Swap is active on {dev}, so this drive can't be powered off. Turn it off first (swapoff {dev})"
                        ));
                    }
                    if !lock_vaults(&c, &u).await {
                        return;
                    }
                    // Never take a drive down that holds a system filesystem.
                    let holds_system = drive.volumes().iter().any(|v| {
                        v.get_mount()
                            .and_then(|m| m.root().path())
                            .is_some_and(|p| !is_removable_mount(&p))
                    });
                    if holds_system {
                        return (c.toast)("This drive holds a system filesystem");
                    }
                    let none = gio::MountOperation::NONE;
                    let flags = gio::MountUnmountFlags::NONE;
                    let result = if drive.can_stop() {
                        drive.stop_future(flags, none).await
                    } else if drive.can_eject() {
                        drive.eject_with_operation_future(flags, none).await
                    } else {
                        return (c.toast)("This drive can't be powered off from here");
                    };
                    match result {
                        Ok(()) => {
                            (c.toast)("Safe to unplug");
                            refresh_all(&c);
                        }
                        Err(e) => (c.toast)(&format!("Could not power off: {}", e.message())),
                    }
                });
            },
        ));
    });
    group
}

fn action_row(
    title: &str,
    subtitle: &str,
    button: &str,
    on_click: impl Fn() + 'static,
) -> adw::ActionRow {
    action_row_styled(title, subtitle, button, false, on_click)
}

fn action_row_styled(
    title: &str,
    subtitle: &str,
    button: &str,
    destructive: bool,
    on_click: impl Fn() + 'static,
) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    row.set_subtitle(subtitle);
    let btn = gtk::Button::with_label(button);
    btn.set_valign(gtk::Align::Center);
    if destructive {
        btn.add_css_class("destructive-action");
    }
    btn.connect_clicked(move |_| on_click());
    row.add_suffix(&btn);
    row
}

fn actions_group(
    ctx: &Rc<Disks>,
    detail: &Detail,
    facts: &DiskFacts,
    mount: Option<PathBuf>,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Actions");
    let ui = ProgressUi {
        bar: detail.bar.clone(),
        status: detail.status.clone(),
    };
    let label = facts.disk.label.clone();
    let identity = facts.disk.identity.clone();

    let uuid = identity.fs_uuid.clone();
    let (qc, qu, ql, qi, qm, quuid) = (
        ctx.clone(),
        ui.clone(),
        label.clone(),
        identity.clone(),
        mount.clone(),
        uuid.clone(),
    );
    let (c, u, l, i, m) = (
        ctx.clone(),
        ui.clone(),
        label.clone(),
        identity.clone(),
        mount.clone(),
    );
    group.add(&action_row(
        "Resync Shadow",
        "Brings the catalog up to date: reads only new and changed files and drops deleted ones. \
         A sync that was stopped continues where it left off.",
        "Resync",
        move || {
            let (c, u, l, i) = (c.clone(), u.clone(), l.clone(), i.clone());
            with_mount(&c.clone(), m.clone(), uuid.clone(), move |mount| {
                start_scan(&c, u, l, mount, i, false)
            });
        },
    ));
    group.add(&action_row(
        "Quick Resync",
        "Only looks in folders whose date changed: finds new, renamed and deleted files \
         much faster on a big disk. It does not notice a file edited in place, and keeps \
         the sizes of encrypted and left-out folders. Resync now and then.",
        "Quick Resync",
        move || {
            let (c, u, l, i) = (qc.clone(), qu.clone(), ql.clone(), qi.clone());
            with_mount(&qc.clone(), qm.clone(), quuid.clone(), move |mount| {
                start_quick_scan(&c, u, l, mount, i)
            });
        },
    ));

    #[cfg(feature = "elevated")]
    if crate::elevated::available() {
        let uuid = identity.fs_uuid.clone();
        let (c, u, l, i, m) = (
            ctx.clone(),
            ui.clone(),
            label.clone(),
            identity.clone(),
            mount.clone(),
        );
        group.add(&action_row(
            "Resync With Administrator Access",
            "For folders you are not allowed to open. Asks for your password. Read-only.",
            "Resync…",
            move || {
                let (c, u, l, i, m, uuid) = (
                    c.clone(),
                    u.clone(),
                    l.clone(),
                    i.clone(),
                    m.clone(),
                    uuid.clone(),
                );
                let again = c.clone();
                confirm_admin(&again, move || {
                    with_mount(&c.clone(), m, uuid, move |mount| {
                        start_scan(&c, u, l, mount, i, true)
                    });
                });
            },
        ));
    }

    let mode_row = adw::ComboRow::new();
    mode_row.set_title("Fingerprinting");
    mode_row.set_subtitle(MODE_SHORT);
    mode_row.set_tooltip_text(Some(MODE_HELP));
    mode_row.set_model(Some(&gtk::StringList::new(MODE_NAMES)));
    mode_row.set_selected(ctx.mode.get());
    {
        let c = ctx.clone();
        mode_row.connect_selected_notify(move |r| c.mode.set(r.selected()));
    }
    group.add(&mode_row);

    let (c, id) = (ctx.clone(), facts.disk.id);
    group.add(&action_row(
        "Left-Out Folders",
        "Caches, .git, node_modules and the like are not recorded. Applies at the next resync.",
        "Edit…",
        move || edit_excludes(&c, id),
    ));

    let uuid = identity.fs_uuid.clone();
    let (c, u, l, m) = (ctx.clone(), ui, label, mount);
    group.add(&action_row(
        "Verify Files",
        "Re-reads every file and compares it with the catalog to find silent corruption. \
         Slow on large disks.",
        "Verify",
        move || {
            let (c, u, l) = (c.clone(), u.clone(), l.clone());
            with_mount(&c.clone(), m.clone(), uuid.clone(), move |mount| {
                start_verify(&c, u, l, mount)
            });
        },
    ));
    group
}

/// Edit the patterns a disk is scanned with: one per line.
fn edit_excludes(ctx: &Rc<Disks>, id: winnow_core::DiskId) {
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let current = match Catalog::open_default().and_then(|c| c.disk_excludes(id)) {
            Ok(list) => list,
            Err(e) => {
                (ctx.toast)(&format!("Could not read the list: {e}"));
                return;
            }
        };
        let dialog = adw::AlertDialog::new(
            Some("Left-Out Folders"),
            Some(
                "One pattern per line. A plain name such as node_modules matches at any depth; \
                 use a path like Backup/old or a pattern like *.tmp for more. Files already \
                 recorded that match are dropped at the next resync.",
            ),
        );
        let view = gtk::TextView::new();
        view.set_monospace(true);
        view.set_top_margin(8);
        view.set_bottom_margin(8);
        view.set_left_margin(8);
        view.set_right_margin(8);
        view.buffer().set_text(&current.join("\n"));
        view.update_property(&[gtk::accessible::Property::Label("Left-out folder patterns")]);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&view));
        scroll.set_min_content_height(200);
        scroll.add_css_class("card");
        dialog.set_extra_child(Some(&scroll));
        dialog.add_responses(&[
            ("cancel", "Cancel"),
            ("defaults", "Reset to Defaults"),
            ("save", "Save"),
        ]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let list: Vec<String> = match dialog.choose_future(Some(&ctx.parent)).await.as_str() {
            "save" => {
                let b = view.buffer();
                b.text(&b.start_iter(), &b.end_iter(), false)
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            }
            "defaults" => winnow_core::DEFAULT_CATALOG_EXCLUDES
                .iter()
                .map(|s| s.to_string())
                .collect(),
            _ => return,
        };
        if let Err(e) = winnow_core::ExcludeSet::compile(&list) {
            (ctx.toast)(&format!("Not saved: {e}"));
            return;
        }
        match Catalog::open_default().and_then(|c| c.set_disk_excludes(id, &list)) {
            Ok(()) => (ctx.toast)("Saved. Resync to apply."),
            Err(e) => (ctx.toast)(&format!("Could not save: {e}")),
        }
    });
}

/// Use the detected mount point. If the disk is plugged in but not mounted,
/// mount it; only if it cannot be found at all, ask for its folder.
fn with_mount(
    ctx: &Rc<Disks>,
    mount: Option<PathBuf>,
    fs_uuid: Option<String>,
    f: impl FnOnce(PathBuf) + 'static,
) {
    use winnow_core::MountPlan;
    if let Some(m) = mount {
        return f(m);
    }
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let plan = gio::spawn_blocking(move || {
            winnow_core::plan_mount(None, fs_uuid.as_deref(), &list_filesystems())
        })
        .await;
        match plan {
            Ok(MountPlan::Use(path)) => f(path),
            Ok(MountPlan::Mount(device)) => match mount_plugged_disk(device).await {
                Ok(path) => f(path),
                Err(e) => (ctx.toast)(&format!("Could not mount the disk: {e}")),
            },
            Ok(MountPlan::NotPlugged) => {
                (ctx.toast)("This disk is not plugged in. Plug it in and try again.")
            }
            Ok(MountPlan::Ask) => folder_dialog(&ctx, "Choose the Disk's Folder", f),
            Err(_) => (ctx.toast)("Could not look for the disk"),
        }
    });
}

/// Where the catalogued disk with this file system UUID is mounted. A disk that is
/// plugged in but not mounted is mounted first, as the file manager would, so the
/// "plugged in" badge and the actions that open its folders agree.
async fn mounted_path(uuid: String) -> Result<PathBuf, String> {
    let mount = mounted_filesystem(uuid.clone()).await?;
    // A folder catalogued from below the mount point (say /home/me on /home) keeps
    // its paths relative to that folder.
    let rel = gio::spawn_blocking(move || {
        Catalog::open_default()
            .ok()
            .and_then(|c| c.root_rel_for_uuid(&uuid))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    Ok(mount.join(rel))
}

async fn mounted_filesystem(uuid: String) -> Result<PathBuf, String> {
    use winnow_core::MountPlan;
    let plan = gio::spawn_blocking(move || match find_mount(&uuid) {
        Some(m) => MountPlan::Use(m),
        None => winnow_core::plan_mount(None, Some(&uuid), &list_filesystems()),
    })
    .await
    .map_err(|_| "Could not look for the disk".to_string())?;
    match plan {
        MountPlan::Use(path) => Ok(path),
        MountPlan::Mount(device) => mount_plugged_disk(device)
            .await
            .map_err(|e| format!("Could not mount the disk: {e}")),
        MountPlan::NotPlugged => Err("The disk is not plugged in".into()),
        MountPlan::Ask => {
            Err("This disk cannot be told apart from others, so Winnow cannot find it".into())
        }
    }
}

/// Mount a plugged-in disk and return where it landed. Inside a Flatpak there is
/// no `udisksctl`, so the desktop's own volume service (GIO) does it instead.
async fn mount_plugged_disk(device: String) -> Result<PathBuf, String> {
    if winnow_core::in_flatpak() {
        return mount_through_gio(&device).await;
    }
    gio::spawn_blocking(move || mount_device(&device))
        .await
        .map_err(|_| "the mount did not finish".to_string())?
}

async fn mount_through_gio(device: &str) -> Result<PathBuf, String> {
    let volume = gio::VolumeMonitor::get()
        .volumes()
        .into_iter()
        .find(|v| {
            v.identifier(gio::VOLUME_IDENTIFIER_KIND_UNIX_DEVICE)
                .is_some_and(|id| id == device)
        })
        .ok_or_else(|| "the system does not list this disk".to_string())?;
    let root = |v: &gio::Volume| v.get_mount().and_then(|m| m.root().path());
    if let Some(path) = root(&volume) {
        return Ok(path);
    }
    volume
        .mount_future(gio::MountMountFlags::NONE, gio::MountOperation::NONE)
        .await
        .map_err(|e| e.message().to_string())?;
    // Do not wait for the monitor's signal: the next step needs the new mount.
    crate::volumes::refresh();
    root(&volume).ok_or_else(|| "it mounted, but its folder is not visible here".to_string())
}

fn start_health(ctx: &Rc<Disks>, ui: ProgressUi, label: String, mount: PathBuf) {
    let c = ctx.clone();
    run_job(
        ctx,
        ui,
        "Reading SMART data… approve the password prompt.",
        move |_| {
            let device = detect_drive_device(&mount).ok_or_else(|| {
                "could not find the drive behind that folder (is it a mounted disk?)".to_string()
            })?;
            let mut cat = Catalog::open_default().map_err(|e| e.to_string())?;
            let Some((id, _)) = cat.disk_by_label(&label).map_err(|e| e.to_string())? else {
                return Err("disk is not in the catalog".into());
            };
            // Start with the type that worked last time: a wrong one can take a while.
            let preferred = cat.last_health_type(id);
            // pkexec shows the system password dialog; smartctl needs root.
            let (report, raw) =
                health::collect_elevated_with(&device, Some("pkexec"), now(), preferred.as_deref())
                    .map_err(|e| e.to_string())?;
            cat.record_health(id, report, &raw)
                .map_err(|e| e.to_string())
        },
        move |result| {
            match result {
                Ok(r) if r.verdict == Verdict::Unknown => {
                    let why = r.reasons.first().cloned().unwrap_or_default();
                    (c.toast)(&format!("No health data: {why}"));
                }
                Ok(r) => (c.toast)(&format!("Health: {}", r.verdict.as_str())),
                Err(e) => (c.toast)(&format!("Health check failed: {e}")),
            }
            refresh_all(&c);
        },
    );
}

fn start_verify(ctx: &Rc<Disks>, ui: ProgressUi, label: String, mount: PathBuf) {
    let c = ctx.clone();
    run_job(
        ctx,
        ui,
        "Verifying… this reads every file on the disk.",
        move |report| {
            let mut cat = Catalog::open_default().map_err(|e| e.to_string())?;
            let Some((id, _)) = cat.disk_by_label(&label).map_err(|e| e.to_string())? else {
                return Err("disk is not in the catalog".into());
            };
            cat.check_mount(id, &detect_identity(&mount))
                .map_err(|e| e.to_string())?;
            cat.verify_disk(id, &mount, |done, total| {
                report(done as f64 / total.max(1) as f64)
            })
            .map_err(|e| e.to_string())
        },
        move |result| {
            match result {
                Ok(r) if r.is_clean() => (c.toast)(&format!("All {} files match", r.ok)),
                Ok(r) => (c.toast)(&format!(
                    "Problems found: {} corrupt, {} missing, {} unreadable",
                    r.corrupt.len(),
                    r.missing.len(),
                    r.unreadable.len()
                )),
                Err(e) => (c.toast)(&format!("Verify failed: {e}")),
            }
            refresh_all(&c);
        },
    );
}

/// What is on the disk, by type, from the last complete sync.
fn contents_group(facts: &DiskFacts) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("What Is on This Disk");
    if facts.types.is_empty() {
        group.set_description(Some("Sync this disk to see what is on it."));
        return group;
    }
    let max = facts
        .types
        .iter()
        .map(|t| t.bytes)
        .max()
        .unwrap_or(1)
        .max(1);
    let total: u64 = facts.types.iter().map(|t| t.bytes).sum::<u64>().max(1);
    for t in &facts.types {
        let row = adw::ActionRow::new();
        row.set_title(t.category.label());
        row.set_subtitle(&format!(
            "{} files · {} · {:.0}%",
            scan_view::group(t.files),
            format_bytes(t.bytes),
            100.0 * t.bytes as f64 / total as f64
        ));
        let bar = gtk::LevelBar::new();
        bar.set_min_value(0.0);
        bar.set_max_value(1.0);
        bar.set_value(t.bytes as f64 / max as f64);
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(140, -1);
        row.add_suffix(&bar);
        group.add(&row);
    }
    group
}

/// State of the disk's shadow: when it was synced and what the last sync saw.
fn encrypted_group(facts: &DiskFacts) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Encrypted Folders");
    group.set_description(Some(
        "Sized but not scanned: their contents are unreadable without the password.",
    ));
    for (path, kind, files, bytes) in &facts.encrypted {
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(path);
        row.set_subtitle(&format!(
            "{kind} · {} files · {}",
            scan_view::group(*files),
            format_bytes(*bytes)
        ));
        row.add_prefix(&gtk::Image::from_icon_name("channel-secure-symbolic"));
        group.add(&row);
    }
    group
}

fn sync_group(facts: &DiskFacts) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Shadow");
    let Some(scan) = &facts.last_scan else {
        group.set_description(Some("Not synced yet."));
        return group;
    };
    if facts.disk.incomplete {
        group.set_description(Some(
            "The last sync did not finish, so the shadow is partial. \
             Sync again to continue where it stopped.",
        ));
    }
    if let Some(t) = facts.disk.last_scanned {
        group.add(&info_row("Last synced", &when(t)));
    }
    let s = &scan.stats;
    if scan.state == winnow_core::RunState::Complete {
        group.add(&info_row(
            "Last change",
            &if s.added + s.modified + s.removed == 0 {
                "Nothing changed".to_string()
            } else {
                format!(
                    "{} new · {} changed · {} removed",
                    scan_view::group(s.added),
                    scan_view::group(s.modified),
                    scan_view::group(s.removed)
                )
            },
        ));
    }
    if scan.read_secs >= 1.0 && scan.avg_bytes_per_sec > 0 {
        group.add(&info_row(
            "Read speed",
            &format!(
                "{}/s on average ({})",
                format_bytes(scan.avg_bytes_per_sec),
                scan_view::duration(scan.read_secs as u64)
            ),
        ));
    }
    if let (Some(free), Some(total)) = (scan.fs_free, scan.fs_total) {
        group.add(&info_row(
            "Space",
            &format!("{} free of {}", format_bytes(free), format_bytes(total)),
        ));
    }
    if scan.io_errors > 0 {
        group.add(&info_row(
            "Read errors",
            &format!(
                "{} from the drive during the last sync. Check its health.",
                scan.io_errors
            ),
        ));
    }
    group
}

fn info_row(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    row.set_subtitle(value);
    row.set_subtitle_selectable(true);
    row.add_css_class("property");
    row
}

fn health_group(
    ctx: &Rc<Disks>,
    detail: &Detail,
    facts: &DiskFacts,
    mount: Option<PathBuf>,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Health");
    // The check sits right here, at the top of the Overview, not in Manage.
    let sandboxed = winnow_core::in_flatpak();
    let button = gtk::Button::with_label("Check Health");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(
        "Reads the drive's SMART data. Asks for your password.",
    ));
    {
        let ui = ProgressUi {
            bar: detail.bar.clone(),
            status: detail.status.clone(),
        };
        let (c, label, uuid) = (
            ctx.clone(),
            facts.disk.label.clone(),
            facts.disk.identity.fs_uuid.clone(),
        );
        button.connect_clicked(move |_| {
            let (c, ui, label) = (c.clone(), ui.clone(), label.clone());
            with_mount(&c.clone(), mount.clone(), uuid.clone(), move |m| {
                start_health(&c, ui, label, m)
            });
        });
    }
    // DECISION: in a Flatpak the drive cannot be opened (no root, no smartctl), so
    // say so instead of offering a button that can only fail.
    if !sandboxed {
        group.set_header_suffix(Some(&button));
    }
    let Some(h) = &facts.health else {
        group.add(&if sandboxed {
            info_row(
                "Health checks are not available here",
                "Reading SMART data needs direct access to the drive, which the Flatpak \
                 sandbox does not allow. Install Winnow from source, or check the drive with \
                 GNOME Disks.",
            )
        } else {
            info_row(
                "No health check yet",
                "Run Check Health while the disk is plugged in.",
            )
        });
        return group;
    };
    let overall = adw::ActionRow::new();
    overall.set_use_markup(false);
    overall.set_title(&format!("Checked {}", when(h.taken)));
    overall.set_subtitle(&if h.reasons.is_empty() {
        "No problems reported".to_string()
    } else {
        h.reasons.join("\n")
    });
    overall.add_suffix(&verdict_badge(Some(h.verdict)));
    group.add(&overall);

    let mut rows: Vec<(&str, String)> = Vec::new();
    if let Some(t) = h.temperature_c {
        rows.push(("Temperature", format!("{t} °C")));
    }
    if let Some(p) = h.power_on_hours {
        rows.push(("Power-on time", format!("{p} hours ({} days)", p / 24)));
    }
    if let Some(n) = h.reallocated_sectors {
        rows.push(("Reallocated sectors", n.to_string()));
    }
    if let Some(n) = h.pending_sectors {
        rows.push(("Pending sectors", n.to_string()));
    }
    if let Some(n) = h.offline_uncorrectable {
        rows.push(("Uncorrectable sectors", n.to_string()));
    }
    if let Some(n) = h.crc_errors {
        rows.push(("Interface CRC errors", n.to_string()));
    }
    if let Some(n) = h.nvme_percent_used {
        rows.push(("Endurance used", format!("{n}%")));
    }
    if let Some(n) = h.nvme_media_errors {
        rows.push(("Media errors", n.to_string()));
    }
    for (title, value) in rows {
        group.add(&info_row(title, &value));
    }
    group
}

fn verify_group(facts: &DiskFacts) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Verification");
    let Some((taken, r)) = &facts.verify else {
        group.add(&info_row(
            "Never verified",
            "Verify re-reads the files to catch corruption that SMART cannot see.",
        ));
        return group;
    };
    let summary = adw::ActionRow::new();
    summary.set_use_markup(false);
    summary.set_title(&format!("Verified {}", when(*taken)));
    let mut parts = vec![format!("{} of {} files match", r.ok, r.checked)];
    if !r.modified.is_empty() {
        parts.push(format!(
            "{} edited since the last sync (resync to update)",
            r.modified.len()
        ));
    }
    summary.set_subtitle(&parts.join(" · "));
    let badge = gtk::Label::new(Some(if r.is_clean() { "Clean" } else { "Problems" }));
    badge.add_css_class("caption-heading");
    badge.add_css_class(if r.is_clean() { "success" } else { "error" });
    badge.set_valign(gtk::Align::Center);
    summary.add_suffix(&badge);
    group.add(&summary);

    let sections: [(&str, &Vec<String>); 3] = [
        ("Contents changed silently (corrupt)", &r.corrupt),
        ("Missing from the disk", &r.missing),
        ("Could not be read (I/O error)", &r.unreadable),
    ];
    for (title, paths) in sections {
        if paths.is_empty() {
            continue;
        }
        let row = adw::ExpanderRow::new();
        row.set_use_markup(false);
        row.set_title(&format!("{title}: {}", paths.len()));
        for p in paths.iter().take(MAX_LISTED) {
            let item = adw::ActionRow::new();
            item.set_use_markup(false);
            item.set_title(p);
            item.set_title_selectable(true);
            row.add_row(&item);
        }
        if paths.len() > MAX_LISTED {
            let more = adw::ActionRow::new();
            more.set_title(&format!("and {} more", paths.len() - MAX_LISTED));
            row.add_row(&more);
        }
        group.add(&row);
    }
    group
}

/// Rename the entry, or take it off the list (its records are kept).
fn entry_group(ctx: &Rc<Disks>, facts: &DiskFacts) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("This Entry");
    let (id, label) = (facts.disk.id, facts.disk.label.clone());

    let (c, l) = (ctx.clone(), label.clone());
    group.add(&action_row("Name", &label, "Rename…", move || {
        rename_disk_dialog(&c, id, l.clone())
    }));

    let names: Vec<&str> = MediaKind::ALL.iter().map(|k| k.label()).collect();
    let type_row = adw::ComboRow::new();
    type_row.set_title("Type");
    type_row.set_subtitle("Detected when the disk was added. Change it if it is wrong.");
    type_row.set_model(Some(&gtk::StringList::new(&names)));
    let current = facts.disk.identity.kind();
    type_row.set_selected(
        MediaKind::ALL
            .iter()
            .position(|k| *k == current)
            .unwrap_or(0) as u32,
    );
    let c = ctx.clone();
    type_row.connect_selected_notify(move |row| {
        let Some(kind) = MediaKind::ALL.get(row.selected() as usize).copied() else {
            return;
        };
        if kind == current {
            return;
        }
        match Catalog::open_default().and_then(|cat| cat.set_disk_media(id, kind)) {
            Ok(()) => refresh_all(&c),
            Err(e) => (c.toast)(&format!("Could not change the type: {e}")),
        }
    });
    group.add(&type_row);

    let (c, l) = (ctx.clone(), label);
    let row = action_row_styled(
        "Remove From List",
        "Takes it out of the list and out of searches. What was recorded is kept, so adding \
         the disk again only reads what changed. Nothing on the disk itself is touched.",
        "Remove…",
        true,
        move || remove_disk_dialog(&c, id, l.clone()),
    );
    group.add(&row);
    group
}

fn rename_disk_dialog(ctx: &Rc<Disks>, id: winnow_core::DiskId, current: String) {
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let dialog = adw::AlertDialog::new(
            Some("Rename"),
            Some("Use a name you will recognise on the shelf, such as the sticker on the drive."),
        );
        let entry = gtk::Entry::new();
        entry.set_text(&current);
        entry.set_activates_default(true);
        entry.update_property(&[gtk::accessible::Property::Label("New name")]);
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
        dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rename"));
        dialog.set_close_response("cancel");
        if dialog.choose_future(Some(&ctx.parent)).await != "rename" {
            return;
        }
        let new = entry.text().trim().to_string();
        if new == current {
            return;
        }
        match Catalog::open_default().and_then(|c| c.rename_disk(id, &new)) {
            Ok(()) => {
                (ctx.toast)("Renamed");
                // The open page is keyed by the old name: go back to the list.
                ctx.nav.pop();
                refresh_all(&ctx);
            }
            Err(e) => (ctx.toast)(&format!("Could not rename: {e}")),
        }
    });
}

fn remove_disk_dialog(ctx: &Rc<Disks>, id: winnow_core::DiskId, label: String) {
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        let dialog = adw::AlertDialog::new(
            Some(&format!("Remove “{label}”?")),
            Some(
                "It leaves the list and searches. What was recorded about its files is kept, \
                 so adding the disk again only reads what changed. Nothing on the disk itself \
                 is touched.",
            ),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        if dialog.choose_future(Some(&ctx.parent)).await != "remove" {
            return;
        }
        match Catalog::open_default().and_then(|c| c.remove_disk(id)) {
            Ok(()) => {
                (ctx.toast)("Removed. Restore it from Removed Disks.");
                ctx.nav.pop();
                refresh_all(&ctx);
            }
            Err(e) => (ctx.toast)(&format!("Could not remove: {e}")),
        }
    });
}

fn drive_group(disk: &DiskSummary) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Disk");
    group.add(&info_row(
        "Contents",
        &format!(
            "{} files · {}",
            scan_view::group(disk.file_count),
            format_bytes(disk.total_bytes)
        ),
    ));
    if let Some(t) = disk.last_scanned {
        group.add(&info_row("Last scanned", &when(t)));
    }
    let id = &disk.identity;
    let optional = [
        ("Model", id.model.clone()),
        ("Serial number", id.drive_serial.clone()),
        ("Filesystem", id.fs_type.clone()),
        ("Filesystem UUID", id.fs_uuid.clone()),
        ("Capacity", id.size_bytes.map(format_bytes)),
    ];
    for (title, value) in optional {
        if let Some(v) = value {
            group.add(&info_row(title, &v));
        }
    }
    group
}

#[cfg(test)]
mod row_tests {
    use super::*;

    #[test]
    fn staleness_reads_in_days_then_months() {
        let day = 86_400;
        assert_eq!(ago_from(10 * day, 10 * day), "today");
        assert_eq!(ago_from(10 * day, 9 * day), "yesterday");
        assert_eq!(ago_from(10 * day, 4 * day), "6 days ago");
        assert_eq!(ago_from(200 * day, 20 * day), "6 months ago");
        assert_eq!(ago_from(1000 * day, 0), "2 years ago");
        // A clock that moved back never says "-1 days".
        assert_eq!(ago_from(0, 5 * day), "today");
    }

    #[test]
    fn name_is_the_part_after_the_drive() {
        assert_eq!(
            short_name("Seagate FireCuda HDD (0003) :: Se04.Media01"),
            "Se04.Media01"
        );
        assert_eq!(short_name("Old.Disk"), "Old.Disk");
    }
}
