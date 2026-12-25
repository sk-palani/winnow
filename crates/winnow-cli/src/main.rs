#[cfg(feature = "elevated")]
mod elevated;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde::Serialize;
use winnow_core::{
    detect_drive_device, detect_identity, group_similar, hash_images_parallel, is_image_path,
    suggest_label, Catalog, CatalogScanOptions, FolderRole, ScanConfig, ScanRoot, Scanner,
};

#[derive(Parser)]
#[command(
    name = "winnow",
    about = "Find duplicate files and similar images (CLI)",
    version = winnow_core::version()
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Print engine version
    Version,
    /// Internal: scan a disk with read-anything access (started by the app via pkexec)
    #[cfg(feature = "elevated")]
    #[command(hide = true)]
    ElevatedScan,
    /// Scan folders for identical files and print groups as JSON
    Scan {
        /// Directories to scan
        #[arg(required = true)]
        dirs: Vec<PathBuf>,
        /// Exclude pattern (repeatable). gitignore-like: `*.tmp`, `node_modules`, `**/build`
        #[arg(long = "exclude", value_name = "PATTERN")]
        excludes: Vec<String>,
        /// Minimum file size in bytes (default 1024)
        #[arg(long, default_value_t = 1024)]
        min_size: u64,
        /// Include hidden files and directories
        #[arg(long, default_value_t = false)]
        hidden: bool,
        /// Cross into other mounted filesystems
        #[arg(long, default_value_t = false)]
        cross_filesystems: bool,
        /// Pretty-print JSON
        #[arg(long, default_value_t = false)]
        pretty: bool,
    },
    /// Scan folders for similar images (dHash) and print groups as JSON
    Similar {
        /// Directories to scan
        #[arg(required = true)]
        dirs: Vec<PathBuf>,
        /// Max Hamming distance (default 5 = Very similar)
        #[arg(long, default_value_t = 5)]
        threshold: u32,
        /// Pretty-print JSON
        #[arg(long, default_value_t = false)]
        pretty: bool,
    },
    /// Inventory disks into an offline catalog (what is on each disk, and where copies live)
    Catalog {
        /// Catalog database (default: $XDG_DATA_HOME/winnow/catalog.db)
        #[arg(long, global = true)]
        db: Option<PathBuf>,
        #[command(subcommand)]
        action: CatalogCommand,
    },
}

