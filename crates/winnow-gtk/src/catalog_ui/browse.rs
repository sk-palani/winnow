//! Browse a disk's catalogued folders and search inside it, with the disk unplugged.
//!
//! Listings come from the catalog (`Catalog::list_dir`) on a worker thread; big
//! folders load in pages. Searching inside the disk replaces the listing with
//! matches, and picking one jumps to its folder.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::{
    find_mount, Catalog, DirEntry, DirPage, DiskId, DuplicateReport, FileCategory, SearchHit, Sort,
    SortBy, Suggestion,
};

use super::{when, Toast};
use crate::util::format_bytes;

const PAGE: usize = 300;

type CanBackHook = Rc<dyn Fn(bool)>;
/// Starts a rescan of one folder: (folder below the disk root, with the folders below it).
type RescanHook = Rc<dyn Fn(String, bool)>;

/// What the browser is showing. Back steps through the ones visited before.
#[derive(Clone, PartialEq)]
enum View {
    Dir(String),
    Suggest(&'static str, Suggestion),
}

pub(super) struct Browse {
    pub widget: gtk::Box,
    disk: DiskId,
    fs_uuid: Option<String>,
    label: String,
    toast: Toast,
    dir: RefCell<String>,
    /// Files already listed in the current folder.
    shown: Cell<usize>,
    /// Bumped by every load so a slow answer cannot overwrite a newer one.
    generation: Cell<u64>,
    focus: RefCell<Option<String>>,
    crumbs: gtk::Box,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    note: gtk::Label,
    more: gtk::Button,
    open_files: gtk::Button,
    /// Read the folder being shown again, with or without the folders below it.
    rescan: gtk::MenuButton,
    /// Starts that rescan: (folder below the disk root, with subfolders).
    rescan_hook: RefCell<Option<RescanHook>>,
    /// How listings and results are ordered (the Sort menu).
    sort: Cell<Sort>,
    sort_btn: gtk::MenuButton,
    /// The results on show, kept so a new sort order can rearrange them in place.
    last_hits: RefCell<Option<Vec<SearchHit>>>,
    last_found: RefCell<Option<(String, Suggestion, Vec<DirEntry>)>>,
    /// The suggested search being shown, with a way to leave it.
    active: gtk::Box,
    active_label: gtk::Label,
    /// Duplicate groups, shown in place of the plain list.
    groups: gtk::Box,
    loading: gtk::Box,
    spinner: gtk::Spinner,
    view: RefCell<View>,
    history: RefCell<Vec<View>>,
    back: gtk::Button,
    /// Told whether Back has somewhere to go, so the page can leave the mouse
    /// back button and Alt+Left to us until then.
    can_back_hook: RefCell<Option<CanBackHook>>,
    /// PLUGGABLE (elevated): offered when something here could not be read.
    #[cfg(feature = "elevated")]
    admin_btn: gtk::Button,
    #[cfg(feature = "elevated")]
    admin_hook: RefCell<Option<Rc<dyn Fn()>>>,
}

fn warning_icon(tip: &str) -> gtk::Image {
    let image = gtk::Image::from_icon_name("dialog-warning-symbolic");
    image.add_css_class("warning");
    image.set_valign(gtk::Align::Center);
    image.set_tooltip_text(Some(tip));
    image.update_property(&[gtk::accessible::Property::Label(tip)]);
    image
}

/// A button with an icon and a word. An icon alone on a flat button blends into a
/// row; this one reads as a button at a glance. `tip` is the longer explanation.
fn labelled_button(icon: &str, text: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(
        &adw::ButtonContent::builder()
            .icon_name(icon)
            .label(text)
            .build(),
    ));
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(tip));
    button.update_property(&[gtk::accessible::Property::Label(tip)]);
    button
}

/// The icon on a suggestion chip.
fn suggestion_icon(what: Suggestion) -> &'static str {
    match what {
        Suggestion::LargeFiles => "text-x-generic-symbolic",
        Suggestion::LargeFolders => "folder-symbolic",
        // A grid: many small things packed together.
        Suggestion::DenseFolders => "view-grid-symbolic",
        Suggestion::Category(FileCategory::DiskImages) => "media-optical-symbolic",
        Suggestion::Category(FileCategory::Videos) => "video-x-generic-symbolic",
        Suggestion::Category(FileCategory::Photos) => "image-x-generic-symbolic",
        Suggestion::Category(FileCategory::Audio) => "audio-x-generic-symbolic",
        Suggestion::Category(FileCategory::Archives) => "package-x-generic-symbolic",
        Suggestion::Category(FileCategory::Documents) => "x-office-document-symbolic",
        Suggestion::Category(FileCategory::Other) => "text-x-generic-symbolic",
        Suggestion::Duplicates => "edit-copy-symbolic",
        Suggestion::EncryptedFolders => "channel-secure-symbolic",
        Suggestion::EmptyFolders => "edit-clear-all-symbolic",
        Suggestion::Unreadable => "dialog-warning-symbolic",
    }
}

/// A symbolic icon for the kind of file, from its extension. These are themed-icon
/// lookups the toolkit caches, so even a page of 300 rows costs next to nothing.
pub(super) fn file_icon(path: &str) -> &'static str {
    match FileCategory::of(path) {
        FileCategory::Photos => "image-x-generic-symbolic",
        FileCategory::Videos => "video-x-generic-symbolic",
        FileCategory::Audio => "audio-x-generic-symbolic",
        FileCategory::Documents => "x-office-document-symbolic",
        FileCategory::Archives => "package-x-generic-symbolic",
        FileCategory::DiskImages => "media-optical-symbolic",
        FileCategory::Other => "text-x-generic-symbolic",
    }
}

