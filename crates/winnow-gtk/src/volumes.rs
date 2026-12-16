//! Disks as the desktop's volume service sees them, for the Flatpak sandbox.
//!
//! Inside the sandbox `lsblk` cannot read a disk's UUID, label or file system
//! type (the udev database is not visible there), so the plain list of disks
//! would come out empty. GIO's volume monitor talks to the host's volume
//! service and knows them. This module copies what it reports into
//! `winnow-core`, which the rest of the app reads. Outside the sandbox it does
//! nothing and `lsblk` is used as before.

use std::cell::Cell;
use std::path::PathBuf;

use adw::prelude::*;
use gtk::gio;
use winnow_core::{DetectedFs, DiskIdentity};

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Take the first list and keep it current as disks come and go. Call on the
/// main thread; calling it again does nothing.
pub fn watch() {
    if !winnow_core::in_flatpak() || WATCHING.with(|w| w.replace(true)) {
        return;
    }
    refresh();
    let monitor = gio::VolumeMonitor::get();
    monitor.connect_volume_added(|_, _| refresh());
    monitor.connect_volume_removed(|_, _| refresh());
    monitor.connect_volume_changed(|_, _| refresh());
    monitor.connect_mount_added(|_, _| refresh());
    monitor.connect_mount_removed(|_, _| refresh());
    monitor.connect_mount_changed(|_, _| refresh());
}

/// Read the volume monitor now and hand the list to `winnow-core`. Main thread
/// only; it reads what the monitor already holds and does no disk access.
pub fn refresh() {
    if !winnow_core::in_flatpak() {
        return;
    }
    let found = gio::VolumeMonitor::get()
        .volumes()
        .iter()
        .filter_map(describe)
        .collect();
    winnow_core::set_sandbox_volumes(found);
}

fn describe(volume: &gio::Volume) -> Option<DetectedFs> {
    // No device node means it is not a disk (a network share, say).
    let device = volume
        .identifier(gio::VOLUME_IDENTIFIER_KIND_UNIX_DEVICE)?
        .to_string();
    let uuid = volume
        .identifier(gio::VOLUME_IDENTIFIER_KIND_UUID)
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());
    let label = volume
        .identifier(gio::VOLUME_IDENTIFIER_KIND_LABEL)
        .map(|s| s.to_string())
        .or_else(|| Some(volume.name().to_string()))
        .filter(|s| !s.is_empty());
    let mountpoint: Option<PathBuf> = volume.get_mount().and_then(|m| m.root().path());
    let drive = volume.drive();
    // USB and other hot-pluggable drives can be stopped or ejected; their
    // mount point under /run/media says the same.
    let external = drive.as_ref().is_some_and(|d| {
        d.is_removable() || d.is_media_removable() || d.can_eject() || d.can_stop()
    }) || mountpoint
        .as_ref()
        .is_some_and(|m| m.starts_with("/run/media"));
    Some(DetectedFs {
        device,
        identity: DiskIdentity {
            fs_uuid: uuid,
            fs_label: label,
            model: drive.as_ref().map(|d| d.name().to_string()),
            external: Some(external),
            media: Some(if external {
                winnow_core::MediaKind::External
            } else {
                winnow_core::MediaKind::Internal
            }),
            ..DiskIdentity::default()
        },
        partition_bytes: None,
        mountpoint,
        capacity_bytes: None,
        used_bytes: None,
        external,
        transport: None,
    })
}
