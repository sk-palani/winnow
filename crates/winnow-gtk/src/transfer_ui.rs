//! Export and import of Winnow's own data (see `winnow_core::transfer`).
//!
//! Export: pick what goes in (preferences, saved sessions, which disks and
//! whether to keep each disk's layout), then choose where to save the file.
//! Import: read the file, preview what would be added or skipped, then apply
//! only the ticked parts. Import never replaces or deletes anything.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::transfer::{
    self, BundleDisk, DiskChoice, DiskPlan, ExportLevel, ExportRequest, ImportChoice, Plan,
};
use winnow_core::{Catalog, DiskId, PreferencesStore, SessionStore};

use crate::util::format_bytes;

type Toast = Rc<dyn Fn(&str)>;

struct Stores {
    catalog: Catalog,
    prefs: PreferencesStore,
    sessions: SessionStore,
}

fn open_stores() -> Result<Stores, String> {
    Ok(Stores {
        catalog: Catalog::open_default().map_err(|e| e.to_string())?,
        prefs: PreferencesStore::default_location().map_err(|e| e.to_string())?,
        sessions: SessionStore::default_location().map_err(|e| e.to_string())?,
    })
}

fn bundle_filter() -> gtk::FileFilter {
    let f = gtk::FileFilter::new();
    f.set_name(Some("Winnow export (*.winnow)"));
    f.add_pattern("*.winnow");
    f
}

fn dialog_body(content: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_propagate_natural_height(true);
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(content));
    let view = adw::ToolbarView::new();
    view.set_content(Some(&scroll));
    view
}

fn check_row(title: &str, subtitle: &str, active: bool) -> (adw::ActionRow, gtk::CheckButton) {
    let row = adw::ActionRow::new();
    row.set_title(&glib::markup_escape_text(title));
    if !subtitle.is_empty() {
        row.set_subtitle(&glib::markup_escape_text(subtitle));
    }
    let check = gtk::CheckButton::new();
    check.set_active(active);
    check.set_valign(gtk::Align::Center);
    check.update_property(&[gtk::accessible::Property::Label(title)]);
    row.add_prefix(&check);
    row.set_activatable_widget(Some(&check));
    (row, check)
}

// ---------------------------------------------------------------- export

struct ExportDisk {
    id: DiskId,
    pick: gtk::CheckButton,
    layout: gtk::CheckButton,
}