#[derive(Subcommand)]
enum CatalogCommand {
    /// Scan a mounted disk (pass its mount point) and record every file with its BLAKE3 hash
    Add {
        /// Mount point of the disk
        mount: PathBuf,
        /// Your name for this disk, e.g. "blue-WD-2TB". Defaults to the filesystem label
        #[arg(long)]
        label: Option<String>,
        /// Cross into other mounted filesystems below the mount point
        #[arg(long, default_value_t = false)]
        cross_filesystems: bool,
        /// Also fingerprint photos so similar or resized copies can be found later (slower)
        #[arg(long, default_value_t = false)]
        similar: bool,
        /// Fast mode: fingerprint only the first and last PCT percent of each file (64 KB
        /// to 8 MB from each end), e.g. 5. Files where that saves less than half are read
        /// whole. 0 reads everything. Use the same value on every disk: different values
        /// do not match each other by hash
        #[arg(long, default_value_t = 0, value_name = "PCT", value_parser = clap::value_parser!(u32).range(0..=50))]
        quick_percent: u32,
        /// Record names, sizes and folders only and read no contents (fast on slow disks);
        /// a later resync without this fingerprints them
        #[arg(long, default_value_t = false)]
        index_only: bool,
        /// Leave out folders or files matching this pattern (repeatable). Replaces the disk's
        /// saved list; a bare name like `node_modules` matches at any depth
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        /// Use no exclusions at all for this disk
        #[arg(long, default_value_t = false, conflicts_with = "exclude")]
        no_default_excludes: bool,
    },
    /// Bring a disk's shadow up to date: reads only new and changed files, drops deleted ones
    Resync {
        /// Label of the catalogued disk
        label: String,
        /// Mount point; found automatically when omitted
        mount: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        similar: bool,
        /// Fingerprint only the first and last PCT percent of each file (64 KB to 8 MB from
        /// each end), e.g. 5; 0 reads everything. Omit to keep the mode this disk was last
        /// scanned with. Use the same value on every disk
        #[arg(long, value_name = "PCT", value_parser = clap::value_parser!(u32).range(0..=50))]
        quick_percent: Option<u32>,
        /// Record names, sizes and folders only and read no contents (fast on slow disks);
        /// a later resync without this fingerprints them
        #[arg(long, default_value_t = false)]
        index_only: bool,
        /// Leave out folders or files matching this pattern (repeatable). Replaces the disk's
        /// saved list; a bare name like `node_modules` matches at any depth
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        /// Use no exclusions at all for this disk
        #[arg(long, default_value_t = false, conflicts_with = "exclude")]
        no_default_excludes: bool,
        /// Only open folders whose modified date changed since the last sync: finds new,
        /// renamed and deleted files fast, but not a file edited in place
        #[arg(long, default_value_t = false)]
        changed_folders: bool,
        /// Rescan only this folder (path below the disk's root, e.g. `Photos/2024`), leaving
        /// the rest of the disk's record as it is. Includes the folders below it
        /// unless --no-subfolders is given
        #[arg(long, value_name = "PATH", conflicts_with = "changed_folders")]
        folder: Option<String>,
        /// With --folder: read only that folder's own files, not the folders below it
        #[arg(long, default_value_t = false, requires = "folder")]
        no_subfolders: bool,
    },
    /// Show or change the patterns a disk is scanned with
    Excludes {
        /// Label of the catalogued disk
        label: String,
        /// Replace the list with these patterns (omit to just show it)
        #[arg(long = "set")]
        set: Vec<String>,
        /// Reset to the built-in defaults
        #[arg(long, default_value_t = false, conflicts_with = "set")]
        defaults: bool,
    },
    /// List the drives and partitions detected on this machine (mounted or not)
    Detect {
        #[arg(long, default_value_t = false)]
        pretty: bool,
    },
    /// List catalogued disks with file counts and sizes
    List {
        /// Show disks that were removed from the list instead
        #[arg(long, default_value_t = false)]
        removed: bool,
        #[arg(long, default_value_t = false)]
        pretty: bool,
    },
    /// Take a disk off the list. What was recorded is kept, so adding it back is quick
    Remove {
        /// Label of the catalogued disk
        label: String,
    },
    /// Put a removed disk back on the list
    Restore {
        /// Label of the removed disk
        label: String,
    },
    /// Give a disk a new name
    Rename { label: String, new_label: String },
    /// Read SMART health for a disk and store a snapshot. Needs root; use --sudo
    Health {
        /// Label of the catalogued disk
        label: String,
        /// Mount point (used to find the drive); omit to use --device
        #[arg(long, conflicts_with = "device")]
        mount: Option<PathBuf>,
        /// Drive device node such as /dev/sdb
        #[arg(long)]
        device: Option<PathBuf>,
        /// Run smartctl through sudo (asks for your password in this terminal)
        #[arg(long, default_value_t = false)]
        sudo: bool,
    },
    /// Re-read every file on a mounted disk and compare with the catalog (finds silent corruption)
    Verify {
        /// Label of the catalogued disk
        label: String,
        /// Mount point of the disk
        mount: PathBuf,
    },
    /// Find files by path substring, or every copy of a file by its 64-hex BLAKE3 hash
    Search {
        query: String,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long, default_value_t = false)]
        pretty: bool,
    },
}

#[derive(Serialize)]
struct ScanJson {
    summary: winnow_core::ScanSummary,
    groups: Vec<winnow_core::DuplicateGroup>,
}

#[derive(Serialize)]
struct SimilarJson {
    threshold: u32,
    groups: Vec<SimilarGroupJson>,
}

#[derive(Serialize)]
struct SimilarGroupJson {
    id: u64,
    reclaimable_bytes: u64,
    members: Vec<SimilarMemberJson>,
}

