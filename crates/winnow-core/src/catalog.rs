//! Offline disk catalog: an inventory of every file on every disk you own.
//!
//! A disk is scanned while it is plugged in; the result (paths, sizes, BLAKE3
//! hashes) stays in a SQLite database so it can be searched and compared after
//! the disk goes back on the shelf. The catalog is read-only with respect to
//! the scanned disk: files are only ever opened for reading.
//!
//! Path: `$XDG_DATA_HOME/winnow/catalog.db` (this is user data, not a cache).

use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::health::{assess, HealthReport, Verdict};

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("could not resolve data directory")]
    BadDir,
    #[error("label \"{0}\" already belongs to a different disk")]
    LabelTaken(String),
    #[error("this is not the catalogued disk (expected filesystem {expected}, found {found})")]
    WrongDisk { expected: String, found: String },
    #[error("{0} is not a directory")]
    NotADirectory(PathBuf),
    #[error("a disk needs a name")]
    EmptyLabel,
    #[error("no such disk")]
    NoSuchDisk,
}

/// Row id of a disk in the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiskId(pub i64);

/// What we can learn about the physical disk behind a mount point.
///
/// Everything is optional: USB bridges often hide the serial, and some
/// filesystems have no UUID. The user-chosen label is the fallback identity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskIdentity {
    pub fs_uuid: Option<String>,
    pub fs_label: Option<String>,
    pub fs_type: Option<String>,
    pub drive_serial: Option<String>,
    pub wwn: Option<String>,
    pub model: Option<String>,
    pub size_bytes: Option<u64>,
    /// Plugged in over USB or otherwise removable. `None` when unknown (a folder
    /// scanned without a block device behind it, or an older catalog entry).
    #[serde(default)]
    pub external: Option<bool>,
    /// What kind of source this is, as detected when it was added (or as you
    /// corrected it). `None` for entries recorded before kinds existed.
    #[serde(default)]
    pub media: Option<MediaKind>,
    /// Spinning disk, SATA/USB SSD or NVMe, where the drive says so.
    #[serde(default)]
    pub tech: Option<DriveTech>,
}

/// How the drive stores data, from the kernel's rotational flag and bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveTech {
    Hdd,
    Ssd,
    Nvme,
}

impl DriveTech {
    pub fn as_str(self) -> &'static str {
        match self {
            DriveTech::Hdd => "hdd",
            DriveTech::Ssd => "ssd",
            DriveTech::Nvme => "nvme",
        }
    }

    pub fn from_db(s: &str) -> Option<DriveTech> {
        [DriveTech::Hdd, DriveTech::Ssd, DriveTech::Nvme]
            .into_iter()
            .find(|t| t.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            DriveTech::Hdd => "HDD",
            DriveTech::Ssd => "SSD",
            DriveTech::Nvme => "NVMe SSD",
        }
    }

    /// `rotational` is lsblk's ROTA flag; `None` when the drive does not say.
    ///
    /// DECISION: many USB enclosures report "not rotational" for a spinning disk,
    /// so behind USB the flag only counts when it says HDD; otherwise the model
    /// name decides, and an unrecognised model stays unknown instead of "SSD".
    pub fn classify(
        rotational: Option<bool>,
        transport: Option<&str>,
        model: &str,
    ) -> Option<DriveTech> {
        if transport == Some("nvme") {
            return Some(DriveTech::Nvme);
        }
        let model = model.to_lowercase();
        if model.contains("ssd") || model.contains("nvme") || model.contains("solid") {
            return Some(DriveTech::Ssd);
        }
        let numbered = |prefix: &str| {
            model.split_whitespace().any(|w| {
                w.strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            })
        };
        let named_hdd = [
            "hdd",
            "barracuda",
            "my passport",
            "elements",
            "expansion",
            "backup plus",
        ]
        .iter()
        .any(|w| model.contains(w))
            || numbered("st")
            || numbered("mk")
            || numbered("mq")
            || numbered("wd");
        if rotational == Some(true) || named_hdd {
            return Some(DriveTech::Hdd);
        }
        match (rotational, transport) {
            (Some(false), Some("usb")) | (None, _) => None,
            (Some(_), _) => Some(DriveTech::Ssd),
        }
    }
}

/// Kind and storage technology of the physical drive an lsblk node describes.
pub(crate) fn classify_drive(
    drive: &serde_json::Value,
    external: bool,
) -> (MediaKind, Option<DriveTech>) {
    let text = |k: &str| {
        drive
            .get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let name = text("name").unwrap_or_default();
    let transport = text("tran");
    let mmc_type = std::fs::read_to_string(format!("/sys/block/{name}/device/type"))
        .ok()
        .map(|t| t.trim().to_string());
    let rotational = drive.get("rota").map(|_| flag(drive, "rota"));
    let model = drive_model(text("vendor"), text("model")).unwrap_or_default();
    let mut kind = MediaKind::classify(
        &name,
        &model,
        transport.as_deref(),
        mmc_type.as_deref(),
        external,
    );
    // DECISION: a USB stick is guessed (USB + removable flag + flash + small); a
    // wrong guess only changes an icon and can be corrected by hand.
    let small = drive
        .get("size")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .is_none_or(|b| b <= 512_000_000_000);
    if kind == MediaKind::External
        && transport.as_deref() == Some("usb")
        && flag(drive, "rm")
        && rotational == Some(false)
        && small
    {
        kind = MediaKind::UsbStick;
    }
    let tech = match kind {
        MediaKind::SdCard | MediaKind::Phone | MediaKind::UsbStick => None,
        _ => DriveTech::classify(rotational, transport.as_deref(), &model),
    };
    (kind, tech)
}

/// What a catalogued source physically is. Shown as an icon in the list so a
/// phone backup, an SD card and a hard disk are told apart at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Internal,
    External,
    SdCard,
    UsbStick,
    Phone,
    Folder,
}

impl MediaKind {
    pub const ALL: [MediaKind; 6] = [
        MediaKind::External,
        MediaKind::Internal,
        MediaKind::SdCard,
        MediaKind::UsbStick,
        MediaKind::Phone,
        MediaKind::Folder,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Internal => "internal",
            MediaKind::External => "external",
            MediaKind::SdCard => "sd_card",
            MediaKind::UsbStick => "usb_stick",
            MediaKind::Phone => "phone",
            MediaKind::Folder => "folder",
        }
    }

    pub fn from_db(s: &str) -> Option<MediaKind> {
        MediaKind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Name for lists and tooltips.
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Internal => "Internal drive",
            MediaKind::External => "External drive",
            MediaKind::SdCard => "SD card",
            MediaKind::UsbStick => "USB flash drive",
            MediaKind::Phone => "Phone",
            MediaKind::Folder => "Folder",
        }
    }

    /// Guess from what the drive reports. `mmc_type` is the kernel's word for a
    /// card on an MMC bus: `SD` for a card, `MMC` for soldered-on eMMC storage.
    pub fn classify(
        drive_name: &str,
        vendor_model: &str,
        transport: Option<&str>,
        mmc_type: Option<&str>,
        external: bool,
    ) -> MediaKind {
        let text = vendor_model.to_lowercase();
        let reader = [
            "card reader",
            "sd/mmc",
            "multi-card",
            "multicard",
            "microsd",
            "sdxc",
        ];
        let phone = ["android", "iphone", "ipad", "phone", "pixel", "galaxy"];
        if drive_name.starts_with("mmcblk") || transport == Some("mmc") {
            // eMMC is the machine's own storage; anything else on that bus is a card.
            return if mmc_type == Some("MMC") {
                MediaKind::Internal
            } else {
                MediaKind::SdCard
            };
        }
        if external && reader.iter().any(|w| text.contains(w)) {
            MediaKind::SdCard
        } else if external && phone.iter().any(|w| text.contains(w)) {
            MediaKind::Phone
        } else if external {
            MediaKind::External
        } else {
            MediaKind::Internal
        }
    }

    /// A phone connected over MTP/PTP shows up as a GVFS mount, not a block device.
    pub fn of_path(path: &Path) -> Option<MediaKind> {
        let text = path.to_string_lossy();
        (text.contains("/gvfs/mtp:")
            || text.contains("/gvfs/gphoto2:")
            || text.contains("/gvfs/afc:"))
        .then_some(MediaKind::Phone)
    }
}

impl DiskIdentity {
    /// "External SSD", "Internal HDD", "SD card", …: the kind with the drive
    /// technology where it adds something.
    pub fn describe(&self) -> String {
        let kind = self.kind();
        match (kind, self.tech) {
            (MediaKind::External | MediaKind::Internal, Some(t)) => {
                let side = if kind == MediaKind::External {
                    "External"
                } else {
                    "Internal"
                };
                format!("{side} {}", t.label())
            }
            _ => kind.label().to_string(),
        }
    }

    /// The kind to show: the recorded one, else worked out from what is known.
    pub fn kind(&self) -> MediaKind {
        if let Some(k) = self.media {
            return k;
        }
        let has_device =
            self.fs_uuid.is_some() || self.drive_serial.is_some() || self.model.is_some();
        match (has_device, self.external) {
            (false, _) => MediaKind::Folder,
            (true, Some(true)) => MediaKind::External,
            (true, _) => MediaKind::Internal,
        }
    }
}

/// One disk with totals, for `catalog list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSummary {
    pub id: DiskId,
    pub label: String,
    pub identity: DiskIdentity,
    pub file_count: u64,
    pub total_bytes: u64,
    pub last_scanned: Option<i64>,
    /// Verdict of the newest SMART snapshot, if one was ever recorded.
    pub health: Option<Verdict>,
    /// When the disk's contents were last verified against the catalog.
    pub last_verified: Option<i64>,
    /// The newest scan did not finish (cancelled or interrupted): the shadow
    /// is partial, and syncing again resumes it.
    pub incomplete: bool,
    /// When it was taken off the list (see [`Catalog::remove_disk`]); `None` if listed.
    #[serde(default)]
    pub removed: Option<i64>,
}

/// Result of [`Catalog::verify_disk`]. Paths are relative to the disk root.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub checked: u64,
    pub ok: u64,
    pub bytes_read: u64,
    /// Same size and mtime as catalogued but different bytes: silent corruption.
    pub corrupt: Vec<String>,
    /// Size or mtime changed since cataloguing: a normal edit, not corruption.
    /// Re-run `catalog add` to update them.
    pub modified: Vec<String>,
    pub missing: Vec<String>,
    /// Read failed with an I/O error: a strong sign of a failing drive.
    pub unreadable: Vec<String>,
    /// Of `ok`, files checked only at their first and last megabytes (quick mode).
    /// Damage in the middle of those would not be seen.
    #[serde(default)]
    pub sampled: u64,
    /// Indexed without reading their contents, so there was nothing to check.
    #[serde(default)]
    pub not_fingerprinted: u64,
}

impl VerifyReport {
    /// True when nothing suggests data loss (edits are not a problem).
    pub fn is_clean(&self) -> bool {
        self.corrupt.is_empty() && self.missing.is_empty() && self.unreadable.is_empty()
    }
}

/// A file found by [`Catalog::search`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub disk: String,
    pub path: String,
    pub size: u64,
    pub blake3: String,
    /// Fingerprint covers only the first and last megabytes (quick mode): a
    /// probable match, not a proven one.
    #[serde(default)]
    pub sampled: bool,
}

/// Identical files on one disk: the same contents in two or more places.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskDuplicates {
    /// Size of each copy.
    pub size: u64,
    /// Paths on the disk, sorted. Hard links to one file count once.
    pub paths: Vec<String>,
    /// True when any copy was fingerprinted by sampling only: a probable match.
    pub probable: bool,
}

impl DiskDuplicates {
    /// Space freed by keeping a single copy.
    pub fn wasted(&self) -> u64 {
        self.size * (self.paths.len() as u64).saturating_sub(1)
    }
}

/// The duplicate groups of a disk, biggest waste first, with totals over all of them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DuplicateReport {
    pub groups: Vec<DiskDuplicates>,
    pub total_groups: u64,
    pub total_wasted: u64,
}

/// How many files directly inside a folder make it "dense" until the user says otherwise.
pub const DEFAULT_DENSE_FOLDER_FILES: u64 = 1000;

/// A ready-made search over one disk's catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suggestion {
    /// The biggest files first.
    LargeFiles,
    /// The folders holding the most data first (a folder counts everything below it).
    LargeFolders,
    /// Files of one type, biggest first.
    Category(crate::catalog_scan::FileCategory),
    /// Files whose contents are identical to another file on the same disk.
    Duplicates,
    /// Folders with a great many files directly inside them (not in subfolders),
    /// most files first. The threshold is a preference; see [`Catalog::dense_folders`].
    DenseFolders,
    /// Folders with no files anywhere below them.
    EmptyFolders,
    /// Vaults (EncFS, gocryptfs, …) that were sized but not scanned, biggest first.
    EncryptedFolders,
    /// Folders and files the last scan could not read (permissions, I/O errors).
    Unreadable,
}