pub fn show_export(parent: &gtk::Window, toast: Toast) {
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let loaded = gio::spawn_blocking(|| -> Result<_, String> {
            let stores = open_stores()?;
            let disks = stores.catalog.list_disks().map_err(|e| e.to_string())?;
            let with_layout: Vec<bool> = disks
                .iter()
                .map(|d| matches!(stores.catalog.disk_layout(d.id), Ok(Some(_))))
                .collect();
            let sessions = stores.sessions.list().unwrap_or_default();
            Ok((disks, with_layout, sessions, stores.prefs.exists()))
        })
        .await;
        let (disks, with_layout, sessions, prefs_exist) = match loaded {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return toast(&format!("Could not read the catalog: {e}")),
            Err(_) => return toast("Could not read the catalog"),
        };

        let col = gtk::Box::new(gtk::Orientation::Vertical, 18);
        col.set_margin_top(12);
        col.set_margin_bottom(18);
        col.set_margin_start(18);
        col.set_margin_end(18);

        let level = adw::PreferencesGroup::new();
        level.set_title("What to Export");
        let level_row = adw::ActionRow::new();
        level_row.set_title("Configs");
        level_row.set_subtitle(
            "Settings only: small, and safe to share. Sized and Full exports, which add folder \
             sizes and file lists, come next.",
        );
        level.add(&level_row);
        col.append(&level);

        let general = adw::PreferencesGroup::new();
        general.set_title("Settings");
        let (prefs_row, prefs_check) = check_row(
            "Preferences",
            if prefs_exist {
                "Your scan defaults"
            } else {
                "You have not changed any: the defaults will be saved"
            },
            true,
        );
        general.add(&prefs_row);
        let mut session_checks = Vec::new();
        for s in &sessions {
            let (row, check) = check_row(&s.name, &s.summary_line(), true);
            general.add(&row);
            session_checks.push((s.id.clone(), check));
        }
        col.append(&general);

        let disk_group = adw::PreferencesGroup::new();
        disk_group.set_title("Disks");
        disk_group.set_description(Some(
            "Each disk keeps its name, kind, excludes and fingerprinting. Tick Layout to include \
             its partition layout too.",
        ));
        let mut rows: Vec<ExportDisk> = Vec::new();
        if disks.is_empty() {
            let none = adw::ActionRow::new();
            none.set_title("No disks in the catalog yet");
            disk_group.add(&none);
        }
        for (d, has_layout) in disks.iter().zip(&with_layout) {
            let detail = [
                d.identity.model.clone(),
                d.identity.size_bytes.map(format_bytes),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let (row, pick) = check_row(&d.label, &detail, true);
            let layout = gtk::CheckButton::with_label("Layout");
            layout.set_valign(gtk::Align::Center);
            layout.set_active(*has_layout);
            layout.set_sensitive(*has_layout);
            if !*has_layout {
                layout.set_tooltip_text(Some("No layout was saved for this disk"));
            }
            let l = layout.clone();
            let has = *has_layout;
            pick.connect_toggled(move |p| l.set_sensitive(p.is_active() && has));
            row.add_suffix(&layout);
            disk_group.add(&row);
            rows.push(ExportDisk {
                id: d.id,
                pick,
                layout,
            });
        }
        let rows = Rc::new(rows);
        let all = gtk::Button::with_label("Select All");
        let none = gtk::Button::with_label("None");
        for b in [&all, &none] {
            b.add_css_class("flat");
        }
        let hdr = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        hdr.append(&all);
        hdr.append(&none);
        disk_group.set_header_suffix(Some(&hdr));
        for (button, on) in [(&all, true), (&none, false)] {
            let rows = rows.clone();
            button.connect_clicked(move |_| rows.iter().for_each(|r| r.pick.set_active(on)));
        }
        col.append(&disk_group);

        let export_btn = gtk::Button::with_label("Export…");
        export_btn.add_css_class("suggested-action");
        let cancel = gtk::Button::with_label("Cancel");
        let bar = adw::HeaderBar::new();
        bar.set_show_end_title_buttons(false);
        bar.set_show_start_title_buttons(false);
        bar.pack_start(&cancel);
        bar.pack_end(&export_btn);
        bar.set_title_widget(Some(&adw::WindowTitle::new("Export", "")));
        let view = dialog_body(&col);
        view.add_top_bar(&bar);

        let dialog = adw::Dialog::new();
        dialog.set_content_width(560);
        dialog.set_content_height(640);
        dialog.set_child(Some(&view));
        let d = dialog.clone();
        cancel.connect_clicked(move |_| {
            d.close();
        });

        // The button reads: nothing ticked → nothing to export.
        let (rows2, prefs2, sessions2) =
            (rows.clone(), prefs_check.clone(), Rc::new(session_checks));
        let button = export_btn.clone();
        let update = {
            let (rows, prefs, sessions) = (rows2.clone(), prefs2.clone(), sessions2.clone());
            Rc::new(move || {
                let any = prefs.is_active()
                    || sessions.iter().any(|(_, c)| c.is_active())
                    || rows.iter().any(|r| r.pick.is_active());
                button.set_sensitive(any);
            })
        };
        for c in std::iter::once(&prefs_check)
            .chain(sessions2.iter().map(|(_, c)| c))
            .chain(rows.iter().map(|r| &r.pick))
        {
            let u = update.clone();
            c.connect_toggled(move |_| u());
        }
        update();

        let (dialog2, parent2, toast2) = (dialog.clone(), parent.clone(), toast.clone());
        export_btn.connect_clicked(move |_| {
            let request = ExportRequest {
                level: ExportLevel::Configs,
                preferences: prefs2.is_active(),
                sessions: sessions2
                    .iter()
                    .filter(|(_, c)| c.is_active())
                    .map(|(id, _)| id.clone())
                    .collect(),
                disks: rows2
                    .iter()
                    .filter(|r| r.pick.is_active())
                    .map(|r| DiskChoice {
                        disk: r.id,
                        layout: r.layout.is_active() && r.layout.is_sensitive(),
                    })
                    .collect(),
            };
            choose_destination_and_export(&parent2, &dialog2, toast2.clone(), request);
        });
        dialog.present(Some(&parent));
    });
}

