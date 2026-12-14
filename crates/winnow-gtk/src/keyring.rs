//! Vault passwords in the desktop keyring (Secret Service, through libsecret).
//!
//! An entry is keyed by the disk's filesystem UUID and the vault's folder on it, so
//! renaming a disk keeps it. Everything here blocks on D-Bus: call it from
//! `gio::spawn_blocking`, never from the main thread.

use std::collections::HashMap;

use libsecret::{Schema, SchemaAttributeType, SchemaFlags};

const SCHEMA: &str = "io.github.sk_palani.Winnow.Vault";

fn schema() -> Schema {
    Schema::new(
        SCHEMA,
        SchemaFlags::NONE,
        HashMap::from([
            ("disk-uuid", SchemaAttributeType::String),
            ("path", SchemaAttributeType::String),
        ]),
    )
}

fn attrs<'a>(uuid: &'a str, path: &'a str) -> HashMap<&'a str, &'a str> {
    HashMap::from([("disk-uuid", uuid), ("path", path)])
}

/// The saved password, if there is one. A locked or missing keyring reads as none.
pub fn lookup(uuid: &str, path: &str) -> Option<String> {
    libsecret::password_lookup_sync(Some(&schema()), attrs(uuid, path), gio_none())
        .ok()
        .flatten()
        .map(|p| p.to_string())
}

pub fn store(uuid: &str, path: &str, disk: &str, password: &str) -> Result<(), String> {
    libsecret::password_store_sync(
        Some(&schema()),
        attrs(uuid, path),
        Some(libsecret::COLLECTION_DEFAULT),
        &format!("Winnow encrypted folder: {disk} / {path}"),
        password,
        gio_none(),
    )
    .map_err(|e| e.message().to_string())
}

pub fn forget(uuid: &str, path: &str) -> Result<(), String> {
    libsecret::password_clear_sync(Some(&schema()), attrs(uuid, path), gio_none())
        .map(|_| ())
        .map_err(|e| e.message().to_string())
}

fn gio_none() -> Option<&'static gtk::gio::Cancellable> {
    None
}