/// One entry of a folder listing from the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    /// Path below the disk root, `/`-separated, no leading slash.
    pub path: String,
    pub is_dir: bool,
    /// File size, or for a folder the total of everything below it.
    pub size: u64,
    /// Files below a folder (0 for a file).
    pub files: u64,
    /// Modified time, nanoseconds since the epoch.
    pub mtime_ns: i64,
    /// For a folder holding an encrypted volume: the tool (EncFS, gocryptfs, ...).
    /// Its contents are sized but not listed.
    #[serde(default)]
    pub encrypted: Option<String>,
    /// Items at or below this entry that the last scan could not read (permission
    /// denied or an I/O error). They are not in the catalog.
    #[serde(default)]
    pub unreadable: u64,
    /// This very entry could not be read, so nothing inside it is recorded.
    #[serde(default)]
    pub blocked: bool,
    /// Why a folder was left out of the scan (its size is known, its contents are not).
    #[serde(default)]
    pub left_out: Option<String>,
}

/// A page of one folder's contents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirPage {
    /// Sub-folders (all of them, by name), then this page of files (by name).
    pub entries: Vec<DirEntry>,
    pub total_dirs: u64,
    pub total_files: u64,
}

/// Counters from one [`Catalog::scan_disk`] run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogScanStats {
    pub files: u64,
    pub bytes: u64,
    /// Files hashed this run.
    pub hashed: u64,
    /// Files whose hash was reused because size and mtime were unchanged.
    pub reused: u64,
    /// Files that could not be read; they are left out of the catalog.
    pub unreadable: u64,
    /// Catalog rows dropped because the file is gone from the disk.
    pub removed: u64,
    /// Files new to the catalog this run.
    #[serde(default)]
    pub added: u64,
    /// Files whose size or modified time changed since the last run.
    #[serde(default)]
    pub modified: u64,
}

/// Options for [`Catalog::scan_disk`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogScanOptions {
    /// Cross into other mounted filesystems below the root. Off by default.
    pub cross_filesystems: bool,
    /// Also compute a similar-image fingerprint for photos while reading them.
    /// Slower; lets later searches find resized or re-saved copies.
    pub similar_hash: bool,
    /// Folder and file patterns to leave out (gitignore-like, matched against the
    /// path below the disk root; a bare name matches at any depth). `None` uses
    /// the list saved for the disk, or [`DEFAULT_CATALOG_EXCLUDES`] for a new disk.
    /// `Some` replaces the saved list.
    pub excludes: Option<Vec<String>>,
    /// Fast mode: fingerprint only the first and last this-many percent of each file
    /// (at least 64 KiB and at most 8 MiB from each end), plus the size, instead of
    /// every byte. Files where that would not save at least half are read whole.
    /// 0 reads everything.
    pub sample_pct: u32,
    /// Record names, sizes, times and folders only; read no file contents. Fast
    /// even on slow disks with many small files. A later sync without this
    /// option fingerprints the files that were indexed this way.
    pub index_only: bool,
    /// Quick sync: look only inside folders whose modified date changed since the
    /// last sync. Finds new, renamed and deleted files fast, but not a file edited
    /// in place (its folder's date does not change), and keeps the sizes recorded
    /// for encrypted and left-out folders. Falls back to a full walk when the disk
    /// has no earlier sync to compare with.
    #[serde(default)]
    pub quick: bool,
    /// Rescan one folder only, leaving the rest of the disk's record as it is. Meant
    /// for "I deleted a file there": it reads that folder again whatever its date says.
    /// Needs an earlier sync of the whole disk. Takes the place of `quick`.
    #[serde(default)]
    pub scope: Option<ScanScope>,
}

/// One folder of a disk to rescan (see [`CatalogScanOptions::scope`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanScope {
    /// Path below the disk root, `/`-separated ("" is the whole disk).
    pub folder: String,
    /// Read the folders below it again too; otherwise only this folder's own list
    /// (folders already in the catalog below it are kept as they are).
    pub recursive: bool,
}

/// Left out of a disk's shadow unless you change the list: caches, version-control
/// data and dependency folders hold millions of files nobody needs to find by name.
pub const DEFAULT_CATALOG_EXCLUDES: &[&str] = &[
    ".cache",
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".gradle",
    ".npm",
    ".cargo/registry",
    // GNOME's own bookkeeping: thousands of odd "archive:host=…" names that only
    // clutter search.
    "gvfs-metadata",
];

pub struct Catalog {
    pub(crate) conn: Connection,
    pub(crate) path: PathBuf,
}

impl Catalog {
    /// Where this catalog's database file is.
    pub fn db_path(&self) -> &Path {
        &self.path
    }

    pub fn open_default() -> Result<Self, CatalogError> {
        Self::open(default_db_path()?)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, CatalogError> {
        Self::open_with_progress(path, &|_, _| {})
    }

    /// Like `open`, but reports (rows done, rows total) while an old catalog is
    /// rewritten into the current layout, which can take minutes on a big one.
    /// See `upgrade_needed` to find out beforehand.
    pub fn open_with_progress(
        path: impl AsRef<Path>,
        progress: &dyn Fn(u64, u64),
    ) -> Result<Self, CatalogError> {
        // Opening switches the journal mode and runs migrations. Two syncs
        // starting together can collide there, and SQLite reports that at once
        // instead of waiting, so try again a few times.
        let path = path.as_ref();
        let mut tries = 0;
        loop {
            match Self::open_once(path, progress) {
                Err(CatalogError::Sqlite(rusqlite::Error::SqliteFailure(e, _)))
                    if tries < 20
                        && matches!(
                            e.code,
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        ) =>
                {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(25 * tries));
                }
                other => return other,
            }
        }
    }