#[derive(Serialize)]
struct SimilarMemberJson {
    path: PathBuf,
    width: u32,
    height: u32,
    size: u64,
    distance: u32,
    percent_alike: u32,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        #[cfg(feature = "elevated")]
        Commands::ElevatedScan => elevated::run()?,
        Commands::Version => {
            println!("winnow-core {}", winnow_core::version());
        }
        Commands::Scan {
            dirs,
            excludes,
            min_size,
            hidden,
            cross_filesystems,
            pretty,
        } => {
            let mut roots = Vec::new();
            for dir in dirs {
                if !dir.is_dir() {
                    bail!("{} is not a directory", dir.display());
                }
                roots.push(ScanRoot {
                    path: dir,
                    role: FolderRole::Normal,
                });
            }
            let config = ScanConfig {
                roots,
                excludes,
                min_size,
                include_hidden: hidden,
                follow_symlinks: false,
                cross_filesystems,
            };
            let (groups, summary) =
                Scanner::run_blocking(config).context("identical-files scan failed")?;
            let out = ScanJson { summary, groups };
            if pretty {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", serde_json::to_string(&out)?);
            }
        }
        Commands::Similar {
            dirs,
            threshold,
            pretty,
        } => {
            let mut paths = Vec::new();
            for dir in &dirs {
                if !dir.is_dir() {
                    bail!("{} is not a directory", dir.display());
                }
                collect_image_paths(dir, &mut paths);
            }
            let hashed = hash_images_parallel(&paths, |_, _, _| {});
            let groups = group_similar(&hashed, threshold);
            let out = SimilarJson {
                threshold,
                groups: groups
                    .into_iter()
                    .map(|g| SimilarGroupJson {
                        id: g.id.0,
                        reclaimable_bytes: g.reclaimable_bytes,
                        members: g
                            .members
                            .into_iter()
                            .map(|m| SimilarMemberJson {
                                path: m.image.path,
                                width: m.image.width,
                                height: m.image.height,
                                size: m.image.size,
                                distance: m.distance,
                                percent_alike: m.percent_alike,
                            })
                            .collect(),
                    })
                    .collect(),
            };
            if pretty {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", serde_json::to_string(&out)?);
            }
        }
        Commands::Catalog { db, action } => run_catalog(db, action)?,
    }
    Ok(())
}

fn print_json<T: Serialize>(value: &T, pretty: bool) -> Result<()> {
    if pretty {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        println!("{}", serde_json::to_string(value)?);
    }
    Ok(())
}

