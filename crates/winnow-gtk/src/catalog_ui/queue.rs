//! Syncs that run side by side, and wait their turn when they should not.
//!
//! Different physical drives are read at the same time (up to `MAX_PARALLEL`).
//! Two syncs on the *same* drive (two partitions of one disk) never overlap, since
//! one head seeking between them makes both slower, and everything beyond the cap
//! queues. Each sync, running or waiting, is one row on the Disks page.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::{Catalog, CatalogEvent, CatalogScanHandle, CatalogScanOptions, DiskIdentity};

use super::scan_view::ScanView;
use super::{begin_scan, detect_identity, notify_finished, refresh_all, Disks, SAMPLE_PCT};

/// How many drives are read at once. A laptop CPU and one USB controller are
/// the limit, not the catalog.
const MAX_PARALLEL: usize = 2;

pub(super) struct ScanJob {
    id: u64,
    label: String,
    /// Same key = same physical drive.
    drive_key: String,
    mount: PathBuf,
    identity: DiskIdentity,
    elevated: bool,
    options: CatalogScanOptions,
    mode: u32,
    running: bool,
    /// Open the live page when it starts (the user asked for it just now).
    show: bool,
    row: adw::ActionRow,
    button: gtk::Button,
    waiting_icon: gtk::Image,
    spinner: adw::Spinner,
    view: Option<Rc<ScanView>>,
}

/// Which physical drive a disk is on: its serial number or WWN, else its
/// filesystem, else (a plain folder) its name, so a folder never blocks a drive.
fn drive_key(identity: &DiskIdentity, label: &str) -> String {
    identity
        .drive_serial
        .clone()
        .or_else(|| identity.wwn.clone())
        .or_else(|| identity.fs_uuid.clone())
        .unwrap_or_else(|| label.to_string())
}

/// Whether any sync is running or waiting.
pub(super) fn any(ctx: &Rc<Disks>) -> bool {
    !ctx.scans.borrow().is_empty()
}

/// Add a sync to the list and start it as soon as its drive and a slot are free.
pub(super) fn enqueue(
    ctx: &Rc<Disks>,
    label: String,
    mount: PathBuf,
    identity: DiskIdentity,
    elevated: bool,
    quick: bool,
    scope: Option<winnow_core::ScanScope>,
) {
    if ctx.busy.get() {
        (ctx.toast)("Another disk job is still running");
        return;
    }
    if ctx.scans.borrow().iter().any(|j| j.label == label) {
        (ctx.toast)(&format!("“{label}” is already syncing or waiting"));
        return;
    }
    let options = CatalogScanOptions {
        similar_hash: ctx.similar.get(),
        sample_pct: if ctx.mode.get() == 1 { SAMPLE_PCT } else { 0 },
        index_only: ctx.mode.get() == 2,
        // A quick sync is never run with administrator access: the helper that
        // does that walks the disk itself.
        quick: quick && !elevated,
        scope: scope.filter(|_| !elevated),
        ..CatalogScanOptions::default()
    };
    let id = ctx.next_job.get();
    ctx.next_job.set(id + 1);

    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_activatable(true);
    row.set_title(&format!(
        "{label}{}",
        if elevated {
            " (administrator access)"
        } else {
            ""
        }
    ));
    let waiting_icon = gtk::Image::from_icon_name("document-open-recent-symbolic");
    let spinner = adw::Spinner::new();
    spinner.set_visible(false);
    row.add_prefix(&waiting_icon);
    row.add_prefix(&spinner);
    let button = gtk::Button::with_label("Cancel");
    button.set_valign(gtk::Align::Center);
    row.add_suffix(&button);

    let c = ctx.clone();
    button.connect_clicked(move |_| act(&c, id));
    let c = ctx.clone();
    row.connect_activated(move |_| show_page(&c, id));

    ctx.scan_list.append(&row);
    ctx.scan_list.set_visible(true);
    let key = drive_key(&identity, &label);
    ctx.scans.borrow_mut().push(ScanJob {
        id,
        label,
        drive_key: key,
        mount,
        identity,
        elevated,
        options,
        mode: ctx.mode.get(),
        running: false,
        show: true,
        row,
        button,
        waiting_icon,
        spinner,
        view: None,
    });
    pump(ctx);
}