    fn open_once(path: &Path, progress: &dyn Fn(u64, u64)) -> Result<Self, CatalogError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS disks (
               id INTEGER PRIMARY KEY,
               label TEXT NOT NULL UNIQUE,
               fs_uuid TEXT,
               fs_label TEXT,
               fs_type TEXT,
               drive_serial TEXT,
               wwn TEXT,
               model TEXT,
               size_bytes INTEGER,
               added INTEGER NOT NULL,
               last_scanned INTEGER,
               excludes TEXT
             );
             CREATE TABLE IF NOT EXISTS health (
               id INTEGER PRIMARY KEY,
               disk_id INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
               taken INTEGER NOT NULL,
               verdict TEXT NOT NULL,
               summary TEXT NOT NULL,
               raw TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS verifies (
               id INTEGER PRIMARY KEY,
               disk_id INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
               taken INTEGER NOT NULL,
               report TEXT NOT NULL
             );",
        )?;
        crate::catalog_scan::migrate(&conn, progress)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Find the disk this identity belongs to, or create it.
    ///
    /// A disk matches by filesystem UUID when known, otherwise by label.
    /// A label that already belongs to a different disk is refused, so two
    /// physical disks can never be merged by accident.
    pub fn upsert_disk(
        &mut self,
        label: &str,
        identity: &DiskIdentity,
    ) -> Result<DiskId, CatalogError> {
        let by_uuid: Option<i64> = match &identity.fs_uuid {
            Some(uuid) => self
                .conn
                .query_row("SELECT id FROM disks WHERE fs_uuid = ?1", [uuid], |r| {
                    r.get(0)
                })
                .optional()?,
            None => None,
        };
        let by_label: Option<(i64, Option<String>)> = self
            .conn
            .query_row(
                "SELECT id, fs_uuid FROM disks WHERE label = ?1",
                [label],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let existing = match (by_uuid, by_label) {
            (Some(id), _) => Some(id),
            (None, Some((id, known_uuid))) => {
                // DECISION: same label but a different known UUID is a different disk.
                if known_uuid.is_some() && identity.fs_uuid.is_some() {
                    return Err(CatalogError::LabelTaken(label.to_string()));
                }
                Some(id)
            }
            (None, None) => None,
        };

        if let Some(id) = existing {
            self.conn.execute(
                "UPDATE disks SET
                   fs_uuid = COALESCE(?2, fs_uuid),
                   fs_label = COALESCE(?3, fs_label),
                   fs_type = COALESCE(?4, fs_type),
                   drive_serial = COALESCE(?5, drive_serial),
                   wwn = COALESCE(?6, wwn),
                   model = COALESCE(?7, model),
                   size_bytes = COALESCE(?8, size_bytes),
                   external = COALESCE(?9, external),
                   -- A kind you corrected by hand is kept: detection only fills a blank.
                   media = COALESCE(media, ?10),
                   tech = COALESCE(tech, ?11),
                   removed = NULL
                 WHERE id = ?1",
                params![
                    id,
                    identity.fs_uuid,
                    identity.fs_label,
                    identity.fs_type,
                    identity.drive_serial,
                    identity.wwn,
                    identity.model,
                    identity.size_bytes.map(|v| v as i64),
                    identity.external,
                    identity.media.map(MediaKind::as_str),
                    identity.tech.map(DriveTech::as_str),
                ],
            )?;
            return Ok(DiskId(id));
        }

        self.conn.execute(
            "INSERT INTO disks
               (label, fs_uuid, fs_label, fs_type, drive_serial, wwn, model, size_bytes, added,
                external, media, tech, uid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                label,
                identity.fs_uuid,
                identity.fs_label,
                identity.fs_type,
                identity.drive_serial,
                identity.wwn,
                identity.model,
                identity.size_bytes.map(|v| v as i64),
                unix_now(),
                identity.external,
                identity.media.map(MediaKind::as_str),
                identity.tech.map(DriveTech::as_str),
                crate::keys::disk_key(identity.fs_uuid.as_deref().unwrap_or(label)),
            ],
        )?;
        Ok(DiskId(self.conn.last_insert_rowid()))
    }

    /// Look a disk up by the label you gave it.
    pub fn disk_by_label(
        &self,
        label: &str,
    ) -> Result<Option<(DiskId, DiskIdentity)>, CatalogError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, fs_uuid, fs_label, fs_type, drive_serial, wwn, model, size_bytes,
                        external, media, tech
                 FROM disks WHERE label = ?1",
                [label],
                |r| {
                    Ok((
                        DiskId(r.get(0)?),
                        DiskIdentity {
                            fs_uuid: r.get(1)?,
                            fs_label: r.get(2)?,
                            fs_type: r.get(3)?,
                            drive_serial: r.get(4)?,
                            wwn: r.get(5)?,
                            model: r.get(6)?,
                            size_bytes: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
                            external: r.get(8)?,
                            media: r
                                .get::<_, Option<String>>(9)?
                                .and_then(|s| MediaKind::from_db(&s)),
                            tech: r
                                .get::<_, Option<String>>(10)?
                                .and_then(|s| DriveTech::from_db(&s)),
                        },
                    ))
                },
            )
            .optional()?)
    }

    /// Refuse to proceed when the mounted disk is not the catalogued one.
    ///
    /// Only a known filesystem UUID on both sides can prove a mismatch; when
    /// either is unknown the check passes and the label is trusted.
    pub fn check_mount(&self, disk: DiskId, mounted: &DiskIdentity) -> Result<(), CatalogError> {
        let stored: Option<String> =
            self.conn
                .query_row("SELECT fs_uuid FROM disks WHERE id = ?1", [disk.0], |r| {
                    r.get(0)
                })?;
        match (stored, &mounted.fs_uuid) {
            (Some(a), Some(b)) if a != *b => Err(CatalogError::WrongDisk {
                expected: a,
                found: b.clone(),
            }),
            _ => Ok(()),
        }
    }

    /// Store a SMART snapshot. The verdict is first re-assessed against the
    /// previous snapshot, so a worsening trend is flagged. Returns the report
    /// as stored. Snapshots without usable data are not stored.
    pub fn record_health(
        &mut self,
        disk: DiskId,
        mut report: HealthReport,
        raw: &str,
    ) -> Result<HealthReport, CatalogError> {
        if report.verdict == Verdict::Unknown {
            return Ok(report);
        }
        let previous = self.latest_health(disk)?;
        assess(&mut report, previous.as_ref());
        self.conn.execute(
            "INSERT INTO health (disk_id, taken, verdict, summary, raw) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                disk.0,
                report.taken,
                report.verdict.as_str(),
                serde_json::to_string(&report).map_err(std::io::Error::other)?,
                raw
            ],
        )?;
        Ok(report)
    }

    pub fn latest_health(&self, disk: DiskId) -> Result<Option<HealthReport>, CatalogError> {
        Ok(self.health_history(disk, 1)?.into_iter().next())
    }

    /// The smartctl `-d` type the newest reading used, so the next check can start
    /// with what worked (USB bridges only answer to the right one).
    pub fn last_health_type(&self, disk: DiskId) -> Option<String> {
        let raw: String = self
            .conn
            .query_row(
                "SELECT raw FROM health WHERE disk_id = ?1 ORDER BY taken DESC, id DESC LIMIT 1",
                [disk.0],
                |r| r.get(0),
            )
            .ok()?;
        crate::health::remembered_type(&raw)
    }

    /// Snapshots for a disk, newest first.
    pub fn health_history(
        &self,
        disk: DiskId,
        limit: usize,
    ) -> Result<Vec<HealthReport>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT summary FROM health WHERE disk_id = ?1 ORDER BY taken DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![disk.0, limit as i64], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(report) = serde_json::from_str(&row?) {
                out.push(report);
            }
        }
        Ok(out)
    }

    /// Re-read every catalogued file on the mounted disk and compare its hash
    /// with the one recorded when it was scanned. Nothing on the disk or in the
    /// file list is changed; only the run's result is stored.
    ///
    /// Files are read one at a time in path order, which is gentle on old
    /// spinning disks. `progress` gets (bytes read so far, total bytes).
    pub fn verify_disk(
        &mut self,
        disk: DiskId,
        root: &Path,
        progress: impl Fn(u64, u64),
    ) -> Result<VerifyReport, CatalogError> {
        if !root.is_dir() {
            return Err(CatalogError::NotADirectory(root.to_path_buf()));
        }
        let mut stmt = self.conn.prepare(
            "SELECT path, size, mtime_ns, hash, partial FROM files WHERE disk_id = ?1 ORDER BY path",
        )?;
        let rows: Vec<(String, u64, i64, Vec<u8>, i64)> = stmt
            .query_map([disk.0], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        let total: u64 = rows.iter().map(|r| read_cost(r.1, r.4.max(0) as u32)).sum();
        let mut report = VerifyReport::default();
        for (rel, size, mtime_ns, hash, partial) in rows {
            report.checked += 1;
            let abs = root.join(&rel);
            match fs::symlink_metadata(&abs) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    report.missing.push(rel);
                    continue;
                }
                Err(_) => {
                    report.unreadable.push(rel);
                    continue;
                }
                Ok(meta) => {
                    let mtime = meta
                        .mtime()
                        .saturating_mul(1_000_000_000)
                        .saturating_add(meta.mtime_nsec());
                    if !meta.is_file() || meta.len() != size || mtime != mtime_ns {
                        report.modified.push(rel);
                        continue;
                    }
                }
            }
            if partial < 0 {
                // Indexed without reading contents: nothing to compare against.
                report.not_fingerprinted += 1;
                continue;
            }
            let sample = partial as u32;
            match hash_file(&abs, size, sample) {
                Ok(now) if now.as_slice() == hash.as_slice() => {
                    report.ok += 1;
                    if is_sampled(size, sample) {
                        report.sampled += 1;
                    }
                }
                Ok(_) => report.corrupt.push(rel),
                Err(_) => report.unreadable.push(rel),
            }
            report.bytes_read += read_cost(size, sample);
            progress(report.bytes_read, total);
        }

        self.conn.execute(
            "INSERT INTO verifies (disk_id, taken, report) VALUES (?1, ?2, ?3)",
            params![
                disk.0,
                unix_now(),
                serde_json::to_string(&report).map_err(std::io::Error::other)?
            ],
        )?;
        Ok(report)
    }

    /// The newest verify run for a disk, with when it happened.
    pub fn latest_verify(&self, disk: DiskId) -> Result<Option<(i64, VerifyReport)>, CatalogError> {
        let row: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT taken, report FROM verifies WHERE disk_id = ?1 ORDER BY id DESC LIMIT 1",
                [disk.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(t, j)| serde_json::from_str(&j).ok().map(|r| (t, r))))
    }

    /// The fingerprinting mode the disk was last scanned with, so a resync after a
    /// restart carries on in the same mode: (sample percent, names only).
    /// `None` for a disk never scanned.
    pub fn disk_scan_mode(&self, disk: DiskId) -> Result<Option<(u32, bool)>, CatalogError> {
        disk_scan_mode(&self.conn, disk)
    }

    /// Where under its mount point the disk with this filesystem UUID was last
    /// synced from ("" for the top; `None` if not recorded yet, so resync once).
    pub fn root_rel_for_uuid(&self, fs_uuid: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT root_rel FROM disks WHERE fs_uuid = ?1",
                [fs_uuid],
                |r| r.get(0),
            )
            .ok()
            .flatten()
    }

    /// The patterns this disk is scanned with: the saved list, or the defaults
    /// if none was ever saved.
    pub fn disk_excludes(&self, disk: DiskId) -> Result<Vec<String>, CatalogError> {
        disk_excludes(&self.conn, disk)
    }

    /// Save the patterns for a disk. Takes effect at the next sync; files already
    /// in the shadow that now match are dropped when that sync completes.
    pub fn set_disk_excludes(&self, disk: DiskId, patterns: &[String]) -> Result<(), CatalogError> {
        set_disk_excludes(&self.conn, disk, patterns)
    }

    pub fn list_disks(&self) -> Result<Vec<DiskSummary>, CatalogError> {
        self.disks_where(false)
    }

    /// Disks taken off the list with [`Catalog::remove_disk`], still in the catalog.
    pub fn list_removed_disks(&self) -> Result<Vec<DiskSummary>, CatalogError> {
        self.disks_where(true)
    }

    /// Take a disk off the list without deleting what was recorded: its files stay in
    /// the catalog (but out of searches), so adding it back resyncs quickly.
    pub fn remove_disk(&self, disk: DiskId) -> Result<(), CatalogError> {
        let n = self.conn.execute(
            "UPDATE disks SET removed = ?2 WHERE id = ?1",
            params![disk.0, unix_now()],
        )?;
        (n > 0).then_some(()).ok_or(CatalogError::NoSuchDisk)
    }

    /// Put a removed disk back on the list, as it was.
    pub fn restore_disk(&self, disk: DiskId) -> Result<(), CatalogError> {
        let n = self.conn.execute(
            "UPDATE disks SET removed = NULL WHERE id = ?1",
            params![disk.0],
        )?;
        (n > 0).then_some(()).ok_or(CatalogError::NoSuchDisk)
    }

    /// Give a disk a new name. Names are unique across listed and removed disks.
    pub fn rename_disk(&self, disk: DiskId, label: &str) -> Result<(), CatalogError> {
        let label = label.trim();
        if label.is_empty() {
            return Err(CatalogError::EmptyLabel);
        }
        let taken: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM disks WHERE label = ?1 AND id != ?2)",
            params![label, disk.0],
            |r| r.get(0),
        )?;
        if taken {
            return Err(CatalogError::LabelTaken(label.to_string()));
        }
        let n = self.conn.execute(
            "UPDATE disks SET label = ?2 WHERE id = ?1",
            params![disk.0, label],
        )?;
        (n > 0).then_some(()).ok_or(CatalogError::NoSuchDisk)
    }

    /// Record whether a disk is external, learned while it is plugged in.
    pub fn set_disk_external(&self, disk: DiskId, external: bool) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE disks SET external = ?2 WHERE id = ?1",
            params![disk.0, external],
        )?;
        Ok(())
    }

    /// Set what kind of source this is (a correction by hand wins over detection).
    pub fn set_disk_media(&self, disk: DiskId, media: MediaKind) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE disks SET media = ?2 WHERE id = ?1",
            params![disk.0, media.as_str()],
        )?;
        Ok(())
    }

    /// Record the detected kind of an older entry, only if none is recorded yet.
    pub fn fill_disk_media(&self, disk: DiskId, media: MediaKind) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE disks SET media = COALESCE(media, ?2) WHERE id = ?1",
            params![disk.0, media.as_str()],
        )?;
        Ok(())
    }

    /// Record the drive technology of an older entry, only if none is recorded yet.
    pub fn fill_disk_tech(&self, disk: DiskId, tech: DriveTech) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE disks SET tech = COALESCE(tech, ?2) WHERE id = ?1",
            params![disk.0, tech.as_str()],
        )?;
        Ok(())
    }

    fn disks_where(&self, removed: bool) -> Result<Vec<DiskSummary>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT d.id, d.label, d.fs_uuid, d.fs_label, d.fs_type, d.drive_serial, d.wwn,
                    d.model, d.size_bytes, d.last_scanned,
                    -- Totals come from the folder table (one row), not a count over every
                    -- file; disks that have none yet (partial first scan) fall back to counting.
                    COALESCE((SELECT file_count FROM dirs r WHERE r.disk_id = d.id AND r.path = ''),
                             (SELECT COUNT(*) FROM files f WHERE f.disk_id = d.id)),
                    COALESCE((SELECT total_bytes FROM dirs r WHERE r.disk_id = d.id AND r.path = ''),
                             (SELECT COALESCE(SUM(size), 0) FROM files f WHERE f.disk_id = d.id)),
                    (SELECT verdict FROM health h WHERE h.disk_id = d.id
                       ORDER BY h.taken DESC, h.id DESC LIMIT 1),
                    (SELECT MAX(taken) FROM verifies v WHERE v.disk_id = d.id),
                    COALESCE((SELECT state != 'complete' FROM scan_runs s
                       WHERE s.disk_id = d.id ORDER BY s.id DESC LIMIT 1), 0),
                    d.external, d.removed, d.media, d.tech
             FROM disks d
             WHERE (d.removed IS NOT NULL) = ?1
             ORDER BY d.label",
        )?;
        let rows = stmt.query_map([removed], |r| {
            Ok(DiskSummary {
                id: DiskId(r.get(0)?),
                label: r.get(1)?,
                identity: DiskIdentity {
                    fs_uuid: r.get(2)?,
                    fs_label: r.get(3)?,
                    fs_type: r.get(4)?,
                    drive_serial: r.get(5)?,
                    wwn: r.get(6)?,
                    model: r.get(7)?,
                    size_bytes: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                    external: r.get(15)?,
                    media: r
                        .get::<_, Option<String>>(17)?
                        .and_then(|s| MediaKind::from_db(&s)),
                    tech: r
                        .get::<_, Option<String>>(18)?
                        .and_then(|s| DriveTech::from_db(&s)),
                },
                last_scanned: r.get(9)?,
                file_count: r.get::<_, i64>(10)? as u64,
                total_bytes: r.get::<_, i64>(11)? as u64,
                health: r
                    .get::<_, Option<String>>(12)?
                    .map(|s| Verdict::from_db(&s)),
                last_verified: r.get(13)?,
                incomplete: r.get::<_, bool>(14)?,
                removed: r.get(16)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Search every disk. A 64-character hex query matches by content hash
    /// (all copies of that file); anything else matches as a path substring.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, CatalogError> {
        self.search_in(None, query, limit)
    }

    /// The contents of one folder of a disk as recorded in the catalog, so it can
    /// be browsed with the disk unplugged. `dir` is "" for the top. Files come in
    /// pages because a single folder can hold hundreds of thousands.
    pub fn list_dir(
        &self,
        disk: DiskId,
        dir: &str,
        offset: usize,
        limit: usize,
    ) -> Result<DirPage, CatalogError> {
        self.list_dir_sorted(disk, dir, offset, limit, Sort::default())
    }

    /// As `list_dir`, in the order asked for (folders first, then files).
    pub fn list_dir_sorted(
        &self,
        disk: DiskId,
        dir: &str,
        offset: usize,
        limit: usize,
        sort: Sort,
    ) -> Result<DirPage, CatalogError> {
        let mut page = DirPage::default();
        // Folder lookups name the folder index (INDEXED BY): left to itself SQLite reads
        // the disk's whole primary key for each folder, which is 200 ms a folder at 1.3M files.
        let dir_id = crate::keys::dir_key(&crate::catalog_scan::disk_uid(&self.conn, disk)?, dir);
        let mut st = self.conn.prepare(&format!(
            "SELECT path, file_count, total_bytes, mtime_ns, encrypted, left_out FROM dirs
             WHERE disk_id = ?1 AND parent = ?2 ORDER BY {}",
            sort.order("path", "total_bytes", "mtime_ns")
        ))?;
        let rows = st.query_map(params![disk.0, dir], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        for row in rows {
            let (path, files, bytes, mtime_ns, encrypted, left_out) = row?;
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            page.entries.push(DirEntry {
                name,
                path,
                is_dir: true,
                size: bytes as u64,
                files: files as u64,
                mtime_ns,
                encrypted,
                unreadable: 0,
                blocked: false,
                left_out,
            });
        }
        page.total_dirs = page.entries.len() as u64;
        page.total_files = self.conn.query_row(
            "SELECT COUNT(*) FROM files INDEXED BY files_dir WHERE disk_id = ?1 AND dir_id = ?2",
            params![disk.0, dir_id.as_slice()],
            |r| r.get::<_, i64>(0),
        )? as u64;
        let mut st = self.conn.prepare(&format!(
            "SELECT path, size, mtime_ns FROM files INDEXED BY files_dir
             WHERE disk_id = ?1 AND dir_id = ?2
             ORDER BY {} LIMIT ?3 OFFSET ?4",
            sort.order("path", "size", "mtime_ns")
        ))?;
        let rows = st.query_map(
            params![
                disk.0,
                dir_id.as_slice(),
                limit.min(i64::MAX as usize) as i64,
                offset.min(i64::MAX as usize) as i64
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )?;
        for row in rows {
            let (path, size, mtime_ns) = row?;
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            page.entries.push(DirEntry {
                name,
                path,
                is_dir: false,
                size: size as u64,
                files: 0,
                mtime_ns,
                encrypted: None,
                unreadable: 0,
                blocked: false,
                left_out: None,
            });
        }
        // Mark folders the last scan could not (fully) read, so an empty-looking
        // folder is not mistaken for an empty one.
        let bad = self.unreadable_paths(disk)?;
        if !bad.is_empty() {
            for e in page.entries.iter_mut().filter(|e| e.is_dir) {
                let below = format!("{}/", e.path);
                e.blocked = bad.contains(&e.path);
                e.unreadable = bad
                    .iter()
                    .filter(|p| **p == e.path || p.starts_with(&below))
                    .count() as u64;
            }
        }
        Ok(page)
    }

    /// Files with an identical copy on the same disk, grouped. Empty files are ignored
    /// and hard links to one file count as one copy.
    pub fn duplicate_groups(
        &self,
        disk: DiskId,
        limit: usize,
    ) -> Result<DuplicateReport, CatalogError> {
        self.duplicate_groups_in(disk, "", limit)
    }

    /// As `duplicate_groups`, for copies that are both inside `folder` ("" is the disk).
    pub fn duplicate_groups_in(
        &self,
        disk: DiskId,
        folder: &str,
        limit: usize,
    ) -> Result<DuplicateReport, CatalogError> {
        let (sc2, extra2) = folder_scope(folder, "path", Some(2));
        let (sc3, extra3) = folder_scope(folder, "path", Some(3));
        // A copy is a distinct file: hard links share an inode and count once.
        const COPY: &str = "CASE WHEN nlink > 1 AND ino IS NOT NULL THEN 'i' || ino ELSE path END";
        let (total_groups, total_wasted): (i64, i64) = self.conn.query_row(
            &format!(
                "SELECT COUNT(*), COALESCE(SUM(w), 0) FROM (
                   SELECT MAX(size) * (COUNT(DISTINCT {COPY}) - 1) AS w FROM files
                   WHERE disk_id = ?1 AND partial >= 0 AND size > 0{sc2}
                   GROUP BY hash HAVING COUNT(DISTINCT {COPY}) > 1)"
            ),
            rusqlite::params_from_iter(
                std::iter::once(rusqlite::types::Value::from(disk.0)).chain(extra2),
            ),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut st = self.conn.prepare(&format!(
            "SELECT hash, size, path, partial, nlink, ino FROM files
             WHERE disk_id = ?1 AND partial >= 0 AND size > 0{sc3} AND hash IN (
               SELECT hash FROM files WHERE disk_id = ?1 AND partial >= 0 AND size > 0{sc3}
               GROUP BY hash HAVING COUNT(DISTINCT {COPY}) > 1
               ORDER BY MAX(size) * (COUNT(DISTINCT {COPY}) - 1) DESC LIMIT ?2)
             ORDER BY hash, path"
        ))?;
        let limit = limit.min(i64::MAX as usize) as i64;
        let values: Vec<rusqlite::types::Value> = [disk.0.into(), limit.into()]
            .into_iter()
            .chain(extra3)
            .collect();
        let rows = st.query_map(rusqlite::params_from_iter(values), |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })?;
        let mut groups: Vec<DiskDuplicates> = Vec::new();
        let mut current: Option<Vec<u8>> = None;
        let mut seen_inodes: Vec<i64> = Vec::new();
        for row in rows {
            let (hash, size, path, partial, nlink, ino) = row?;
            if current.as_ref() != Some(&hash) {
                current = Some(hash);
                seen_inodes.clear();
                groups.push(DiskDuplicates {
                    size,
                    paths: Vec::new(),
                    probable: false,
                });
            }
            let Some(group) = groups.last_mut() else {
                continue;
            };
            if let (Some(n), Some(i)) = (nlink, ino) {
                if n > 1 {
                    if seen_inodes.contains(&i) {
                        continue;
                    }
                    seen_inodes.push(i);
                }
            }
            group.probable |= partial > 0;
            group.paths.push(path);
        }
        groups.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then(a.paths.cmp(&b.paths)));
        Ok(DuplicateReport {
            groups,
            total_groups: total_groups as u64,
            total_wasted: total_wasted as u64,
        })
    }

    /// Run a [`Suggestion`] on one disk: files and folders, most interesting first.
    /// Folders that hold at least `min_files` files directly (files in subfolders do not
    /// count: a folder of folders is not dense, a folder of 40,000 photos is), most files
    /// first. `DirEntry::files` is that direct count and `size` what those files add up to.
    pub fn dense_folders(
        &self,
        disk: DiskId,
        min_files: u64,
        limit: usize,
    ) -> Result<Vec<DirEntry>, CatalogError> {
        self.dense_folders_in(disk, "", min_files, limit)
    }

    /// As `dense_folders`, only for folders below `folder` ("" is the whole disk).
    pub fn dense_folders_in(
        &self,
        disk: DiskId,
        folder: &str,
        min_files: u64,
        limit: usize,
    ) -> Result<Vec<DirEntry>, CatalogError> {
        let below = match folder.trim_matches('/') {
            "" => String::new(),
            f => format!("{f}/"),
        };
        let limit = limit.min(i64::MAX as usize) as i64;
        let min_files = min_files.min(i64::MAX as u64) as i64;
        // Counting needs only the (disk, folder) index; sizes are fetched for the few
        // folders that qualify, not for every file on the disk.
        let found: Vec<(Vec<u8>, i64)> = {
            let mut st = self.conn.prepare(
                "SELECT dir_id, COUNT(*) AS n FROM files INDEXED BY files_dir
                 WHERE disk_id = ?1
                 GROUP BY dir_id HAVING n >= ?2",
            )?;
            let rows = st.query_map(params![disk.0, min_files], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut sizes = self.conn.prepare(
            "SELECT COALESCE(SUM(size), 0) FROM files INDEXED BY files_dir
                 WHERE disk_id = ?1 AND dir_id = ?2",
        )?;
        // A folder's path is not stored beside its key: take it from one of its files.
        let mut anyone = self.conn.prepare(
            "SELECT path FROM files INDEXED BY files_dir
                 WHERE disk_id = ?1 AND dir_id = ?2 LIMIT 1",
        )?;
        let mut named: Vec<(String, i64, i64)> = Vec::with_capacity(found.len());
        for (key, n) in found {
            let file: String = anyone.query_row(params![disk.0, key], |r| r.get(0))?;
            if !crate::keys::parent_of(&file).starts_with(&below) {
                continue;
            }
            let size: i64 = sizes.query_row(params![disk.0, key], |r| r.get(0))?;
            named.push((crate::keys::parent_of(&file).to_string(), n, size));
        }
        named.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        named.truncate(limit.max(0) as usize);
        let mut dates = self
            .conn
            .prepare("SELECT mtime_ns FROM dirs WHERE disk_id = ?1 AND path = ?2")?;
        let mut out = Vec::with_capacity(named.len());
        for (path, n, size) in named {
            let mtime_ns: i64 = dates
                .query_row(params![disk.0, path], |r| r.get(0))
                .unwrap_or(0);
            out.push(DirEntry {
                name: if path.is_empty() {
                    "Top of disk".to_string()
                } else {
                    path.rsplit('/').next().unwrap_or(&path).to_string()
                },
                path,
                is_dir: true,
                size: size.max(0) as u64,
                files: n.max(0) as u64,
                mtime_ns,
                encrypted: None,
                unreadable: 0,
                blocked: false,
                left_out: None,
            });
        }
        Ok(out)
    }

    pub fn suggested(
        &self,
        disk: DiskId,
        what: Suggestion,
        limit: usize,
    ) -> Result<Vec<DirEntry>, CatalogError> {
        self.suggested_in(disk, "", what, limit)
    }

    /// As `suggested`, but only what lies inside `folder` ("" is the whole disk).
    pub fn suggested_in(
        &self,
        disk: DiskId,
        folder: &str,
        what: Suggestion,
        limit: usize,
    ) -> Result<Vec<DirEntry>, CatalogError> {
        let folder = folder.trim_matches('/');
        let limit = limit.min(i64::MAX as usize) as i64;
        let file = |r: &rusqlite::Row<'_>| -> rusqlite::Result<DirEntry> {
            let path: String = r.get(0)?;
            Ok(DirEntry {
                name: path.rsplit('/').next().unwrap_or(&path).to_string(),
                path,
                is_dir: false,
                size: r.get::<_, i64>(1)? as u64,
                files: 0,
                mtime_ns: r.get(2)?,
                encrypted: None,
                unreadable: 0,
                blocked: false,
                left_out: None,
            })
        };
        let dir = |r: &rusqlite::Row<'_>| -> rusqlite::Result<DirEntry> {
            let path: String = r.get(0)?;
            Ok(DirEntry {
                name: path.rsplit('/').next().unwrap_or(&path).to_string(),
                path,
                is_dir: true,
                size: r.get::<_, i64>(1)? as u64,
                files: r.get::<_, i64>(2)? as u64,
                mtime_ns: r.get(3)?,
                encrypted: r.get(4)?,
                unreadable: 0,
                blocked: false,
                left_out: None,
            })
        };
        match what {
            Suggestion::LargeFiles => {
                let (sc, extra) = folder_scope(folder, "path", Some(3));
                let mut st = self.conn.prepare(&format!(
                    "SELECT path, size, mtime_ns FROM files WHERE disk_id = ?1{sc}
                     ORDER BY size DESC LIMIT ?2"
                ))?;
                let values: Vec<rusqlite::types::Value> = [disk.0.into(), limit.into()]
                    .into_iter()
                    .chain(extra)
                    .collect();
                let rows = st.query_map(rusqlite::params_from_iter(values), file)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
            Suggestion::LargeFolders => {
                let (sc, extra) = folder_scope(folder, "path", Some(3));
                let mut st = self.conn.prepare(&format!(
                    "SELECT path, total_bytes, file_count, mtime_ns, encrypted FROM dirs
                     WHERE disk_id = ?1 AND path != '' AND left_out IS NULL{sc}
                     ORDER BY total_bytes DESC LIMIT ?2"
                ))?;
                let values: Vec<rusqlite::types::Value> = [disk.0.into(), limit.into()]
                    .into_iter()
                    .chain(extra)
                    .collect();
                let rows = st.query_map(rusqlite::params_from_iter(values), dir)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
            Suggestion::DenseFolders => {
                self.dense_folders_in(disk, folder, DEFAULT_DENSE_FOLDER_FILES, limit as usize)
            }
            Suggestion::Unreadable => {
                let below = format!("{folder}/");
                let paths = self.unreadable_paths(disk)?;
                let mut out = Vec::new();
                for path in paths
                    .into_iter()
                    .filter(|p| folder.is_empty() || p.starts_with(&below))
                    .take(limit as usize)
                {
                    let is_dir: bool = self.conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM dirs WHERE disk_id = ?1 AND path = ?2)",
                        params![disk.0, path],
                        |r| r.get(0),
                    )?;
                    out.push(DirEntry {
                        name: path.rsplit('/').next().unwrap_or(&path).to_string(),
                        path,
                        is_dir,
                        size: 0,
                        files: 0,
                        mtime_ns: 0,
                        encrypted: None,
                        unreadable: 1,
                        blocked: true,
                        left_out: None,
                    });
                }
                Ok(out)
            }
            Suggestion::EncryptedFolders => {
                let (sc, extra) = folder_scope(folder, "path", Some(3));
                let mut st = self.conn.prepare(&format!(
                    "SELECT path, total_bytes, file_count, mtime_ns, encrypted FROM dirs
                     WHERE disk_id = ?1 AND encrypted IS NOT NULL{sc}
                     ORDER BY total_bytes DESC LIMIT ?2"
                ))?;
                let values: Vec<rusqlite::types::Value> = [disk.0.into(), limit.into()]
                    .into_iter()
                    .chain(extra)
                    .collect();
                let rows = st.query_map(rusqlite::params_from_iter(values), dir)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
            Suggestion::EmptyFolders => {
                let (sc, extra) = folder_scope(folder, "path", Some(3));
                let mut st = self.conn.prepare(&format!(
                    "SELECT path, total_bytes, file_count, mtime_ns, encrypted FROM dirs
                     WHERE disk_id = ?1 AND path != '' AND file_count = 0 AND encrypted IS NULL AND left_out IS NULL{sc}
                     ORDER BY path COLLATE NOCASE LIMIT ?2"
                ))?;
                let values: Vec<rusqlite::types::Value> = [disk.0.into(), limit.into()]
                    .into_iter()
                    .chain(extra)
                    .collect();
                let rows = st.query_map(rusqlite::params_from_iter(values), dir)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
            Suggestion::Duplicates => {
                // Zero-byte files all share one hash and are not worth listing.
                let (sc, extra) = folder_scope(folder, "path", Some(3));
                let mut st = self.conn.prepare(&format!(
                    "SELECT path, size, mtime_ns FROM files
                     WHERE disk_id = ?1 AND partial >= 0 AND size > 0{sc} AND hash IN (
                       SELECT hash FROM files WHERE disk_id = ?1 AND partial >= 0 AND size > 0{sc}
                       GROUP BY hash HAVING COUNT(*) > 1)
                     ORDER BY size DESC, hash, path LIMIT ?2"
                ))?;
                let values: Vec<rusqlite::types::Value> = [disk.0.into(), limit.into()]
                    .into_iter()
                    .chain(extra)
                    .collect();
                let rows = st.query_map(rusqlite::params_from_iter(values), file)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
            Suggestion::Category(category) => {
                let exts = category.extensions();
                if exts.is_empty() {
                    return Ok(Vec::new());
                }
                let clause = vec!["lower(path) LIKE ? ESCAPE '\\'"; exts.len()].join(" OR ");
                let (sc, extra) = folder_scope(folder, "path", None);
                let sql = format!(
                    "SELECT path, size, mtime_ns FROM files WHERE disk_id = ?{sc} AND ({clause})
                     ORDER BY size DESC LIMIT ?"
                );
                let mut values: Vec<rusqlite::types::Value> = vec![disk.0.into()];
                values.extend(extra);
                values.extend(exts.iter().map(|e| format!("%.{e}").into()));
                values.push(limit.into());
                let mut st = self.conn.prepare(&sql)?;
                let rows = st.query_map(rusqlite::params_from_iter(values), file)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
        }
    }

    /// Encrypted folders on a disk: (path, tool, files, bytes), largest first.
    pub fn encrypted_folders(
        &self,
        disk: DiskId,
    ) -> Result<Vec<(String, String, u64, u64)>, CatalogError> {
        let mut st = self.conn.prepare(
            "SELECT path, encrypted, file_count, total_bytes FROM dirs
             WHERE disk_id = ?1 AND encrypted IS NOT NULL ORDER BY total_bytes DESC",
        )?;
        let rows = st.query_map([disk.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, i64>(3)? as u64,
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Like [`Catalog::search`], optionally limited to one disk.
    pub fn search_in(
        &self,
        disk: Option<DiskId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, CatalogError> {
        self.search_filtered(
            &SearchFilter {
                query: query.to_string(),
                disks: disk.map(|d| vec![d]),
                ..SearchFilter::default()
            },
            limit,
        )
    }

    /// Like `search_in`, but only inside `folder` (and below) of that disk.
    pub fn search_under(
        &self,
        disk: DiskId,
        folder: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, CatalogError> {
        self.search_filtered(
            &SearchFilter {
                query: query.to_string(),
                disks: Some(vec![disk]),
                folder: Some(folder.to_string()),
                ..SearchFilter::default()
            },
            limit,
        )
    }

    /// Search with filters. Words, wildcards and the hash query work as in
    /// [`Catalog::search`]; a hash query ignores the other filters, because it
    /// asks for every copy of one file.
    pub fn search_filtered(
        &self,
        filter: &SearchFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>, CatalogError> {
        self.search_cancellable(filter, limit, &AtomicBool::new(false))
    }

    /// Like [`Catalog::search_filtered`], and stops between disks once `cancel`
    /// is set (a newer search has replaced this one). A catalog can hold millions
    /// of rows, so disks are searched side by side on a few threads, each on its
    /// own connection; results come back in disk and path order.
    pub fn search_cancellable(
        &self,
        filter: &SearchFilter,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<SearchHit>, CatalogError> {
        let limit = limit.min(i64::MAX as usize) as i64;
        let map = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SearchHit> {
            let hash: Vec<u8> = r.get(3)?;
            Ok(SearchHit {
                disk: r.get(0)?,
                path: r.get(1)?,
                size: r.get::<_, i64>(2)? as u64,
                blake3: hex(&hash),
                sampled: r.get::<_, i64>(4)? > 0,
            })
        };
        if let Some(hash) = parse_hex_hash(filter.query.trim()) {
            let mut stmt = self.conn.prepare(
                "SELECT d.label, f.path, f.size, f.hash, f.partial FROM files f
                 JOIN disks d ON d.id = f.disk_id
                 WHERE f.hash = ?1 AND f.partial >= 0 AND d.removed IS NULL
                 ORDER BY d.label, f.path LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![hash.as_slice(), limit], map)?;
            return Ok(rows.collect::<Result<Vec<_>, _>>()?);
        }
        if filter.is_empty() {
            return Ok(Vec::new());
        }
        // ?1 is the limit and ?2 the disk; every other part is a parameter too.
        // Cheap tests come first (size, type); the slow text matching runs on
        // what is left. On millions of rows this order matters.
        let mut clauses: Vec<String> = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = vec![limit.into(), 0i64.into()];
        if let Some(min) = filter.min_size {
            args.push((min.min(i64::MAX as u64) as i64).into());
            clauses.push(format!("f.size >= ?{}", args.len()));
        }
        if let Some(max) = filter.max_size {
            args.push((max.min(i64::MAX as u64) as i64).into());
            clauses.push(format!("f.size <= ?{}", args.len()));
        }
        let clean = |list: &[String]| -> Vec<String> {
            list.iter()
                .map(|e| e.trim().trim_start_matches(['.', '*']).to_ascii_lowercase())
                .filter(|e| !e.is_empty())
                .collect()
        };
        for (list, negate) in [
            (clean(&filter.extensions), false),
            (clean(&filter.exclude_extensions), true),
        ] {
            if list.is_empty() {
                continue;
            }
            // Compare the end of the path with ".ext", one test per distinct
            // extension length (a pattern match per extension is far slower
            // over millions of rows).
            let mut by_len: std::collections::BTreeMap<usize, Vec<String>> = Default::default();
            for e in list {
                let dotted = format!(".{e}");
                by_len
                    .entry(dotted.chars().count())
                    .or_default()
                    .push(dotted);
            }
            let mut parts = Vec::new();
            for (len, list) in by_len {
                let mut marks = Vec::new();
                for d in list {
                    args.push(d.into());
                    marks.push(format!("?{}", args.len()));
                }
                parts.push(format!(
                    "lower(substr(f.path, -{len})) {} ({})",
                    if negate { "NOT IN" } else { "IN" },
                    marks.join(",")
                ));
            }
            // Wanted types: any one may match. Left-out types: none may match.
            clauses.push(format!(
                "({})",
                parts.join(if negate { " AND " } else { " OR " })
            ));
        }
        if let Some(folder) = filter.folder.as_deref().map(|f| f.trim_matches('/')) {
            if !folder.is_empty() {
                // Everything from "folder/" up to (not including) "folder0": '0' is the
                // character after '/', so this is exactly the folder's subtree.
                args.push(format!("{folder}/").into());
                clauses.push(format!("f.path >= ?{}", args.len()));
                args.push(format!("{folder}0").into());
                clauses.push(format!("f.path < ?{}", args.len()));
            }
        }
        // Words are all required (in any order); `*` stands for any text and `?`
        // for one character. Matching is case-insensitive for ASCII.
        let (wanted, unwanted) = search_patterns(&filter.query);
        for pattern in wanted {
            args.push(pattern.into());
            clauses.push(format!("f.path LIKE ?{} ESCAPE '\\'", args.len()));
        }
        for pattern in unwanted {
            args.push(pattern.into());
            clauses.push(format!("f.path NOT LIKE ?{} ESCAPE '\\'", args.len()));
        }
        let sql = format!(
            "SELECT d.label, f.path, f.size, f.hash, f.partial FROM files f
             JOIN disks d ON d.id = f.disk_id
             WHERE f.disk_id = ?2 AND {}d.removed IS NULL
             ORDER BY f.path LIMIT ?1",
            clauses
                .iter()
                .map(|c| format!("{c} AND "))
                .collect::<String>()
        );

        let ids: Vec<i64> = match &filter.disks {
            Some(list) => list.iter().map(|d| d.0).collect(),
            None => {
                let mut st = self
                    .conn
                    .prepare("SELECT id FROM disks WHERE removed IS NULL")?;
                let rows = st.query_map([], |r| r.get::<_, i64>(0))?;
                rows.collect::<Result<Vec<_>, _>>()?
            }
        };
        let search_disk = |conn: &Connection, id: i64| -> Result<Vec<SearchHit>, CatalogError> {
            let mut a = args.clone();
            a[1] = id.into();
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(a), map)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        };
        const WORKERS: usize = 4;
        let next = AtomicUsize::new(0);
        let work = |conn: &Connection| -> Result<Vec<SearchHit>, CatalogError> {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= ids.len() || cancel.load(Ordering::Relaxed) {
                    return Ok(out);
                }
                out.extend(search_disk(conn, ids[i])?);
            }
        };
        let mut hits: Vec<SearchHit> = if ids.len() <= 1 {
            work(&self.conn)?
        } else {
            let path = self.path.clone();
            std::thread::scope(|scope| {
                let helpers: Vec<_> = (1..WORKERS.min(ids.len()))
                    .map(|_| {
                        scope.spawn(|| -> Result<Vec<SearchHit>, CatalogError> {
                            let cat = Catalog::open(&path)?;
                            work(&cat.conn)
                        })
                    })
                    .collect();
                let mut all = work(&self.conn)?;
                for h in helpers {
                    match h.join() {
                        Ok(r) => all.extend(r?),
                        Err(_) => {
                            return Err(CatalogError::Io(std::io::Error::other(
                                "a search thread stopped",
                            )))
                        }
                    }
                }
                Ok::<_, CatalogError>(all)
            })?
        };
        hits.sort_by(|a, b| (&a.disk, &a.path).cmp(&(&b.disk, &b.path)));
        hits.truncate(limit as usize);
        Ok(hits)
    }
}

/// SQL that keeps `col` inside `folder` (below it, not the folder itself), and the
/// values for it. `first` numbers the parameters (`None` for plain `?`). Empty for the
/// top of the disk, so an unscoped query is exactly what it was.
fn folder_scope(
    folder: &str,
    col: &str,
    first: Option<usize>,
) -> (String, Vec<rusqlite::types::Value>) {
    let folder = folder.trim_matches('/');
    if folder.is_empty() {
        return (String::new(), Vec::new());
    }
    let (a, b) = match first {
        Some(n) => (format!("?{n}"), format!("?{}", n + 1)),
        None => ("?".into(), "?".into()),
    };
    // From "folder/" up to "folder0": '0' is the character after '/'.
    (
        format!(" AND {col} >= {a} AND {col} < {b}"),
        vec![format!("{folder}/").into(), format!("{folder}0").into()],
    )
}

/// What a folder listing is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortBy {
    #[default]
    Name,
    Size,
    Modified,
}

/// How a listing is ordered. Folders always come before files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
}

impl Sort {
    /// `ORDER BY` text for a listing: `size`/`mtime` are the column names to use,
    /// and the name always breaks ties so the order is stable between pages.
    fn order(&self, name: &str, size: &str, mtime: &str) -> String {
        let key = match self.by {
            SortBy::Name => format!("{name} COLLATE NOCASE"),
            SortBy::Size => size.to_string(),
            SortBy::Modified => mtime.to_string(),
        };
        let dir = if self.descending { "DESC" } else { "ASC" };
        format!("{key} {dir}, {name} COLLATE NOCASE ASC")
    }
}

/// What to look for in the catalog. Empty fields do not restrict anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilter {
    /// Words and wildcards, as typed in the search box.
    pub query: String,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// File extensions, with or without a dot; any one may match.
    pub extensions: Vec<String>,
    /// File extensions to leave out; a file with any one of them is skipped.
    pub exclude_extensions: Vec<String>,
    /// Only these disks; `None` is every disk.
    pub disks: Option<Vec<DiskId>>,
    /// Only files inside this folder and below it (a path relative to the disk
    /// root); `None` or "" is the whole disk. Meant for a single disk.
    pub folder: Option<String>,
}

impl SearchFilter {
    /// Nothing to search for: no words and no filter.
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty()
            && self.min_size.is_none()
            && self.max_size.is_none()
            && self.extensions.iter().all(|e| e.trim().is_empty())
            && self.exclude_extensions.iter().all(|e| e.trim().is_empty())
            && self.disks.is_none()
    }
}

/// LIKE patterns for a search box, as (words to find, words to leave out): one
/// per word, with `*` and `?` as wildcards. A word that starts with `-` (and
/// has more after it) is left out, as in `vpn -backup`.
fn search_patterns(query: &str) -> (Vec<String>, Vec<String>) {
    let (mut wanted, mut unwanted) = (Vec::new(), Vec::new());
    for word in query.split_whitespace() {
        let (negate, word) = match word.strip_prefix('-') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, word),
        };
        let mut p = String::from("%");
        for c in word.chars() {
            match c {
                '*' => p.push('%'),
                '?' => p.push('_'),
                '\\' | '%' | '_' => {
                    p.push('\\');
                    p.push(c);
                }
                c => p.push(c),
            }
        }
        p.push('%');
        if negate { &mut unwanted } else { &mut wanted }.push(p);
    }
    (wanted, unwanted)
}

const MIB: u64 = 1 << 20;
const KIB: u64 = 1 << 10;
/// Mixed into every sampled fingerprint so it can never equal a full-file hash.
const SAMPLE_DOMAIN: &[u8] = b"winnow-sampled-v2";

/// Smallest and largest slice taken from each end of a sampled file.
const MIN_SAMPLE: u64 = 64 * KIB;
const MAX_SAMPLE: u64 = 8 * MIB;

/// Bytes taken from each end of a file of `size` when sampling `pct` percent.
pub(crate) fn sample_len(size: u64, pct: u32) -> u64 {
    (size / 100 * pct as u64).clamp(MIN_SAMPLE, MAX_SAMPLE)
}

/// True if a file of `size` is fingerprinted from its ends only at `pct` percent:
/// only when that reads at most half of it. Smaller files are read whole.
pub(crate) fn is_sampled(size: u64, pct: u32) -> bool {
    pct > 0 && size >= 4 * sample_len(size, pct)
}

/// Bytes that fingerprinting a file will read.
pub(crate) fn read_cost(size: u64, pct: u32) -> u64 {
    if is_sampled(size, pct) {
        2 * sample_len(size, pct)
    } else {
        size
    }
}

/// BLAKE3 of the whole file, or (see [`is_sampled`]) of a domain tag, the size,
/// the first and the last `sample_pct` MiB. `before_read` is called before each
/// read and returns false to abort (then `Ok(None)`); `on_bytes` reports progress.
pub(crate) fn hash_stream(
    file: &mut fs::File,
    size: u64,
    sample_pct: u32,
    before_read: &mut dyn FnMut() -> bool,
    on_bytes: &mut dyn FnMut(u64),
) -> std::io::Result<Option<[u8; 32]>> {
    use std::io::{Seek, SeekFrom};
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; MIB as usize];
    // Reads up to `left` bytes into the hasher; Ok(false) means aborted.
    let mut span = |file: &mut fs::File,
                    hasher: &mut blake3::Hasher,
                    mut left: u64|
     -> std::io::Result<bool> {
        while left > 0 {
            if !before_read() {
                return Ok(false);
            }
            let want = left.min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            on_bytes(n as u64);
            left -= n as u64;
        }
        Ok(true)
    };
    if is_sampled(size, sample_pct) {
        let len = sample_len(size, sample_pct);
        hasher.update(SAMPLE_DOMAIN);
        hasher.update(&size.to_le_bytes());
        hasher.update(&sample_pct.to_le_bytes());
        if !span(file, &mut hasher, len)? {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(size - len))?;
        if !span(file, &mut hasher, len)? {
            return Ok(None);
        }
    } else if !span(file, &mut hasher, u64::MAX)? {
        return Ok(None);
    }
    Ok(Some(*hasher.finalize().as_bytes()))
}

/// Fingerprint of a file on disk, as the scanner would store it.
fn hash_file(path: &Path, size: u64, sample_pct: u32) -> std::io::Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    let hash = hash_stream(&mut file, size, sample_pct, &mut || true, &mut |_| {})?;
    hash.ok_or_else(|| std::io::Error::other("aborted"))
}

/// Best-effort identity of the disk that holds `path`, using `lsblk`.
///
/// Returns an empty identity when `lsblk` is missing or the path is not on a
/// block device (tmpfs, network mounts); the caller then relies on the label.
pub fn detect_identity(path: &Path) -> DiskIdentity {
    let Ok(meta) = fs::metadata(path) else {
        return DiskIdentity::default();
    };
    let dev = meta.dev();
    let (major, minor) = (dev_major(dev), dev_minor(dev));
    let mut identity = if crate::detect::in_flatpak() {
        // `lsblk` cannot read UUIDs or labels in the sandbox.
        crate::detect::sandbox_identity(path).unwrap_or_default()
    } else {
        match lsblk_json() {
            Some(json) => parse_lsblk(&json, major, minor),
            None => DiskIdentity::default(),
        }
    };
    // A phone mounted over MTP has no block device behind it.
    if identity.media.is_none() {
        identity.media = MediaKind::of_path(path);
    }
    identity
}

/// Flat `lsblk` listing as JSON, or `None` when `lsblk` is missing or fails.
pub(crate) fn lsblk_json() -> Option<Vec<u8>> {
    let output = Command::new("lsblk")
        .args([
            "-J",
            "-l",
            "-b",
            "-o",
            "NAME,MAJ:MIN,UUID,LABEL,FSTYPE,SERIAL,VENDOR,MODEL,WWN,SIZE,PKNAME,RM,HOTPLUG,TRAN,ROTA",
        ])
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// "Seagate FireCuda HDD": the vendor joined to the model, unless the model
/// already starts with it or the vendor is just the generic "ATA" bus name.
pub(crate) fn drive_model(vendor: Option<String>, model: Option<String>) -> Option<String> {
    let model = model?;
    match vendor {
        Some(v)
            if !v.eq_ignore_ascii_case("ata")
                && !model.to_lowercase().starts_with(&v.to_lowercase()) =>
        {
            Some(format!("{v} {model}"))
        }
        _ => Some(model),
    }
}

/// A recognisable default name for a disk: `Seagate FireCuda HDD (1X9Z) :: Media`.
///
/// Drive part: model plus the last four characters of its serial, which tells
/// apart two identical drives. Partition part: the filesystem label, else
/// `partition_fallback` (the UI passes the mount folder's name). Either part
/// is dropped when unknown; `None` when nothing is known.
pub fn suggest_label(identity: &DiskIdentity, partition_fallback: Option<&str>) -> Option<String> {
    let drive = identity.model.as_ref().map(|model| {
        match identity.drive_serial.as_deref().map(str::trim) {
            Some(serial) if !serial.is_empty() => {
                let tail: Vec<char> = serial.chars().rev().take(4).collect();
                let tail: String = tail.into_iter().rev().collect();
                format!("{model} ({tail})")
            }
            _ => model.clone(),
        }
    });
    let partition = identity
        .fs_label
        .clone()
        .or_else(|| partition_fallback.map(str::to_string))
        .filter(|p| !p.is_empty());
    match (drive, partition) {
        (Some(d), Some(p)) => Some(format!("{d} :: {p}")),
        (Some(d), None) => Some(d),
        (None, p) => p,
    }
}

/// Where a disk with this filesystem UUID is mounted right now, if anywhere.
pub fn find_mount(fs_uuid: &str) -> Option<PathBuf> {
    if crate::detect::in_flatpak() {
        return crate::detect::sandbox_mount(fs_uuid);
    }
    let output = Command::new("lsblk")
        .args(["-J", "-l", "-o", "UUID,MOUNTPOINTS"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_mount(&output.stdout, fs_uuid)
}

fn parse_mount(json: &[u8], fs_uuid: &str) -> Option<PathBuf> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    v.get("blockdevices")?
        .as_array()?
        .iter()
        .filter(|d| d.get("uuid").and_then(|u| u.as_str()) == Some(fs_uuid))
        .find_map(|d| {
            d.get("mountpoints")?
                .as_array()?
                .iter()
                .find_map(|m| m.as_str())
                .map(PathBuf::from)
        })
}

pub(crate) fn dev_major(dev: u64) -> u64 {
    ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)
}

pub(crate) fn dev_minor(dev: u64) -> u64 {
    (dev & 0xff) | ((dev >> 12) & !0xff)
}

fn parse_lsblk(json: &[u8], major: u64, minor: u64) -> DiskIdentity {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(json) else {
        return DiskIdentity::default();
    };
    let Some(devices) = value.get("blockdevices").and_then(|v| v.as_array()) else {
        return DiskIdentity::default();
    };
    let text = |d: &serde_json::Value, k: &str| -> Option<String> {
        d.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let wanted = format!("{major}:{minor}");
    let Some(part) = devices
        .iter()
        .find(|d| d.get("maj:min").and_then(|v| v.as_str()) == Some(wanted.as_str()))
    else {
        return DiskIdentity::default();
    };
    // Partitions have no serial/model; take them from the parent drive.
    let parent = text(part, "pkname").and_then(|name| {
        devices
            .iter()
            .find(|d| text(d, "name").as_deref() == Some(&name))
    });
    let drive = parent.unwrap_or(part);
    let size = |d: &serde_json::Value| {
        d.get("size").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
    };
    let external = flag(drive, "hotplug")
        || flag(drive, "rm")
        || flag(part, "hotplug")
        || text(drive, "tran").as_deref() == Some("usb");
    let (media, tech) = classify_drive(drive, external);
    DiskIdentity {
        fs_uuid: text(part, "uuid"),
        fs_label: text(part, "label"),
        fs_type: text(part, "fstype"),
        drive_serial: text(drive, "serial"),
        wwn: text(drive, "wwn"),
        model: drive_model(text(drive, "vendor"), text(drive, "model")),
        size_bytes: size(drive),
        external: Some(external),
        media: Some(media),
        tech,
    }
}

/// lsblk prints flags as booleans, numbers or "0"/"1" depending on its version.
fn flag(d: &serde_json::Value, key: &str) -> bool {
    match d.get(key) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(serde_json::Value::String(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn parse_hex_hash(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn default_db_path() -> Result<PathBuf, CatalogError> {
    let base = dirs::data_dir().ok_or(CatalogError::BadDir)?;
    Ok(base.join("winnow").join("catalog.db"))
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn scan(cat: &mut Catalog, id: DiskId, root: &Path) -> CatalogScanStats {
        cat.scan_disk(id, root, &CatalogScanOptions::default(), |_, _| {})
            .unwrap()
    }

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, Catalog, DiskId) {
        let data = tempdir().unwrap();
        let disk = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let id = cat
            .upsert_disk("shelf-1", &DiskIdentity::default())
            .unwrap();
        (data, disk, cat, id)
    }

    #[test]
    fn two_scans_can_write_to_one_catalog_at_the_same_time() {
        use crate::catalog_scan::CatalogEvent;
        let (_data, disk_a, mut cat, id_a) = setup();
        let disk_b = tempdir().unwrap();
        let id_b = cat
            .upsert_disk("shelf-2", &DiskIdentity::default())
            .unwrap();
        for i in 0..300 {
            fs::write(disk_a.path().join(format!("a{i}.txt")), format!("a{i}")).unwrap();
            fs::write(disk_b.path().join(format!("b{i}.txt")), format!("b{i}")).unwrap();
        }
        let options = CatalogScanOptions::default();
        let (_, rx_a) = cat.start_scan(id_a, disk_a.path().to_path_buf(), options.clone());
        let (_, rx_b) = cat.start_scan(id_b, disk_b.path().to_path_buf(), options);
        let done = |rx: async_channel::Receiver<CatalogEvent>| {
            std::thread::spawn(move || {
                while let Ok(ev) = rx.recv_blocking() {
                    match ev {
                        CatalogEvent::Finished(r) => return Some(r.stats.files),
                        CatalogEvent::Cancelled(_) | CatalogEvent::Interrupted(_) => return None,
                        _ => {}
                    }
                }
                None
            })
        };
        let (a, b) = (done(rx_a), done(rx_b));
        assert_eq!(a.join().unwrap(), Some(300));
        assert_eq!(b.join().unwrap(), Some(300));
    }

    #[test]
    fn scan_records_files_and_skips_symlinks() {
        let (_data, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("photos/2019")).unwrap();
        fs::write(disk.path().join("photos/2019/a.jpg"), b"aaaa").unwrap();
        fs::write(disk.path().join("b.txt"), b"bbbbbb").unwrap();
        std::os::unix::fs::symlink(disk.path().join("b.txt"), disk.path().join("link")).unwrap();

        let stats = scan(&mut cat, id, disk.path());
        assert_eq!(stats.files, 2);
        assert_eq!(stats.bytes, 10);
        assert_eq!(stats.hashed, 2);

        let disks = cat.list_disks().unwrap();
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].file_count, 2);
        assert_eq!(disks[0].total_bytes, 10);
        assert!(disks[0].last_scanned.is_some());
    }

    #[test]
    fn rescan_reuses_hashes_and_drops_removed_files() {
        let (_data, disk, mut cat, id) = setup();
        fs::write(disk.path().join("keep.bin"), b"keep").unwrap();
        fs::write(disk.path().join("gone.bin"), b"gone").unwrap();
        fs::write(disk.path().join("edit.bin"), b"v1").unwrap();
        scan(&mut cat, id, disk.path());

        fs::remove_file(disk.path().join("gone.bin")).unwrap();
        fs::write(disk.path().join("edit.bin"), b"version-two").unwrap();
        let stats = scan(&mut cat, id, disk.path());
        assert_eq!(stats.files, 2);
        assert_eq!(stats.hashed, 1, "only the edited file is re-read");
        assert_eq!(stats.reused, 1);
        assert_eq!(stats.removed, 1);
        assert!(cat.search("gone", 10).unwrap().is_empty());
    }

    #[test]
    fn search_understands_wildcards_and_several_words() {
        let (_data, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("Downloads/Fedora-KDE-37")).unwrap();
        fs::write(
            disk.path()
                .join("Downloads/Fedora-KDE-37/Fedora-KDE-37-1.7.iso"),
            b"x",
        )
        .unwrap();
        fs::write(disk.path().join("Downloads/notes.txt"), b"y").unwrap();
        fs::write(disk.path().join("50%_off.txt"), b"z").unwrap();
        scan(&mut cat, id, disk.path());
        let n = |q: &str| cat.search(q, 10).unwrap().len();
        assert_eq!(n("Fedora*.iso"), 1);
        assert_eq!(n("fedora kde iso"), 1, "words in any order, any case");
        assert_eq!(n("Fedora-KDE-37/Fedora-KDE-37-1.7.iso"), 1);
        assert_eq!(n("notes.tx?"), 1);
        assert_eq!(n("fedora notes"), 0, "every word must match");
        assert_eq!(n("50%_"), 1, "percent and underscore stay literal");
        assert_eq!(n("   "), 0);
    }

    #[test]
    fn a_search_can_stay_inside_one_folder() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("c.db")).unwrap();
        let id = cat.upsert_disk("d", &DiskIdentity::default()).unwrap();
        for (n, p) in [
            "work/a.txt",
            "work/sub/a.txt",
            "work2/a.txt",
            "other/a.txt",
            "a.txt",
        ]
        .iter()
        .enumerate()
        {
            cat.conn
                .execute(
                    "INSERT INTO files (disk_id, id, dir_id, path, size, mtime_ns, hash)
                     VALUES (?1, ?2, x'00', ?3, 1, 1, zeroblob(32))",
                    params![id.0, vec![n as u8; 16], p],
                )
                .unwrap();
        }
        let found = |folder: &str| -> Vec<String> {
            cat.search_under(id, folder, "a.txt", 50)
                .unwrap()
                .into_iter()
                .map(|h| h.path)
                .collect()
        };
        assert_eq!(found("work"), ["work/a.txt", "work/sub/a.txt"]);
        assert_eq!(found("work/"), ["work/a.txt", "work/sub/a.txt"]);
        assert_eq!(found("work/sub"), ["work/sub/a.txt"]);
        assert_eq!(found("").len(), 5, "the top of the disk is everything");
    }

    #[test]
    fn search_filters_by_size_type_and_disk() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let (a, b) = (tempdir().unwrap(), tempdir().unwrap());
        fs::write(a.path().join("movie.MKV"), vec![1u8; 5000]).unwrap();
        fs::write(a.path().join("disk.iso"), vec![2u8; 9000]).unwrap();
        fs::write(a.path().join("small.iso"), b"s").unwrap();
        fs::write(a.path().join("notes.txt"), vec![3u8; 100]).unwrap();
        fs::write(b.path().join("other.iso"), vec![4u8; 9000]).unwrap();
        let id_a = cat.upsert_disk("A", &DiskIdentity::default()).unwrap();
        let id_b = cat.upsert_disk("B", &DiskIdentity::default()).unwrap();
        scan(&mut cat, id_a, a.path());
        scan(&mut cat, id_b, b.path());
        let n = |f: SearchFilter| cat.search_filtered(&f, 50).unwrap().len();
        let base = SearchFilter::default();
        assert_eq!(n(base.clone()), 0, "no words and no filter finds nothing");
        let exts = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            n(SearchFilter {
                extensions: exts(&["iso"]),
                ..base.clone()
            }),
            3
        );
        assert_eq!(
            n(SearchFilter {
                extensions: exts(&[".ISO", "*.mkv"]),
                ..base.clone()
            }),
            4,
            "dots, stars and case do not matter; any extension may match"
        );
        assert_eq!(
            n(SearchFilter {
                extensions: exts(&["iso"]),
                min_size: Some(1000),
                ..base.clone()
            }),
            2
        );
        assert_eq!(
            n(SearchFilter {
                min_size: Some(100),
                max_size: Some(5000),
                ..base.clone()
            }),
            2
        );
        assert_eq!(
            n(SearchFilter {
                extensions: exts(&["iso"]),
                disks: Some(vec![id_b]),
                ..base.clone()
            }),
            1
        );
        assert_eq!(
            n(SearchFilter {
                disks: Some(vec![]),
                ..base.clone()
            }),
            0
        );
        assert_eq!(
            n(SearchFilter {
                query: "disk".into(),
                extensions: exts(&["iso"]),
                ..base
            }),
            1
        );
    }

    #[test]
    fn minus_leaves_out_words_and_types() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let a = tempdir().unwrap();
        fs::create_dir_all(a.path().join("backup")).unwrap();
        fs::write(a.path().join("vpn.conf"), b"1").unwrap();
        fs::write(a.path().join("vpn-logo.svg"), b"22").unwrap();
        fs::write(a.path().join("vpn.PNG"), b"333").unwrap();
        fs::write(a.path().join("backup/vpn.conf"), b"4444").unwrap();
        let id = cat.upsert_disk("A", &DiskIdentity::default()).unwrap();
        scan(&mut cat, id, a.path());
        let n = |q: &str, out: &[&str]| {
            cat.search_filtered(
                &SearchFilter {
                    query: q.into(),
                    exclude_extensions: out.iter().map(|s| s.to_string()).collect(),
                    ..SearchFilter::default()
                },
                50,
            )
            .unwrap()
            .len()
        };
        assert_eq!(n("vpn", &[]), 4);
        assert_eq!(n("vpn -svg", &[]), 3, "a word with a minus is left out");
        assert_eq!(n("vpn -backup", &[]), 3, "folders count as words too");
        assert_eq!(n("vpn -backup -svg", &[]), 2);
        assert_eq!(n("vpn", &["svg"]), 3);
        assert_eq!(
            n("vpn", &[".SVG", "*.png"]),
            2,
            "case and dots do not matter"
        );
        assert_eq!(
            n("vpn", &["svg", "conf"]),
            1,
            "every left-out type is skipped"
        );
        assert_eq!(
            n("", &["conf"]),
            2,
            "leaving a type out is a search by itself"
        );
        assert_eq!(n("-", &[]), 1, "a lone minus is just a dash to find");
    }

    #[test]
    fn search_by_name_and_by_hash_finds_copies_across_disks() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        fs::create_dir_all(b.path().join("backup")).unwrap();
        fs::write(a.path().join("trip.mov"), b"same-bytes").unwrap();
        fs::write(b.path().join("backup/trip-copy.mov"), b"same-bytes").unwrap();
        fs::write(b.path().join("100%_done.txt"), b"other").unwrap();
        let id_a = cat.upsert_disk("A", &DiskIdentity::default()).unwrap();
        let id_b = cat.upsert_disk("B", &DiskIdentity::default()).unwrap();
        scan(&mut cat, id_a, a.path());
        scan(&mut cat, id_b, b.path());

        let by_name = cat.search("trip", 10).unwrap();
        assert_eq!(by_name.len(), 2);
        let by_hash = cat.search(&by_name[0].blake3, 10).unwrap();
        let disks: Vec<_> = by_hash.iter().map(|h| h.disk.as_str()).collect();
        assert_eq!(disks, ["A", "B"]);

        // LIKE wildcards in the query are literal.
        assert_eq!(cat.search("100%", 10).unwrap().len(), 1);
        assert!(cat.search("%", 10).unwrap().len() == 1);
    }

    #[test]
    fn media_kinds_are_detected_stored_and_correctable() {
        let k = |name, model, tran, mmc, ext| MediaKind::classify(name, model, tran, mmc, ext);
        assert_eq!(k("mmcblk0", "", None, Some("SD"), false), MediaKind::SdCard);
        assert_eq!(
            k("mmcblk1", "", None, Some("MMC"), false),
            MediaKind::Internal
        );
        assert_eq!(
            k("sdb", "Generic Multi-Card", Some("usb"), None, true),
            MediaKind::SdCard
        );
        assert_eq!(
            k("sdc", "Google Pixel 8", Some("usb"), None, true),
            MediaKind::Phone
        );
        assert_eq!(
            k("sdd", "Seagate Expansion", Some("usb"), None, true),
            MediaKind::External
        );
        assert_eq!(
            k("sda", "Samsung SSD", Some("sata"), None, false),
            MediaKind::Internal
        );
        assert_eq!(
            MediaKind::of_path(Path::new("/run/user/1000/gvfs/mtp:host=Pixel_8/Internal")),
            Some(MediaKind::Phone)
        );
        assert_eq!(MediaKind::of_path(Path::new("/run/media/me/disk")), None);

        // No recorded kind: worked out from what is known.
        assert_eq!(DiskIdentity::default().kind(), MediaKind::Folder);

        let data = tempfile::tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let id = cat
            .upsert_disk(
                "card",
                &DiskIdentity {
                    media: Some(MediaKind::SdCard),
                    ..DiskIdentity::default()
                },
            )
            .unwrap();
        assert_eq!(
            cat.list_disks().unwrap()[0].identity.kind(),
            MediaKind::SdCard
        );
        // A correction survives the next detection.
        cat.set_disk_media(id, MediaKind::Phone).unwrap();
        cat.upsert_disk(
            "card",
            &DiskIdentity {
                media: Some(MediaKind::SdCard),
                ..DiskIdentity::default()
            },
        )
        .unwrap();
        assert_eq!(
            cat.list_disks().unwrap()[0].identity.kind(),
            MediaKind::Phone
        );
    }

    #[test]
    fn drive_technology_and_usb_sticks_come_from_lsblk_flags() {
        let drive = |j: &str| classify_drive(&serde_json::from_str(j).unwrap(), true);
        let hdd = r#"{"name":"sdq","tran":"usb","rm":false,"rota":true,"size":2000000000000}"#;
        assert_eq!(drive(hdd), (MediaKind::External, Some(DriveTech::Hdd)));
        // A USB bridge saying "not rotational" is not believed on its own...
        let bridge = r#"{"name":"sdq","tran":"usb","rm":false,"rota":false,"size":1000000000000}"#;
        assert_eq!(drive(bridge), (MediaKind::External, None));
        // ...the model name decides.
        let named = |model: &str| {
            drive(&format!(
                r#"{{"name":"sdq","tran":"usb","rm":false,"rota":false,"model":"{model}"}}"#
            ))
            .1
        };
        assert_eq!(named("My Passport 264F"), Some(DriveTech::Hdd));
        assert_eq!(named("FireCuda HDD"), Some(DriveTech::Hdd));
        assert_eq!(named("ST500LM000-1EJ162"), Some(DriveTech::Hdd));
        assert_eq!(named("TOSHIBA MK3261GSYFN"), Some(DriveTech::Hdd));
        assert_eq!(named("Samsung Portable SSD T7"), Some(DriveTech::Ssd));
        let stick = r#"{"name":"sdq","tran":"usb","rm":true,"rota":false,"size":64000000000}"#;
        assert_eq!(drive(stick), (MediaKind::UsbStick, None));
        let nvme = classify_drive(
            &serde_json::from_str(r#"{"name":"nvme0n1","tran":"nvme","rota":false}"#).unwrap(),
            false,
        );
        assert_eq!(nvme, (MediaKind::Internal, Some(DriveTech::Nvme)));
        let id = DiskIdentity {
            media: Some(MediaKind::External),
            tech: Some(DriveTech::Ssd),
            ..DiskIdentity::default()
        };
        assert_eq!(id.describe(), "External SSD");
        assert_eq!(DiskIdentity::default().describe(), "Folder");
    }

    #[test]
    fn removed_disks_keep_their_files_and_come_back_on_readd() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let ident = DiskIdentity {
            fs_uuid: Some("U1".into()),
            external: Some(true),
            ..DiskIdentity::default()
        };
        let id = cat.upsert_disk("blue", &ident).unwrap();
        cat.conn
            .execute(
                "INSERT INTO files (disk_id, id, dir_id, path, size, mtime_ns, hash)
                 VALUES (?1, x'01', x'02', 'a.txt', 1, 1, zeroblob(32))",
                [id.0],
            )
            .unwrap();
        assert_eq!(cat.search("a.txt", 10).unwrap().len(), 1);
        assert_eq!(cat.list_disks().unwrap()[0].identity.external, Some(true));

        cat.remove_disk(id).unwrap();
        assert!(cat.list_disks().unwrap().is_empty());
        let gone = cat.list_removed_disks().unwrap();
        assert_eq!((gone.len(), gone[0].label.as_str()), (1, "blue"));
        assert!(gone[0].removed.is_some());
        // Out of searches, but nothing was deleted.
        assert!(cat.search("a.txt", 10).unwrap().is_empty());
        let n: i64 = cat
            .conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);

        // Adding the same disk again finds it by filesystem and lists it as before.
        assert_eq!(cat.upsert_disk("whatever", &ident).unwrap(), id);
        assert_eq!(cat.list_disks().unwrap().len(), 1);
        assert_eq!(cat.search("a.txt", 10).unwrap().len(), 1);

        cat.remove_disk(id).unwrap();
        cat.restore_disk(id).unwrap();
        assert_eq!(cat.list_disks().unwrap().len(), 1);
    }

    #[test]
    fn rename_keeps_names_unique_and_non_empty() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let a = cat.upsert_disk("a", &DiskIdentity::default()).unwrap();
        let b = cat.upsert_disk("b", &DiskIdentity::default()).unwrap();
        cat.rename_disk(a, "  shelf-1 ").unwrap();
        assert_eq!(cat.list_disks().unwrap()[0].label, "b");
        assert!(matches!(
            cat.rename_disk(b, "shelf-1"),
            Err(CatalogError::LabelTaken(_))
        ));
        assert!(matches!(
            cat.rename_disk(b, "  "),
            Err(CatalogError::EmptyLabel)
        ));
        cat.rename_disk(b, "b").unwrap(); // its own name is fine
    }

    #[test]
    fn same_uuid_is_same_disk_and_label_clash_is_refused() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let ident = |u: &str| DiskIdentity {
            fs_uuid: Some(u.into()),
            ..DiskIdentity::default()
        };
        let first = cat.upsert_disk("old-name", &ident("U1")).unwrap();
        let again = cat.upsert_disk("renamed", &ident("U1")).unwrap();
        assert_eq!(first, again);
        assert_eq!(cat.list_disks().unwrap().len(), 1);

        let err = cat.upsert_disk("old-name", &ident("U2")).unwrap_err();
        assert!(matches!(err, CatalogError::LabelTaken(_)));
    }

    #[test]
    fn scan_rejects_non_directory() {
        let (_data, disk, mut cat, id) = setup();
        let file = disk.path().join("f");
        fs::write(&file, b"x").unwrap();
        let err = cat
            .scan_disk(id, &file, &CatalogScanOptions::default(), |_, _| {})
            .unwrap_err();
        assert!(matches!(err, CatalogError::NotADirectory(_)));
    }

    #[test]
    fn verify_detects_silent_corruption_but_not_edits() {
        let (_data, disk, mut cat, id) = setup();
        let good = disk.path().join("good.bin");
        let rot = disk.path().join("rot.bin");
        let edited = disk.path().join("edited.bin");
        let gone = disk.path().join("gone.bin");
        fs::write(&good, b"good-bytes").unwrap();
        fs::write(&rot, b"original!!").unwrap();
        fs::write(&edited, b"v1").unwrap();
        fs::write(&gone, b"bye").unwrap();
        scan(&mut cat, id, disk.path());

        // Bit rot: same length, mtime restored, different bytes.
        let mtime = fs::metadata(&rot).unwrap().modified().unwrap();
        fs::write(&rot, b"0riginal!!").unwrap();
        fs::File::options()
            .write(true)
            .open(&rot)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        fs::write(&edited, b"version-two").unwrap();
        fs::remove_file(&gone).unwrap();

        let report = cat.verify_disk(id, disk.path(), |_, _| {}).unwrap();
        assert_eq!(report.checked, 4);
        assert_eq!(report.ok, 1);
        assert_eq!(report.corrupt, ["rot.bin"]);
        assert_eq!(report.modified, ["edited.bin"]);
        assert_eq!(report.missing, ["gone.bin"]);
        assert!(!report.is_clean());
        assert!(cat.list_disks().unwrap()[0].last_verified.is_some());
        // Verify never rewrites the catalog.
        assert_eq!(cat.list_disks().unwrap()[0].file_count, 4);
    }

    #[test]
    fn verify_of_untouched_disk_is_clean() {
        let (_data, disk, mut cat, id) = setup();
        fs::write(disk.path().join("a"), b"aaa").unwrap();
        scan(&mut cat, id, disk.path());
        let report = cat.verify_disk(id, disk.path(), |_, _| {}).unwrap();
        assert!(report.is_clean());
        assert_eq!((report.ok, report.bytes_read), (1, 3));
    }

    #[test]
    fn check_mount_refuses_a_different_filesystem() {
        let data = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let ident = |u: Option<&str>| DiskIdentity {
            fs_uuid: u.map(String::from),
            ..DiskIdentity::default()
        };
        let id = cat.upsert_disk("d", &ident(Some("U1"))).unwrap();
        assert!(cat.check_mount(id, &ident(Some("U1"))).is_ok());
        assert!(cat.check_mount(id, &ident(None)).is_ok());
        assert!(matches!(
            cat.check_mount(id, &ident(Some("U2"))),
            Err(CatalogError::WrongDisk { .. })
        ));
    }

    #[test]
    fn health_history_flags_a_worsening_trend() {
        use crate::health::parse_smartctl;
        let (_data, _disk, mut cat, id) = setup();
        let snap = |realloc: u64, t: i64| {
            let json = format!(
                r#"{{"smart_status":{{"passed":true}},"ata_smart_attributes":{{"table":[
                {{"id":5,"raw":{{"value":{realloc}}}}}]}}}}"#
            );
            parse_smartctl(json.as_bytes(), "/dev/sdb", t).unwrap()
        };
        let first = cat.record_health(id, snap(8, 1), "{}").unwrap();
        assert_eq!(first.verdict, Verdict::Warning);
        let second = cat.record_health(id, snap(30, 2), "{}").unwrap();
        assert_eq!(second.verdict, Verdict::Failing);

        assert_eq!(cat.health_history(id, 10).unwrap().len(), 2);
        assert_eq!(cat.list_disks().unwrap()[0].health, Some(Verdict::Failing));

        // Snapshots with no data are not stored.
        let unknown = parse_smartctl(b"{}", "/dev/sdb", 3).unwrap();
        cat.record_health(id, unknown, "{}").unwrap();
        assert_eq!(cat.health_history(id, 10).unwrap().len(), 2);
    }

    #[test]
    fn lsblk_parse_takes_serial_from_parent_drive() {
        let json = br#"{"blockdevices":[
          {"name":"sdb","maj:min":"8:16","uuid":null,"label":null,"fstype":null,
           "serial":"WD-123","model":"WD Elements","wwn":"0x5000","size":2000398934016,"pkname":null},
          {"name":"sdb1","maj:min":"8:17","uuid":"AAAA-BBBB","label":"Photos","fstype":"ntfs",
           "serial":null,"model":null,"wwn":null,"size":2000396746752,"pkname":"sdb"}]}"#;
        let id = parse_lsblk(json, 8, 17);
        assert_eq!(id.fs_uuid.as_deref(), Some("AAAA-BBBB"));
        assert_eq!(id.fs_label.as_deref(), Some("Photos"));
        assert_eq!(id.drive_serial.as_deref(), Some("WD-123"));
        assert_eq!(id.model.as_deref(), Some("WD Elements"));
        assert_eq!(id.size_bytes, Some(2_000_398_934_016));
        assert_eq!(parse_lsblk(json, 9, 9), DiskIdentity::default());
    }

    #[test]
    fn find_mount_reads_lsblk_mountpoints() {
        let json = br#"{"blockdevices":[
          {"uuid":"A","mountpoints":[null]},
          {"uuid":"B","mountpoints":["/run/media/me/Photos"]}]}"#;
        assert_eq!(
            parse_mount(json, "B"),
            Some(PathBuf::from("/run/media/me/Photos"))
        );
        assert_eq!(parse_mount(json, "A"), None, "unmounted");
        assert_eq!(parse_mount(json, "Z"), None, "unknown");
    }

    #[test]
    fn suggested_label_is_drive_then_partition() {
        let id = DiskIdentity {
            model: drive_model(Some("Seagate ".trim().into()), Some("FireCuda HDD".into())),
            drive_serial: Some("00000000NAD31X9Z".into()),
            fs_label: Some("Se04.Media01".into()),
            ..DiskIdentity::default()
        };
        assert_eq!(
            suggest_label(&id, Some("mnt")).as_deref(),
            Some("Seagate FireCuda HDD (1X9Z) :: Se04.Media01")
        );
        let no_label = DiskIdentity {
            fs_label: None,
            ..id.clone()
        };
        assert_eq!(
            suggest_label(&no_label, Some("Media")).as_deref(),
            Some("Seagate FireCuda HDD (1X9Z) :: Media")
        );
        assert_eq!(
            suggest_label(&DiskIdentity::default(), Some("x")).as_deref(),
            Some("x")
        );
        assert_eq!(suggest_label(&DiskIdentity::default(), None), None);
    }

    #[test]
    fn vendor_is_not_repeated_or_generic() {
        assert_eq!(
            drive_model(Some("ATA".into()), Some("WDC WD20".into())).as_deref(),
            Some("WDC WD20")
        );
        assert_eq!(
            drive_model(Some("WD".into()), Some("WD Elements".into())).as_deref(),
            Some("WD Elements")
        );
        assert_eq!(drive_model(Some("Seagate".into()), None), None);
    }

    #[test]
    fn device_number_split_matches_linux_encoding() {
        // /dev/sdb1 is 8:17 → st_dev 0x811.
        assert_eq!((dev_major(0x811), dev_minor(0x811)), (8, 17));
    }
}

