//! The live scan page: what a sync is doing right now, and what it found.
//!
//! One page serves a whole sync. While running it shows the phase, a progress
//! bar (by bytes), speed, time left, the file being read, what is on the disk
//! growing by type, and problems as they happen, with Pause and Stop. When the
//! sync ends the same page turns into a summary of what changed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use winnow_core::{
    CatalogEvent, CatalogScanHandle, CatalogStage, ChangeKind, FileCategory, IssueKind, RunState,
    ScanReport, TypeStat,
};

use crate::util::format_bytes;

/// How many problems the live list keeps.
const MAX_ISSUES: usize = 50;

struct Tile {
    root: gtk::Box,
    value: gtk::Label,
    caption: gtk::Label,
}

fn tile() -> Tile {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 2);
    root.set_hexpand(true);
    root.set_halign(gtk::Align::Fill);
    let value = gtk::Label::new(Some("–"));
    value.add_css_class("title-2");
    value.add_css_class("numeric");
    value.set_xalign(0.0);
    let caption = gtk::Label::new(None);
    caption.add_css_class("caption");
    caption.add_css_class("dim-label");
    caption.set_xalign(0.0);
    root.append(&value);
    root.append(&caption);
    Tile {
        root,
        value,
        caption,
    }
}

struct TypeRow {
    category: FileCategory,
    row: adw::ActionRow,
    bar: gtk::LevelBar,
}

pub(super) struct ScanView {
    pub page: adw::NavigationPage,
    label: String,
    /// 0 every byte, 1 fast (percent from each end), 2 names only (see `Disks::mode`).
    mode: u32,
    heading: gtk::Label,
    subtitle: gtk::Label,
    bar: gtk::ProgressBar,
    tiles: [Tile; 4],
    current: gtk::Label,
    live: gtk::Box,
    summary: gtk::Box,
    types_group: adw::PreferencesGroup,
    type_rows: Vec<TypeRow>,
    issues_group: adw::PreferencesGroup,
    issues: gtk::ListBox,
    issue_count: Cell<usize>,
    pause_btn: gtk::Button,
    stop_btn: gtk::Button,
    /// Bar pulses (unknown total) until the reading phase starts.
    pulsing: Cell<bool>,
    finished: Cell<bool>,
    /// One-line status for the Disks page banner.
    line: RefCell<String>,
    handle: CatalogScanHandle,
}