/// Ready-made searches offered under the search box.
const SUGGESTIONS: &[(&str, Suggestion)] = &[
    ("Large Files", Suggestion::LargeFiles),
    ("Large Folders", Suggestion::LargeFolders),
    ("Dense Folders", Suggestion::DenseFolders),
    (
        "Disk Images",
        Suggestion::Category(FileCategory::DiskImages),
    ),
    ("Videos", Suggestion::Category(FileCategory::Videos)),
    ("Photos", Suggestion::Category(FileCategory::Photos)),
    ("Archives", Suggestion::Category(FileCategory::Archives)),
    ("Documents", Suggestion::Category(FileCategory::Documents)),
    ("Duplicates", Suggestion::Duplicates),
    ("Encrypted Folders", Suggestion::EncryptedFolders),
    ("Empty Folders", Suggestion::EmptyFolders),
    ("Unreadable", Suggestion::Unreadable),
];

/// The orders in the Sort menu: label and action id.
const SORT_ORDERS: [(&str, &str); 6] = [
    ("A–Z", "az"),
    ("Z–A", "za"),
    ("Last Modified", "new"),
    ("First Modified", "old"),
    ("Largest First", "big"),
    ("Smallest First", "small"),
];

fn sort_of(id: &str) -> Sort {
    let (by, descending) = match id {
        "za" => (SortBy::Name, true),
        "new" => (SortBy::Modified, true),
        "old" => (SortBy::Modified, false),
        "big" => (SortBy::Size, true),
        "small" => (SortBy::Size, false),
        _ => (SortBy::Name, false),
    };
    Sort { by, descending }
}