/// The button on a row: Show while running, Cancel while waiting.
fn act(ctx: &Rc<Disks>, id: u64) {
    let running = ctx
        .scans
        .borrow()
        .iter()
        .find(|j| j.id == id)
        .map(|j| j.running);
    match running {
        Some(true) => show_page(ctx, id),
        Some(false) => {
            remove(ctx, id);
            pump(ctx);
        }
        None => {}
    }
}

/// Bring a running sync's live page back after navigating away.
pub(super) fn show_page(ctx: &Rc<Disks>, id: u64) {
    let page = ctx
        .scans
        .borrow()
        .iter()
        .find(|j| j.id == id)
        .and_then(|j| j.view.as_ref().map(|v| v.page.clone()));
    if let Some(page) = page {
        if ctx.nav.visible_page().as_ref() != Some(&page) {
            ctx.nav.push(&page);
        }
    }
}

fn remove(ctx: &Rc<Disks>, id: u64) {
    let job = {
        let mut jobs = ctx.scans.borrow_mut();
        jobs.iter().position(|j| j.id == id).map(|i| jobs.remove(i))
    };
    if let Some(job) = job {
        ctx.scan_list.remove(&job.row);
    }
    ctx.scan_list.set_visible(any(ctx));
}

/// The first waiting job that may start: a slot is free and no job on the same
/// drive is running. `jobs` is (running, drive key) in queue order.
fn next_to_start(jobs: &[(bool, &str)], max_parallel: usize) -> Option<usize> {
    if jobs.iter().filter(|j| j.0).count() >= max_parallel {
        return None;
    }
    jobs.iter()
        .position(|(running, key)| !running && !jobs.iter().any(|(r, k)| *r && k == key))
}

/// Start whatever may start now, and say why the rest is waiting.
fn pump(ctx: &Rc<Disks>) {
    loop {
        let next = {
            let jobs = ctx.scans.borrow();
            let state: Vec<(bool, &str)> = jobs
                .iter()
                .map(|j| (j.running, j.drive_key.as_str()))
                .collect();
            next_to_start(&state, MAX_PARALLEL).map(|i| jobs[i].id)
        };
        let Some(id) = next else { break };
        if let Some(job) = ctx.scans.borrow_mut().iter_mut().find(|j| j.id == id) {
            job.running = true;
            job.waiting_icon.set_visible(false);
            job.spinner.set_visible(true);
            job.row.set_subtitle("Starting…");
            job.button.set_label("Show");
        }
        let c = ctx.clone();
        glib::spawn_future_local(async move { run(c, id).await });
    }
    let jobs = ctx.scans.borrow();
    for job in jobs.iter().filter(|j| !j.running) {
        let same_drive = jobs
            .iter()
            .find(|o| o.running && o.drive_key == job.drive_key)
            .map(|o| o.label.clone());
        job.row.set_subtitle(&match same_drive {
            Some(other) => format!("Waiting for “{other}”: it is on the same drive"),
            None => "Waiting for a free slot".to_string(),
        });
    }
}