impl ScanView {
    pub(super) fn new(label: &str, resync: bool, mode: u32, handle: CatalogScanHandle) -> Rc<Self> {
        let heading = gtk::Label::new(Some("Getting ready"));
        heading.add_css_class("title-1");
        heading.set_xalign(0.0);
        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("dim-label");
        subtitle.set_xalign(0.0);
        subtitle.set_wrap(true);

        let bar = gtk::ProgressBar::new();
        bar.set_pulse_step(0.08);

        let tiles = [tile(), tile(), tile(), tile()];
        let tile_row = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        tile_row.set_homogeneous(true);
        for t in &tiles {
            tile_row.append(&t.root);
        }

        let current = gtk::Label::new(None);
        current.add_css_class("dim-label");
        current.add_css_class("monospace");
        current.set_xalign(0.0);
        current.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        current.set_single_line_mode(true);

        let pause_btn = gtk::Button::with_label("Pause");
        pause_btn.set_tooltip_text(Some("Pause reading. Nothing already saved is lost."));
        let stop_btn = gtk::Button::with_label("Stop");
        stop_btn.add_css_class("flat");
        stop_btn.set_tooltip_text(Some(
            "Stop now. What was saved is kept, and the next sync continues from it.",
        ));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.append(&pause_btn);
        buttons.append(&stop_btn);

        // What's on the disk, filling in as the walk goes.
        let types_group = adw::PreferencesGroup::new();
        types_group.set_title("What Is on This Disk");
        types_group.set_visible(false);
        let mut type_rows = Vec::new();
        for category in FileCategory::ALL {
            let row = adw::ActionRow::new();
            row.set_title(category.label());
            row.set_visible(false);
            let bar = gtk::LevelBar::new();
            bar.set_min_value(0.0);
            bar.set_max_value(1.0);
            bar.set_valign(gtk::Align::Center);
            bar.set_size_request(140, -1);
            row.add_suffix(&bar);
            types_group.add(&row);
            type_rows.push(TypeRow { category, row, bar });
        }

        let issues_group = adw::PreferencesGroup::new();
        issues_group.set_title("Problems");
        issues_group.set_description(Some(
            "Files that could not be read are left out and listed here.",
        ));
        issues_group.set_visible(false);
        let issues = gtk::ListBox::new();
        issues.add_css_class("boxed-list");
        issues.set_selection_mode(gtk::SelectionMode::None);
        issues_group.add(&issues);

        let live = gtk::Box::new(gtk::Orientation::Vertical, 14);
        live.append(&bar);
        live.append(&tile_row);
        live.append(&current);
        live.append(&buttons);

        let summary = gtk::Box::new(gtk::Orientation::Vertical, 18);
        summary.set_visible(false);

        let column = gtk::Box::new(gtk::Orientation::Vertical, 18);
        column.set_margin_top(24);
        column.set_margin_bottom(24);
        column.set_margin_start(24);
        column.set_margin_end(24);
        let head = gtk::Box::new(gtk::Orientation::Vertical, 4);
        head.append(&heading);
        head.append(&subtitle);
        column.append(&head);
        column.append(&live);
        column.append(&summary);
        column.append(&types_group);
        column.append(&issues_group);

        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(720);
        clamp.set_child(Some(&column));
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&clamp));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&scroll));
        let page = adw::NavigationPage::builder()
            .child(&toolbar)
            .title(if resync { "Syncing" } else { "Scanning" })
            .tag("scan")
            .build();

        let view = Rc::new(ScanView {
            page,
            label: label.to_string(),
            mode,
            heading,
            subtitle,
            bar,
            tiles,
            current,
            live,
            summary,
            types_group,
            type_rows,
            issues_group,
            issues,
            issue_count: Cell::new(0),
            pause_btn,
            stop_btn,
            pulsing: Cell::new(true),
            finished: Cell::new(false),
            line: RefCell::new(String::from("Getting ready…")),
            handle,
        });

        let v = Rc::downgrade(&view);
        view.pause_btn.connect_clicked(move |b| {
            let Some(v) = v.upgrade() else { return };
            if v.handle.is_paused() {
                v.handle.resume();
                b.set_label("Pause");
            } else {
                v.handle.pause();
                b.set_label("Resume");
            }
        });
        let v = Rc::downgrade(&view);
        view.stop_btn.connect_clicked(move |b| {
            let Some(v) = v.upgrade() else { return };
            v.handle.cancel();
            b.set_sensitive(false);
            v.pause_btn.set_sensitive(false);
            v.heading.set_text("Stopping…");
        });

        // Keep the bar moving while the total is unknown.
        let v = Rc::downgrade(&view);
        glib::timeout_add_local(Duration::from_millis(120), move || {
            let Some(v) = v.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if v.finished.get() {
                return glib::ControlFlow::Break;
            }
            if v.pulsing.get() && !v.handle.is_paused() {
                v.bar.pulse();
            }
            glib::ControlFlow::Continue
        });
        view.heading.set_text(&format!(
            "{} “{label}”",
            if resync { "Syncing" } else { "Scanning" }
        ));
        view
    }

    /// One-line status for the banner on the Disks page.
    pub(super) fn line(&self) -> String {
        self.line.borrow().clone()
    }

    pub(super) fn apply(&self, event: &CatalogEvent) {
        match event {
            CatalogEvent::Stage(stage) => {
                self.pulsing.set(*stage != CatalogStage::Reading);
                let (line, sub) = match stage {
                    CatalogStage::Walking => (
                        "Finding files…",
                        "Looking at every folder. Nothing is read yet, so this is quick.",
                    ),
                    CatalogStage::Planning => (
                        "Comparing with the catalog…",
                        "Working out what is new, changed or already known.",
                    ),
                    CatalogStage::Reading => match self.mode {
                        2 => (
                            "Recording files…",
                            "Only names, sizes and dates are recorded. No file contents are read.",
                        ),
                        1 => (
                            "Reading files…",
                            "Each file is fingerprinted from its first and last 5%; \
                             small files are read whole.",
                        ),
                        _ => (
                            "Reading files…",
                            "Each file is read once to fingerprint its contents.",
                        ),
                    },
                    CatalogStage::Saving => (
                        "Saving…",
                        "Removing files that are gone and adding up folder sizes.",
                    ),
                };
                self.subtitle.set_text(sub);
                *self.line.borrow_mut() = line.to_string();
                if *stage == CatalogStage::Walking {
                    self.set_tiles(
                        ["–", "–", "–", "–"],
                        ["Files found", "Folders", "Size", "Time"],
                    );
                }
            }
            CatalogEvent::Walk(w) => {
                self.tiles[0].value.set_text(&group(w.files));
                self.tiles[1].value.set_text(&group(w.dirs));
                self.tiles[2].value.set_text(&format_bytes(w.bytes));
                self.current.set_text(&w.current);
                self.update_types(&w.types);
                *self.line.borrow_mut() = format!("Finding files… {} so far", group(w.files));
            }
            CatalogEvent::Plan(p) => {
                self.subtitle
                    .set_text(&match (self.mode, p.unchanged == 0 && p.modified == 0) {
                        (2, true) => format!(
                            "{} files ({}) are new to the catalog. Recording their names only.",
                            group(p.files),
                            format_bytes(p.bytes)
                        ),
                        (2, false) => format!(
                            "{} new, {} changed, {} unchanged. Recording {} files; \
                             no contents are read.",
                            group(p.added),
                            group(p.modified),
                            group(p.unchanged),
                            group(p.to_read_files)
                        ),
                        (_, true) => format!(
                            "{} files ({}) are new to the catalog. Reading all of them once.",
                            group(p.files),
                            format_bytes(p.bytes)
                        ),
                        (_, false) => format!(
                            "{} new, {} changed, {} unchanged. Reading {} files ({}).",
                            group(p.added),
                            group(p.modified),
                            group(p.unchanged),
                            group(p.to_read_files),
                            format_bytes(p.to_read_bytes)
                        ),
                    });
                self.set_tiles(
                    ["–", "–", "–", "0s"],
                    [
                        "Speed",
                        "Time left",
                        if self.mode == 2 {
                            "Files recorded"
                        } else {
                            "Files read"
                        },
                        "Elapsed",
                    ],
                );
                if p.to_read_files == 0 {
                    self.pulsing.set(true);
                }
            }
            CatalogEvent::Progress(p) => {
                self.pulsing.set(false);
                let fraction = if p.bytes_total > 0 {
                    p.bytes_done as f64 / p.bytes_total as f64
                } else if p.files_total > 0 {
                    p.files_done as f64 / p.files_total as f64
                } else {
                    1.0
                };
                self.bar.set_fraction(fraction.clamp(0.0, 1.0));
                self.tiles[0].value.set_text(&speed(p.bytes_per_sec));
                self.tiles[1].value.set_text(&match p.eta_secs {
                    Some(s) if !self.handle.is_paused() => duration(s),
                    _ => "–".into(),
                });
                self.tiles[2].value.set_text(&format!(
                    "{} / {}",
                    group(p.files_done),
                    group(p.files_total)
                ));
                self.tiles[3].value.set_text(&duration(p.elapsed_secs));
                self.current.set_text(&p.current);
                *self.line.borrow_mut() = format!(
                    "{:.0}% · {} · {}",
                    fraction * 100.0,
                    speed(p.bytes_per_sec),
                    match p.eta_secs {
                        Some(s) => format!("{} left", duration(s)),
                        None => "estimating…".into(),
                    }
                );
            }
            CatalogEvent::Issue(issue) => self.add_issue(&issue.path, &issue.message, issue.kind),
            CatalogEvent::Finished(_)
            | CatalogEvent::Cancelled(_)
            | CatalogEvent::Interrupted(_) => {}
        }
    }

    fn set_tiles(&self, values: [&str; 4], captions: [&str; 4]) {
        for (i, t) in self.tiles.iter().enumerate() {
            t.value.set_text(values[i]);
            t.caption.set_text(captions[i]);
        }
    }

    fn update_types(&self, types: &[TypeStat]) {
        let total: u64 = types.iter().map(|t| t.bytes).sum::<u64>().max(1);
        let max = types.iter().map(|t| t.bytes).max().unwrap_or(1).max(1);
        self.types_group.set_visible(!types.is_empty());
        for row in &self.type_rows {
            match types.iter().find(|t| t.category == row.category) {
                Some(t) => {
                    row.row.set_visible(true);
                    row.row.set_subtitle(&format!(
                        "{} files · {} · {:.0}%",
                        group(t.files),
                        format_bytes(t.bytes),
                        100.0 * t.bytes as f64 / total as f64
                    ));
                    row.bar.set_value(t.bytes as f64 / max as f64);
                }
                None => row.row.set_visible(false),
            }
        }
    }

    fn add_issue(&self, path: &str, message: &str, kind: IssueKind) {
        let n = self.issue_count.get() + 1;
        self.issue_count.set(n);
        self.issues_group.set_visible(true);
        self.issues_group.set_title(&format!("Problems ({n})"));
        if n > MAX_ISSUES {
            return;
        }
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(path);
        row.set_title_lines(1);
        row.set_subtitle(message);
        row.set_subtitle_lines(2);
        row.add_prefix(&gtk::Image::from_icon_name(match kind {
            IssueKind::IoError => "dialog-error-symbolic",
            _ => "dialog-warning-symbolic",
        }));
        self.issues.append(&row);
    }

    /// Replace the live view with the result. `on_done` runs from the Done button.
    pub(super) fn show_summary(&self, report: &ScanReport, on_done: impl Fn() + 'static) {
        self.finished.set(true);
        self.live.set_visible(false);
        self.summary.set_visible(true);
        self.types_group.set_visible(false);
        if !report.types.is_empty() {
            self.update_types(&report.types);
        }
        let s = &report.stats;

        let (title, sub) = match report.state {
            RunState::Complete => (
                format!("“{}” is up to date", self.label),
                if s.added + s.modified + s.removed == 0 {
                    "No changes since the last sync.".to_string()
                } else {
                    format!(
                        "{} new · {} changed · {} removed",
                        group(s.added),
                        group(s.modified),
                        group(s.removed)
                    )
                },
            ),
            RunState::Cancelled => (
                "Sync stopped".to_string(),
                format!(
                    "{} files were saved. Sync again to continue where it stopped.",
                    group(s.hashed)
                ),
            ),
            RunState::Interrupted => (
                "Sync interrupted".to_string(),
                format!(
                    "{}. What was saved is kept; plug the disk back in and sync again.",
                    report
                        .reason
                        .as_deref()
                        .unwrap_or("The disk stopped responding")
                ),
            ),
        };
        self.heading.set_text(&title);
        self.subtitle.set_text(&sub);

        // Facts.
        let facts = adw::PreferencesGroup::new();
        let fact = |t: &str, v: String| {
            let row = adw::ActionRow::new();
            row.set_title(t);
            row.set_subtitle(&v);
            row.set_subtitle_selectable(true);
            facts.add(&row);
        };
        fact(
            "Files in the shadow",
            format!("{} · {}", group(s.files), format_bytes(s.bytes)),
        );
        if report.read_secs >= 1.0 {
            fact(
                "Read",
                format!(
                    "{} files in {} at {} on average",
                    group(s.hashed),
                    duration(report.read_secs as u64),
                    speed(report.avg_bytes_per_sec)
                ),
            );
        }
        if let (Some(free), Some(total)) = (report.fs_free, report.fs_total) {
            fact(
                "Space",
                format!("{} free of {}", format_bytes(free), format_bytes(total)),
            );
        }
        if report.io_errors > 0 {
            fact(
                "Read errors from the drive",
                format!(
                    "{}. This can mean the drive is failing; copy important files off and check its health.",
                    report.io_errors
                ),
            );
        }
        self.summary.append(&facts);

        // What changed.
        let listed: Vec<_> = report
            .changes
            .iter()
            .filter(|c| c.kind != ChangeKind::Removed || report.state == RunState::Complete)
            .collect();
        if !listed.is_empty() {
            let group_w = adw::PreferencesGroup::new();
            let expander = adw::ExpanderRow::new();
            expander.set_title("What Changed");
            expander.set_subtitle(&format!("Showing the first {}", listed.len().min(400)));
            for c in listed.iter().take(400) {
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                row.set_title(&c.path);
                row.set_title_lines(1);
                row.add_prefix(&gtk::Label::new(Some(match c.kind {
                    ChangeKind::Added => "New",
                    ChangeKind::Modified => "Changed",
                    ChangeKind::Removed => "Removed",
                })));
                expander.add_row(&row);
            }
            group_w.add(&expander);
            self.summary.append(&group_w);
        }

        if self.issue_count.get() == 0 {
            self.issues_group.set_visible(false);
        }
        let done = gtk::Button::with_label("Done");
        done.add_css_class("pill");
        done.add_css_class("suggested-action");
        done.set_halign(gtk::Align::Center);
        done.connect_clicked(move |_| on_done());
        self.summary.append(&done);
        *self.line.borrow_mut() = title;
    }
}

/// 12345 → "12,345".
pub(super) fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn speed(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        "–".into()
    } else {
        format!("{}/s", format_bytes(bytes_per_sec))
    }
}

pub(super) fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60),
    }
}