fn choose_destination_and_export(
    parent: &gtk::Window,
    dialog: &adw::Dialog,
    toast: Toast,
    request: ExportRequest,
) {
    let chooser = gtk::FileDialog::builder()
        .title("Export")
        .modal(true)
        .initial_name(
            transfer::suggested_name(request.level)
                .to_string_lossy()
                .to_string(),
        )
        .build();
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&bundle_filter());
    chooser.set_filters(Some(&filters));
    let (parent, dialog) = (parent.clone(), dialog.clone());
    glib::spawn_future_local(async move {
        let Ok(file) = chooser.save_future(Some(&parent)).await else {
            return; // cancelled
        };
        let Some(mut dest) = file.path() else {
            return toast("Choose a folder on this computer");
        };
        if dest.extension().is_none_or(|e| e != "winnow") {
            dest.as_mut_os_string().push(".winnow");
        }
        let result = gio::spawn_blocking(move || -> Result<_, String> {
            let s = open_stores()?;
            transfer::export(&dest, &s.catalog, &s.prefs, &s.sessions, &request)
                .map(|sum| (dest, sum))
                .map_err(|e| e.to_string())
        })
        .await;
        match result {
            Ok(Ok((dest, sum))) => {
                dialog.close();
                let name = dest
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                toast(&format!(
                    "Exported {} disk{}, {} session{} to {name}",
                    sum.disks,
                    if sum.disks == 1 { "" } else { "s" },
                    sum.sessions,
                    if sum.sessions == 1 { "" } else { "s" },
                ));
            }
            Ok(Err(e)) => toast(&format!("Export failed: {e}")),
            Err(_) => toast("Export failed"),
        }
    });
}

// ---------------------------------------------------------------- import

pub fn show_import(parent: &gtk::Window, toast: Toast, imported: Rc<dyn Fn()>) {
    let chooser = gtk::FileDialog::builder()
        .title("Import")
        .modal(true)
        .build();
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&bundle_filter());
    chooser.set_filters(Some(&filters));
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let Ok(file) = chooser.open_future(Some(&parent)).await else {
            return;
        };
        let Some(path) = file.path() else {
            return toast("Choose a file on this computer");
        };
        let p = path.clone();
        let loaded = gio::spawn_blocking(move || -> Result<_, String> {
            let s = open_stores()?;
            transfer::preview(&p, &s.catalog, &s.prefs, &s.sessions).map_err(|e| e.to_string())
        })
        .await;
        match loaded {
            Ok(Ok(preview)) => present_preview(&parent, toast, imported, path, preview),
            Ok(Err(e)) => toast(&format!("Cannot import this file: {e}")),
            Err(_) => toast("Cannot import this file"),
        }
    });
}