impl Browse {
    pub(super) fn new(
        disk: DiskId,
        label: &str,
        fs_uuid: Option<String>,
        toast: Toast,
    ) -> Rc<Self> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 10);
        widget.set_margin_top(14);
        widget.set_margin_bottom(14);
        widget.set_margin_start(24);
        widget.set_margin_end(24);

        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        crumbs.set_hexpand(true);
        let crumb_scroll = gtk::ScrolledWindow::new();
        crumb_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
        crumb_scroll.set_hexpand(true);
        crumb_scroll.set_child(Some(&crumbs));
        let open_files = labelled_button(
            "folder-open-symbolic",
            "Open in Files",
            "Open this folder in Files (disk must be plugged in)",
        );
        let rescan = gtk::MenuButton::new();
        rescan.set_icon_name("view-refresh-symbolic");
        rescan.set_valign(gtk::Align::Center);
        rescan.set_tooltip_text(Some(
            "Read this folder on the disk again, without syncing the whole disk (disk must be plugged in)",
        ));
        rescan.update_property(&[gtk::accessible::Property::Label("Rescan this folder")]);
        let rescan_menu = gio::Menu::new();
        rescan_menu.append(
            Some("This Folder and Everything Below"),
            Some("rescan.deep"),
        );
        rescan_menu.append(Some("This Folder Only"), Some("rescan.here"));
        rescan.set_menu_model(Some(&rescan_menu));
        let sort_btn = gtk::MenuButton::new();
        sort_btn.set_icon_name("view-sort-descending-symbolic");
        sort_btn.set_valign(gtk::Align::Center);
        sort_btn.set_tooltip_text(Some("Change the order of the list"));
        sort_btn.update_property(&[gtk::accessible::Property::Label("Sort the list")]);
        // One list of orders, as the file manager has it.
        let sort_menu = gio::Menu::new();
        for (label, id) in SORT_ORDERS {
            sort_menu.append(Some(label), Some(&format!("sort.order::{id}")));
        }
        sort_btn.set_menu_model(Some(&sort_menu));
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("flat");
        back.set_tooltip_text(Some("Back (Alt+Left)"));
        back.update_property(&[gtk::accessible::Property::Label("Back")]);
        back.set_sensitive(false);
        // The path gets a line to itself, so a long one is never squeezed by the
        // buttons; they sit on the line below, at the right.
        let path_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        path_row.append(&back);
        path_row.append(&crumb_scroll);
        let top = gtk::Box::new(gtk::Orientation::Vertical, 6);
        top.append(&path_row);

        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search this disk (words, * and ? work)"));
        search.update_property(&[gtk::accessible::Property::Label("Search this disk")]);

        let chips = gtk::FlowBox::new();
        chips.set_selection_mode(gtk::SelectionMode::None);
        chips.set_homogeneous(false);
        chips.set_column_spacing(6);
        chips.set_row_spacing(6);
        chips.set_max_children_per_line(20);
        let active = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let active_label = gtk::Label::new(None);
        active_label.add_css_class("heading");
        active_label.set_xalign(0.0);
        active_label.set_hexpand(true);
        let clear = gtk::Button::with_label("Clear");
        clear.add_css_class("flat");
        active.append(&active_label);
        active.append(&clear);
        active.set_visible(false);

        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let note = gtk::Label::new(None);
        note.add_css_class("dim-label");
        note.set_wrap(true);
        note.set_xalign(0.0);
        let more = gtk::Button::with_label("Show More");
        more.set_halign(gtk::Align::Center);
        more.set_visible(false);

        let groups = gtk::Box::new(gtk::Orientation::Vertical, 18);
        groups.set_visible(false);
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(32, 32);
        let loading = gtk::Box::new(gtk::Orientation::Vertical, 10);
        loading.set_margin_top(48);
        loading.set_halign(gtk::Align::Center);
        loading.append(&spinner);
        let loading_text = gtk::Label::new(Some("Loading…"));
        loading_text.add_css_class("dim-label");
        loading.append(&loading_text);
        loading.set_visible(false);
        let inner = gtk::Box::new(gtk::Orientation::Vertical, 10);
        inner.append(&loading);
        inner.append(&list);
        inner.append(&groups);
        inner.append(&note);
        #[cfg(feature = "elevated")]
        let admin_btn = {
            let b = gtk::Button::with_label("Read with Administrator Access…");
            b.set_halign(gtk::Align::Start);
            b.set_visible(false);
            b.set_tooltip_text(Some(
                "Asks for your password, then re-reads this disk with permission to open \
                 folders you cannot. Nothing on the disk is changed.",
            ));
            inner.append(&b);
            b
        };
        inner.append(&more);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&inner));

        // The search box and the tools share a line, as in the file manager.
        let search_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        search.set_hexpand(true);
        search_row.append(&search);
        search_row.append(&sort_btn);
        search_row.append(&rescan);
        search_row.append(&open_files);

        widget.append(&top);
        widget.append(&search_row);
        widget.append(&chips);
        widget.append(&active);
        widget.append(&scroll);

        let b = Rc::new(Browse {
            widget,
            disk,
            fs_uuid,
            label: label.to_string(),
            toast,
            dir: RefCell::new(String::new()),
            shown: Cell::new(0),
            generation: Cell::new(0),
            focus: RefCell::new(None),
            crumbs,
            search,
            list,
            note,
            more,
            open_files,
            rescan,
            rescan_hook: RefCell::new(None),
            sort: Cell::new(Sort::default()),
            sort_btn,
            last_hits: RefCell::new(None),
            last_found: RefCell::new(None),
            active,
            active_label,
            groups,
            loading,
            spinner,
            view: RefCell::new(View::Dir(String::new())),
            history: RefCell::new(Vec::new()),
            back,
            can_back_hook: RefCell::new(None),
            #[cfg(feature = "elevated")]
            admin_btn,
            #[cfg(feature = "elevated")]
            admin_hook: RefCell::new(None),
        });

        #[cfg(feature = "elevated")]
        {
            let w = b.clone();
            b.admin_btn.connect_clicked(move |_| {
                if let Some(hook) = w.admin_hook.borrow().clone() {
                    hook();
                }
            });
        }

        // The Rescan button works on the folder being shown.
        let actions = gio::SimpleActionGroup::new();
        for (name, recursive) in [("deep", true), ("here", false)] {
            let a = gio::SimpleAction::new(name, None);
            let w = b.clone();
            a.connect_activate(move |_, _| {
                let dir = w.dir.borrow().clone();
                w.rescan_folder(&dir, recursive);
            });
            actions.add_action(&a);
        }
        b.rescan.insert_action_group("rescan", Some(&actions));

        // The Sort menu: one radio list.
        let sort_actions = gio::SimpleActionGroup::new();
        let order = gio::SimpleAction::new_stateful(
            "order",
            Some(glib::VariantTy::STRING),
            &"az".to_variant(),
        );
        {
            let (w, a) = (b.clone(), order.clone());
            order.connect_activate(move |_, v| {
                let Some(v) = v.and_then(|v| v.str().map(str::to_string)) else {
                    return;
                };
                a.set_state(&v.to_variant());
                w.set_sort(sort_of(&v));
            });
        }
        sort_actions.add_action(&order);
        b.sort_btn.insert_action_group("sort", Some(&sort_actions));

        let w = b.clone();
        b.back.connect_clicked(move |_| w.go_back());
        // Mouse back button (8) and Alt+Left step back inside the browser while it
        // has history; otherwise they fall through and leave the disk page.
        let click = gtk::GestureClick::new();
        click.set_button(8);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = b.clone();
        click.connect_pressed(move |g, _, _, _| {
            if w.can_back() {
                g.set_state(gtk::EventSequenceState::Claimed);
                w.go_back();
            }
        });
        b.widget.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = b.clone();
        keys.connect_key_pressed(move |_, key, _, mods| {
            if key == gtk::gdk::Key::Left
                && mods.contains(gtk::gdk::ModifierType::ALT_MASK)
                && w.can_back()
            {
                w.go_back();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        b.widget.add_controller(keys);

        for (name, what) in SUGGESTIONS {
            let chip = gtk::Button::new();
            chip.set_child(Some(
                &adw::ButtonContent::builder()
                    .icon_name(suggestion_icon(*what))
                    .label(*name)
                    .build(),
            ));
            chip.add_css_class("pill");
            chip.add_css_class("caption");
            chip.set_tooltip_text(Some(match what {
                Suggestion::LargeFiles => "The biggest files on this disk",
                Suggestion::LargeFolders => "The folders holding the most data",
                Suggestion::DenseFolders => {
                    "Folders with a great many files directly inside. Preferences sets how many"
                }
                Suggestion::Category(_) => "Files of this type, biggest first",
                Suggestion::Duplicates => "Files that have an identical copy on this disk",
                Suggestion::EmptyFolders => "Folders with no files in them",
                Suggestion::Unreadable => "Folders and files the last scan was not allowed to read",
                Suggestion::EncryptedFolders => {
                    "Encrypted vaults: sized, but their contents are not scanned"
                }
            }));
            let (w, what, name) = (b.clone(), *what, *name);
            chip.connect_clicked(move |_| w.run_suggestion(name, what));
            chips.append(&chip);
        }
        let w = b.clone();
        clear.connect_clicked(move |_| {
            let dir = w.dir.borrow().clone();
            w.navigate(View::Dir(dir), None);
        });

        let w = b.clone();
        b.search.connect_search_changed(move |e| {
            let q = e.text().trim().to_string();
            if q.is_empty() {
                let view = w.view.borrow().clone();
                w.apply(view, None);
            } else {
                w.active.set_visible(false);
                w.run_search(q);
            }
            w.update_back();
        });
        let w = b.clone();
        b.more.connect_clicked(move |_| w.load_dir(true));
        let w = b.clone();
        b.open_files.connect_clicked(move |_| w.open_in_files());
        b.load_dir(false);
        b
    }

    /// Go to a folder (and, if given, bring one file in it into view).
    pub(super) fn show(self: &Rc<Self>, dir: &str, focus_file: Option<String>) {
        self.navigate(View::Dir(dir.to_string()), focus_file);
    }

    /// Move to a view, remembering the one we leave so Back can return to it.
    fn navigate(self: &Rc<Self>, view: View, focus: Option<String>) {
        {
            let mut history = self.history.borrow_mut();
            let mut current = self.view.borrow_mut();
            if *current != view {
                history.push(current.clone());
                if history.len() > 50 {
                    history.remove(0);
                }
                *current = view.clone();
            }
        }
        self.apply(view, focus);
    }

    fn apply(self: &Rc<Self>, view: View, focus: Option<String>) {
        *self.focus.borrow_mut() = focus;
        // Rescan works on a folder: not while a suggested search is on show.
        self.rescan.set_visible(matches!(view, View::Dir(_)));
        match view {
            View::Dir(dir) => {
                self.search.set_text("");
                self.active.set_visible(false);
                let place = match dir.rsplit('/').next() {
                    Some(name) if !name.is_empty() => {
                        format!("Search in {name} (words, * and ? work)")
                    }
                    _ => "Search this disk (words, * and ? work)".to_string(),
                };
                self.search.set_placeholder_text(Some(&place));
                *self.dir.borrow_mut() = dir;
                self.load_dir(false);
            }
            View::Suggest(name, what) => self.start_suggestion(name, what),
        }
        self.update_back();
    }

    fn can_back(&self) -> bool {
        !self.history.borrow().is_empty() || !self.search.text().trim().is_empty()
    }

    fn update_back(&self) {
        let can = self.can_back();
        self.back.set_sensitive(can);
        if let Some(hook) = self.can_back_hook.borrow().as_ref() {
            hook(can);
        }
    }

    /// PLUGGABLE (elevated): what the "Read with Administrator Access" button does.
    #[cfg(feature = "elevated")]
    pub(super) fn set_admin_hook(&self, hook: Rc<dyn Fn()>) {
        *self.admin_hook.borrow_mut() = Some(hook);
    }

    /// Say what the Rescan button and the folder menus do: start a rescan of one folder.
    pub(super) fn set_rescan_hook(&self, hook: RescanHook) {
        *self.rescan_hook.borrow_mut() = Some(hook);
    }

    /// Read `folder` on the disk again (and the folders below it when `recursive`).
    fn rescan_folder(&self, folder: &str, recursive: bool) {
        match self.rescan_hook.borrow().clone() {
            Some(hook) => hook(folder.to_string(), recursive),
            None => (self.toast)("Rescan is not available here"),
        }
    }

    /// Show or hide the administrator-access button.
    fn offer_admin(&self, on: bool) {
        #[cfg(feature = "elevated")]
        self.admin_btn
            .set_visible(on && crate::elevated::available());
        #[cfg(not(feature = "elevated"))]
        let _ = on;
    }

    /// Register what to tell when Back becomes (un)available, and tell it now.
    pub(super) fn set_can_back_hook(&self, hook: CanBackHook) {
        hook(self.can_back());
        *self.can_back_hook.borrow_mut() = Some(hook);
    }

    fn go_back(self: &Rc<Self>) {
        if !self.search.text().trim().is_empty() {
            // Leave the search first: back to the view it was started from.
            let view = self.view.borrow().clone();
            self.search.set_text("");
            self.apply(view, None);
            return;
        }
        let previous = self.history.borrow_mut().pop();
        if let Some(view) = previous {
            *self.view.borrow_mut() = view.clone();
            self.apply(view, None);
        }
    }

    /// Re-read the current folder, e.g. after a sync.
    /// Draw the current view again from the catalog, e.g. after a sync finished.
    /// A search being typed is left alone.
    pub(super) fn reload(self: &Rc<Self>) {
        if !self.search.text().trim().is_empty() {
            return;
        }
        let view = self.view.borrow().clone();
        match view {
            View::Dir(_) => self.load_dir(false),
            View::Suggest(name, what) => self.start_suggestion(name, what),
        }
    }

    /// Show the spinner while a query runs; the old rows go so stale results never
    /// sit under a new heading.
    fn begin_load(&self, clear_rows: bool) {
        if clear_rows {
            self.clear();
            self.list.set_visible(false);
            self.note.set_visible(false);
            self.more.set_visible(false);
        }
        self.loading.set_visible(true);
        self.spinner.start();
    }

    fn end_load(&self) {
        self.spinner.stop();
        self.loading.set_visible(false);
        self.list.set_visible(true);
    }

    fn load_dir(self: &Rc<Self>, append: bool) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.begin_load(!append);
        let dir = self.dir.borrow().clone();
        let offset = if append { self.shown.get() } else { 0 };
        self.draw_crumbs(&dir);
        let (disk, this) = (self.disk, self.clone());
        let (tx, rx) = async_channel::bounded::<Result<DirPage, String>>(1);
        let d = dir.clone();
        let sort = self.sort.get();
        gio::spawn_blocking(move || {
            let page = Catalog::open_default()
                .and_then(|c| c.list_dir_sorted(disk, &d, offset, PAGE, sort))
                .map_err(|e| e.to_string());
            let _ = tx.send_blocking(page);
        });
        glib::spawn_future_local(async move {
            let Ok(result) = rx.recv().await else { return };
            if this.generation.get() != generation {
                return;
            }
            this.end_load();
            match result {
                Ok(page) => this.fill_dir(page, append),
                Err(e) => (this.toast)(&format!("Could not read the folder: {e}")),
            }
        });
    }

    /// Apply a new order: a folder is read again in that order; results already on
    /// show are rearranged where they are.
    fn set_sort(self: &Rc<Self>, sort: Sort) {
        self.sort.set(sort);
        let name = |p: &str| p.rsplit('/').next().unwrap_or(p).to_lowercase();
        let hits = self.last_hits.borrow().clone();
        if let Some(mut hits) = hits {
            match sort.by {
                SortBy::Name => hits.sort_by_key(|h| name(&h.path)),
                SortBy::Size => hits.sort_by_key(|h| h.size),
                // Search results carry no date: keep their order.
                SortBy::Modified => return,
            }
            if sort.descending {
                hits.reverse();
            }
            self.fill_hits(&hits);
            return;
        }
        let found = self.last_found.borrow().clone();
        if let Some((title, what, mut found)) = found {
            match sort.by {
                SortBy::Name => found.sort_by_key(|e| e.name.to_lowercase()),
                SortBy::Size => found.sort_by_key(|e| e.size),
                SortBy::Modified => found.sort_by_key(|e| e.mtime_ns),
            }
            if sort.descending {
                found.reverse();
            }
            self.fill_found(&title, what, &found);
            return;
        }
        if self.search.text().is_empty() && matches!(*self.view.borrow(), View::Dir(_)) {
            self.load_dir(false);
        }
    }

    fn fill_dir(self: &Rc<Self>, page: DirPage, append: bool) {
        if !append {
            self.clear();
        }
        let files_in_page = page.entries.iter().filter(|e| !e.is_dir).count();
        self.offer_admin(page.entries.iter().any(|e| e.blocked || e.unreadable > 0));
        let mut focus_row = None;
        let want = self.focus.borrow_mut().take();
        for entry in &page.entries {
            // On "show more" the folders are repeated at the head of the page: skip them.
            if append && entry.is_dir {
                continue;
            }
            let row = self.entry_row(entry);
            self.attach_menu_for(&row, &entry.path, false, entry.is_dir);
            if want.as_deref() == Some(entry.path.as_str()) {
                focus_row = Some(row.clone());
            }
            self.list.append(&row);
        }
        self.shown
            .set(self.shown.get() * usize::from(append) + files_in_page);
        let more = (self.shown.get() as u64) < page.total_files;
        self.more.set_visible(more);
        let empty = page.total_dirs == 0 && page.total_files == 0;
        self.list.set_visible(!empty);
        self.note.set_visible(empty || more);
        self.note.set_text(&if empty {
            "Nothing recorded in this folder.".to_string()
        } else {
            format!(
                "Showing {} of {} files in this folder. Search the disk to find a specific one.",
                super::scan_view::group(self.shown.get() as u64),
                super::scan_view::group(page.total_files)
            )
        });
        if let Some(row) = focus_row {
            row.add_css_class("accent");
            glib::idle_add_local_once(move || {
                row.grab_focus();
            });
        }
    }

    fn entry_row(self: &Rc<Self>, e: &DirEntry) -> adw::ActionRow {
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(&e.name);
        let modified = when(e.mtime_ns / 1_000_000_000);
        if let Some(kind) = &e.encrypted {
            // Sized, but its contents are ciphertext and are never read or listed.
            row.set_subtitle(&format!(
                "Encrypted ({kind}) · {} files · {} · contents not scanned",
                super::scan_view::group(e.files),
                format_bytes(e.size)
            ));
            row.add_prefix(&gtk::Image::from_icon_name("channel-secure-symbolic"));
        } else if let Some(why) = &e.left_out {
            // Skipped on purpose: sized by stat only, never opened.
            row.set_subtitle(&format!(
                "Left out ({why}) · {} files · {} · not scanned",
                super::scan_view::group(e.files),
                format_bytes(e.size)
            ));
            row.add_prefix(&gtk::Image::from_icon_name("action-unavailable-symbolic"));
            row.add_css_class("dim-label");
        } else if e.is_dir && e.blocked {
            // Not empty, just not allowed in: say so instead of "0 files".
            row.set_subtitle("Couldn't be read (permission denied). Nothing inside is recorded.");
            row.add_prefix(&warning_icon(
                "The last scan was not allowed to read this folder",
            ));
        } else if e.is_dir {
            let mut subtitle = format!(
                "{} files · {}",
                super::scan_view::group(e.files),
                format_bytes(e.size)
            );
            if e.unreadable > 0 {
                subtitle.push_str(&format!(
                    " · {} item{} couldn't be read",
                    e.unreadable,
                    if e.unreadable == 1 { "" } else { "s" }
                ));
                row.add_suffix(&warning_icon(
                    "Some items inside were not readable, so the totals are incomplete",
                ));
            }
            row.set_subtitle(&subtitle);
            row.add_prefix(&gtk::Image::from_icon_name("folder-symbolic"));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            row.set_activatable(true);
            let (w, path) = (self.clone(), e.path.clone());
            row.connect_activated(move |_| w.show(&path, None));
        } else {
            row.set_subtitle(&format!("{} · {}", format_bytes(e.size), modified));
            row.add_prefix(&gtk::Image::from_icon_name(file_icon(&e.path)));
        }
        row
    }

    fn run_search(self: &Rc<Self>, query: String) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.begin_load(true);
        let here = self.dir.borrow().clone();
        self.draw_crumbs(&here);
        let (disk, this) = (self.disk, self.clone());
        // Inside a folder the search stays inside it; at the top it covers the disk.
        let folder = self.dir.borrow().clone();
        let (tx, rx) = async_channel::bounded::<Result<Vec<SearchHit>, String>>(1);
        gio::spawn_blocking(move || {
            let hits = Catalog::open_default()
                .and_then(|c| c.search_under(disk, &folder, &query, 300))
                .map_err(|e| e.to_string());
            let _ = tx.send_blocking(hits);
        });
        glib::spawn_future_local(async move {
            let Ok(result) = rx.recv().await else { return };
            if this.generation.get() != generation {
                return;
            }
            this.end_load();
            match result {
                Ok(hits) => this.fill_hits(&hits),
                Err(e) => (this.toast)(&format!("Search failed: {e}")),
            }
        });
    }

    fn run_suggestion(self: &Rc<Self>, name: &'static str, what: Suggestion) {
        self.navigate(View::Suggest(name, what), None);
    }

    fn start_suggestion(self: &Rc<Self>, name: &'static str, what: Suggestion) {
        self.search.set_text("");
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.begin_load(true);
        let here = self.dir.borrow().clone();
        self.draw_crumbs(&here);
        // The chips work on the folder you are in, not the whole disk.
        let folder = self.dir.borrow().clone();
        match folder.rsplit('/').next().filter(|n| !n.is_empty()) {
            Some(n) => self.active_label.set_text(&format!("{name} in {n}")),
            None => self.active_label.set_text(name),
        }
        self.active.set_visible(true);
        let (disk, this) = (self.disk, self.clone());
        if what == Suggestion::Duplicates {
            self.clear();
            let (tx, rx) = async_channel::bounded::<Result<DuplicateReport, String>>(1);
            gio::spawn_blocking(move || {
                let found = Catalog::open_default()
                    .and_then(|c| c.duplicate_groups_in(disk, &folder, 200))
                    .map_err(|e| e.to_string());
                let _ = tx.send_blocking(found);
            });
            glib::spawn_future_local(async move {
                let Ok(result) = rx.recv().await else { return };
                if this.generation.get() != generation {
                    return;
                }
                this.end_load();
                match result {
                    Ok(report) => this.fill_duplicates(&report),
                    Err(e) => (this.toast)(&format!("Search failed: {e}")),
                }
            });
            return;
        }
        let (tx, rx) = async_channel::bounded::<Result<Vec<DirEntry>, String>>(1);
        // What counts as dense is the user's to set (Preferences).
        let dense_from = crate::preferences_ui::load().dense_folder_files;
        gio::spawn_blocking(move || {
            let found = Catalog::open_default()
                .and_then(|c| match what {
                    Suggestion::DenseFolders => c.dense_folders_in(disk, &folder, dense_from, 300),
                    _ => c.suggested_in(disk, &folder, what, 300),
                })
                .map_err(|e| e.to_string());
            let _ = tx.send_blocking(found);
        });
        glib::spawn_future_local(async move {
            let Ok(result) = rx.recv().await else { return };
            if this.generation.get() != generation {
                return;
            }
            this.end_load();
            match result {
                Ok(found) => this.fill_found(name, what, &found),
                Err(e) => (this.toast)(&format!("Search failed: {e}")),
            }
        });
    }

    /// One card per set of identical files: what it would free, then every place it lives.
    fn fill_duplicates(self: &Rc<Self>, report: &DuplicateReport) {
        self.clear();
        self.more.set_visible(false);
        self.list.set_visible(false);
        self.groups.set_visible(true);
        for g in &report.groups {
            let group = adw::PreferencesGroup::new();
            let name = g.paths[0].rsplit('/').next().unwrap_or(&g.paths[0]);
            group.set_title(&glib::markup_escape_text(name));
            group.set_description(Some(&format!(
                "{} copies · {} each · {} freed by keeping one{}",
                g.paths.len(),
                format_bytes(g.size),
                format_bytes(g.wasted()),
                if g.probable { " · probable match" } else { "" }
            )));
            for path in &g.paths {
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                let (parent, file) = path.rsplit_once('/').unwrap_or(("", path));
                row.set_title(if parent.is_empty() {
                    "Top of disk"
                } else {
                    parent
                });
                row.set_title_lines(2);
                if file != name {
                    // Same contents under another name.
                    row.set_subtitle(file);
                }
                row.add_prefix(&gtk::Image::from_icon_name("folder-symbolic"));
                let go =
                    labelled_button("folder-open-symbolic", "Show Folder", "Show in its folder");
                row.add_suffix(&go);
                row.set_activatable_widget(Some(&go));
                self.attach_menu(&row, path, true);
                let (w, path) = (self.clone(), path.clone());
                go.connect_clicked(move |_| {
                    let dir = path.rsplit_once('/').map_or("", |p| p.0).to_string();
                    w.show(&dir, Some(path.clone()));
                });
                group.add(&row);
            }
            self.groups.append(&group);
        }
        self.note.set_visible(true);
        self.note.set_text(&if report.groups.is_empty() {
            "No identical files found on this disk.".to_string()
        } else {
            let shown = if report.total_groups as usize > report.groups.len() {
                format!(
                    " Showing the {} that would free the most.",
                    report.groups.len()
                )
            } else {
                String::new()
            };
            format!(
                "{} sets of identical files; keeping one copy of each would free {}.{shown} \
                 Files scanned in Fast mode are probable matches, not proven ones.",
                report.total_groups,
                format_bytes(report.total_wasted),
            )
        });
    }

    fn fill_found(self: &Rc<Self>, name: &str, what: Suggestion, found: &[DirEntry]) {
        self.clear();
        *self.last_found.borrow_mut() = Some((name.to_string(), what, found.to_vec()));
        self.more.set_visible(false);
        for e in found {
            let parent = e.path.rsplit_once('/').map_or("", |p| p.0).to_string();
            let row = adw::ActionRow::new();
            row.set_use_markup(false);
            row.set_title(&e.name);
            let place = if parent.is_empty() {
                "Top of disk".to_string()
            } else {
                parent.clone()
            };
            let detail = if e.blocked {
                "Couldn't be read (permission denied or an I/O error)".to_string()
            } else if e.is_dir {
                format!(
                    "{} files{} · {}",
                    super::scan_view::group(e.files),
                    // Counted in this folder alone, not everything below it.
                    if what == Suggestion::DenseFolders {
                        " in this folder"
                    } else {
                        ""
                    },
                    format_bytes(e.size)
                )
            } else {
                format_bytes(e.size)
            };
            let tool = e
                .encrypted
                .as_deref()
                .map(|t| format!("{t} vault · "))
                .unwrap_or_default();
            row.set_subtitle(&format!("{tool}{detail} · {place}"));
            row.set_subtitle_lines(0);
            row.add_prefix(&gtk::Image::from_icon_name(if e.encrypted.is_some() {
                "channel-secure-symbolic"
            } else if e.is_dir {
                "folder-symbolic"
            } else {
                file_icon(&e.path)
            }));
            if let Some(tool) = &e.encrypted {
                super::vault_ui::add_controls(
                    &row,
                    self.fs_uuid.clone(),
                    &self.label,
                    &e.path,
                    tool,
                    self.toast.clone(),
                );
            }
            // Folders open; files jump to the folder that holds them.
            if e.encrypted.is_none() {
                let go = if e.is_dir {
                    labelled_button("folder-open-symbolic", "Open", "Open folder")
                } else {
                    labelled_button("folder-open-symbolic", "Show Folder", "Show in its folder")
                };
                row.add_suffix(&go);
                row.set_activatable_widget(Some(&go));
                let (w, path, is_dir) = (self.clone(), e.path.clone(), e.is_dir);
                go.connect_clicked(move |_| {
                    if is_dir {
                        w.show(&path, None);
                    } else {
                        w.show(
                            path.rsplit_once('/').map_or("", |p| p.0),
                            Some(path.clone()),
                        );
                    }
                });
            }
            self.attach_menu_for(&row, &e.path, true, e.is_dir);
            self.list.append(&row);
        }
        self.list.set_visible(!found.is_empty());
        self.offer_admin(matches!(what, Suggestion::Unreadable) && !found.is_empty());
        self.note.set_visible(true);
        self.note.set_text(&if found.is_empty() {
            match self
                .dir
                .borrow()
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())
            {
                Some(folder) => format!("Nothing in {folder} matches “{name}”."),
                None => format!("Nothing on this disk matches “{name}”."),
            }
        } else if matches!(what, Suggestion::Unreadable) {
            format!(
                "{} item{} the last scan could not read. Nothing inside them is recorded. \
                 Fix the permissions (or scan as a user who can read them) and Resync.",
                found.len(),
                if found.len() == 1 { "" } else { "s" }
            )
        } else if matches!(what, Suggestion::Duplicates) {
            format!(
                "{} files with an identical copy on this disk, biggest first. \
                 Files scanned in Fast mode are probable matches, not proven ones.",
                found.len()
            )
        } else if found.len() >= 300 {
            "Showing the first 300.".to_string()
        } else {
            format!("{} found.", found.len())
        });
    }

    fn fill_hits(self: &Rc<Self>, hits: &[SearchHit]) {
        self.clear();
        *self.last_hits.borrow_mut() = Some(hits.to_vec());
        self.more.set_visible(false);
        for hit in hits {
            let (dir, name) = match hit.path.rsplit_once('/') {
                Some((d, n)) => (d.to_string(), n.to_string()),
                None => (String::new(), hit.path.clone()),
            };
            let row = adw::ActionRow::new();
            row.set_use_markup(false);
            row.set_title(&name);
            row.set_subtitle(&format!(
                "{} · {}",
                if dir.is_empty() { "Top of disk" } else { &dir },
                format_bytes(hit.size)
            ));
            row.set_subtitle_lines(0);
            row.add_prefix(&gtk::Image::from_icon_name(file_icon(&hit.path)));
            let go = labelled_button("folder-open-symbolic", "Show Folder", "Show in its folder");
            row.add_suffix(&go);
            row.set_activatable_widget(Some(&go));
            let (w, path) = (self.clone(), hit.path.clone());
            go.connect_clicked(move |_| {
                w.show(
                    path.rsplit_once('/').map_or("", |p| p.0),
                    Some(path.clone()),
                )
            });
            self.attach_menu(&row, &hit.path, true);
            self.list.append(&row);
        }
        self.list.set_visible(!hits.is_empty());
        self.note.set_visible(true);
        self.note.set_text(&if hits.is_empty() {
            "No files on this disk match.".to_string()
        } else if hits.len() >= 300 {
            "Showing the first 300 matches. Type more of the name to narrow it down.".to_string()
        } else {
            format!("{} matches.", hits.len())
        });
    }

    fn clear(&self) {
        *self.last_hits.borrow_mut() = None;
        *self.last_found.borrow_mut() = None;
        self.offer_admin(false);
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        while let Some(child) = self.groups.first_child() {
            self.groups.remove(&child);
        }
        self.groups.set_visible(false);
    }

    fn draw_crumbs(self: &Rc<Self>, dir: &str) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child);
        }
        let mut parts: Vec<(String, String)> = vec![(self.label_short(), String::new())];
        let mut acc = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            parts.push((part.to_string(), acc.clone()));
        }
        let last = parts.len() - 1;
        for (i, (name, path)) in parts.into_iter().enumerate() {
            if i > 0 {
                let sep = gtk::Label::new(Some("›"));
                sep.add_css_class("dim-label");
                self.crumbs.append(&sep);
            }
            let btn = gtk::Button::with_label(&name);
            btn.add_css_class("flat");
            if i == last {
                btn.add_css_class("heading");
                btn.set_sensitive(false);
            } else {
                let w = self.clone();
                btn.connect_clicked(move |_| w.show(&path, None));
            }
            self.crumbs.append(&btn);
        }
        self.open_files.set_visible(
            self.fs_uuid
                .as_deref()
                .is_some_and(|u| find_mount(u).is_some()),
        );
    }

    /// The disk's name without the drive prefix, which is long and the same everywhere.
    fn label_short(&self) -> String {
        self.label
            .rsplit_once(" :: ")
            .map_or(self.label.clone(), |(_, p)| p.to_string())
    }

    /// Right-click menu for a row: show it in its folder here, open its containing
    /// folder in the file manager (disk plugged in), or copy its path.
    fn attach_menu(self: &Rc<Self>, row: &adw::ActionRow, path: &str, show_here: bool) {
        self.attach_menu_for(row, path, show_here, false);
    }

    /// Like `attach_menu`; a folder row (`is_dir`) can also be rescanned.
    fn attach_menu_for(
        self: &Rc<Self>,
        row: &adw::ActionRow,
        path: &str,
        show_here: bool,
        is_dir: bool,
    ) {
        let menu = gio::Menu::new();
        if show_here {
            menu.append(Some("Show in Its Folder"), Some("row.show"));
        }
        if is_dir {
            menu.append(Some("Rescan Folder and Below"), Some("row.rescan_deep"));
            menu.append(Some("Rescan This Folder Only"), Some("row.rescan_here"));
        }
        menu.append(Some("Open Containing Folder in Files"), Some("row.files"));
        menu.append(Some("Copy Path"), Some("row.copy"));
        let actions = gio::SimpleActionGroup::new();
        let add = |name: &str, f: Box<dyn Fn()>| {
            let a = gio::SimpleAction::new(name, None);
            a.connect_activate(move |_, _| f());
            actions.add_action(&a);
        };
        let parent = path.rsplit_once('/').map_or("", |p| p.0).to_string();
        let (w, p, par) = (self.clone(), path.to_string(), parent);
        add("show", Box::new(move || w.show(&par, Some(p.clone()))));
        let (w, p) = (self.clone(), path.to_string());
        add("files", Box::new(move || w.reveal_in_files(&p)));
        let (r, p) = (row.clone(), path.to_string());
        add("copy", Box::new(move || r.clipboard().set_text(&p)));
        for (name, recursive) in [("rescan_deep", true), ("rescan_here", false)] {
            let (w, p) = (self.clone(), path.to_string());
            add(name, Box::new(move || w.rescan_folder(&p, recursive)));
        }
        row.insert_action_group("row", Some(&actions));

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

    /// Open the folder holding `path` on the real disk, with the item selected when the
    /// file manager supports it. The disk must be plugged in.
    fn reveal_in_files(self: &Rc<Self>, path: &str) {
        reveal_in_files(self.fs_uuid.clone(), path.to_string(), self.toast.clone());
    }

    fn open_in_files(&self) {
        let Some(uuid) = self.fs_uuid.clone() else {
            return (self.toast)("This disk has no identity to look for");
        };
        let (toast, dir) = (self.toast.clone(), self.dir.borrow().clone());
        glib::spawn_future_local(async move {
            let mount = match super::mounted_path(uuid).await {
                Ok(m) => m,
                Err(e) => return toast(&e),
            };
            let uri = gio::File::for_path(mount.join(&*dir)).uri();
            if let Err(e) =
                gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
            {
                toast(&format!("Could not open Files: {e}"));
            }
        });
    }
}

/// Open the folder holding `path` on the real disk with `uuid`, with the item
/// selected when the file manager supports it. The disk must be plugged in.
pub(super) fn reveal_in_files(uuid: Option<String>, path: String, toast: super::Toast) {
    let Some(uuid) = uuid else {
        return toast("This entry has no disk to open");
    };
    glib::spawn_future_local(async move {
        let mount = match super::mounted_path(uuid).await {
            Ok(m) => m,
            Err(e) => return toast(&e),
        };
        let full = mount.join(&path);
        if !full.exists() {
            return toast("That item is no longer on the disk. Resync to update");
        }
        let uri = gio::File::for_path(&full).uri();
        // org.freedesktop.FileManager1 selects the item in its folder.
        let selected = async {
            let bus = gio::bus_get_future(gio::BusType::Session).await.ok()?;
            bus.call_future(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1",
                "ShowItems",
                Some(&(vec![uri.to_string()], "").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await
            .ok()
        }
        .await;
        if selected.is_none() {
            let folder = full.parent().unwrap_or(&full);
            let uri = gio::File::for_path(folder).uri();
            if let Err(e) =
                gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
            {
                toast(&format!("Could not open Files: {e}"));
            }
        }
    });
}