/// How the disk was last fingerprinted: (sample percent, names only). A new disk
/// has none yet, and callers use "every byte".
pub(crate) fn disk_scan_mode(
    conn: &Connection,
    disk: DiskId,
) -> Result<Option<(u32, bool)>, CatalogError> {
    let row: Option<(Option<i64>, Option<i64>)> = conn
        .query_row(
            "SELECT sample_pct, index_only FROM disks WHERE id = ?1",
            params![disk.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((Some(pct), index_only)) => Some((pct.max(0) as u32, index_only.unwrap_or(0) != 0)),
        _ => None,
    })
}

pub(crate) fn set_disk_scan_mode(
    conn: &Connection,
    disk: DiskId,
    sample_pct: u32,
    index_only: bool,
) -> Result<(), CatalogError> {
    conn.execute(
        "UPDATE disks SET sample_pct = ?2, index_only = ?3 WHERE id = ?1",
        params![disk.0, sample_pct as i64, index_only as i64],
    )?;
    Ok(())
}

pub(crate) fn disk_excludes(conn: &Connection, disk: DiskId) -> Result<Vec<String>, CatalogError> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT excludes FROM disks WHERE id = ?1",
            params![disk.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(match saved {
        Some(text) => text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
        None => DEFAULT_CATALOG_EXCLUDES
            .iter()
            .map(|s| s.to_string())
            .collect(),
    })
}

pub(crate) fn set_disk_excludes(
    conn: &Connection,
    disk: DiskId,
    patterns: &[String],
) -> Result<(), CatalogError> {
    let text = patterns
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    conn.execute(
        "UPDATE disks SET excludes = ?2 WHERE id = ?1",
        params![disk.0, text],
    )?;
    Ok(())
}