fn present_preview(
    parent: &gtk::Window,
    toast: Toast,
    imported: Rc<dyn Fn()>,
    path: PathBuf,
    preview: transfer::ImportPreview,
) {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 18);
    col.set_margin_top(12);
    col.set_margin_bottom(18);
    col.set_margin_start(18);
    col.set_margin_end(18);

    let intro = gtk::Label::new(Some(
        "Nothing here replaces what you have. New items are added; a disk you already have only \
         gets its blank settings filled in.",
    ));
    intro.set_wrap(true);
    intro.set_xalign(0.0);
    intro.add_css_class("dim-label");
    col.append(&intro);

    let general = adw::PreferencesGroup::new();
    general.set_title("Settings");
    let mut prefs_check = None;
    if preview.info.has_preferences {
        let ok = preview.preferences == Plan::Add;
        let sub = match &preview.preferences {
            Plan::Add => "Will be added".to_string(),
            Plan::Skip(why) => format!("Skipped: {why}"),
        };
        let (row, check) = check_row("Preferences", &sub, ok);
        check.set_sensitive(ok);
        row.set_sensitive(ok);
        general.add(&row);
        prefs_check = Some(check);
    }
    let mut session_checks = Vec::new();
    for (id, name, plan) in &preview.sessions {
        let ok = *plan == Plan::Add;
        let sub = match plan {
            Plan::Add => "Will be added".to_string(),
            Plan::Skip(why) => format!("Skipped: {why}"),
        };
        let (row, check) = check_row(name, &sub, ok);
        check.set_sensitive(ok);
        row.set_sensitive(ok);
        general.add(&row);
        session_checks.push((id.clone(), check));
    }
    if prefs_check.is_some() || !session_checks.is_empty() {
        col.append(&general);
    }

    let disk_group = adw::PreferencesGroup::new();
    disk_group.set_title("Disks");
    let mut disk_checks: Vec<(i64, gtk::CheckButton)> = Vec::new();
    for (src, plan) in &preview.disks {
        let Some(d): Option<&BundleDisk> = preview.info.disks.iter().find(|d| d.src_id == *src)
        else {
            continue;
        };
        let detail = [d.model.clone(), d.size_bytes.map(format_bytes)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let what = match plan {
            DiskPlan::Add { label } if *label == d.label => "Will be added".to_string(),
            DiskPlan::Add { label } => format!("Will be added as “{label}”: that name is taken"),
            DiskPlan::Merge { label, .. } => {
                format!("Already in your catalog as “{label}”: only blanks are filled in")
            }
        };
        let sub = if detail.is_empty() {
            what
        } else {
            format!("{detail}\n{what}")
        };
        let (row, check) = check_row(&d.label, &sub, true);
        disk_group.add(&row);
        disk_checks.push((*src, check));
    }
    if disk_checks.is_empty() {
        let none = adw::ActionRow::new();
        none.set_title("No disks in this file");
        disk_group.add(&none);
    }
    col.append(&disk_group);

    let import_btn = gtk::Button::with_label("Import");
    import_btn.add_css_class("suggested-action");
    let cancel = gtk::Button::with_label("Cancel");
    let bar = adw::HeaderBar::new();
    bar.set_show_end_title_buttons(false);
    bar.set_show_start_title_buttons(false);
    bar.pack_start(&cancel);
    bar.pack_end(&import_btn);
    let level = preview.info.level.label();
    bar.set_title_widget(Some(&adw::WindowTitle::new("Import", level)));
    let view = dialog_body(&col);
    view.add_top_bar(&bar);
    let dialog = adw::Dialog::new();
    dialog.set_content_width(560);
    dialog.set_content_height(620);
    dialog.set_child(Some(&view));
    let d = dialog.clone();
    cancel.connect_clicked(move |_| {
        d.close();
    });

    let busy = Rc::new(Cell::new(false));
    let prefs_check = Rc::new(RefCell::new(prefs_check));
    let (session_checks, disk_checks) = (Rc::new(session_checks), Rc::new(disk_checks));
    let (dialog2, parent2) = (dialog.clone(), parent.clone());
    import_btn.connect_clicked(move |button| {
        if busy.replace(true) {
            return;
        }
        button.set_sensitive(false);
        let choice = ImportChoice {
            preferences: prefs_check
                .borrow()
                .as_ref()
                .is_some_and(|c| c.is_active() && c.is_sensitive()),
            sessions: session_checks
                .iter()
                .filter(|(_, c)| c.is_active() && c.is_sensitive())
                .map(|(id, _)| id.clone())
                .collect(),
            disks: disk_checks
                .iter()
                .filter(|(_, c)| c.is_active())
                .map(|(id, _)| *id)
                .collect(),
        };
        let (path, toast, imported) = (path.clone(), toast.clone(), imported.clone());
        let (dialog, parent, button) = (dialog2.clone(), parent2.clone(), button.clone());
        let busy = busy.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || -> Result<_, String> {
                let mut s = open_stores()?;
                transfer::import(&path, &mut s.catalog, &s.prefs, &s.sessions, &choice)
                    .map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            button.set_sensitive(true);
            match result {
                Ok(Ok(report)) => {
                    dialog.close();
                    imported();
                    show_report(&parent, &report);
                }
                Ok(Err(e)) => toast(&format!("Import failed, nothing was changed: {e}")),
                Err(_) => toast("Import failed"),
            }
        });
    });
    dialog.present(Some(parent));
}

fn show_report(parent: &gtk::Window, r: &transfer::ImportReport) {
    let mut lines = Vec::new();
    if !r.disks_added.is_empty() {
        lines.push(format!("Added disks: {}", r.disks_added.join(", ")));
    }
    for (label, filled) in &r.disks_merged {
        if filled.is_empty() {
            lines.push(format!("{label}: already complete, no change"));
        } else {
            lines.push(format!("{label}: filled in {}", filled.join(", ")));
        }
    }
    if r.layouts_added > 0 {
        lines.push(format!("Layouts added: {}", r.layouts_added));
    }
    if r.preferences {
        lines.push("Preferences added".into());
    }
    if !r.sessions_added.is_empty() {
        lines.push(format!("Sessions added: {}", r.sessions_added.join(", ")));
    }
    for s in &r.skipped {
        lines.push(format!("Skipped, {s}"));
    }
    if lines.is_empty() {
        lines.push("Nothing was selected.".into());
    }
    let dialog = adw::AlertDialog::new(Some("Import Finished"), Some(&lines.join("\n")));
    dialog.add_response("ok", "OK");
    dialog.set_default_response(Some("ok"));
    dialog.present(Some(parent));
}