fn run_catalog(db: Option<PathBuf>, action: CatalogCommand) -> Result<()> {
    let path = match db {
        Some(path) => path,
        None => {
            winnow_core::catalog::default_db_path().context("could not find the data folder")?
        }
    };
    if winnow_core::upgrade::upgrade_needed(&path) {
        eprintln!(
            "Upgrading the catalog to the smaller layout. A copy of the old one is kept as {}.",
            winnow_core::upgrade::backup_path(&path).display()
        );
    }
    let last = std::cell::Cell::new(u64::MAX);
    let mut catalog = Catalog::open_with_progress(&path, &|done, total| {
        let pct = (done * 100).checked_div(total).unwrap_or(100);
        if pct != last.get() && pct % 5 == 0 {
            last.set(pct);
            eprintln!("  {pct}% ({done} of {total} files)");
        }
    })
    .context("could not open the catalog")?;
    match action {
        CatalogCommand::Add {
            mount,
            label,
            cross_filesystems,
            similar,
            quick_percent,
            index_only,
            exclude,
            no_default_excludes,
        } => {
            if !mount.is_dir() {
                bail!("{} is not a directory", mount.display());
            }
            let identity = detect_identity(&mount);
            let label = match label.or_else(|| suggest_label(&identity, None)) {
                Some(label) => label,
                None => bail!("no filesystem label found; pass --label"),
            };
            let id = catalog.upsert_disk(&label, &identity)?;
            eprintln!("Scanning {} as \"{label}\" …", mount.display());
            run_cli_scan(
                &catalog,
                id,
                mount,
                CatalogScanOptions {
                    cross_filesystems,
                    similar_hash: similar,
                    excludes: excludes_arg(exclude, no_default_excludes),
                    sample_pct: quick_percent,
                    index_only,
                    quick: false,
                    scope: None,
                },
            )?;
        }
        CatalogCommand::Resync {
            label,
            mount,
            similar,
            quick_percent,
            index_only,
            exclude,
            no_default_excludes,
            changed_folders,
            folder,
            no_subfolders,
        } => {
            let Some((id, identity)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            let mount = match mount {
                Some(m) => m,
                None => identity
                    .fs_uuid
                    .as_deref()
                    .and_then(winnow_core::find_mount)
                    .context("the disk is not mounted; pass its mount point")?,
            };
            catalog.check_mount(id, &detect_identity(&mount))?;
            // Without a flag, carry on in the mode the disk was last scanned with.
            let (stored_pct, stored_index) = catalog.disk_scan_mode(id)?.unwrap_or((0, false));
            let (quick_percent, index_only) = match (quick_percent, index_only) {
                (_, true) => (0, true),
                (Some(p), false) => (p, false),
                (None, false) => (stored_pct, stored_index),
            };
            eprintln!("Resyncing \"{label}\" from {} …", mount.display());
            let mount_for_scope = mount.clone();
            run_cli_scan(
                &catalog,
                id,
                mount,
                CatalogScanOptions {
                    cross_filesystems: false,
                    similar_hash: similar,
                    excludes: excludes_arg(exclude, no_default_excludes),
                    sample_pct: quick_percent,
                    index_only,
                    quick: changed_folders,
                    scope: folder.map(|f| winnow_core::ScanScope {
                        // A path inside the mount is taken as below the disk's root.
                        folder: f
                            .strip_prefix(mount_for_scope.to_string_lossy().as_ref())
                            .unwrap_or(&f)
                            .trim_matches('/')
                            .to_string(),
                        recursive: !no_subfolders,
                    }),
                },
            )?;
        }
        CatalogCommand::Excludes {
            label,
            set,
            defaults,
        } => {
            let Some((id, _)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            if defaults {
                let list: Vec<String> = winnow_core::DEFAULT_CATALOG_EXCLUDES
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
                catalog.set_disk_excludes(id, &list)?;
            } else if !set.is_empty() {
                catalog.set_disk_excludes(id, &set)?;
            }
            for p in catalog.disk_excludes(id)? {
                println!("{p}");
            }
            if defaults || !set.is_empty() {
                eprintln!(
                    "Saved. Files already in the shadow that match are dropped at the next resync."
                );
            }
        }
        CatalogCommand::Health {
            label,
            mount,
            device,
            sudo,
        } => {
            let Some((id, _)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            let device = match (device, mount) {
                (Some(d), _) => d,
                (None, Some(m)) => detect_drive_device(&m)
                    .with_context(|| format!("could not find the drive behind {}", m.display()))?,
                (None, None) => bail!("pass --mount or --device"),
            };
            let taken = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let (report, raw) = winnow_core::health::collect(&device, sudo, taken)?;
            let report = catalog.record_health(id, report, &raw)?;
            if report.verdict == winnow_core::Verdict::Unknown {
                eprintln!("No SMART data (not stored). Try --sudo, or the enclosure may hide it.");
            }
            print_json(&report, true)?;
        }
        CatalogCommand::Verify { label, mount } => {
            let Some((id, _)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            catalog.check_mount(id, &detect_identity(&mount))?;
            eprintln!("Verifying \"{label}\" from {} …", mount.display());
            let report = catalog.verify_disk(id, &mount, |done, total| {
                eprint!("\r  {} / {} MiB", done >> 20, total >> 20);
            })?;
            eprintln!();
            print_json(&report, true)?;
            if !report.is_clean() {
                std::process::exit(2);
            }
        }
        CatalogCommand::Detect { pretty } => print_json(&winnow_core::list_filesystems(), pretty)?,
        CatalogCommand::List { removed, pretty } => {
            if removed {
                print_json(&catalog.list_removed_disks()?, pretty)?
            } else {
                print_json(&catalog.list_disks()?, pretty)?
            }
        }
        CatalogCommand::Remove { label } => {
            let Some((id, _)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            catalog.remove_disk(id)?;
            eprintln!("Removed \"{label}\". Its files are kept; `catalog restore` brings it back.");
        }
        CatalogCommand::Restore { label } => {
            let Some((id, _)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            catalog.restore_disk(id)?;
            eprintln!("Restored \"{label}\".");
        }
        CatalogCommand::Rename { label, new_label } => {
            let Some((id, _)) = catalog.disk_by_label(&label)? else {
                bail!("no catalogued disk named \"{label}\"");
            };
            catalog.rename_disk(id, &new_label)?;
            eprintln!("Renamed \"{label}\" to \"{}\".", new_label.trim());
        }
        CatalogCommand::Search {
            query,
            limit,
            pretty,
        } => print_json(&catalog.search(&query, limit)?, pretty)?,
    }
    Ok(())
}

/// Run a scan on its worker thread and narrate it on stderr; the final report
/// goes to stdout as JSON. Exits with code 3 if the scan did not complete.
/// `--exclude` replaces the saved list; `--no-default-excludes` means an empty list;
/// neither keeps what the disk already uses.
fn excludes_arg(exclude: Vec<String>, none: bool) -> Option<Vec<String>> {
    if none {
        Some(Vec::new())
    } else if exclude.is_empty() {
        None
    } else {
        Some(exclude)
    }
}

fn run_cli_scan(
    catalog: &Catalog,
    id: winnow_core::DiskId,
    mount: PathBuf,
    options: CatalogScanOptions,
) -> Result<()> {
    use winnow_core::{CatalogEvent, CatalogStage};
    let (handle, rx) = catalog.start_scan(id, mount, options);
    let _ = handle; // Ctrl-C ends the process; saved batches are kept.
    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    while let Ok(event) = rx.recv_blocking() {
        match event {
            CatalogEvent::Stage(s) => eprintln!(
                "\n{}",
                match s {
                    CatalogStage::Walking => "Finding files …",
                    CatalogStage::Planning => "Comparing with the catalog …",
                    CatalogStage::Reading => "Reading files …",
                    CatalogStage::Saving => "Saving …",
                }
            ),
            CatalogEvent::Walk(w) => eprint!(
                "\r  {} folders, {} files, {:.0} MiB   ",
                w.dirs,
                w.files,
                mib(w.bytes)
            ),
            CatalogEvent::Plan(p) => eprintln!(
                "  {} new, {} changed, {} unchanged; reading {} files ({:.0} MiB)",
                p.added,
                p.modified,
                p.unchanged,
                p.to_read_files,
                mib(p.to_read_bytes)
            ),
            CatalogEvent::Progress(p) => eprint!(
                "\r  {:>3.0}%  {:.0} MiB/s  {}  {}   ",
                100.0 * p.bytes_done as f64 / p.bytes_total.max(1) as f64,
                mib(p.bytes_per_sec),
                p.eta_secs
                    .map(|s| format!("{}m{:02}s left", s / 60, s % 60))
                    .unwrap_or_default(),
                p.current
                    .chars()
                    .rev()
                    .take(40)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>()
            ),
            CatalogEvent::Issue(i) => eprintln!("\n  ! {}: {}", i.path, i.message),
            CatalogEvent::Finished(r) => {
                eprintln!();
                print_json(&r.stats, true)?;
                return Ok(());
            }
            CatalogEvent::Cancelled(r) | CatalogEvent::Interrupted(r) => {
                eprintln!(
                    "\nScan did not finish{}. What was saved is kept; run it again to resume.",
                    r.reason.map(|x| format!(" ({x})")).unwrap_or_default()
                );
                std::process::exit(3);
            }
        }
    }
    bail!("the scan ended unexpectedly")
}

fn collect_image_paths(root: &Path, out: &mut Vec<PathBuf>) {
    let walker = jwalk::WalkDir::new(root).skip_hidden(true);
    for entry in walker.into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if is_image_path(&path) {
            out.push(path);
        }
    }
}
