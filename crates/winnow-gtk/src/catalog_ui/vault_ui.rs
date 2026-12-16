//! Unlock, open and lock an encrypted folder from the browser, with the password
//! optionally kept in the desktop keyring.
//!
//! The password is typed into a password field, handed to the encryption tool on its
//! standard input (see `winnow_core::vault`) and dropped. It is saved only when the
//! person ticks "Remember", under this disk and folder, and can be forgotten again.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use winnow_core::vault::{self, VaultError, VaultKind};
use winnow_core::{find_mount, list_filesystems, mount_device};

use super::Toast;
use crate::keyring;

/// Everything one vault row needs.
struct VaultRow {
    uuid: Option<String>,
    disk: String,
    /// Folder of the vault on the disk, e.g. `Backup/Lenovo-01`.
    path: String,
    kind: Option<VaultKind>,
    toast: Toast,
    unlock: gtk::Button,
    lock: gtk::Button,
    forget: gtk::Button,
}

/// Add Unlock / Open, Lock and Forget buttons to a vault's row in a result list.
pub(super) fn add_controls(
    row: &adw::ActionRow,
    uuid: Option<String>,
    disk: &str,
    path: &str,
    tool: &str,
    toast: Toast,
) {
    let icon_button = |icon: &str, tip: &str| {
        let b = gtk::Button::from_icon_name(icon);
        b.add_css_class("flat");
        b.set_valign(gtk::Align::Center);
        b.set_tooltip_text(Some(tip));
        b.update_property(&[gtk::accessible::Property::Label(tip)]);
        b.set_visible(false);
        b
    };
    let unlock = gtk::Button::with_label("Unlock");
    unlock.set_valign(gtk::Align::Center);
    let lock = icon_button("changes-prevent-symbolic", "Lock");
    let forget = icon_button("edit-delete-symbolic", "Forget the saved password");
    row.add_suffix(&forget);
    row.add_suffix(&lock);
    row.add_suffix(&unlock);

    let kind = VaultKind::from_tool(tool);
    let v = Rc::new(VaultRow {
        uuid,
        disk: disk.to_string(),
        path: path.to_string(),
        kind,
        toast,
        unlock,
        lock,
        forget,
    });
    if kind.is_none() {
        v.unlock.set_sensitive(false);
        v.unlock
            .set_tooltip_text(Some(&format!("Winnow can't unlock {tool} folders yet")));
        return;
    }
    let w = v.clone();
    v.unlock.connect_clicked(move |_| {
        let w = w.clone();
        glib::spawn_future_local(async move { w.unlock_or_open().await });
    });
    let w = v.clone();
    v.lock.connect_clicked(move |_| {
        let w = w.clone();
        glib::spawn_future_local(async move { w.lock_it().await });
    });
    let w = v.clone();
    v.forget.connect_clicked(move |_| {
        let w = w.clone();
        glib::spawn_future_local(async move { w.forget_it().await });
    });
    let w = v.clone();
    glib::spawn_future_local(async move { w.refresh().await });
}

/// What is true right now about a vault.
struct State {
    /// Where the encrypted folder is, when the disk is plugged in.
    cipher: Option<PathBuf>,
    /// Plugged in but not mounted: Winnow mounts it when asked to unlock.
    device: Option<String>,
    mount_dir: Option<PathBuf>,
    unlocked: bool,
    saved: bool,
}

impl VaultRow {
    async fn state(self: &Rc<Self>) -> State {
        let (uuid, path) = (self.uuid.clone(), self.path.clone());
        gio::spawn_blocking(move || {
            let uuid = uuid?;
            let cipher = find_mount(&uuid).map(|m| m.join(&path));
            let device = if cipher.is_some() {
                None
            } else {
                list_filesystems()
                    .into_iter()
                    .find(|f| f.identity.fs_uuid.as_deref() == Some(uuid.as_str()))
                    .map(|f| f.device)
            };
            let mount_dir = vault::mount_dir_for(&uuid, &path).ok();
            let unlocked = mount_dir.as_deref().is_some_and(vault::is_unlocked);
            let saved = keyring::lookup(&uuid, &path).is_some();
            Some(State {
                cipher,
                device,
                mount_dir,
                unlocked,
                saved,
            })
        })
        .await
        .ok()
        .flatten()
        .unwrap_or(State {
            cipher: None,
            device: None,
            mount_dir: None,
            unlocked: false,
            saved: false,
        })
    }

    async fn refresh(self: &Rc<Self>) {
        let s = self.state().await;
        self.unlock
            .set_label(if s.unlocked { "Open" } else { "Unlock" });
        self.unlock
            .set_sensitive(s.unlocked || s.cipher.is_some() || s.device.is_some());
        self.unlock.set_tooltip_text(Some(if s.unlocked {
            "Open the unlocked folder in Files"
        } else if s.cipher.is_some() || s.device.is_some() {
            "Unlock with its password and open it in Files"
        } else {
            "Plug the disk in to unlock this folder"
        }));
        self.lock.set_visible(s.unlocked);
        self.forget.set_visible(s.saved);
    }

