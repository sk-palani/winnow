//! PLUGGABLE: scan a disk with administrator access to read folders you cannot open.
//!
//! To remove it: delete this file, the `mod elevated;` line in `main.rs`, the
//! blocks marked `#[cfg(feature = "elevated")]` in `catalog_ui.rs` and
//! `catalog_ui/browse.rs`, and the `elevated` feature in `Cargo.toml`
//! (or build with `--no-default-features`).
//!
//! The scan itself is the normal one. It runs in `winnow elevated-scan`, started
//! through `pkexec` (the system's own password prompt), which gives up root at
//! once and keeps only the right to read. Its events come back here as JSON lines
//! and feed the same progress page as a normal sync. Nothing here can write to a
//! disk. A sandbox cannot run `pkexec`, so this does not belong in a Flatpak.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use winnow_core::{
    Catalog, CatalogEvent, CatalogScanHandle, CatalogScanOptions, DiskId, ScanReport,
};

/// The `winnow` helper binary: next to this program, else on `PATH`.
fn helper() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()?
        .parent()?
        .join("winnow")
        .canonicalize()
        .ok()
        .filter(|p| p.is_file());
    beside.or_else(|| find_on_path("winnow"))
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(':')
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
}

/// Whether administrator access can be offered here.
pub fn available() -> bool {
    find_on_path("pkexec").is_some() && helper().is_some()
}

/// Start a scan with administrator access. Same contract as `Catalog::start_scan`.
pub fn start(
    cat: &Catalog,
    disk: DiskId,
    root: PathBuf,
    options: CatalogScanOptions,
) -> Result<(CatalogScanHandle, async_channel::Receiver<CatalogEvent>), String> {
    let helper = helper().ok_or("the `winnow` helper program was not found next to the app")?;
    let pkexec = find_on_path("pkexec").ok_or("pkexec is not installed (package: polkit)")?;
    // The request goes over stdin, not the command line, so it is not shown in
    // the password prompt or the process list.
    let request = serde_json::json!({
        "db": cat.db_path(),
        "disk": disk,
        "root": root,
        "options": options,
    });
    let mut child = Command::new(pkexec)
        .arg(helper)
        .arg("elevated-scan")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start pkexec: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no pipe to the helper")?;
    let stdout = child.stdout.take().ok_or("no pipe from the helper")?;
    // What the helper or pkexec says on stderr explains a failure better than a code.
    let said = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let said = said.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Ok(mut s) = said.lock() {
                    if s.len() < 600 {
                        s.push_str(line.trim());
                        s.push(' ');
                    }
                }
            }
        });
    }
    writeln!(stdin, "{request}").map_err(|e| e.to_string())?;

    let handle = CatalogScanHandle::default();
    let (tx, rx) = async_channel::unbounded();
    let (exit_tx, exit_rx) = mpsc::channel::<Option<i32>>();

    // Steering: pass Pause/Resume/Stop on, and stop waiting if the password
    // prompt is still open when you press Stop.
    let ctl = handle.clone();
    let started = Arc::new(AtomicBool::new(false));
    let seen = started.clone();
    std::thread::spawn(move || {
        let (mut paused, mut cancelled) = (false, false);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let _ = exit_tx.send(status.code());
                    return;
                }
                Ok(None) => {}
                Err(_) => {
                    let _ = exit_tx.send(None);
                    return;
                }
            }
            if ctl.is_paused() != paused {
                paused = ctl.is_paused();
                let _ = writeln!(stdin, "{}", if paused { "pause" } else { "resume" });
                let _ = stdin.flush();
            }
            if ctl.is_cancelled() && !cancelled {
                cancelled = true;
                let _ = writeln!(stdin, "cancel");
                let _ = stdin.flush();
                // Nothing has started yet (password prompt still up): end it.
                if !seen.load(Ordering::Relaxed) {
                    let _ = child.kill();
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    });

    std::thread::spawn(move || {
        let mut ended = false;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<CatalogEvent>(&line) {
                started.store(true, Ordering::Relaxed);
                ended = matches!(
                    event,
                    CatalogEvent::Finished(_)
                        | CatalogEvent::Cancelled(_)
                        | CatalogEvent::Interrupted(_)
                );
                let _ = tx.try_send(event);
            }
        }
        if !ended {
            let code = exit_rx.recv_timeout(Duration::from_secs(3)).ok().flatten();
            let why = match code {
                // pkexec: 126 = the prompt was dismissed, 127 = not authorized.
                Some(126) => "Administrator access was not given".to_string(),
                Some(127) => "Administrator access was refused".to_string(),
                Some(c) => {
                    let said = said
                        .lock()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    if said.is_empty() {
                        format!("The administrator helper stopped unexpectedly (code {c})")
                    } else if said.contains("unrecognized subcommand") {
                        "The `winnow` helper next to the app is out of date: rebuild it with \
                         `cargo build --workspace`"
                            .to_string()
                    } else {
                        format!("The administrator helper stopped (code {c}): {said}")
                    }
                }
                None => "The administrator helper stopped unexpectedly".to_string(),
            };
            let _ = tx.try_send(CatalogEvent::Interrupted(ScanReport::interrupted(&why)));
        }
    });
    Ok((handle, rx))
}