/// One sync, from preparing the catalog entry to its summary.
async fn run(ctx: Rc<Disks>, id: u64) {
    let snapshot = ctx.scans.borrow().iter().find(|j| j.id == id).map(|j| {
        (
            j.label.clone(),
            j.mount.clone(),
            j.identity.clone(),
            j.elevated,
            j.options.clone(),
            j.mode,
            j.show,
        )
    });
    let Some((label, mount, identity, elevated, options, mode, show)) = snapshot else {
        return;
    };

    let (l, m) = (label.clone(), mount.clone());
    let prepared = gio::spawn_blocking(
        move || -> Result<(Catalog, winnow_core::DiskId, bool), String> {
            let mut cat = Catalog::open_default().map_err(|e| e.to_string())?;
            let disk = cat.upsert_disk(&l, &identity).map_err(|e| e.to_string())?;
            cat.check_mount(disk, &detect_identity(&m))
                .map_err(|e| e.to_string())?;
            let resync = cat.latest_scan(disk).map_err(|e| e.to_string())?.is_some();
            Ok((cat, disk, resync))
        },
    )
    .await;
    let (cat, disk, resync) = match prepared {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return failed(&ctx, id, &label, &e),
        Err(_) => return failed(&ctx, id, &label, "the scan could not start"),
    };
    let (handle, rx): (CatalogScanHandle, _) =
        match begin_scan(&cat, disk, mount, options, elevated) {
            Ok(started) => started,
            Err(e) => return failed(&ctx, id, &label, &e),
        };
    let cancel = handle.clone();
    let view = ScanView::new(&label, resync, mode, handle);
    let row = {
        let mut jobs = ctx.scans.borrow_mut();
        let Some(job) = jobs.iter_mut().find(|j| j.id == id) else {
            // Removed while preparing: stop the scan that just began.
            cancel.cancel();
            return;
        };
        job.view = Some(view.clone());
        job.row.set_title(&format!(
            "{} “{label}”{}",
            if resync { "Syncing" } else { "Scanning" },
            if elevated {
                " (administrator access)"
            } else {
                ""
            }
        ));
        job.row.set_subtitle(&view.line());
        job.row.clone()
    };
    if show {
        ctx.nav.push(&view.page);
    }

    // Keep the computer awake while reading a disk.
    let cookie = ctx.parent.application().map(|app| {
        app.inhibit(
            Some(&ctx.parent),
            gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::IDLE,
            Some("Reading a disk"),
        )
    });

    let mut ended = false;
    while let Ok(event) = rx.recv().await {
        view.apply(&event);
        row.set_subtitle(&view.line());
        let report = match &event {
            CatalogEvent::Finished(r)
            | CatalogEvent::Cancelled(r)
            | CatalogEvent::Interrupted(r) => Some(r.clone()),
            _ => None,
        };
        if let Some(report) = report {
            ended = true;
            let (c, v) = (ctx.clone(), view.clone());
            view.show_summary(&report, move || {
                if c.nav.visible_page().as_ref() == Some(&v.page) {
                    c.nav.pop();
                }
            });
            // A page nobody is looking at would hide the result: say it in a toast.
            if !on_screen(&ctx, &view) {
                (ctx.toast)(&super::report_line(&label, &report));
            }
            notify_finished(&ctx, &label, &report);
            break;
        }
    }
    if !ended {
        (ctx.toast)(&format!("The sync of “{label}” ended unexpectedly"));
    }
    if let (Some(app), Some(cookie)) = (ctx.parent.application(), cookie) {
        app.uninhibit(cookie);
    }
    remove(&ctx, id);
    pump(&ctx);
    refresh_all(&ctx);
}

fn failed(ctx: &Rc<Disks>, id: u64, label: &str, why: &str) {
    (ctx.toast)(&format!("Sync of “{label}” failed: {why}"));
    remove(ctx, id);
    pump(ctx);
}

/// Is the sync's live page in the navigation stack (so its summary can be seen)?
fn on_screen(ctx: &Rc<Disks>, view: &Rc<ScanView>) -> bool {
    let stack = ctx.nav.navigation_stack();
    (0..stack.n_items()).any(|i| {
        stack
            .item(i)
            .and_then(|o| o.downcast::<adw::NavigationPage>().ok())
            .is_some_and(|p| p == view.page)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_drives_run_together_up_to_the_cap() {
        // Nothing running: the first starts.
        assert_eq!(next_to_start(&[(false, "a"), (false, "b")], 2), Some(0));
        // "a" runs: "b" is another drive, so it may start too.
        assert_eq!(next_to_start(&[(true, "a"), (false, "b")], 2), Some(1));
        // Both slots taken: the third waits.
        assert_eq!(
            next_to_start(&[(true, "a"), (true, "b"), (false, "c")], 2),
            None
        );
    }

    #[test]
    fn partitions_of_one_drive_never_overlap_and_do_not_block_others() {
        // Second partition of drive "a" waits, but "b" behind it may go.
        let jobs = [(true, "a"), (false, "a"), (false, "b")];
        assert_eq!(next_to_start(&jobs, 3), Some(2));
        // With the cap at 1 nothing else starts.
        assert_eq!(next_to_start(&jobs, 1), None);
        // Once "a" is done, its second partition goes next, in queue order.
        assert_eq!(next_to_start(&[(false, "a"), (false, "b")], 2), Some(0));
    }
}