    async fn unlock_or_open(self: &Rc<Self>) {
        let s = self.state().await;
        let mut cipher = s.cipher;
        if cipher.is_none() && !s.unlocked {
            // Plugged in but not mounted: mount it, as the file manager would.
            if let Some(device) = s.device {
                let path = self.path.clone();
                match gio::spawn_blocking(move || mount_device(&device).map(|m| m.join(path))).await
                {
                    Ok(Ok(c)) => cipher = Some(c),
                    Ok(Err(e)) => return (self.toast)(&format!("Could not mount the disk: {e}")),
                    Err(_) => return,
                }
            }
        }
        let (Some(cipher), Some(mount_dir), Some(kind)) = (cipher, s.mount_dir, self.kind) else {
            return (self.toast)("Plug the disk in to unlock this folder");
        };
        if s.unlocked {
            return open(&mount_dir, &self.toast);
        }
        // A saved password first; if it no longer works, ask.
        let mut note: Option<String> = None;
        if s.saved {
            let (uuid, path) = (self.uuid.clone().unwrap_or_default(), self.path.clone());
            let (c, m) = (cipher.clone(), mount_dir.clone());
            let result = gio::spawn_blocking(move || {
                let pw = keyring::lookup(&uuid, &path).ok_or(VaultError::Failed(
                    "the saved password could not be read".into(),
                ))?;
                vault::unlock(kind, &c, &m, &pw)
            })
            .await;
            match result {
                Ok(Ok(())) => {
                    self.refresh().await;
                    return open(&mount_dir, &self.toast);
                }
                Ok(Err(VaultError::NotInstalled(t))) => {
                    return (self.toast)(&not_installed(t));
                }
                Ok(Err(e)) => note = Some(format!("The saved password didn't work: {e}")),
                Err(_) => return,
            }
        }
        loop {
            let Some((password, remember)) = self.ask(note.as_deref()).await else {
                return;
            };
            let (c, m) = (cipher.clone(), mount_dir.clone());
            // DECISION: the password lives in a plain String for the length of this
            // call only; the tool gets it on stdin and nothing else sees it.
            let pw = password.clone();
            let result = gio::spawn_blocking(move || vault::unlock(kind, &c, &m, &pw)).await;
            match result {
                Ok(Ok(())) => {
                    if remember {
                        let (uuid, path, disk) = (
                            self.uuid.clone().unwrap_or_default(),
                            self.path.clone(),
                            self.disk.clone(),
                        );
                        let stored = gio::spawn_blocking(move || {
                            keyring::store(&uuid, &path, &disk, &password)
                        })
                        .await;
                        if let Ok(Err(e)) = stored {
                            (self.toast)(&format!(
                                "Unlocked, but could not save the password: {e}"
                            ));
                        }
                    }
                    self.refresh().await;
                    return open(&mount_dir, &self.toast);
                }
                Ok(Err(VaultError::NotInstalled(t))) => {
                    return (self.toast)(&not_installed(t));
                }
                Ok(Err(e)) => note = Some(e.to_string()),
                Err(_) => return,
            }
        }
    }

    /// The password dialog. `None` when cancelled.
    async fn ask(self: &Rc<Self>, note: Option<&str>) -> Option<(String, bool)> {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        let dialog = adw::AlertDialog::new(
            Some(&format!("Unlock “{name}”")),
            Some(note.unwrap_or("Enter the password for this encrypted folder.")),
        );
        let entry = gtk::PasswordEntry::new();
        entry.set_show_peek_icon(true);
        entry.set_activates_default(true);
        entry.update_property(&[gtk::accessible::Property::Label("Password")]);
        let remember = gtk::CheckButton::with_label("Remember in the keyring");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&entry);
        body.append(&remember);
        dialog.set_extra_child(Some(&body));
        dialog.add_responses(&[("cancel", "Cancel"), ("unlock", "Unlock")]);
        dialog.set_response_appearance("unlock", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("unlock"));
        dialog.set_close_response("cancel");
        entry.grab_focus();
        let parent = self.unlock.root();
        if dialog.choose_future(parent.as_ref()).await != "unlock" {
            return None;
        }
        let password = entry.text().to_string();
        (!password.is_empty()).then_some((password, remember.is_active()))
    }

    async fn lock_it(self: &Rc<Self>) {
        let s = self.state().await;
        let Some(dir) = s.mount_dir else { return };
        match gio::spawn_blocking(move || vault::lock(&dir)).await {
            Ok(Ok(())) => (self.toast)("Locked"),
            Ok(Err(e)) => (self.toast)(&format!("Could not lock: {e}")),
            Err(_) => {}
        }
        self.refresh().await;
    }

    async fn forget_it(self: &Rc<Self>) {
        let (uuid, path) = (self.uuid.clone().unwrap_or_default(), self.path.clone());
        match gio::spawn_blocking(move || keyring::forget(&uuid, &path)).await {
            Ok(Ok(())) => (self.toast)("Saved password removed"),
            Ok(Err(e)) => (self.toast)(&format!("Could not remove it: {e}")),
            Err(_) => {}
        }
        self.refresh().await;
    }
}

fn open(dir: &std::path::Path, toast: &Toast) {
    let uri = gio::File::for_path(dir).uri();
    if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>) {
        toast(&format!("Could not open Files: {e}"));
    }
}

/// Why a vault tool cannot run. In the Flatpak sandbox installing it on the
/// host would not help: nothing can be mounted from inside it.
fn not_installed(tool: &str) -> String {
    if winnow_core::in_flatpak() {
        "Unlocking encrypted folders is not available in the Flatpak version".to_string()
    } else {
        format!("{tool} is not installed. Preferences lists how to install it")
    }
}
