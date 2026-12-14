//! PLUGGABLE: the helper behind "Read with administrator access".
//!
//! To remove it: delete this file, the `mod elevated;` line and the
//! `ElevatedScan` command in `main.rs`, and the `elevated` feature in
//! `Cargo.toml` (or just build with `--no-default-features`).
//!
//! The GTK app starts `pkexec winnow elevated-scan`. This process then:
//!
//! 1. gives up root at once: it becomes the *calling user* again (so the catalog
//!    it writes stays yours), keeping only one capability, `CAP_DAC_READ_SEARCH`:
//!    the right to read any file and open any folder, and nothing else. It cannot
//!    write to, change or delete anything it could not already, and it cannot get
//!    root back;
//! 2. reads one JSON request line from stdin (database, disk, folder, options);
//! 3. runs the normal catalog scan and prints each event as one JSON line;
//! 4. accepts `cancel`, `pause` and `resume` lines on stdin. Closing stdin cancels.

use std::ffi::CStr;
use std::io::{BufRead, Write};
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use winnow_core::{Catalog, CatalogEvent, CatalogScanOptions, DiskId, ScanReport};

/// What the app asks for, as the first line on stdin.
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub db: PathBuf,
    pub disk: DiskId,
    pub root: PathBuf,
    pub options: CatalogScanOptions,
}

/// `CAP_DAC_READ_SEARCH` from `linux/capability.h`.
const CAP_DAC_READ_SEARCH: u32 = 2;

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

/// Become the invoking user again with only the read-anything capability.
fn drop_to_reader() -> Result<()> {
    // SAFETY: plain libc calls with valid arguments; each result is checked.
    unsafe {
        if libc::geteuid() != 0 {
            bail!("this helper must be started through pkexec");
        }
        let uid: u32 = std::env::var("PKEXEC_UID")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|u| *u != 0)
            .ok_or_else(|| anyhow!("no ordinary user to return to (PKEXEC_UID)"))?;
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            bail!("unknown user {uid}");
        }
        let (gid, home) = (
            (*pw).pw_gid,
            CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned(),
        );
        if libc::prctl(libc::PR_SET_KEEPCAPS, 1, 0, 0, 0) != 0 {
            bail!("could not keep the read capability");
        }
        if libc::setgroups(1, &gid) != 0
            || libc::setresgid(gid, gid, gid) != 0
            || libc::setresuid(uid, uid, uid) != 0
        {
            bail!("could not switch back to your user");
        }
        // Keep nothing but CAP_DAC_READ_SEARCH.
        let bit = 1u32 << CAP_DAC_READ_SEARCH;
        let header = CapHeader {
            version: 0x2008_0522,
            pid: 0,
        };
        let data = [
            CapData {
                effective: bit,
                permitted: bit,
                inheritable: 0,
            },
            CapData {
                effective: 0,
                permitted: 0,
                inheritable: 0,
            },
        ];
        if libc::syscall(libc::SYS_capset, &header, data.as_ptr()) != 0 {
            bail!("could not narrow the capabilities");
        }
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        // Proof that root is gone for good.
        if libc::setuid(0) == 0 {
            bail!("root was not given up");
        }
        std::env::set_var("HOME", home);
    }
    Ok(())
}

fn say(event: &CatalogEvent) -> bool {
    let mut out = std::io::stdout().lock();
    match serde_json::to_string(event) {
        Ok(line) => writeln!(out, "{line}").and_then(|()| out.flush()).is_ok(),
        Err(_) => false,
    }
}

pub fn run() -> Result<()> {
    if let Err(e) = drop_to_reader() {
        say(&CatalogEvent::Interrupted(ScanReport::interrupted(
            &format!("{e:#}"),
        )));
        return Ok(());
    }
    let mut first = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut first)
        .context("reading the request")?;
    let request: Request = serde_json::from_str(first.trim()).context("bad request")?;
    if !request.root.is_dir() {
        bail!("{} is not a folder", request.root.display());
    }

    let cat = Catalog::open(&request.db).context("opening the catalog")?;
    let (handle, events) = cat.start_scan(request.disk, request.root, request.options);

    // The app steers the scan with one word per line; closing the pipe cancels.
    let ctl = handle.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            match line.as_deref().map(str::trim) {
                Ok("cancel") => ctl.cancel(),
                Ok("pause") => ctl.pause(),
                Ok("resume") => ctl.resume(),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        ctl.cancel();
    });

    while let Ok(event) = events.recv_blocking() {
        let last = matches!(
            event,
            CatalogEvent::Finished(_) | CatalogEvent::Cancelled(_) | CatalogEvent::Interrupted(_)
        );
        if !say(&event) {
            handle.cancel();
        }
        if last {
            break;
        }
    }
    Ok(())
}
