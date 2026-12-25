//! The one-time rewrite of an older catalog into the smaller layout.
//!
//! It can take minutes on a big catalog, so it runs on a worker thread behind a
//! small window with a progress bar; the main window opens when it is done.

use adw::prelude::*;
use gtk::glib;
use winnow_core::catalog::{default_db_path, Catalog};
use winnow_core::upgrade;

/// Run `then` once the catalog is in the current layout: at once if it already is.
pub fn run_then(app: &adw::Application, then: impl FnOnce() + 'static) {
    let Ok(db) = default_db_path() else {
        return then();
    };
    if !upgrade::upgrade_needed(&db) {
        return then();
    }

    let bar = gtk::ProgressBar::builder().show_text(true).build();
    let status = adw::StatusPage::builder()
        .icon_name("drive-multidisk-symbolic")
        .title("Making the Catalog Smaller")
        .description(format!(
            "Winnow is rewriting your catalog in a more compact form. This happens once and can \
             take several minutes for a big catalog.\n\nA copy of the old catalog is kept as \
             “{}” until you delete it.",
            upgrade::backup_path(&db)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ))
        .child(&bar)
        .build();
    let window = adw::Window::builder()
        .application(app)
        .title("Winnow")
        .default_width(520)
        .default_height(420)
        .content(&status)
        .build();
    window.present();

    let (tx, rx) = async_channel::unbounded::<Result<(u64, u64), String>>();
    let worker = tx.clone();
    std::thread::spawn(move || {
        let sent = tx.clone();
        let result = Catalog::open_with_progress(&db, &move |done, total| {
            let _ = sent.send_blocking(Ok((done, total)));
        });
        if let Err(e) = result {
            let _ = worker.send_blocking(Err(e.to_string()));
        }
        // Closing the channel tells the window the work has ended.
        drop(tx);
        drop(worker);
    });

    glib::spawn_future_local(async move {
        let mut failure = None;
        while let Ok(msg) = rx.recv().await {
            match msg {
                Ok((done, total)) => {
                    bar.set_fraction(if total == 0 {
                        1.0
                    } else {
                        done as f64 / total as f64
                    });
                    bar.set_text(Some(&format!("{done} of {total} files")));
                }
                Err(e) => failure = Some(e),
            }
        }
        match failure {
            None => {
                window.close();
                then();
            }
            Some(e) => {
                // The old catalog is untouched: say so, and why it stopped.
                status.set_icon_name(Some("dialog-warning-symbolic"));
                status.set_title("Could Not Make the Catalog Smaller");
                status.set_description(Some(&format!(
                    "Your catalog was not changed. {e}\n\nFree some space on the disk that holds \
                     it, then start Winnow again."
                )));
                bar.set_visible(false);
            }
        }
    });
}
