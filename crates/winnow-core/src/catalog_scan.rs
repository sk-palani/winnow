//! Scanning a disk into its catalog shadow: live, resumable, and gentle.
//!
//! A scan has four visible phases: walking (find everything, stat only),
//! planning (what is new, changed or unchanged), reading (hash what needs it)
//! and saving (drop vanished files, rebuild folder totals). Progress streams
//! out as [`CatalogEvent`]s so a UI can show what is happening.
//!
//! **Resumable by construction.** Hashed files are written to the catalog in
//! small batches while reading. A cancelled, crashed or unplugged scan keeps
//! what it saved and deletes nothing; the next scan of the same disk finds
//! those files unchanged and carries on with the rest. Rows for files that
//! vanished from the disk are only removed when a scan completes in full.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use jwalk::WalkDir;
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::catalog::{
    hash_stream, is_sampled, read_cost, unix_now, Catalog, CatalogError, CatalogScanOptions,
    CatalogScanStats, DiskId, ScanScope,
};
use crate::config::ExcludeSet;
use crate::health::detect_drive_device;
use crate::image_hash::{hash_image, is_image_path};
use crate::walk::is_builtin_skip;

/// Rows written per transaction while reading.
const BATCH_ROWS: usize = 200;
/// Longest a finished hash waits in memory before it is saved.
const BATCH_SECS: u64 = 2;
/// Cap on listed changes / issues kept in a report.
const MAX_LISTED: usize = 200;
/// Images above this size are not decoded for the similar-image index.
const MAX_PHASH_BYTES: u64 = 256 << 20;

// ── public types ────────────────────────────────────────────────────────────

/// Coarse content type, from the file extension (no extra reading).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileCategory {
    Photos,
    Videos,
    Audio,
    Documents,
    Archives,
    /// Installer and virtual-disk images: large, and worth finding on their own.
    DiskImages,
    Other,
}

impl FileCategory {
    pub const ALL: [FileCategory; 7] = [
        FileCategory::Photos,
        FileCategory::Videos,
        FileCategory::Audio,
        FileCategory::Documents,
        FileCategory::Archives,
        FileCategory::DiskImages,
        FileCategory::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FileCategory::Photos => "Photos",
            FileCategory::Videos => "Videos",
            FileCategory::Audio => "Audio",
            FileCategory::Documents => "Documents",
            FileCategory::Archives => "Archives",
            FileCategory::DiskImages => "Disk images",
            FileCategory::Other => "Other",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FileCategory::Photos => "photos",
            FileCategory::Videos => "videos",
            FileCategory::Audio => "audio",
            FileCategory::Documents => "documents",
            FileCategory::Archives => "archives",
            FileCategory::DiskImages => "disk_images",
            FileCategory::Other => "other",
        }
    }

    pub fn from_db(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .unwrap_or(FileCategory::Other)
    }

    /// File extensions (lower case, no dot) that belong to this category.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            FileCategory::Photos => &[
                "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "tif", "tiff", "bmp", "raw",
                "cr2", "cr3", "nef", "arw", "dng", "orf", "rw2", "svg",
            ],
            FileCategory::Videos => &[
                "mp4", "mkv", "mov", "avi", "wmv", "flv", "webm", "m4v", "mpg", "mpeg", "3gp",
                "mts", "m2ts", "vob",
            ],
            FileCategory::Audio => &[
                "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "wma", "aiff",
            ],
            FileCategory::Documents => &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "txt",
                "md", "rtf", "csv", "epub", "mobi", "html", "htm",
            ],
            FileCategory::Archives => &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst"],
            FileCategory::DiskImages => &[
                "iso", "img", "dmg", "vmdk", "vdi", "vhd", "vhdx", "qcow", "qcow2", "wim", "nrg",
                "mdf", "toast",
            ],
            FileCategory::Other => &[],
        }
    }

    /// Category for a path, by extension.
    pub fn of(path: &str) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        let Some((_, ext)) = name.rsplit_once('.') else {
            return FileCategory::Other;
        };
        let ext = ext.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|c| c.extensions().contains(&ext.as_str()))
            .unwrap_or(FileCategory::Other)
    }
}

/// Files and bytes of one category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeStat {
    pub category: FileCategory,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogStage {
    Walking,
    Planning,
    Reading,
    Saving,
}

/// What the walk phase has found so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalkProgress {
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
    /// Folder being walked, relative to the disk root.
    pub current: String,
    pub types: Vec<TypeStat>,
}

/// The result of planning: how much there is to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanPlan {
    pub files: u64,
    pub bytes: u64,
    /// Files not in the catalog yet.
    pub added: u64,
    /// Files whose size or modified time changed since the last sync.
    pub modified: u64,
    pub unchanged: u64,
    /// Files that will be read now (added + modified + any index backfill).
    pub to_read_files: u64,
    pub to_read_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanProgress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Read speed over the last few seconds.
    pub bytes_per_sec: u64,
    pub eta_secs: Option<u64>,
    /// Active reading time, not counting pauses.
    pub elapsed_secs: u64,
    /// File being read, relative to the disk root.
    pub current: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// Could not be read (permissions, vanished mid-scan).
    Unreadable,
    /// The drive reported an I/O error: a health warning.
    IoError,
    /// Left out on purpose (trash, another filesystem).
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIssue {
    pub kind: IssueKind,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub kind: ChangeKind,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Complete,
    Cancelled,
    /// Stopped by something other than the user, e.g. the disk was unplugged.
    Interrupted,
}

/// Summary of one scan run, kept in the catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanReport {
    pub state: RunState,
    pub reason: Option<String>,
    pub started: i64,
    pub finished: i64,
    pub stats: CatalogScanStats,
    /// Seconds spent reading (pauses excluded).
    pub read_secs: f64,
    pub avg_bytes_per_sec: u64,
    /// Read errors the drive itself reported.
    pub io_errors: u64,
    pub fs_total: Option<u64>,
    pub fs_used: Option<u64>,
    pub fs_free: Option<u64>,
    /// First changed paths, for the "what changed" list.
    pub changes: Vec<Change>,
    pub issue_count: u64,
    /// Read speed samples, one per ~5 s, in bytes/s.
    pub speed_samples: Vec<u64>,
    pub types: Vec<TypeStat>,
    /// This was a quick sync: folders whose date had not changed were not looked at.
    #[serde(default)]
    pub quick: bool,
    /// Set when only one folder was rescanned: its path below the disk root ("" is the root).
    #[serde(default)]
    pub folder: Option<String>,
}

/// Live events from a running scan. Serializable so a scan can run in another
/// process and report back as one JSON object per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CatalogEvent {
    Stage(CatalogStage),
    Walk(WalkProgress),
    Plan(ScanPlan),
    Progress(ScanProgress),
    Issue(ScanIssue),
    Finished(ScanReport),
    Cancelled(ScanReport),
    Interrupted(ScanReport),
}

/// Pause, resume and cancel a running scan.
#[derive(Clone, Default)]
pub struct CatalogScanHandle {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

impl CatalogScanHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn pause(&self) {
        self.pause.store(true, Ordering::Relaxed);
    }
    pub fn resume(&self) {
        self.pause.store(false, Ordering::Relaxed);
    }
    pub fn is_paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

// ── entry points on Catalog ─────────────────────────────────────────────────

impl Catalog {
    /// Start a scan on a background thread and return its control handle and
    /// event stream. The thread opens its own connection to the catalog file.
    pub fn start_scan(
        &self,
        disk: DiskId,
        root: PathBuf,
        options: CatalogScanOptions,
    ) -> (CatalogScanHandle, async_channel::Receiver<CatalogEvent>) {
        let handle = CatalogScanHandle::default();
        let (tx, rx) = async_channel::unbounded();
        let (db, ctl) = (self.path.clone(), handle.clone());
        std::thread::spawn(move || {
            let emit = |ev: CatalogEvent| {
                let _ = tx.try_send(ev);
            };
            let result = Catalog::open(&db)
                .and_then(|mut cat| run_scan(&mut cat.conn, disk, &root, &options, &ctl, &emit));
            if let Err(e) = result {
                // The scan could not even start; surface it as an interruption.
                let mut report = empty_report(RunState::Interrupted);
                report.reason = Some(e.to_string());
                emit(CatalogEvent::Interrupted(report));
            }
        });
        (handle, rx)
    }

    /// Blocking scan for the CLI and tests. `progress` gets (files done,
    /// files to read) while reading.
    pub fn scan_disk(
        &mut self,
        disk: DiskId,
        root: &Path,
        options: &CatalogScanOptions,
        progress: impl Fn(u64, u64),
    ) -> Result<CatalogScanStats, CatalogError> {
        let ctl = CatalogScanHandle::default();
        let emit = |ev: CatalogEvent| {
            if let CatalogEvent::Progress(p) = ev {
                progress(p.files_done, p.files_total);
            }
        };
        let report = run_scan(&mut self.conn, disk, root, options, &ctl, &emit)?;
        Ok(report.stats)
    }

    /// Past scan runs of a disk, newest first.
    pub fn scan_history(
        &self,
        disk: DiskId,
        limit: usize,
    ) -> Result<Vec<ScanReport>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT report FROM scan_runs WHERE disk_id = ?1 AND report IS NOT NULL
             ORDER BY id DESC LIMIT ?2",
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

    pub fn latest_scan(&self, disk: DiskId) -> Result<Option<ScanReport>, CatalogError> {
        Ok(self.scan_history(disk, 1)?.into_iter().next())
    }

    /// The disk's content breakdown by type, from its last complete scan.
    pub fn disk_types(&self, disk: DiskId) -> Result<Vec<TypeStat>, CatalogError> {
        let mut stmt = self
            .conn
            .prepare("SELECT category, files, bytes FROM disk_types WHERE disk_id = ?1")?;
        let rows = stmt.query_map([disk.0], |r| {
            Ok(TypeStat {
                category: FileCategory::from_db(&r.get::<_, String>(0)?),
                files: r.get::<_, i64>(1)? as u64,
                bytes: r.get::<_, i64>(2)? as u64,
            })
        })?;
        let mut out = rows.collect::<Result<Vec<_>, _>>()?;
        out.sort_by_key(|t| std::cmp::Reverse(t.bytes));
        Ok(out)
    }

    /// Paths the newest scan could not read, relative to the disk root.
    pub fn unreadable_paths(&self, disk: DiskId) -> Result<Vec<String>, CatalogError> {
        let mut st = self.conn.prepare(
            "SELECT path FROM scan_issues
             WHERE kind IN ('unreadable', 'io_error')
               AND run_id = (SELECT MAX(id) FROM scan_runs WHERE disk_id = ?1)
             ORDER BY path COLLATE NOCASE LIMIT 5000",
        )?;
        let rows = st.query_map([disk.0], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Problems logged by the newest scan run (unreadable files, I/O errors,
    /// skipped folders).
    pub fn latest_issues(&self, disk: DiskId) -> Result<Vec<ScanIssue>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, path, message FROM scan_issues
             WHERE run_id = (SELECT MAX(id) FROM scan_runs WHERE disk_id = ?1)
             ORDER BY rowid LIMIT 2000",
        )?;
        let rows = stmt.query_map([disk.0], |r| {
            let kind: String = r.get(0)?;
            Ok(ScanIssue {
                kind: match kind.as_str() {
                    "io_error" => IssueKind::IoError,
                    "skipped" => IssueKind::Skipped,
                    _ => IssueKind::Unreadable,
                },
                path: r.get(1)?,
                message: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Drive layout (all partitions, including ones not catalogued) as seen at
    /// the last complete scan: lsblk JSON.
    pub fn disk_layout(&self, disk: DiskId) -> Result<Option<String>, CatalogError> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row(
                "SELECT json FROM disk_layout WHERE disk_id = ?1",
                [disk.0],
                |r| r.get(0),
            )
            .optional()?)
    }
}

impl ScanReport {
    /// A report for a scan that never got going, with the reason shown to the user.
    pub fn interrupted(reason: &str) -> ScanReport {
        let mut report = empty_report(RunState::Interrupted);
        report.reason = Some(reason.to_string());
        report
    }
}

pub(crate) fn empty_report(state: RunState) -> ScanReport {
    let now = unix_now();
    ScanReport {
        state,
        reason: None,
        started: now,
        finished: now,
        stats: CatalogScanStats::default(),
        read_secs: 0.0,
        avg_bytes_per_sec: 0,
        io_errors: 0,
        fs_total: None,
        fs_used: None,
        fs_free: None,
        changes: Vec::new(),
        issue_count: 0,
        speed_samples: Vec::new(),
        types: Vec::new(),
        quick: false,
        folder: None,
    }
}

// ── schema ──────────────────────────────────────────────────────────────────

/// Create the tables added after the first release and upgrade older files.
pub(crate) fn migrate(conn: &Connection, progress: &dyn Fn(u64, u64)) -> Result<(), CatalogError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // A catalog from before version 8 keys its file rows by path text. Its steps
    // below run first, then `crate::upgrade` rewrites the table (last in this function).
    let old_layout = crate::upgrade::has_old_files_table(conn)?;
    if !old_layout {
        conn.execute_batch(crate::upgrade::FILES_V8)?;
    }
    if old_layout && version < 2 {
        conn.execute_batch(
            "ALTER TABLE files ADD COLUMN dir TEXT;
             ALTER TABLE files ADD COLUMN ino INTEGER;
             ALTER TABLE files ADD COLUMN nlink INTEGER;
             ALTER TABLE files ADD COLUMN seen_run INTEGER;
             ALTER TABLE files ADD COLUMN phash BLOB;",
        )?;
        // Version 1 rows have no folder column: fill it in.
        let rows: Vec<(i64, String)> = {
            let mut stmt = conn.prepare("SELECT disk_id, path FROM files")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let tx = conn.unchecked_transaction()?;
        {
            let mut up =
                tx.prepare("UPDATE files SET dir = ?3 WHERE disk_id = ?1 AND path = ?2")?;
            for (disk, path) in &rows {
                up.execute(params![disk, path, parent_of(path)])?;
            }
        }
        tx.commit()?;
    }
    if old_layout {
        conn.execute_batch("CREATE INDEX IF NOT EXISTS files_size ON files(disk_id, size DESC);")?;
    }
    let has_partial = !old_layout
        || conn
            .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'partial'")?
            .exists([])?;
    if !has_partial {
        // 0 = whole file read, N > 0 = first and last N MiB only, -1 = not read.
        conn.execute_batch("ALTER TABLE files ADD COLUMN partial INTEGER NOT NULL DEFAULT 0;")?;
    }
    let has_excludes = conn
        .prepare("SELECT 1 FROM pragma_table_info('disks') WHERE name = 'excludes'")?
        .exists([])?;
    if !has_excludes {
        conn.execute_batch("ALTER TABLE disks ADD COLUMN excludes TEXT;")?;
    }
    if old_layout {
        conn.execute_batch("CREATE INDEX IF NOT EXISTS files_dir ON files(disk_id, dir);")?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS dirs (
           disk_id INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
           path TEXT NOT NULL,
           parent TEXT,
           file_count INTEGER NOT NULL,
           total_bytes INTEGER NOT NULL,
           mtime_ns INTEGER NOT NULL,
           PRIMARY KEY (disk_id, path)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS dirs_parent ON dirs(disk_id, parent);
         CREATE TABLE IF NOT EXISTS symlinks (
           disk_id INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
           path TEXT NOT NULL,
           target TEXT NOT NULL,
           PRIMARY KEY (disk_id, path)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS scan_runs (
           id INTEGER PRIMARY KEY,
           disk_id INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
           started INTEGER NOT NULL,
           state TEXT NOT NULL,
           report TEXT
         );
         CREATE TABLE IF NOT EXISTS scan_issues (
           run_id INTEGER NOT NULL REFERENCES scan_runs(id) ON DELETE CASCADE,
           kind TEXT NOT NULL,
           path TEXT NOT NULL,
           message TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS disk_types (
           disk_id INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
           category TEXT NOT NULL,
           files INTEGER NOT NULL,
           bytes INTEGER NOT NULL,
           PRIMARY KEY (disk_id, category)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS disk_layout (
           disk_id INTEGER PRIMARY KEY REFERENCES disks(id) ON DELETE CASCADE,
           taken INTEGER NOT NULL,
           json TEXT NOT NULL
         );
         PRAGMA user_version = 7;",
    )?;
    crate::upgrade::add_disk_uid(conn)?;
    for (column, ddl) in [
        (
            "sample_pct",
            "ALTER TABLE disks ADD COLUMN sample_pct INTEGER;",
        ),
        (
            "index_only",
            "ALTER TABLE disks ADD COLUMN index_only INTEGER;",
        ),
        ("external", "ALTER TABLE disks ADD COLUMN external INTEGER;"),
        ("removed", "ALTER TABLE disks ADD COLUMN removed INTEGER;"),
        ("media", "ALTER TABLE disks ADD COLUMN media TEXT;"),
        ("tech", "ALTER TABLE disks ADD COLUMN tech TEXT;"),
        ("root_rel", "ALTER TABLE disks ADD COLUMN root_rel TEXT;"),
    ] {
        let present = conn
            .prepare("SELECT 1 FROM pragma_table_info('disks') WHERE name = ?1")?
            .exists([column])?;
        if !present {
            conn.execute_batch(ddl)?;
        }
    }
    if old_layout && version < 7 {
        // Sampled fingerprints made before the percentage scheme are not comparable
        // with new ones: mark them unfingerprinted so the next sync redoes them.
        conn.execute_batch(
            "UPDATE files SET partial = -1, hash = zeroblob(32) WHERE partial > 0;",
        )?;
    }
    let has_encrypted = conn
        .prepare("SELECT 1 FROM pragma_table_info('dirs') WHERE name = 'encrypted'")?
        .exists([])?;
    if !has_encrypted {
        // Set for a folder that holds an encrypted volume (see `VAULT_MARKERS`).
        conn.execute_batch("ALTER TABLE dirs ADD COLUMN encrypted TEXT;")?;
    }
    // The Disks page asks for each disk's encrypted folders when it opens; without
    // this it reads every folder row of every disk, which is slow on a big catalog.
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS dirs_encrypted ON dirs(disk_id) WHERE encrypted IS NOT NULL;",
    )?;
    let has_left_out = conn
        .prepare("SELECT 1 FROM pragma_table_info('dirs') WHERE name = 'left_out'")?
        .exists([])?;
    if !has_left_out {
        // Why a folder was left out of the scan (excluded, trash...). Its size is
        // recorded by stat only; nothing inside is listed or fingerprinted.
        conn.execute_batch("ALTER TABLE dirs ADD COLUMN left_out TEXT;")?;
    }
    if old_layout {
        crate::upgrade::rebuild_files(conn, progress)?;
    }
    Ok(())
}

/// Remember where under the disk's mount point this sync started, so a folder
/// catalogued from `/home/me` can be opened again as `<mount>/me/…`. Best effort:
/// the offset only matters for opening files, never for the scan itself.
fn record_root(conn: &Connection, disk: DiskId, root: &Path) {
    let uuid: Option<String> = conn
        .query_row("SELECT fs_uuid FROM disks WHERE id = ?1", [disk.0], |r| {
            r.get(0)
        })
        .ok()
        .flatten();
    let Some(mount) = uuid.and_then(|u| crate::catalog::find_mount(&u)) else {
        return;
    };
    let rel = root_offset(&mount, root);
    let _ = conn.execute(
        "UPDATE disks SET root_rel = ?2 WHERE id = ?1",
        params![disk.0, rel],
    );
}

/// `root` as a path below `mount` ("" when it is the mount itself or lies elsewhere).
fn root_offset(mount: &Path, root: &Path) -> String {
    root.strip_prefix(mount)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The key that stands for this disk inside every file and folder key.
/// A disk row without one (it can only be one that was just added by hand) gets it now.
pub(crate) fn disk_uid(conn: &Connection, disk: DiskId) -> Result<String, CatalogError> {
    crate::upgrade::disk_uid(conn, disk.0)
}

fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

// ── the scan ────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct FoundFile {
    rel: String,
    size: u64,
    mtime_ns: i64,
    ino: u64,
    nlink: u64,
}

#[derive(Default)]
struct Walked {
    files: Vec<FoundFile>,
    dirs: Vec<(String, i64)>,
    symlinks: Vec<(String, String)>,
    issues: Vec<ScanIssue>,
    /// Folders that could not be listed. Catalog rows below them are kept.
    unreadable_dirs: Vec<String>,
    /// Encrypted folders: sized but never read or listed.
    vaults: Vec<Vault>,
    /// Folders left out on purpose, sized by stat only.
    left_out: Vec<LeftOut>,
}

/// A folder the scan skipped by rule (excluded, trash). Its size is counted without
/// reading any file, so you can see what the rule is hiding.
#[derive(Clone)]
struct LeftOut {
    rel: String,
    why: &'static str,
    files: u64,
    bytes: u64,
}

/// An encrypted folder (EncFS and friends). Its contents are ciphertext with
/// scrambled names, so listing or fingerprinting them would only fill the catalog
/// with noise; it is recorded as one entry with its total size.
#[derive(Clone)]
struct Vault {
    rel: String,
    kind: &'static str,
    files: u64,
    bytes: u64,
}

/// Marker files that identify an encrypted-folder tool, and the tool's name.
const VAULT_MARKERS: &[(&str, &str)] = &[
    (".encfs6.xml", "EncFS"),
    (".encfs5", "EncFS"),
    (".encfs4", "EncFS"),
    ("gocryptfs.conf", "gocryptfs"),
    ("cryfs.config", "CryFS"),
    (".securefs.json", "securefs"),
    ("vault.cryptomator", "Cryptomator"),
];

/// Files and bytes below `dir`, by stat only. Stops early (returning what it has)
/// if the scan is cancelled.
fn tree_size(dir: &Path, cancel: &AtomicBool) -> (u64, u64) {
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0u32;
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for entry in rd.flatten() {
            seen += 1;
            if seen % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                return (files, bytes);
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (files, bytes)
}

struct Known {
    size: u64,
    mtime_ns: i64,
    /// Inode and link count, so a row is rewritten only when they changed.
    ino: Option<i64>,
    nlink: Option<i64>,
    hash: [u8; 32],
    has_phash: bool,
    /// How the stored fingerprint was made (see the `partial` column).
    partial: i64,
}

/// A finished hash waiting to be saved: file index, BLAKE3, optional image
/// fingerprint, and how much of the file the BLAKE3 covers (`partial` column).
type Hashed = (usize, [u8; 32], Option<[u8; 16]>, i64);

type HashPart = [u8; 32];

struct Done {
    idx: usize,
    result: Result<(HashPart, Option<[u8; 16]>, i64), ReadFail>,
}

enum ReadFail {
    Aborted,
    Io(std::io::Error),
}

fn mtime_of(meta: &fs::Metadata) -> i64 {
    meta.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.mtime_nsec())
}

const UPSERT: &str = "INSERT INTO files
       (disk_id, id, dir_id, path, size, mtime_ns, hash, ino, nlink, phash, partial)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
     ON CONFLICT(disk_id, id) DO UPDATE SET
       size = excluded.size, mtime_ns = excluded.mtime_ns,
       hash = excluded.hash, ino = excluded.ino, nlink = excluded.nlink,
       phash = COALESCE(excluded.phash, files.phash),
       partial = excluded.partial";

pub(crate) fn run_scan(
    conn: &mut Connection,
    disk: DiskId,
    root: &Path,
    options: &CatalogScanOptions,
    ctl: &CatalogScanHandle,
    emit: &dyn Fn(CatalogEvent),
) -> Result<ScanReport, CatalogError> {
    if !root.is_dir() {
        return Err(CatalogError::NotADirectory(root.to_path_buf()));
    }
    // A folder rescan needs the catalog's record of the disk; check before a run is logged.
    let scope = options.scope.as_ref().map(|s| ScanScope {
        folder: s.folder.trim_matches('/').to_string(),
        recursive: s.recursive,
    });
    let prior = if options.quick || scope.is_some() {
        Some(load_prior(conn, disk)?).filter(|p| !p.dirs.is_empty())
    } else {
        None
    };
    if let Some(sc) = &scope {
        let known = prior
            .as_ref()
            .is_some_and(|p| sc.folder.is_empty() || p.dirs.contains_key(&sc.folder));
        if !known {
            let why = if prior.is_none() {
                "This disk has no earlier sync to rescan a folder in. Sync the whole disk first."
            } else {
                "That folder is not in the catalog. Rescan the folder above it."
            };
            return Err(CatalogError::Io(std::io::Error::other(why)));
        }
    }
    let started = unix_now();
    conn.execute(
        "INSERT INTO scan_runs (disk_id, started, state) VALUES (?1, ?2, 'running')",
        params![disk.0, started],
    )?;
    let run_id = conn.last_insert_rowid();
    let mut report = empty_report(RunState::Complete);
    report.started = started;

    // Which patterns apply: the ones given for this scan (and remembered for the
    // disk), else the ones saved with the disk, else the defaults.
    let patterns = {
        match &options.excludes {
            Some(list) => {
                crate::catalog::set_disk_excludes(conn, disk, list)?;
                list.clone()
            }
            None => crate::catalog::disk_excludes(conn, disk)?,
        }
    };
    // Remember the mode so a resync after a restart (or a crash) carries on in it
    // instead of redoing, in a different mode, what is already done.
    crate::catalog::set_disk_scan_mode(conn, disk, options.sample_pct, options.index_only)?;
    // DECISION: a bad pattern stops the scan before it starts rather than being
    // ignored, so nothing is silently read that the user meant to leave out.
    let excludes = ExcludeSet::compile(&patterns)
        .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;

    // 1. Walk. A quick sync or a folder rescan starts from what the catalog knows.
    emit(CatalogEvent::Stage(CatalogStage::Walking));
    report.quick = options.quick && scope.is_none() && prior.is_some();
    report.folder = scope.as_ref().map(|s| s.folder.clone());
    let walked = match &prior {
        Some(prior) => {
            let options = CatalogScanOptions {
                scope: scope.clone(),
                ..options.clone()
            };
            walk_from_catalog(root, &options, &excludes, ctl, emit, prior)
        }
        None => walk(root, options, &excludes, ctl, emit),
    };
    let Some(mut walked) = walked else {
        return finish_early(conn, run_id, report, RunState::Cancelled, None, emit);
    };
    walked.files.sort_by(|a, b| a.rel.cmp(&b.rel));

    // 2. Plan.
    emit(CatalogEvent::Stage(CatalogStage::Planning));
    let uid = disk_uid(conn, disk)?;
    if scope.is_none() {
        record_root(conn, disk, root);
    }
    let known = load_known(conn, disk)?;
    let want_phash = options.similar_hash;
    // How files are fingerprinted this time (the `partial` column's values).
    let want: i64 = if options.index_only {
        -1
    } else {
        options.sample_pct as i64
    };
    // Unchanged files whose row needs a touch (inode or link count moved) and the
    // ones that need nothing at all: those rows are not written again.
    let mut unchanged: Vec<usize> = Vec::new();
    let mut untouched = 0u64;
    let mut work: Vec<usize> = Vec::new();
    let (mut added, mut modified) = (0u64, 0u64);
    let mut changes: Vec<Change> = Vec::new();
    for (i, f) in walked.files.iter().enumerate() {
        match known.get(&f.rel) {
            Some(k) if k.size == f.size && k.mtime_ns == f.mtime_ns => {
                // Is the stored fingerprint what this sync wants? Whole-file always is
                // (unless it was never read); sampled ones only count when made with
                // the same sample size, since different sizes never match each other.
                let satisfied = match want {
                    w if w < 0 => true,
                    0 => k.partial == 0,
                    w => k.partial == 0 || (k.partial == w && is_sampled(f.size, w as u32)),
                };
                if !satisfied {
                    work.push(i); // upgrade or redo a weaker fingerprint
                } else if want_phash && is_image_path(Path::new(&f.rel)) && !k.has_phash {
                    work.push(i); // backfill the similar-image index
                } else if k.ino != Some(f.ino as i64) || k.nlink != Some(f.nlink as i64) {
                    unchanged.push(i);
                } else {
                    untouched += 1;
                }
            }
            Some(_) => {
                modified += 1;
                if changes.len() < MAX_LISTED * 2 {
                    changes.push(Change {
                        kind: ChangeKind::Modified,
                        path: f.rel.clone(),
                    });
                }
                work.push(i);
            }
            None => {
                added += 1;
                if changes.len() < MAX_LISTED * 2 {
                    changes.push(Change {
                        kind: ChangeKind::Added,
                        path: f.rel.clone(),
                    });
                }
                work.push(i);
            }
        }
    }
    let to_read_bytes: u64 = if want < 0 {
        0
    } else {
        work.iter()
            .map(|&i| read_cost(walked.files[i].size, want as u32))
            .sum()
    };
    let total_bytes: u64 = walked.files.iter().map(|f| f.size).sum();
    emit(CatalogEvent::Plan(ScanPlan {
        files: walked.files.len() as u64,
        bytes: total_bytes,
        added,
        modified,
        unchanged: unchanged.len() as u64 + untouched,
        to_read_files: work.len() as u64,
        to_read_bytes,
    }));

    // Unchanged files need no reading; a row is rewritten only if its inode or
    // link count moved (a disk with a million unchanged files writes almost nothing).
    for chunk in unchanged.chunks(5000) {
        if ctl.cancel.load(Ordering::Relaxed) {
            break;
        }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut st = tx.prepare(UPSERT)?;
            for &i in chunk {
                let f = &walked.files[i];
                let k = &known[&f.rel];
                let (id, dir_id) = crate::keys::file_and_dir(&uid, &f.rel);
                st.execute(params![
                    disk.0,
                    id.as_slice(),
                    dir_id.as_slice(),
                    f.rel,
                    f.size as i64,
                    f.mtime_ns,
                    k.hash.as_slice(),
                    f.ino as i64,
                    f.nlink as i64,
                    Option::<&[u8]>::None,
                    k.partial,
                ])?;
            }
        }
        tx.commit()?;
    }

    // 3. Read.
    emit(CatalogEvent::Stage(CatalogStage::Reading));
    let mut stats = CatalogScanStats {
        added,
        modified,
        ..CatalogScanStats::default()
    };
    let mut issues = walked.issues.clone();
    let mut io_errors = 0u64;
    // Files found by the walk that could not be read: left out of the catalog.
    let mut read_failed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut speed_samples: Vec<u64> = Vec::new();
    let mut active = Duration::ZERO;
    let mut vanished = false;

    let current = Mutex::new(String::new());
    let bytes_done = AtomicU64::new(0);
    let pool = rayon::ThreadPoolBuilder::new()
        // DECISION: two reader threads. Old spinning disks slow down badly when
        // many threads read at once, and BLAKE3 outruns a single HDD anyway.
        .num_threads(2)
        .build()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let (tx, rx) = mpsc::channel::<Done>();
    let mut pending: Vec<Hashed> = Vec::new();
    let mut files_done = 0u64;
    let mut write_error: Option<CatalogError> = None;

    {
        let files = &walked.files;
        let work_ref = &work;
        let (current_ref, bytes_ref) = (&current, &bytes_done);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                pool.install(|| {
                    work_ref.par_iter().for_each_with(tx, |tx, &idx| {
                        if ctl.cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let f = &files[idx];
                        if let Ok(mut c) = current_ref.lock() {
                            c.clone_from(&f.rel);
                        }
                        let abs = root.join(&f.rel);
                        let result = hash_file_ctl(&abs, f.size, want, bytes_ref, ctl).map(
                            |(hash, partial)| {
                                let phash = (want_phash
                                    && f.size <= MAX_PHASH_BYTES
                                    && is_image_path(&abs))
                                .then(|| hash_image(&abs).ok())
                                .flatten()
                                .map(|h| {
                                    let mut out = [0u8; 16];
                                    out[..8].copy_from_slice(&h.dhash.to_be_bytes());
                                    out[8..].copy_from_slice(&h.mean_hash.to_be_bytes());
                                    out
                                });
                                (hash, phash, partial)
                            },
                        );
                        let _ = tx.send(Done { idx, result });
                    });
                });
            });

            let mut window: VecDeque<(f64, u64)> = VecDeque::new();
            let mut last_tick = Instant::now();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut last_flush = Instant::now();
            let mut last_alive = Instant::now();
            let mut last_sample = 0.0f64;
            loop {
                let got = rx.recv_timeout(Duration::from_millis(100));
                let now = Instant::now();
                if !ctl.pause.load(Ordering::Relaxed) {
                    active += now - last_tick;
                }
                last_tick = now;
                let finished = match got {
                    Ok(done) => {
                        files_done += 1;
                        match done.result {
                            Ok((hash, phash, partial)) => {
                                stats.hashed += 1;
                                pending.push((done.idx, hash, phash, partial));
                            }
                            Err(ReadFail::Aborted) => {}
                            Err(ReadFail::Io(e)) => {
                                let rel = files[done.idx].rel.clone();
                                let kind = if is_drive_error(&e) {
                                    io_errors += 1;
                                    IssueKind::IoError
                                } else {
                                    IssueKind::Unreadable
                                };
                                stats.unreadable += 1;
                                read_failed.insert(rel.clone());
                                let issue = ScanIssue {
                                    kind,
                                    path: rel,
                                    message: e.to_string(),
                                };
                                emit(CatalogEvent::Issue(issue.clone()));
                                issues.push(issue);
                            }
                        }
                        false
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => false,
                    Err(mpsc::RecvTimeoutError::Disconnected) => true,
                };

                if pending.len() >= BATCH_ROWS
                    || (!pending.is_empty() && last_flush.elapsed().as_secs() >= BATCH_SECS)
                    || (finished && !pending.is_empty())
                {
                    if let Err(e) = flush(conn, disk, &uid, files, &mut pending) {
                        write_error = Some(e);
                        ctl.cancel.store(true, Ordering::Relaxed);
                    }
                    last_flush = Instant::now();
                }

                // Did the disk disappear?
                if last_alive.elapsed() >= Duration::from_secs(2) {
                    last_alive = Instant::now();
                    if fs::metadata(root).is_err() {
                        vanished = true;
                        ctl.cancel.store(true, Ordering::Relaxed);
                    }
                }

                let secs = active.as_secs_f64();
                let done_bytes = bytes_ref.load(Ordering::Relaxed);
                window.push_back((secs, done_bytes));
                while window.len() > 2 && secs - window[0].0 > 5.0 {
                    window.pop_front();
                }
                let speed = match (window.front(), window.back()) {
                    (Some(a), Some(b)) if b.0 - a.0 > 0.2 => {
                        ((b.1 - a.1) as f64 / (b.0 - a.0)) as u64
                    }
                    _ => 0,
                };
                if secs - last_sample >= 5.0 {
                    last_sample = secs;
                    if speed_samples.len() < 720 {
                        speed_samples.push(speed);
                    }
                }
                if last_emit.elapsed() >= Duration::from_millis(150) || finished {
                    last_emit = Instant::now();
                    let remaining = to_read_bytes.saturating_sub(done_bytes);
                    emit(CatalogEvent::Progress(ScanProgress {
                        files_done,
                        files_total: work.len() as u64,
                        bytes_done: done_bytes,
                        bytes_total: to_read_bytes,
                        bytes_per_sec: speed,
                        eta_secs: (speed > 0).then(|| remaining / speed),
                        elapsed_secs: secs as u64,
                        current: current_ref.lock().map(|c| c.clone()).unwrap_or_default(),
                    }));
                }
                if finished {
                    break;
                }
            }
        });
    }
    if let Some(e) = write_error {
        return Err(e);
    }

    let read_secs = active.as_secs_f64();
    let bytes_read = bytes_done.load(Ordering::Relaxed);
    report.read_secs = read_secs;
    report.avg_bytes_per_sec = if read_secs > 0.5 {
        (bytes_read as f64 / read_secs) as u64
    } else {
        0
    };
    report.io_errors = io_errors;
    report.speed_samples = speed_samples;
    report.stats = stats.clone();
    report.changes = changes;
    report.issue_count = issues.len() as u64;
    save_issues(conn, run_id, &issues)?;

    if vanished {
        return finish_early(
            conn,
            run_id,
            report,
            RunState::Interrupted,
            Some("The disk stopped responding or was unplugged".into()),
            emit,
        );
    }
    if ctl.cancel.load(Ordering::Relaxed) {
        return finish_early(conn, run_id, report, RunState::Cancelled, None, emit);
    }

    // 4. Save: only a complete scan may drop rows or rebuild folder totals.
    emit(CatalogEvent::Stage(CatalogStage::Saving));
    let fs_usage = fs_usage(root);
    let layout = drive_layout(root);
    let types = type_stats(&walked.files);

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Rows whose file the walk did not find. Compared by name, so unchanged rows
    // never have to be rewritten just to be marked as seen.
    let stale: Vec<String> = {
        let found: std::collections::HashSet<&str> = walked
            .files
            .iter()
            .map(|f| f.rel.as_str())
            .filter(|rel| !read_failed.contains(*rel))
            .collect();
        let mut st = tx.prepare("SELECT path FROM files WHERE disk_id = ?1")?;
        let rows = st.query_map(params![disk.0], |r| r.get::<_, String>(0))?;
        let mut gone = Vec::new();
        for path in rows {
            let path = path?;
            if !found.contains(path.as_str()) {
                gone.push(path);
            }
        }
        gone
    };
    // DECISION: rows under a folder that could not be listed are kept, so a
    // permission problem never wipes part of a disk's shadow.
    let removed_paths: Vec<&String> = stale
        .iter()
        .filter(|p| {
            !walked
                .unreadable_dirs
                .iter()
                .any(|d| d.is_empty() || p.starts_with(&format!("{d}/")))
        })
        .collect();
    {
        let mut del = tx.prepare("DELETE FROM files WHERE disk_id = ?1 AND id = ?2")?;
        for p in &removed_paths {
            del.execute(params![disk.0, crate::keys::file_key(&uid, p).as_slice()])?;
        }
    }
    for p in removed_paths.iter().take(MAX_LISTED * 2) {
        report.changes.push(Change {
            kind: ChangeKind::Removed,
            path: (*p).clone(),
        });
    }
    stats.removed = removed_paths.len() as u64;

    write_folders(&tx, disk, &walked)?;
    tx.execute("DELETE FROM symlinks WHERE disk_id = ?1", [disk.0])?;
    {
        let mut st = tx.prepare("INSERT OR REPLACE INTO symlinks VALUES (?1, ?2, ?3)")?;
        for (p, t) in &walked.symlinks {
            st.execute(params![disk.0, p, t])?;
        }
    }
    tx.execute("DELETE FROM disk_types WHERE disk_id = ?1", [disk.0])?;
    {
        let mut st = tx.prepare("INSERT INTO disk_types VALUES (?1, ?2, ?3, ?4)")?;
        for t in &types {
            st.execute(params![
                disk.0,
                t.category.as_str(),
                t.files as i64,
                t.bytes as i64
            ])?;
        }
    }
    if let Some(json) = &layout {
        tx.execute(
            "INSERT OR REPLACE INTO disk_layout (disk_id, taken, json) VALUES (?1, ?2, ?3)",
            params![disk.0, unix_now(), json],
        )?;
    }
    // DECISION: rescanning one folder does not make the disk "synced now": the rest of
    // it is as old as it was, and the Disks list shows how stale a disk is.
    if scope.as_ref().is_none_or(|s| s.folder.is_empty()) {
        tx.execute(
            "UPDATE disks SET last_scanned = ?2 WHERE id = ?1",
            params![disk.0, unix_now()],
        )?;
    }
    tx.commit()?;

    stats.files = walked.files.len() as u64 - stats.unreadable.min(walked.files.len() as u64);
    stats.bytes = total_bytes;
    stats.reused = stats.files.saturating_sub(stats.hashed);
    // Unreadable files found while walking (not while reading) count too.
    stats.unreadable += walked
        .issues
        .iter()
        .filter(|i| i.kind == IssueKind::Unreadable)
        .count() as u64;
    report.stats = stats;
    report.types = types;
    report.fs_total = fs_usage.map(|u| u.0);
    report.fs_used = fs_usage.map(|u| u.1);
    report.fs_free = fs_usage.map(|u| u.2);
    report.finished = unix_now();
    report.state = RunState::Complete;
    store_report(conn, run_id, &report)?;
    emit(CatalogEvent::Finished(report.clone()));
    Ok(report)
}

fn finish_early(
    conn: &Connection,
    run_id: i64,
    mut report: ScanReport,
    state: RunState,
    reason: Option<String>,
    emit: &dyn Fn(CatalogEvent),
) -> Result<ScanReport, CatalogError> {
    report.state = state;
    report.reason = reason;
    report.finished = unix_now();
    store_report(conn, run_id, &report)?;
    emit(match state {
        RunState::Interrupted => CatalogEvent::Interrupted(report.clone()),
        _ => CatalogEvent::Cancelled(report.clone()),
    });
    Ok(report)
}

fn store_report(conn: &Connection, run_id: i64, report: &ScanReport) -> Result<(), CatalogError> {
    let state = match report.state {
        RunState::Complete => "complete",
        RunState::Cancelled => "cancelled",
        RunState::Interrupted => "interrupted",
    };
    conn.execute(
        "UPDATE scan_runs SET state = ?2, report = ?3 WHERE id = ?1",
        params![
            run_id,
            state,
            serde_json::to_string(report).map_err(std::io::Error::other)?
        ],
    )?;
    Ok(())
}

fn save_issues(
    conn: &mut Connection,
    run_id: i64,
    issues: &[ScanIssue],
) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let mut st = tx.prepare("INSERT INTO scan_issues VALUES (?1, ?2, ?3, ?4)")?;
        for i in issues.iter().take(2000) {
            let kind = match i.kind {
                IssueKind::Unreadable => "unreadable",
                IssueKind::IoError => "io_error",
                IssueKind::Skipped => "skipped",
            };
            st.execute(params![run_id, kind, i.path, i.message])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn load_known(conn: &Connection, disk: DiskId) -> Result<HashMap<String, Known>, CatalogError> {
    let mut stmt = conn.prepare(
        "SELECT path, size, mtime_ns, hash, phash IS NOT NULL, partial, ino, nlink
         FROM files WHERE disk_id = ?1",
    )?;
    let rows = stmt.query_map([disk.0], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)? as u64,
            r.get::<_, i64>(2)?,
            r.get::<_, Vec<u8>>(3)?,
            r.get::<_, bool>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<i64>>(6)?,
            r.get::<_, Option<i64>>(7)?,
        ))
    })?;
    let mut known = HashMap::new();
    for row in rows {
        let (path, size, mtime_ns, hash, has_phash, partial, ino, nlink) = row?;
        if let Ok(hash) = <[u8; 32]>::try_from(hash.as_slice()) {
            known.insert(
                path,
                Known {
                    size,
                    mtime_ns,
                    ino,
                    nlink,
                    hash,
                    has_phash,
                    partial,
                },
            );
        }
    }
    Ok(known)
}

fn flush(
    conn: &mut Connection,
    disk: DiskId,
    uid: &str,
    files: &[FoundFile],
    pending: &mut Vec<Hashed>,
) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let mut st = tx.prepare(UPSERT)?;
        for (idx, hash, phash, partial) in pending.iter() {
            let f = &files[*idx];
            let (id, dir_id) = crate::keys::file_and_dir(uid, &f.rel);
            st.execute(params![
                disk.0,
                id.as_slice(),
                dir_id.as_slice(),
                f.rel,
                f.size as i64,
                f.mtime_ns,
                hash.as_slice(),
                f.ino as i64,
                f.nlink as i64,
                phash.as_ref().map(|p| p.as_slice()),
                partial,
            ])?;
        }
    }
    tx.commit()?;
    pending.clear();
    Ok(())
}

/// Replace the disk's folder rows with totals computed from the walk.
fn write_folders(
    tx: &rusqlite::Transaction<'_>,
    disk: DiskId,
    walked: &Walked,
) -> Result<(), CatalogError> {
    let mut totals: HashMap<&str, (u64, u64)> = HashMap::new();
    for f in &walked.files {
        let mut dir = parent_of(&f.rel);
        loop {
            let e = totals.entry(dir).or_default();
            e.0 += 1;
            e.1 += f.size;
            if dir.is_empty() {
                break;
            }
            dir = parent_of(dir);
        }
    }
    // Encrypted folders count towards their folder and every folder above it.
    let mut kinds: HashMap<&str, &str> = HashMap::new();
    for v in &walked.vaults {
        kinds.insert(v.rel.as_str(), v.kind);
        let mut dir = v.rel.as_str();
        loop {
            let e = totals.entry(dir).or_default();
            e.0 += v.files;
            e.1 += v.bytes;
            if dir.is_empty() {
                break;
            }
            dir = parent_of(dir);
        }
    }
    tx.execute("DELETE FROM dirs WHERE disk_id = ?1", [disk.0])?;
    let mut st = tx.prepare(
        "INSERT OR REPLACE INTO dirs
           (disk_id, path, parent, file_count, total_bytes, mtime_ns, encrypted, left_out)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for (path, mtime) in &walked.dirs {
        let (count, bytes) = totals.get(path.as_str()).copied().unwrap_or((0, 0));
        let parent = (!path.is_empty()).then(|| parent_of(path));
        st.execute(params![
            disk.0,
            path,
            parent,
            count as i64,
            bytes as i64,
            mtime,
            kinds.get(path.as_str()).copied(),
            None::<&str>
        ])?;
    }
    // Left-out folders get their own row with their own size. They are not added to
    // the folders above: those totals describe what is in the catalog.
    for l in &walked.left_out {
        let parent = (!l.rel.is_empty()).then(|| parent_of(&l.rel));
        st.execute(params![
            disk.0,
            l.rel,
            parent,
            l.files as i64,
            l.bytes as i64,
            0i64,
            None::<&str>,
            l.why
        ])?;
    }
    Ok(())
}

fn type_stats(files: &[FoundFile]) -> Vec<TypeStat> {
    let mut by: HashMap<FileCategory, (u64, u64)> = HashMap::new();
    for f in files {
        let e = by.entry(FileCategory::of(&f.rel)).or_default();
        e.0 += 1;
        e.1 += f.size;
    }
    let mut out: Vec<TypeStat> = FileCategory::ALL
        .into_iter()
        .filter_map(|c| {
            by.get(&c).map(|&(files, bytes)| TypeStat {
                category: c,
                files,
                bytes,
            })
        })
        .collect();
    out.sort_by_key(|t| std::cmp::Reverse(t.bytes));
    out
}

// ── walking ─────────────────────────────────────────────────────────────────

fn walk(
    root: &Path,
    options: &CatalogScanOptions,
    excludes: &ExcludeSet,
    ctl: &CatalogScanHandle,
    emit: &dyn Fn(CatalogEvent),
) -> Option<Walked> {
    let root_dev = fs::metadata(root).ok()?.dev();
    let cross = options.cross_filesystems;
    let skipped: Arc<Mutex<Vec<ScanIssue>>> = Arc::default();
    let vaults: Arc<Mutex<Vec<Vault>>> = Arc::default();
    let left_out: Arc<Mutex<Vec<LeftOut>>> = Arc::default();
    let cancel = ctl.cancel.clone();
    let walker = WalkDir::new(root)
        .follow_links(false)
        .skip_hidden(false)
        .process_read_dir({
            let root = root.to_path_buf();
            let skipped = skipped.clone();
            let excludes = excludes.clone();
            let vaults = vaults.clone();
            let left_out = left_out.clone();
            let cancel = cancel.clone();
            move |_, dir_path, _, children| {
                // An encrypted folder: size it, record it, and do not look inside.
                let marker = children.iter().flatten().find_map(|c| {
                    let name = c.file_name().to_string_lossy();
                    VAULT_MARKERS
                        .iter()
                        .find(|(m, _)| *m == name && !c.file_type.is_dir())
                        .map(|(_, kind)| *kind)
                });
                if let Some(kind) = marker {
                    let (files, bytes) = tree_size(dir_path, &cancel);
                    let rel = dir_path
                        .strip_prefix(&root)
                        .unwrap_or(dir_path)
                        .to_string_lossy()
                        .into_owned();
                    if let Ok(mut v) = vaults.lock() {
                        v.push(Vault {
                            rel,
                            kind,
                            files,
                            bytes,
                        });
                    }
                    children.clear();
                    return;
                }
                children.retain(|child| {
                    let Ok(entry) = child else {
                        return true;
                    };
                    let path = entry.path();
                    let rel = path.strip_prefix(&root).unwrap_or(&path);
                    if !entry.file_type.is_dir() {
                        return !excludes.matches(rel);
                    }
                    let why = if is_builtin_skip(rel) {
                        Some("trash or system folder")
                    } else if excludes.matches(rel) {
                        Some("excluded by your rules")
                    } else if !cross
                        && fs::symlink_metadata(&path)
                            .map(|m| m.dev() != root_dev)
                            .unwrap_or(false)
                    {
                        Some("another filesystem")
                    } else {
                        None
                    };
                    if let Some(why) = why {
                        // Size it without reading anything (a mount point of another
                        // filesystem is not part of this disk, so it gets no size).
                        if why != "another filesystem" {
                            let (files, bytes) = tree_size(&path, &cancel);
                            if let Ok(mut l) = left_out.lock() {
                                l.push(LeftOut {
                                    rel: rel.to_string_lossy().into_owned(),
                                    why,
                                    files,
                                    bytes,
                                });
                            }
                        }
                        if let Ok(mut s) = skipped.lock() {
                            if s.len() < 500 {
                                s.push(ScanIssue {
                                    kind: IssueKind::Skipped,
                                    path: rel.to_string_lossy().into_owned(),
                                    message: format!("Left out: {why}"),
                                });
                            }
                        }
                    }
                    why.is_none()
                });
            }
        });

    let mut out = Walked::default();
    let mut by_type: HashMap<FileCategory, (u64, u64)> = HashMap::new();
    let (mut dirs, mut files, mut bytes) = (0u64, 0u64, 0u64);
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut current = String::new();

    for entry in walker {
        if ctl.cancel.load(Ordering::Relaxed) {
            return None;
        }
        while ctl.pause.load(Ordering::Relaxed) && !ctl.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                if let Some(p) = e.path() {
                    let rel = p
                        .strip_prefix(root)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .into_owned();
                    out.unreadable_dirs.push(rel.clone());
                    out.issues.push(ScanIssue {
                        kind: IssueKind::Unreadable,
                        path: rel,
                        message: e.to_string(),
                    });
                }
                continue;
            }
        };
        let abs = entry.path();
        let Ok(rel_path) = abs.strip_prefix(root) else {
            continue;
        };
        // DECISION: non-UTF-8 names are stored lossily; the path column is text
        // so it stays searchable. A collision needs two names differing only in
        // invalid bytes, and the worst case is one row hiding another.
        let rel = rel_path.to_string_lossy().into_owned();
        let ft = entry.file_type();
        if ft.is_dir() {
            if let Some(err) = &entry.read_children_error {
                out.unreadable_dirs.push(rel.clone());
                out.issues.push(ScanIssue {
                    kind: IssueKind::Unreadable,
                    path: rel.clone(),
                    message: err.to_string(),
                });
            }
            let mtime = fs::symlink_metadata(&abs)
                .map(|m| mtime_of(&m))
                .unwrap_or(0);
            dirs += 1;
            current.clone_from(&rel);
            out.dirs.push((rel, mtime));
        } else if ft.is_symlink() {
            if let Ok(target) = fs::read_link(&abs) {
                out.symlinks
                    .push((rel, target.to_string_lossy().into_owned()));
            }
        } else if ft.is_file() {
            let Ok(meta) = fs::symlink_metadata(&abs) else {
                out.issues.push(ScanIssue {
                    kind: IssueKind::Unreadable,
                    path: rel,
                    message: "could not read file details".into(),
                });
                continue;
            };
            files += 1;
            bytes += meta.len();
            let e = by_type.entry(FileCategory::of(&rel)).or_default();
            e.0 += 1;
            e.1 += meta.len();
            out.files.push(FoundFile {
                rel,
                size: meta.len(),
                mtime_ns: mtime_of(&meta),
                ino: meta.ino(),
                nlink: meta.nlink(),
            });
        }
        if last_emit.elapsed() >= Duration::from_millis(150) {
            last_emit = Instant::now();
            emit(CatalogEvent::Walk(WalkProgress {
                dirs,
                files,
                bytes,
                current: current.clone(),
                types: live_types(&by_type),
            }));
        }
    }
    if let Ok(v) = vaults.lock() {
        out.vaults = v.clone();
    }
    if let Ok(l) = left_out.lock() {
        out.left_out = l.clone();
    }
    files += out.vaults.iter().map(|v| v.files).sum::<u64>();
    bytes += out.vaults.iter().map(|v| v.bytes).sum::<u64>();
    emit(CatalogEvent::Walk(WalkProgress {
        dirs,
        files,
        bytes,
        current,
        types: live_types(&by_type),
    }));
    if let Ok(s) = skipped.lock() {
        out.issues.extend(s.iter().cloned());
    }
    Some(out)
}

// ── quick sync ──────────────────────────────────────────────────────────────

/// A folder as the catalog last saw it.
struct PriorDir {
    mtime_ns: i64,
    /// The encrypted-folder tool, for a folder that holds one.
    vault: Option<&'static str>,
    files: u64,
    bytes: u64,
}

/// What the catalog holds about a disk's folders, to start a quick sync from.
#[derive(Default)]
struct Prior {
    dirs: HashMap<String, PriorDir>,
    /// Folder -> the folders listed directly inside it.
    subdirs: HashMap<String, Vec<String>>,
    /// Folder -> the folders directly inside it that were left out on purpose.
    left_out: HashMap<String, Vec<LeftOut>>,
    /// Folder -> the files directly inside it.
    files: HashMap<String, Vec<FoundFile>>,
    symlinks: HashMap<String, Vec<(String, String)>>,
}

/// Why a folder can be left out, as stored; anything else is not carried over.
const LEFT_OUT_WHY: &[&str] = &["trash or system folder", "excluded by your rules"];

fn load_prior(conn: &Connection, disk: DiskId) -> Result<Prior, CatalogError> {
    let mut prior = Prior::default();
    {
        let mut st = conn.prepare(
            "SELECT path, parent, mtime_ns, file_count, total_bytes, encrypted, left_out
             FROM dirs WHERE disk_id = ?1",
        )?;
        let rows = st.query_map([disk.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;
        for row in rows {
            let (path, parent, mtime_ns, files, bytes, encrypted, left_out) = row?;
            if let Some(why) = left_out {
                let (Some(parent), Some(why)) =
                    (parent, LEFT_OUT_WHY.iter().find(|w| **w == why).copied())
                else {
                    continue;
                };
                prior.left_out.entry(parent).or_default().push(LeftOut {
                    rel: path,
                    why,
                    files: files.max(0) as u64,
                    bytes: bytes.max(0) as u64,
                });
                continue;
            }
            let vault = encrypted.and_then(|k| {
                VAULT_MARKERS
                    .iter()
                    .map(|(_, kind)| *kind)
                    .find(|m| *m == k)
            });
            if let Some(parent) = parent {
                prior.subdirs.entry(parent).or_default().push(path.clone());
            }
            prior.dirs.insert(
                path,
                PriorDir {
                    mtime_ns,
                    vault,
                    files: files.max(0) as u64,
                    bytes: bytes.max(0) as u64,
                },
            );
        }
    }
    {
        let mut st =
            conn.prepare("SELECT path, size, mtime_ns, ino, nlink FROM files WHERE disk_id = ?1")?;
        let rows = st.query_map([disk.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?;
        for row in rows {
            let (path, size, mtime_ns, ino, nlink) = row?;
            let dir = parent_of(&path).to_string();
            prior.files.entry(dir).or_default().push(FoundFile {
                rel: path,
                size: size.max(0) as u64,
                mtime_ns,
                // A row from before inodes were kept gets rewritten with them.
                ino: ino.unwrap_or(-1) as u64,
                nlink: nlink.unwrap_or(-1) as u64,
            });
        }
    }
    {
        let mut st = conn.prepare("SELECT path, target FROM symlinks WHERE disk_id = ?1")?;
        let rows = st.query_map([disk.0], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (path, target) = row?;
            let dir = parent_of(&path).to_string();
            prior.symlinks.entry(dir).or_default().push((path, target));
        }
    }
    Ok(prior)
}

/// What the walk has gathered, with the live counts the progress line shows.
#[derive(Default)]
struct Gathered {
    out: Walked,
    by_type: HashMap<FileCategory, (u64, u64)>,
    dirs: u64,
    files: u64,
    bytes: u64,
}

impl Gathered {
    fn add_file(&mut self, f: FoundFile) {
        self.files += 1;
        self.bytes += f.size;
        let e = self.by_type.entry(FileCategory::of(&f.rel)).or_default();
        e.0 += 1;
        e.1 += f.size;
        self.out.files.push(f);
    }
}

/// How the walk that starts from the catalog's own record visits one folder.
#[derive(Clone, Copy, PartialEq)]
enum Visit {
    /// Quick sync: open it only if its date changed.
    Quick,
    /// Outside the folder being rescanned: keep exactly what the catalog has.
    Frozen,
    /// On the way down to the folder being rescanned: keep its own files and look
    /// only toward the target.
    Toward,
    /// The folder being rescanned. With `deep`, every folder below it is read
    /// again too; without, only this folder's own list is (folders already in the
    /// catalog below it are kept, new ones are read).
    Rescan { deep: bool },
}

/// `folder` is `target` or one of the folders above it.
fn on_the_way_to(folder: &str, target: &str) -> bool {
    folder == target || folder.is_empty() || target.starts_with(&format!("{folder}/"))
}

/// The folder one step further from `folder` toward `target` (below `folder`).
fn next_toward(folder: &str, target: &str) -> String {
    let rest = if folder.is_empty() {
        target
    } else {
        &target[folder.len() + 1..]
    };
    let step = rest.split('/').next().unwrap_or(rest);
    if folder.is_empty() {
        step.to_string()
    } else {
        format!("{folder}/{step}")
    }
}

/// A walk that starts from what the catalog knows, not from the disk:
///
/// * **Quick sync** opens only folders whose own modified date is not the one the
///   catalog recorded. Adding, deleting or renaming a file changes its folder's date,
///   so those are found; a file edited in place is not (its folder's date stays).
///   Encrypted and left-out folders are not measured again.
/// * **Folder rescan** (`options.scope`) reads one folder again, and the folders below
///   it when asked, whatever their dates say. Everything outside is kept as the
///   catalog has it, without even looking at the disk.
///
/// Folders that are kept keep the rows the catalog already has for them.
fn walk_from_catalog(
    root: &Path,
    options: &CatalogScanOptions,
    excludes: &ExcludeSet,
    ctl: &CatalogScanHandle,
    emit: &dyn Fn(CatalogEvent),
    prior: &Prior,
) -> Option<Walked> {
    let root_dev = fs::metadata(root).ok()?.dev();
    let cross = options.cross_filesystems;
    let scope = options.scope.as_ref();
    let mut g = Gathered::default();
    let mut skipped: Vec<ScanIssue> = Vec::new();
    let first = match scope {
        None => Visit::Quick,
        Some(sc) if sc.folder.is_empty() => Visit::Rescan { deep: sc.recursive },
        Some(_) => Visit::Toward,
    };
    let mut stack = vec![(String::new(), first)];
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut current = String::new();

    while let Some((rel, visit)) = stack.pop() {
        if ctl.cancel.load(Ordering::Relaxed) {
            return None;
        }
        while ctl.pause.load(Ordering::Relaxed) && !ctl.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        if last_emit.elapsed() >= Duration::from_millis(150) {
            last_emit = Instant::now();
            emit(CatalogEvent::Walk(WalkProgress {
                dirs: g.dirs,
                files: g.files,
                bytes: g.bytes,
                current: current.clone(),
                types: live_types(&g.by_type),
            }));
        }

        // Kept as the catalog has it: no look at the disk at all.
        if matches!(visit, Visit::Frozen | Visit::Toward) {
            let Some(pd) = prior.dirs.get(&rel) else {
                continue;
            };
            g.dirs += 1;
            current.clone_from(&rel);
            g.out.dirs.push((rel.clone(), pd.mtime_ns));
            if let Some(kind) = pd.vault {
                g.out.vaults.push(Vault {
                    rel,
                    kind,
                    files: pd.files,
                    bytes: pd.bytes,
                });
                continue;
            }
            for f in prior.files.get(&rel).into_iter().flatten() {
                g.add_file(f.clone());
            }
            g.out
                .symlinks
                .extend(prior.symlinks.get(&rel).into_iter().flatten().cloned());
            g.out
                .left_out
                .extend(prior.left_out.get(&rel).into_iter().flatten().cloned());
            let target = scope.map(|s| s.folder.as_str()).unwrap_or_default();
            for c in prior.subdirs.get(&rel).into_iter().flatten() {
                if visit == Visit::Toward && on_the_way_to(c, target) {
                    continue;
                }
                stack.push((c.clone(), Visit::Frozen));
            }
            if visit == Visit::Toward {
                let next = next_toward(&rel, target);
                let v = match scope {
                    Some(sc) if next == sc.folder => Visit::Rescan { deep: sc.recursive },
                    _ => Visit::Toward,
                };
                stack.push((next, v));
            }
            continue;
        }

        let abs = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(&rel)
        };
        // DECISION: the folder's date is read before the folder is listed, so a
        // file added in between makes the next quick sync open it again instead
        // of being missed.
        let meta = match fs::symlink_metadata(&abs) {
            Ok(m) => m,
            // A folder being rescanned that is gone from the disk has no entries:
            // what the catalog held for it is dropped when the scan is saved.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && matches!(visit, Visit::Rescan { .. }) =>
            {
                continue;
            }
            Err(e) => {
                g.out.unreadable_dirs.push(rel.clone());
                g.out.issues.push(ScanIssue {
                    kind: IssueKind::Unreadable,
                    path: rel,
                    message: e.to_string(),
                });
                continue;
            }
        };
        if !cross && !rel.is_empty() && meta.dev() != root_dev {
            skipped.push(ScanIssue {
                kind: IssueKind::Skipped,
                path: rel,
                message: "Left out: another filesystem".into(),
            });
            continue;
        }
        let mtime = mtime_of(&meta);
        g.dirs += 1;
        current.clone_from(&rel);
        g.out.dirs.push((rel.clone(), mtime));

        // The folders found inside this one, to be looked at next (or left out).
        let mut children: Vec<String> = Vec::new();
        let unchanged = prior
            .dirs
            .get(&rel)
            .filter(|d| visit == Visit::Quick && d.mtime_ns == mtime);
        if let Some(pd) = unchanged {
            if let Some(kind) = pd.vault {
                g.out.vaults.push(Vault {
                    rel,
                    kind,
                    files: pd.files,
                    bytes: pd.bytes,
                });
                continue;
            }
            for f in prior.files.get(&rel).into_iter().flatten() {
                if !excludes.matches(Path::new(&f.rel)) {
                    g.add_file(f.clone());
                }
            }
            for (p, t) in prior.symlinks.get(&rel).into_iter().flatten() {
                if !excludes.matches(Path::new(p)) {
                    g.out.symlinks.push((p.clone(), t.clone()));
                }
            }
            g.out
                .left_out
                .extend(prior.left_out.get(&rel).into_iter().flatten().cloned());
            children.extend(prior.subdirs.get(&rel).into_iter().flatten().cloned());
        } else {
            let rd = match fs::read_dir(&abs) {
                Ok(rd) => rd,
                Err(e) => {
                    g.out.unreadable_dirs.push(rel.clone());
                    g.out.issues.push(ScanIssue {
                        kind: IssueKind::Unreadable,
                        path: rel,
                        message: e.to_string(),
                    });
                    continue;
                }
            };
            let entries: Vec<fs::DirEntry> = rd.flatten().collect();
            let marker = entries.iter().find_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                VAULT_MARKERS
                    .iter()
                    .find(|(m, _)| *m == name && !is_dir)
                    .map(|(_, kind)| *kind)
            });
            if let Some(kind) = marker {
                let (files, bytes) = tree_size(&abs, &ctl.cancel);
                g.out.vaults.push(Vault {
                    rel,
                    kind,
                    files,
                    bytes,
                });
                continue;
            }
            for e in entries {
                let name = e.file_name().to_string_lossy().into_owned();
                let child = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    children.push(child);
                } else if excludes.matches(Path::new(&child)) {
                    continue;
                } else if ft.is_symlink() {
                    if let Ok(target) = fs::read_link(e.path()) {
                        g.out
                            .symlinks
                            .push((child, target.to_string_lossy().into_owned()));
                    }
                } else if ft.is_file() {
                    match fs::symlink_metadata(e.path()) {
                        Ok(m) => g.add_file(FoundFile {
                            rel: child,
                            size: m.len(),
                            mtime_ns: mtime_of(&m),
                            ino: m.ino(),
                            nlink: m.nlink(),
                        }),
                        Err(_) => g.out.issues.push(ScanIssue {
                            kind: IssueKind::Unreadable,
                            path: child,
                            message: "could not read file details".into(),
                        }),
                    }
                }
            }
        }

        // Each folder inside is looked at next, unless a rule leaves it out.
        for child in children {
            let path = Path::new(&child);
            let why = if is_builtin_skip(path) {
                Some("trash or system folder")
            } else if excludes.matches(path) {
                Some("excluded by your rules")
            } else {
                None
            };
            match why {
                None => {
                    let next = match visit {
                        Visit::Rescan { deep: false } if prior.dirs.contains_key(&child) => {
                            Visit::Frozen
                        }
                        // A folder the catalog has never seen is read whole.
                        Visit::Rescan { deep: false } => Visit::Rescan { deep: true },
                        other => other,
                    };
                    stack.push((child, next));
                }
                Some(why) => {
                    let (files, bytes) = tree_size(&root.join(&child), &ctl.cancel);
                    if skipped.len() < 500 {
                        skipped.push(ScanIssue {
                            kind: IssueKind::Skipped,
                            path: child.clone(),
                            message: format!("Left out: {why}"),
                        });
                    }
                    g.out.left_out.push(LeftOut {
                        rel: child,
                        why,
                        files,
                        bytes,
                    });
                }
            }
        }
    }
    g.files += g.out.vaults.iter().map(|v| v.files).sum::<u64>();
    g.bytes += g.out.vaults.iter().map(|v| v.bytes).sum::<u64>();
    emit(CatalogEvent::Walk(WalkProgress {
        dirs: g.dirs,
        files: g.files,
        bytes: g.bytes,
        current,
        types: live_types(&g.by_type),
    }));
    g.out.issues.extend(skipped);
    Some(g.out)
}

fn live_types(by: &HashMap<FileCategory, (u64, u64)>) -> Vec<TypeStat> {
    FileCategory::ALL
        .into_iter()
        .filter_map(|c| {
            by.get(&c).map(|&(files, bytes)| TypeStat {
                category: c,
                files,
                bytes,
            })
        })
        .collect()
}

// ── reading ─────────────────────────────────────────────────────────────────

/// Fingerprint one file. `want` is -1 (read nothing), 0 (whole file) or N (first
/// and last N MiB of big files). Returns the hash and how much it covers.
fn hash_file_ctl(
    path: &Path,
    size: u64,
    want: i64,
    bytes_done: &AtomicU64,
    ctl: &CatalogScanHandle,
) -> Result<([u8; 32], i64), ReadFail> {
    if want < 0 {
        return Ok(([0u8; 32], -1));
    }
    let sample = want as u32;
    let mut file = fs::File::open(path).map_err(ReadFail::Io)?;
    let mut before = || {
        while ctl.pause.load(Ordering::Relaxed) && !ctl.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        !ctl.cancel.load(Ordering::Relaxed)
    };
    let mut count = |n: u64| {
        bytes_done.fetch_add(n, Ordering::Relaxed);
    };
    match hash_stream(&mut file, size, sample, &mut before, &mut count).map_err(ReadFail::Io)? {
        Some(hash) => Ok((hash, if is_sampled(size, sample) { want } else { 0 })),
        None => Err(ReadFail::Aborted),
    }
}

/// Errors the drive itself raised (as opposed to permissions or a vanished file).
fn is_drive_error(e: &std::io::Error) -> bool {
    // EIO, ENODEV, EBADMSG, EUCLEAN: media or filesystem trouble.
    matches!(e.raw_os_error(), Some(5 | 19 | 74 | 117))
}

// ── disk facts ──────────────────────────────────────────────────────────────

/// (total, used, free) bytes of the filesystem holding `root`, from `df`.
pub(crate) fn fs_usage(root: &Path) -> Option<(u64, u64, u64)> {
    let out = Command::new("df")
        .args(["-B1", "--output=size,used,avail"])
        .arg(root)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut nums = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .map(|s| s.parse::<u64>());
    Some((nums.next()?.ok()?, nums.next()?.ok()?, nums.next()?.ok()?))
}

/// Partition table of the drive holding `root` (lsblk JSON), so partitions
/// that were not catalogued (encrypted, unmounted, boot) are still on record.
fn drive_layout(root: &Path) -> Option<String> {
    let device = detect_drive_device(root)?;
    let out = Command::new("lsblk")
        .args([
            "-J",
            "-b",
            "-o",
            "NAME,SIZE,TYPE,FSTYPE,LABEL,UUID,PARTTYPENAME,MOUNTPOINTS",
        ])
        .arg(&device)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tempfile::tempdir;

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, Catalog, DiskId) {
        let data = tempdir().unwrap();
        let disk = tempdir().unwrap();
        let mut cat = Catalog::open(data.path().join("catalog.db")).unwrap();
        let id = cat
            .upsert_disk("d", &crate::catalog::DiskIdentity::default())
            .unwrap();
        (data, disk, cat, id)
    }

    fn run(
        cat: &mut Catalog,
        id: DiskId,
        root: &Path,
        ctl: &CatalogScanHandle,
    ) -> (ScanReport, Vec<CatalogEvent>) {
        let events = Mutex::new(Vec::new());
        let report = run_scan(
            &mut cat.conn,
            id,
            root,
            &CatalogScanOptions::default(),
            ctl,
            &|e| events.lock().unwrap().push(e),
        )
        .unwrap();
        (report, events.into_inner().unwrap())
    }

    /// Folder dates tick in coarse steps on some filesystems: wait one out.
    fn tick() {
        std::thread::sleep(Duration::from_millis(40));
    }

    fn sync(cat: &mut Catalog, id: DiskId, root: &Path, quick: bool) -> ScanReport {
        let options = CatalogScanOptions {
            quick,
            ..CatalogScanOptions::default()
        };
        run_scan(
            &mut cat.conn,
            id,
            root,
            &options,
            &CatalogScanHandle::default(),
            &|_| {},
        )
        .unwrap()
    }

    fn size_of(cat: &Catalog, path: &str) -> Option<i64> {
        cat.conn
            .query_row("SELECT size FROM files WHERE path = ?1", [path], |r| {
                r.get(0)
            })
            .ok()
    }

    #[test]
    fn quick_sync_finds_new_renamed_and_deleted_files_but_not_edits_in_place() {
        let (_d, disk, mut cat, id) = setup();
        let root = disk.path();
        for dir in ["a", "b", "c", "d/deep"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("a/keep.txt"), b"keep").unwrap();
        fs::write(root.join("a/rename.txt"), b"rename").unwrap();
        fs::write(root.join("b/gone.txt"), b"gone").unwrap();
        fs::write(root.join("c/edit.txt"), b"before").unwrap();
        fs::write(root.join("d/deep/x.txt"), b"x").unwrap();
        let first = sync(&mut cat, id, root, false);
        assert!(!first.quick);
        tick();

        fs::write(root.join("a/new.txt"), b"brand new").unwrap();
        fs::rename(root.join("a/rename.txt"), root.join("a/renamed.txt")).unwrap();
        fs::remove_file(root.join("b/gone.txt")).unwrap();
        fs::write(root.join("c/edit.txt"), b"edited in place, longer").unwrap();
        fs::remove_dir_all(root.join("d")).unwrap();
        let quick = sync(&mut cat, id, root, true);
        assert!(quick.quick);
        // new.txt and renamed.txt are new; rename.txt, gone.txt and x.txt are gone.
        assert_eq!(quick.stats.added, 2);
        assert_eq!(quick.stats.removed, 3);
        assert_eq!(quick.stats.modified, 0);
        assert!(size_of(&cat, "a/new.txt").is_some());
        assert!(size_of(&cat, "a/rename.txt").is_none());
        assert!(size_of(&cat, "b/gone.txt").is_none());
        assert!(size_of(&cat, "d/deep/x.txt").is_none());
        // The known limit: an edit in place does not change its folder's date.
        assert_eq!(size_of(&cat, "c/edit.txt"), Some(6));

        // A normal sync catches it.
        let full = sync(&mut cat, id, root, false);
        assert!(!full.quick);
        assert_eq!((full.stats.modified, full.stats.removed), (1, 0));
        assert_eq!(size_of(&cat, "c/edit.txt"), Some(23));
    }

    #[test]
    fn quick_sync_keeps_the_totals_a_normal_sync_would_give() {
        let (_d, disk, mut cat, id) = setup();
        let root = disk.path();
        fs::create_dir_all(root.join("x/y")).unwrap();
        fs::write(root.join("x/one.bin"), vec![1u8; 100]).unwrap();
        fs::write(root.join("x/y/two.bin"), vec![2u8; 200]).unwrap();
        fs::write(root.join("top.bin"), vec![3u8; 50]).unwrap();
        sync(&mut cat, id, root, false);
        tick();
        fs::write(root.join("x/y/three.bin"), vec![4u8; 25]).unwrap();
        let folders = |cat: &Catalog| -> Vec<(String, i64, i64)> {
            let mut st = cat
                .conn
                .prepare("SELECT path, file_count, total_bytes FROM dirs ORDER BY path")
                .unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let quick = sync(&mut cat, id, root, true);
        assert_eq!((quick.stats.files, quick.stats.added), (4, 1));
        let after_quick = folders(&cat);
        sync(&mut cat, id, root, false);
        assert_eq!(after_quick, folders(&cat));
        assert_eq!(after_quick[0], (String::new(), 4, 375));
    }

    #[test]
    fn quick_sync_does_not_measure_encrypted_folders_again() {
        let (_d, disk, mut cat, id) = setup();
        let root = disk.path();
        fs::create_dir_all(root.join("vault/sub")).unwrap();
        fs::write(root.join("vault/gocryptfs.conf"), b"{}").unwrap();
        fs::write(root.join("vault/sub/blob"), vec![0u8; 1000]).unwrap();
        fs::write(root.join("plain.txt"), b"plain").unwrap();
        sync(&mut cat, id, root, false);
        let vault_bytes = |cat: &Catalog| -> i64 {
            cat.conn
                .query_row(
                    "SELECT total_bytes FROM dirs WHERE path = 'vault'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let before = vault_bytes(&cat);
        tick();
        // Deep inside: the vault folder's own date does not change.
        fs::write(root.join("vault/sub/blob2"), vec![0u8; 500]).unwrap();
        sync(&mut cat, id, root, true);
        assert_eq!(vault_bytes(&cat), before);
        // A normal sync measures it again.
        sync(&mut cat, id, root, false);
        assert_eq!(vault_bytes(&cat), before + 500);
    }

    #[test]
    fn quick_sync_of_a_disk_never_synced_reads_everything() {
        let (_d, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("p")).unwrap();
        fs::write(disk.path().join("p/f.txt"), b"hello").unwrap();
        let report = sync(&mut cat, id, disk.path(), true);
        // Nothing to compare with, so it is a full walk and says so.
        assert!(!report.quick);
        assert_eq!(report.stats.files, 1);
        assert!(size_of(&cat, "p/f.txt").is_some());
    }

    #[test]
    fn cancelled_quick_sync_deletes_nothing() {
        let (_d, disk, mut cat, id) = setup();
        fs::write(disk.path().join("f.txt"), b"hello").unwrap();
        sync(&mut cat, id, disk.path(), false);
        tick();
        fs::remove_file(disk.path().join("f.txt")).unwrap();
        let ctl = CatalogScanHandle::default();
        ctl.cancel();
        let options = CatalogScanOptions {
            quick: true,
            ..CatalogScanOptions::default()
        };
        let report = run_scan(&mut cat.conn, id, disk.path(), &options, &ctl, &|_| {}).unwrap();
        assert_eq!(report.state, RunState::Cancelled);
        assert!(size_of(&cat, "f.txt").is_some());
    }

    #[test]
    fn unchanged_rows_are_not_rewritten_but_a_moved_inode_is_refreshed() {
        let (_d, disk, mut cat, id) = setup();
        fs::write(disk.path().join("f.txt"), b"hello").unwrap();
        sync(&mut cat, id, disk.path(), false);
        // Log every update of a file row, so a rewrite shows.
        cat.conn
            .execute_batch(
                "CREATE TEMP TABLE rewrites (n INTEGER);
                 CREATE TEMP TRIGGER log_rewrite AFTER UPDATE ON files
                 BEGIN INSERT INTO rewrites VALUES (1); END;
                 UPDATE files SET ino = 1, nlink = 1;
                 DELETE FROM rewrites;",
            )
            .unwrap();
        let rewrites = |cat: &Catalog| -> i64 {
            cat.conn
                .query_row("SELECT COUNT(*) FROM rewrites", [], |r| r.get(0))
                .unwrap()
        };
        let report = sync(&mut cat, id, disk.path(), false);
        assert_eq!((report.stats.added, report.stats.modified), (0, 0));
        let ino: i64 = cat
            .conn
            .query_row("SELECT ino FROM files", [], |r| r.get(0))
            .unwrap();
        assert_ne!(ino, 1, "the moved inode is saved again");
        assert_eq!(rewrites(&cat), 1);
        // Same inode now: the row is left alone.
        sync(&mut cat, id, disk.path(), false);
        assert_eq!(rewrites(&cat), 1, "an unchanged row is not written again");
    }

    #[test]
    fn dense_folders_count_files_directly_inside_not_below() {
        let (_d, disk, mut cat, id) = setup();
        let root = disk.path();
        for dir in ["photos", "mixed/sub", "small"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for n in 0..5 {
            fs::write(root.join(format!("photos/p{n}.jpg")), vec![0u8; 10]).unwrap();
        }
        fs::write(root.join("mixed/one.txt"), b"1").unwrap();
        for n in 0..6 {
            fs::write(root.join(format!("mixed/sub/s{n}.txt")), vec![1u8; 4]).unwrap();
        }
        fs::write(root.join("small/a.txt"), b"a").unwrap();
        fs::write(root.join("small/b.txt"), b"b").unwrap();
        for n in 0..3 {
            fs::write(root.join(format!("top{n}.txt")), b"t").unwrap();
        }
        sync(&mut cat, id, root, false);

        let dense = cat.dense_folders(id, 5, 100).unwrap();
        let listed: Vec<(&str, u64, u64)> = dense
            .iter()
            .map(|e| (e.path.as_str(), e.files, e.size))
            .collect();
        // Most files first. "mixed" holds 7 files in all but only 1 of its own.
        assert_eq!(listed, vec![("mixed/sub", 6, 24), ("photos", 5, 50)]);
        assert!(dense
            .iter()
            .all(|e| e.is_dir && e.name == e.path.rsplit('/').next().unwrap()));

        // A lower bar lets in the small folder and the top of the disk.
        let low = cat.dense_folders(id, 2, 100).unwrap();
        let paths: Vec<&str> = low.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["mixed/sub", "photos", "", "small"]);
        assert_eq!(low[2].name, "Top of disk");
        // The limit is honoured, and the ready-made search uses the default bar.
        assert_eq!(cat.dense_folders(id, 2, 1).unwrap().len(), 1);
        assert!(cat
            .suggested(id, crate::catalog::Suggestion::DenseFolders, 10)
            .unwrap()
            .is_empty());
    }

    fn rescan(
        cat: &mut Catalog,
        id: DiskId,
        root: &Path,
        folder: &str,
        recursive: bool,
    ) -> Result<ScanReport, CatalogError> {
        let options = CatalogScanOptions {
            scope: Some(ScanScope {
                folder: folder.to_string(),
                recursive,
            }),
            ..CatalogScanOptions::default()
        };
        run_scan(
            &mut cat.conn,
            id,
            root,
            &options,
            &CatalogScanHandle::default(),
            &|_| {},
        )
    }

    fn has(cat: &Catalog, path: &str) -> bool {
        size_of(cat, path).is_some()
    }

    fn folder_row(cat: &Catalog, path: &str) -> Option<(i64, i64)> {
        cat.conn
            .query_row(
                "SELECT file_count, total_bytes FROM dirs WHERE path = ?1",
                [path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
    }

    fn photo_disk() -> (tempfile::TempDir, tempfile::TempDir, Catalog, DiskId) {
        let (d, disk, mut cat, id) = setup();
        let root = disk.path();
        for dir in ["a/sub", "b", "vault/inner"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("a/x1.txt"), vec![0u8; 10]).unwrap();
        fs::write(root.join("a/sub/y1.txt"), vec![0u8; 20]).unwrap();
        fs::write(root.join("b/z1.txt"), vec![0u8; 30]).unwrap();
        fs::write(root.join("vault/gocryptfs.conf"), b"{}").unwrap();
        fs::write(root.join("vault/inner/blob"), vec![0u8; 1000]).unwrap();
        std::os::unix::fs::symlink("b/z1.txt", root.join("a/link")).unwrap();
        sync(&mut cat, id, root, false);
        tick();
        (d, disk, cat, id)
    }

    #[test]
    fn rescanning_a_folder_finds_its_deletions_and_leaves_the_rest_alone() {
        let (_d, disk, mut cat, id) = photo_disk();
        let root = disk.path();
        let vault_before = folder_row(&cat, "vault");
        fs::remove_file(root.join("a/x1.txt")).unwrap();
        fs::remove_file(root.join("a/sub/y1.txt")).unwrap();
        // Changes outside the folder must not be picked up.
        fs::write(root.join("b/new.txt"), b"new").unwrap();
        fs::remove_file(root.join("b/z1.txt")).unwrap();
        fs::write(root.join("vault/inner/more"), vec![0u8; 500]).unwrap();

        cat.conn
            .execute("UPDATE disks SET last_scanned = 1", [])
            .unwrap();
        let report = rescan(&mut cat, id, root, "a", true).unwrap();
        let synced = |cat: &Catalog| -> i64 {
            cat.conn
                .query_row("SELECT last_scanned FROM disks", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(synced(&cat), 1, "a folder rescan is not a sync of the disk");
        assert_eq!(report.folder.as_deref(), Some("a"));
        assert!(!report.quick);
        assert_eq!((report.stats.added, report.stats.removed), (0, 2));
        assert!(!has(&cat, "a/x1.txt") && !has(&cat, "a/sub/y1.txt"));
        // Outside "a": the old record stays, the new file is not noticed yet.
        assert!(has(&cat, "b/z1.txt") && !has(&cat, "b/new.txt"));
        assert_eq!(folder_row(&cat, "vault"), vault_before);
        let link: Option<String> = cat
            .conn
            .query_row(
                "SELECT target FROM symlinks WHERE path = 'a/link'",
                [],
                |r| r.get(0),
            )
            .ok();
        assert_eq!(link.as_deref(), Some("b/z1.txt"));
        // Folder totals follow, all the way up.
        assert_eq!(folder_row(&cat, "a"), Some((0, 0)));
        // b/z1.txt, and the two files inside the vault.
        assert_eq!(folder_row(&cat, "").map(|r| r.0), Some(1 + 2));
        // The vault is still marked as one.
        let kind: Option<String> = cat
            .conn
            .query_row("SELECT encrypted FROM dirs WHERE path = 'vault'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(kind.as_deref(), Some("gocryptfs"));

        // A normal sync then brings in everything else.
        sync(&mut cat, id, root, false);
        assert!(synced(&cat) > 1);
        assert!(has(&cat, "b/new.txt") && !has(&cat, "b/z1.txt"));
    }

    #[test]
    fn rescanning_without_subfolders_keeps_what_is_below() {
        let (_d, disk, mut cat, id) = photo_disk();
        let root = disk.path();
        fs::remove_file(root.join("a/x1.txt")).unwrap();
        fs::remove_file(root.join("a/sub/y1.txt")).unwrap();
        fs::write(root.join("a/added.txt"), b"added").unwrap();
        fs::create_dir_all(root.join("a/fresh")).unwrap();
        fs::write(root.join("a/fresh/f.txt"), b"fresh").unwrap();

        let report = rescan(&mut cat, id, root, "a", false).unwrap();
        // The folder's own files are read again; a folder the catalog already has
        // below it is left as it was; a folder it has never seen is read whole.
        assert!(!has(&cat, "a/x1.txt") && has(&cat, "a/added.txt"));
        assert!(
            has(&cat, "a/sub/y1.txt"),
            "an existing subfolder is not reread"
        );
        assert!(has(&cat, "a/fresh/f.txt"), "a new subfolder is read");
        assert_eq!((report.stats.added, report.stats.removed), (2, 1));

        // With subfolders it is caught up.
        let deep = rescan(&mut cat, id, root, "a", true).unwrap();
        assert_eq!(deep.stats.removed, 1);
        assert!(!has(&cat, "a/sub/y1.txt"));
    }

    #[test]
    fn rescanning_a_folder_sees_an_edit_in_place_that_quick_sync_misses() {
        let (_d, disk, mut cat, id) = photo_disk();
        let root = disk.path();
        fs::write(root.join("a/sub/y1.txt"), vec![0u8; 99]).unwrap();
        assert_eq!(sync(&mut cat, id, root, true).stats.modified, 0);
        let report = rescan(&mut cat, id, root, "a/sub", false).unwrap();
        assert_eq!(report.stats.modified, 1);
        assert_eq!(size_of(&cat, "a/sub/y1.txt"), Some(99));
    }

    #[test]
    fn rescanning_a_folder_that_is_gone_drops_its_record() {
        let (_d, disk, mut cat, id) = photo_disk();
        let root = disk.path();
        fs::remove_dir_all(root.join("a")).unwrap();
        let report = rescan(&mut cat, id, root, "a", true).unwrap();
        assert_eq!(report.stats.removed, 2);
        assert!(!has(&cat, "a/x1.txt") && !has(&cat, "a/sub/y1.txt"));
        assert_eq!(folder_row(&cat, "a"), None);
        assert_eq!(folder_row(&cat, "a/sub"), None);
        assert!(has(&cat, "b/z1.txt"));
        assert_eq!(folder_row(&cat, "b"), Some((1, 30)));
    }

    #[test]
    fn a_folder_rescan_needs_an_earlier_sync_and_a_folder_the_catalog_knows() {
        let (_d, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("p")).unwrap();
        fs::write(disk.path().join("p/f.txt"), b"hello").unwrap();
        assert!(rescan(&mut cat, id, disk.path(), "p", true).is_err());
        sync(&mut cat, id, disk.path(), false);
        assert!(rescan(&mut cat, id, disk.path(), "nope", true).is_err());
        assert!(rescan(&mut cat, id, disk.path(), "p", true).is_ok());
        // A failed request leaves no half-logged run behind.
        let runs: i64 = cat
            .conn
            .query_row("SELECT COUNT(*) FROM scan_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(runs, 2);
    }

    #[test]
    fn a_cancelled_folder_rescan_deletes_nothing() {
        let (_d, disk, mut cat, id) = photo_disk();
        let root = disk.path();
        fs::remove_file(root.join("a/x1.txt")).unwrap();
        let ctl = CatalogScanHandle::default();
        ctl.cancel();
        let options = CatalogScanOptions {
            scope: Some(ScanScope {
                folder: "a".into(),
                recursive: true,
            }),
            ..CatalogScanOptions::default()
        };
        let report = run_scan(&mut cat.conn, id, root, &options, &ctl, &|_| {}).unwrap();
        assert_eq!(report.state, RunState::Cancelled);
        assert!(has(&cat, "a/x1.txt"));
    }

    #[test]
    fn events_arrive_in_phase_order_and_end_with_finished() {
        let (_d, disk, mut cat, id) = setup();
        fs::write(disk.path().join("a.jpg"), b"aaaa").unwrap();
        fs::write(disk.path().join("b.mp4"), b"bbbbbb").unwrap();
        let (report, events) = run(&mut cat, id, disk.path(), &CatalogScanHandle::default());
        assert_eq!(report.state, RunState::Complete);
        let stages: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CatalogEvent::Stage(s) => Some(*s),
                _ => None,
            })
            .collect();
        assert_eq!(
            stages,
            [
                CatalogStage::Walking,
                CatalogStage::Planning,
                CatalogStage::Reading,
                CatalogStage::Saving
            ]
        );
        assert!(matches!(events.last(), Some(CatalogEvent::Finished(_))));
        let plan = events
            .iter()
            .find_map(|e| match e {
                CatalogEvent::Plan(p) => Some(p.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!((plan.files, plan.bytes, plan.to_read_files), (2, 10, 2));
        let types = cat.disk_types(id).unwrap();
        assert!(types
            .iter()
            .any(|t| t.category == FileCategory::Photos && t.files == 1));
        assert!(types
            .iter()
            .any(|t| t.category == FileCategory::Videos && t.bytes == 6));
    }

    #[test]
    fn cancelled_scan_deletes_nothing_and_next_scan_completes() {
        let (_d, disk, mut cat, id) = setup();
        fs::write(disk.path().join("keep.bin"), b"keep").unwrap();
        fs::write(disk.path().join("gone.bin"), b"gone").unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        // The file vanishes, but the next scan is cancelled before it finishes.
        fs::remove_file(disk.path().join("gone.bin")).unwrap();
        fs::write(disk.path().join("new.bin"), b"new").unwrap();
        let ctl = CatalogScanHandle::default();
        let events = Mutex::new(Vec::new());
        let report = run_scan(
            &mut cat.conn,
            id,
            disk.path(),
            &CatalogScanOptions::default(),
            &ctl,
            &|e| {
                if matches!(e, CatalogEvent::Plan(_)) {
                    ctl.cancel();
                }
                events.lock().unwrap().push(e);
            },
        )
        .unwrap();
        assert_eq!(report.state, RunState::Cancelled);
        assert_eq!(
            cat.search("gone", 10).unwrap().len(),
            1,
            "no deletions on cancel"
        );
        assert!(cat.list_disks().unwrap()[0].incomplete);

        // Syncing again finishes the job.
        let (report, _) = run(&mut cat, id, disk.path(), &CatalogScanHandle::default());
        assert_eq!(report.state, RunState::Complete);
        assert!(cat.search("gone", 10).unwrap().is_empty());
        assert_eq!(cat.search("new", 10).unwrap().len(), 1);
        assert!(!cat.list_disks().unwrap()[0].incomplete);
    }

    #[test]
    fn resync_reports_added_modified_and_removed() {
        let (_d, disk, mut cat, id) = setup();
        for n in ["a", "b", "c"] {
            fs::write(disk.path().join(n), n).unwrap();
        }
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        fs::remove_file(disk.path().join("a")).unwrap();
        fs::write(disk.path().join("b"), b"changed contents").unwrap();
        fs::write(disk.path().join("d"), b"d").unwrap();
        let (report, _) = run(&mut cat, id, disk.path(), &CatalogScanHandle::default());
        assert_eq!(
            (
                report.stats.added,
                report.stats.modified,
                report.stats.removed
            ),
            (1, 1, 1)
        );
        assert_eq!(
            report.stats.hashed, 2,
            "only new and changed files are read"
        );
        let kinds: Vec<_> = report
            .changes
            .iter()
            .map(|c| (c.kind, c.path.as_str()))
            .collect();
        assert!(kinds.contains(&(ChangeKind::Added, "d")));
        assert!(kinds.contains(&(ChangeKind::Modified, "b")));
        assert!(kinds.contains(&(ChangeKind::Removed, "a")));
        assert_eq!(cat.scan_history(id, 10).unwrap().len(), 2);
    }

    #[test]
    fn excluded_folders_are_left_out_and_dropped_on_resync() {
        let (_d, disk, mut cat, id) = setup();
        for dir in ["proj/.git", "proj/node_modules/x", "keep"] {
            fs::create_dir_all(disk.path().join(dir)).unwrap();
        }
        fs::write(disk.path().join("proj/.git/HEAD"), b"h").unwrap();
        fs::write(disk.path().join("proj/node_modules/x/i.js"), b"j").unwrap();
        fs::write(disk.path().join("proj/main.rs"), b"m").unwrap();
        fs::write(disk.path().join("keep/photo.jpg"), b"p").unwrap();
        fs::write(disk.path().join("keep/scratch.tmp"), b"t").unwrap();

        // Defaults apply when nothing was chosen.
        let (report, _) = run(&mut cat, id, disk.path(), &CatalogScanHandle::default());
        assert_eq!(report.stats.files, 3, "{:?}", report.stats);
        assert!(report
            .changes
            .iter()
            .all(|c| !c.path.contains(".git") && !c.path.contains("node_modules")));

        // A path pattern (with a slash) and a file pattern, remembered for the disk.
        let options = CatalogScanOptions {
            excludes: Some(vec!["keep/photo.jpg".into(), "*.tmp".into()]),
            ..CatalogScanOptions::default()
        };
        let mut cat2 = cat;
        let report = cat2
            .scan_disk(id, disk.path(), &options, |_, _| {})
            .unwrap();
        // The defaults were replaced: .git and node_modules are read now, the photo and
        // the .tmp file are left out and dropped from the shadow.
        assert_eq!((report.files, report.added, report.removed), (3, 2, 2));
        assert_eq!(
            cat2.disk_excludes(id).unwrap(),
            vec!["keep/photo.jpg".to_string(), "*.tmp".to_string()]
        );
    }

    #[test]
    fn quick_and_index_only_modes_are_marked_and_upgraded() {
        let (_d, disk, mut cat, id) = setup();
        let mib = 1 << 20;
        let mut a = vec![7u8; 5 * mib];
        let mut b = a.clone();
        a[2 * mib + 5] = 1; // differ only in the middle
        b[2 * mib + 5] = 2;
        fs::write(disk.path().join("a.bin"), &a).unwrap();
        fs::write(disk.path().join("b.bin"), &b).unwrap();
        fs::write(disk.path().join("small.txt"), b"tiny").unwrap();
        let scan = |cat: &mut Catalog, sample_pct, index_only| {
            let options = CatalogScanOptions {
                sample_pct,
                index_only,
                ..CatalogScanOptions::default()
            };
            cat.scan_disk(id, disk.path(), &options, |_, _| {}).unwrap()
        };
        let state = |cat: &Catalog| -> Vec<(String, i64)> {
            let mut st = cat
                .conn
                .prepare("SELECT path, partial FROM files ORDER BY path")
                .unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let hash_of = |cat: &Catalog, p: &str| -> Vec<u8> {
            cat.conn
                .query_row("SELECT hash FROM files WHERE path = ?1", [p], |r| r.get(0))
                .unwrap()
        };

        assert_eq!(cat.disk_scan_mode(id).unwrap(), None);
        // Index only: nothing is read, nothing can be matched by hash.
        let st = scan(&mut cat, 0, true);
        assert_eq!(cat.disk_scan_mode(id).unwrap(), Some((0, true)));
        assert_eq!(st.files, 3);
        assert!(state(&cat).iter().all(|(_, p)| *p == -1));
        let zero = "0".repeat(64);
        assert!(cat.search(&zero, 10).unwrap().is_empty());
        let v = cat.verify_disk(id, disk.path(), |_, _| {}).unwrap();
        assert_eq!((v.ok, v.not_fingerprinted), (0, 3));

        // Fast: big files are sampled, small ones read whole. Same ends => same hash.
        scan(&mut cat, 5, false);
        assert_eq!(cat.disk_scan_mode(id).unwrap(), Some((5, false)));
        assert_eq!(
            state(&cat),
            vec![
                ("a.bin".to_string(), 5),
                ("b.bin".to_string(), 5),
                ("small.txt".to_string(), 0)
            ]
        );
        assert_eq!(hash_of(&cat, "a.bin"), hash_of(&cat, "b.bin"));
        let hit = &cat.search(&hex_of(&hash_of(&cat, "a.bin")), 10).unwrap();
        assert_eq!(hit.len(), 2);
        assert!(hit.iter().all(|h| h.sampled));
        let v = cat.verify_disk(id, disk.path(), |_, _| {}).unwrap();
        assert_eq!((v.ok, v.sampled, v.bytes_read), (3, 2, 4 * 262_140 + 4));

        // Quick again reads nothing; a full sync upgrades the sampled rows.
        assert_eq!(scan(&mut cat, 5, false).hashed, 0);
        // A different percentage is a different fingerprint: redone, so hashes stay comparable.
        assert_eq!(scan(&mut cat, 10, false).hashed, 2);
        assert!(state(&cat).iter().take(2).all(|(_, p)| *p == 10));
        assert_eq!(scan(&mut cat, 0, false).hashed, 2);
        assert!(state(&cat).iter().all(|(_, p)| *p == 0));
        assert_ne!(hash_of(&cat, "a.bin"), hash_of(&cat, "b.bin"));
        // And quick never downgrades a full fingerprint.
        assert_eq!(scan(&mut cat, 5, false).hashed, 0);
        assert!(state(&cat).iter().all(|(_, p)| *p == 0));
    }

    #[test]
    fn folders_can_be_browsed_and_searched_per_disk() {
        let (_d, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("Photos/Goa")).unwrap();
        fs::write(disk.path().join("Photos/Goa/a.jpg"), b"a").unwrap();
        fs::write(disk.path().join("Photos/b.jpg"), b"bb").unwrap();
        fs::write(disk.path().join("readme.txt"), b"r").unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        let top = cat.list_dir(id, "", 0, 100).unwrap();
        let names: Vec<_> = top
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect();
        assert_eq!(names, vec![("Photos", true), ("readme.txt", false)]);
        assert_eq!((top.total_dirs, top.total_files), (1, 1));
        assert_eq!((top.entries[0].files, top.entries[0].size), (2, 3));

        let photos = cat.list_dir(id, "Photos", 0, 100).unwrap();
        let names: Vec<_> = photos.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, vec!["Photos/Goa", "Photos/b.jpg"]);
        // Paging: the folders stay, the files page.
        let paged = cat.list_dir(id, "Photos", 1, 5).unwrap();
        assert_eq!(paged.entries.len(), 1);
        assert_eq!(paged.total_files, 1);

        let other = cat
            .upsert_disk("other", &crate::catalog::DiskIdentity::default())
            .unwrap();
        assert_eq!(cat.search_in(Some(other), "jpg", 10).unwrap().len(), 0);
        assert_eq!(cat.search_in(Some(id), "jpg", 10).unwrap().len(), 2);
    }

    #[test]
    fn encrypted_folders_are_sized_but_not_listed() {
        let (_d, disk, mut cat, id) = setup();
        let vault = disk.path().join("Backup/vault");
        fs::create_dir_all(vault.join("aXz/qq")).unwrap();
        fs::write(vault.join(".encfs6.xml"), b"<xml/>").unwrap();
        fs::write(vault.join("aXz/qq/blob1"), vec![1u8; 1000]).unwrap();
        fs::write(vault.join("aXz/blob2"), vec![2u8; 500]).unwrap();
        fs::write(disk.path().join("Backup/plain.txt"), b"hello").unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        // Nothing inside the vault is recorded as a file...
        let n: i64 = cat
            .conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE path LIKE 'Backup/vault/%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
        // ...but it shows as one encrypted folder with its total size.
        let page = cat.list_dir(id, "Backup", 0, 100).unwrap();
        let v = page.entries.iter().find(|e| e.name == "vault").unwrap();
        assert_eq!(v.encrypted.as_deref(), Some("EncFS"));
        assert_eq!((v.files, v.size), (3, 1506));
        // The totals roll up to the folders above it and the disk.
        let backup = cat.list_dir(id, "", 0, 100).unwrap();
        assert_eq!(backup.entries[0].files, 4);
        assert_eq!(
            cat.encrypted_folders(id).unwrap(),
            vec![("Backup/vault".to_string(), "EncFS".to_string(), 3, 1506)]
        );
        assert_eq!(cat.list_disks().unwrap()[0].file_count, 4);
        assert!(cat
            .list_dir(id, "Backup/vault", 0, 100)
            .unwrap()
            .entries
            .is_empty());
    }

    #[test]
    fn suggested_searches_find_big_things_duplicates_and_empties() {
        use crate::catalog::Suggestion;
        let (_d, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("Media/old")).unwrap();
        fs::create_dir_all(disk.path().join("Empty/inner")).unwrap();
        fs::write(disk.path().join("Media/big.iso"), vec![1u8; 5000]).unwrap();
        fs::write(disk.path().join("Media/old/copy.ISO"), vec![1u8; 5000]).unwrap();
        fs::write(disk.path().join("Media/clip.mp4"), vec![2u8; 900]).unwrap();
        fs::write(disk.path().join("Media/notes.txt"), b"hi").unwrap();
        fs::write(disk.path().join("Media/empty1"), b"").unwrap();
        fs::write(disk.path().join("Media/empty2"), b"").unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        let names = |v: Vec<crate::catalog::DirEntry>| -> Vec<String> {
            v.into_iter().map(|e| e.path).collect()
        };
        let files = cat.suggested(id, Suggestion::LargeFiles, 2).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].size, 5000);
        let folders = names(cat.suggested(id, Suggestion::LargeFolders, 5).unwrap());
        assert_eq!(folders[0], "Media");
        assert!(folders.contains(&"Media/old".to_string()));
        let images = names(
            cat.suggested(id, Suggestion::Category(FileCategory::DiskImages), 10)
                .unwrap(),
        );
        assert_eq!(images.len(), 2, "{images:?}");
        assert!(images.contains(&"Media/old/copy.ISO".to_string()));
        // The two images are identical; the two empty files are not "duplicates".
        let dups = names(cat.suggested(id, Suggestion::Duplicates, 10).unwrap());
        assert_eq!(dups.len(), 2, "{dups:?}");
        assert!(cat
            .suggested(id, Suggestion::EncryptedFolders, 10)
            .unwrap()
            .is_empty());
        let report = cat.duplicate_groups(id, 10).unwrap();
        assert_eq!((report.total_groups, report.total_wasted), (1, 5000));
        assert_eq!(
            report.groups[0].paths,
            ["Media/big.iso", "Media/old/copy.ISO"]
        );
        assert!(!report.groups[0].probable);
        let empties = names(cat.suggested(id, Suggestion::EmptyFolders, 10).unwrap());
        assert_eq!(empties, vec!["Empty", "Empty/inner"]);
    }

    #[test]
    fn unreadable_folder_keeps_its_rows() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, disk, mut cat, id) = setup();
        let secret = disk.path().join("secret");
        fs::create_dir(&secret).unwrap();
        fs::write(secret.join("x.txt"), b"x").unwrap();
        fs::write(disk.path().join("open.txt"), b"o").unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let (report, _) = run(&mut cat, id, disk.path(), &CatalogScanHandle::default());
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o755)).unwrap();
        if fs::read_dir(&secret).is_ok() && report.stats.removed == 0 {
            // (running as a user who can read it anyway also passes)
        }
        assert_eq!(
            report.stats.removed, 0,
            "a permission problem must not wipe rows"
        );
        assert_eq!(cat.search("x.txt", 10).unwrap().len(), 1);
    }

    #[test]
    fn left_out_folders_get_a_stat_only_size_that_is_not_rolled_up() {
        let (_d, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("proj/node_modules/pkg")).unwrap();
        fs::write(
            disk.path().join("proj/node_modules/pkg/a.js"),
            vec![1u8; 700],
        )
        .unwrap();
        fs::write(disk.path().join("proj/node_modules/b.js"), vec![2u8; 300]).unwrap();
        fs::write(disk.path().join("proj/main.rs"), b"fn main(){}").unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        let page = cat.list_dir(id, "proj", 0, 50).unwrap();
        let nm = page
            .entries
            .iter()
            .find(|e| e.name == "node_modules")
            .unwrap();
        assert_eq!((nm.files, nm.size), (2, 1000));
        assert!(nm.left_out.as_deref().is_some_and(|w| w.contains("rules")));
        // Nothing inside is recorded, and the parent's totals leave it out.
        assert_eq!(cat.search("a.js", 10).unwrap().len(), 0);
        let top = cat.list_dir(id, "", 0, 50).unwrap();
        let proj = top.entries.iter().find(|e| e.name == "proj").unwrap();
        assert_eq!(proj.files, 1);
        // Left-out folders are not "large folders" of the disk.
        let big: Vec<_> = cat
            .suggested(id, crate::catalog::Suggestion::LargeFolders, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert!(!big.contains(&"proj/node_modules".to_string()));
    }

    #[test]
    fn unreadable_folders_are_marked_in_listings_and_searchable() {
        use crate::catalog::Suggestion;
        use std::os::unix::fs::PermissionsExt;
        let (_d, disk, mut cat, id) = setup();
        let secret = disk.path().join("secret");
        fs::create_dir(&secret).unwrap();
        fs::write(secret.join("x.txt"), b"x").unwrap();
        fs::create_dir(disk.path().join("fine")).unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = fs::read_dir(&secret).is_ok(); // e.g. running as root
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o755)).unwrap();
        if readable_anyway {
            return;
        }
        let page = cat.list_dir(id, "", 0, 50).unwrap();
        let find = |n: &str| page.entries.iter().find(|e| e.name == n).unwrap();
        assert!(find("secret").blocked && find("secret").unreadable == 1);
        assert!(!find("fine").blocked && find("fine").unreadable == 0);
        let listed: Vec<_> = cat
            .suggested(id, Suggestion::Unreadable, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(listed, ["secret"]);
    }

    #[test]
    fn folders_symlinks_empty_dirs_and_links_are_recorded() {
        let (_d, disk, mut cat, id) = setup();
        fs::create_dir_all(disk.path().join("a/b")).unwrap();
        fs::create_dir(disk.path().join("empty")).unwrap();
        fs::write(disk.path().join("a/one"), b"12345").unwrap();
        fs::write(disk.path().join("a/b/two"), b"123").unwrap();
        std::os::unix::fs::symlink("a/one", disk.path().join("link")).unwrap();
        fs::hard_link(disk.path().join("a/one"), disk.path().join("a/one-hard")).unwrap();
        run(&mut cat, id, disk.path(), &CatalogScanHandle::default());

        let dir = |p: &str| -> (i64, i64) {
            cat.conn
                .query_row(
                    "SELECT file_count, total_bytes FROM dirs WHERE disk_id = ?1 AND path = ?2",
                    params![id.0, p],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        assert_eq!(dir(""), (3, 13), "root totals include everything below");
        assert_eq!(dir("a"), (3, 13));
        assert_eq!(dir("a/b"), (1, 3));
        assert_eq!(dir("empty"), (0, 0), "empty folders are kept");
        let target: String = cat
            .conn
            .query_row("SELECT target FROM symlinks WHERE path = 'link'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(target, "a/one");
        let nlink: i64 = cat
            .conn
            .query_row("SELECT nlink FROM files WHERE path = 'a/one'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(nlink, 2);
    }

    /// A catalog as version 7 wrote it: rows keyed by path, a `dir` column, `seen_run`.
    fn write_v7_catalog(db: &Path) {
        let conn = Connection::open(db).unwrap();
        conn.execute_batch(
            "CREATE TABLE disks (id INTEGER PRIMARY KEY, label TEXT NOT NULL UNIQUE,
               fs_uuid TEXT, fs_label TEXT, fs_type TEXT, drive_serial TEXT, wwn TEXT,
               model TEXT, size_bytes INTEGER, added INTEGER NOT NULL, last_scanned INTEGER);
             CREATE TABLE files (disk_id INTEGER NOT NULL, path TEXT NOT NULL,
               size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL, hash BLOB NOT NULL,
               PRIMARY KEY (disk_id, path)) WITHOUT ROWID;
             INSERT INTO disks (id, label, fs_uuid, added) VALUES (1, 'old', 'AAAA-1111', 0);
             INSERT INTO disks (id, label, added) VALUES (2, 'plain', 0);
             INSERT INTO files VALUES (1, 'photos/a.jpg', 5, 1, x'00');
             INSERT INTO files VALUES (1, 'photos/b.jpg', 6, 2, x'01');
             INSERT INTO files VALUES (1, 'top.txt', 7, 3, x'02');
             INSERT INTO files VALUES (2, 'photos/a.jpg', 8, 4, x'03');",
        )
        .unwrap();
    }

    #[test]
    fn old_catalogs_are_upgraded_in_place_and_keep_a_backup() {
        let data = tempdir().unwrap();
        let db = data.path().join("old.db");
        write_v7_catalog(&db);
        assert!(crate::upgrade::upgrade_needed(&db));

        let seen = std::cell::Cell::new((0u64, 0u64));
        let cat = Catalog::open_with_progress(&db, &|done, total| seen.set((done, total))).unwrap();
        assert_eq!(seen.get(), (4, 4), "progress ends at the full count");
        assert!(!crate::upgrade::upgrade_needed(&db));
        assert!(
            crate::upgrade::backup_path(&db).is_file(),
            "the old catalog is kept"
        );
        let version: i64 = cat
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 8);

        // A disk's key comes from its filesystem UUID, or its name when it has none,
        // and each row is keyed by that and its path.
        let uid: String = cat
            .conn
            .query_row("SELECT uid FROM disks WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uid, crate::keys::disk_key("AAAA-1111"));
        let plain: String = cat
            .conn
            .query_row("SELECT uid FROM disks WHERE id = 2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(plain, crate::keys::disk_key("plain"));
        let (id, dir_id): (Vec<u8>, Vec<u8>) = cat
            .conn
            .query_row(
                "SELECT id, dir_id FROM files WHERE disk_id = 1 AND path = 'photos/a.jpg'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(id, crate::keys::file_key(&uid, "photos/a.jpg"));
        assert_eq!(dir_id, crate::keys::dir_key(&uid, "photos"));

        // Everything still reads: the same names in the same folders, per disk.
        let photos = cat.list_dir(DiskId(1), "photos", 0, 10).unwrap();
        assert_eq!(photos.entries.len(), 2);
        assert_eq!(cat.list_dir(DiskId(1), "", 0, 10).unwrap().total_files, 1);
        assert_eq!(
            cat.list_dir(DiskId(2), "photos", 0, 10)
                .unwrap()
                .total_files,
            1
        );
        assert_eq!(cat.search("top.txt", 10).unwrap().len(), 1);
        assert_eq!(cat.list_disks().unwrap().len(), 2);
        drop(cat);

        // Opening it again changes nothing and makes no second copy.
        fs::remove_file(crate::upgrade::backup_path(&db)).unwrap();
        let cat = Catalog::open(&db).unwrap();
        assert!(!crate::upgrade::backup_path(&db).exists());
        assert_eq!(
            cat.list_dir(DiskId(1), "photos", 0, 10)
                .unwrap()
                .entries
                .len(),
            2
        );
    }

    #[test]
    fn a_failed_backup_leaves_the_old_catalog_untouched() {
        let data = tempdir().unwrap();
        let db = data.path().join("old.db");
        write_v7_catalog(&db);
        // A folder where the backup file must go makes the copy fail.
        fs::create_dir(crate::upgrade::backup_path(&db)).unwrap();
        assert!(Catalog::open(&db).is_err());
        assert!(crate::upgrade::upgrade_needed(&db), "still the old layout");
        let conn = Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 4, "no row was lost");
    }

    #[test]
    fn a_folder_scanned_below_its_mount_keeps_the_offset() {
        let m = Path::new("/home");
        assert_eq!(root_offset(m, Path::new("/home/me")), "me");
        assert_eq!(
            root_offset(m, Path::new("/home/me/Pictures")),
            "me/Pictures"
        );
        assert_eq!(root_offset(m, Path::new("/home")), "");
        assert_eq!(root_offset(m, Path::new("/elsewhere")), "");
    }

    #[test]
    fn quick_searches_can_stay_inside_one_folder() {
        use crate::catalog::Suggestion;
        let (_d, disk, mut cat, id) = setup();
        for (rel, body) in [
            ("in/big.iso", "x".repeat(900)),
            ("in/sub/copy1.txt", "same".repeat(50)),
            ("in/sub/copy2.txt", "same".repeat(50)),
            ("out/huge.iso", "y".repeat(5000)),
            ("out/copy3.txt", "same".repeat(50)),
        ] {
            let p = disk.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        fs::create_dir_all(disk.path().join("in/empty")).unwrap();
        fs::create_dir_all(disk.path().join("out/empty2")).unwrap();
        sync(&mut cat, id, disk.path(), false);
        let paths = |v: Vec<crate::catalog::DirEntry>| -> Vec<String> {
            v.into_iter().map(|e| e.path).collect()
        };
        let big = paths(
            cat.suggested_in(id, "in", Suggestion::LargeFiles, 10)
                .unwrap(),
        );
        assert!(big.iter().all(|p| p.starts_with("in/")), "{big:?}");
        assert_eq!(big[0], "in/big.iso", "biggest inside, not on the disk");
        let isos = paths(
            cat.suggested_in(id, "in", Suggestion::Category(FileCategory::DiskImages), 10)
                .unwrap(),
        );
        assert_eq!(isos, ["in/big.iso"]);
        let dups = paths(
            cat.suggested_in(id, "in", Suggestion::Duplicates, 10)
                .unwrap(),
        );
        assert_eq!(dups.len(), 2, "out/copy3.txt is not counted: {dups:?}");
        let report = cat.duplicate_groups_in(id, "in", 10).unwrap();
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].paths.len(), 2);
        let folders = paths(
            cat.suggested_in(id, "in", Suggestion::LargeFolders, 10)
                .unwrap(),
        );
        assert!(folders.iter().all(|p| p.starts_with("in/")), "{folders:?}");
        let empties = paths(
            cat.suggested_in(id, "in", Suggestion::EmptyFolders, 10)
                .unwrap(),
        );
        assert_eq!(empties, ["in/empty"]);
        let dense = cat.dense_folders_in(id, "in", 2, 10).unwrap();
        assert_eq!(dense.len(), 1, "only in/sub has two files");
        assert_eq!(dense[0].path, "in/sub");
        assert_eq!(cat.dense_folders_in(id, "out", 2, 10).unwrap().len(), 0);
    }

    #[test]
    fn a_folder_listing_can_be_sorted_by_name_size_or_date() {
        use crate::catalog::{Sort, SortBy};
        let (_d, disk, mut cat, id) = setup();
        let root = disk.path();
        fs::write(root.join("b.txt"), "x".repeat(10)).unwrap();
        fs::write(root.join("A.txt"), "x".repeat(300)).unwrap();
        fs::write(root.join("c.txt"), "x".repeat(50)).unwrap();
        fs::create_dir(root.join("small")).unwrap();
        fs::write(root.join("small/f"), "x").unwrap();
        fs::create_dir(root.join("Big")).unwrap();
        fs::write(root.join("Big/f"), "x".repeat(5000)).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
        fs::File::options()
            .write(true)
            .open(root.join("c.txt"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        sync(&mut cat, id, root, false);
        let names = |sort: Sort, offset: usize, limit: usize| -> Vec<String> {
            cat.list_dir_sorted(id, "", offset, limit, sort)
                .unwrap()
                .entries
                .into_iter()
                .map(|e| e.name)
                .collect()
        };
        let by = |by, descending| Sort { by, descending };
        assert_eq!(
            names(by(SortBy::Name, false), 0, 10),
            ["Big", "small", "A.txt", "b.txt", "c.txt"]
        );
        assert_eq!(
            names(by(SortBy::Name, true), 0, 10),
            ["small", "Big", "c.txt", "b.txt", "A.txt"]
        );
        assert_eq!(
            names(by(SortBy::Size, true), 0, 10),
            ["Big", "small", "A.txt", "c.txt", "b.txt"]
        );
        assert_eq!(
            names(by(SortBy::Size, false), 0, 10),
            ["small", "Big", "b.txt", "c.txt", "A.txt"]
        );
        let newest_first = names(by(SortBy::Modified, true), 0, 10);
        assert_eq!(
            newest_first.last().unwrap(),
            "c.txt",
            "the file given an old date is last"
        );
        // Pages follow the same order: the second file is the same one either way.
        let page2 = names(by(SortBy::Size, true), 1, 1);
        assert_eq!(page2.last().unwrap(), "c.txt");
    }

    #[test]
    fn a_moved_file_is_a_new_row_and_the_old_one_goes() {
        let (_d, disk, mut cat, id) = setup();
        fs::write(disk.path().join("a.txt"), b"same bytes").unwrap();
        fs::create_dir(disk.path().join("sub")).unwrap();
        sync(&mut cat, id, disk.path(), false);
        fs::rename(disk.path().join("a.txt"), disk.path().join("sub/a.txt")).unwrap();
        let report = sync(&mut cat, id, disk.path(), false);
        assert_eq!((report.stats.added, report.stats.removed), (1, 1));
        assert!(!has(&cat, "a.txt") && has(&cat, "sub/a.txt"));
    }

    /// Scale check, not part of the normal run:
    /// `WINNOW_BENCH_DIR=/some/disk cargo test -p winnow-core --release bench_catalog -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_catalog_scale() {
        const DISKS: i64 = 5;
        const PER_DISK: u64 = 1_000_000;
        let base = std::env::var("WINNOW_BENCH_DIR").unwrap_or_else(|_| "/tmp".into());
        let dir = tempfile::tempdir_in(base).unwrap();
        let db = dir.path().join("bench.db");
        let mut cat = Catalog::open(&db).unwrap();
        let t = Instant::now();
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut sample_hash = Vec::new();
        let mut sample_dir = String::new();
        for d in 1..=DISKS {
            cat.conn
                .execute(
                    "INSERT INTO disks (id, label, added, uid) VALUES (?1, ?2, 0, ?3)",
                    params![d, format!("disk{d}"), format!("disk{d}")],
                )
                .unwrap();
            let tx = cat.conn.transaction().unwrap();
            {
                let mut st = tx.prepare(UPSERT).unwrap();
                for n in 0..PER_DISK {
                    let dirp = format!(
                        "Photos/{}/{:02}/{:02}",
                        2000 + n % 25,
                        n % 12 + 1,
                        n % 28 + 1
                    );
                    let path = if d == 3 && n == 777_777 {
                        format!("{dirp}/needle-in-haystack.jpg")
                    } else {
                        format!("{dirp}/IMG_{n:07}.jpg")
                    };
                    let mut hash = [0u8; 32];
                    for c in hash.chunks_mut(8) {
                        c.copy_from_slice(&next().to_le_bytes());
                    }
                    if d == 2 && n == 500_000 {
                        sample_hash = hash.to_vec();
                        sample_dir = dirp.clone();
                    }
                    let (id, dir_id) = crate::keys::file_and_dir(&format!("disk{d}"), &path);
                    st.execute(params![
                        d,
                        id.as_slice(),
                        dir_id.as_slice(),
                        path,
                        4_000_000i64,
                        n as i64,
                        hash.as_slice(),
                        n as i64,
                        1i64,
                        Option::<&[u8]>::None,
                        0i64
                    ])
                    .unwrap();
                }
            }
            tx.execute(
                "INSERT INTO dirs (disk_id, path, parent, file_count, total_bytes, mtime_ns)
                 VALUES (?1, '', NULL, ?2, ?3, 0)",
                params![d, PER_DISK as i64, PER_DISK as i64 * 4_000_000],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let total = DISKS as u64 * PER_DISK;
        println!("insert {total} rows: {:.1}s", t.elapsed().as_secs_f64());
        println!(
            "db size: {:.0} MB",
            fs::metadata(&db).unwrap().len() as f64 / 1e6
        );
        let time = |name: &str, f: &mut dyn FnMut() -> usize| {
            let t = Instant::now();
            let n = f();
            println!(
                "{name}: {:.0} ms ({n} rows)",
                t.elapsed().as_secs_f64() * 1000.0
            );
        };
        time("hash lookup (all copies of a file)", &mut || {
            cat.search(&hex_of(&sample_hash), 100).unwrap().len()
        });
        time("folder listing (one folder)", &mut || {
            cat.list_dir(DiskId(2), &sample_dir, 0, 1000)
                .unwrap()
                .entries
                .len()
        });
        time("name search, rare word (full scan)", &mut || {
            cat.search("needle", 100).unwrap().len()
        });
        time("name search, common word (first 100)", &mut || {
            cat.search("IMG_00", 100).unwrap().len()
        });
        time("disk list with totals", &mut || {
            cat.list_disks().unwrap().len()
        });
    }

    fn hex_of(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn categories_by_extension() {
        assert_eq!(FileCategory::of("x/IMG_1.JPG"), FileCategory::Photos);
        assert_eq!(FileCategory::of("a.mkv"), FileCategory::Videos);
        assert_eq!(FileCategory::of("d/ubuntu.ISO"), FileCategory::DiskImages);
        assert_eq!(FileCategory::of("vm.qcow2"), FileCategory::DiskImages);
        assert_eq!(FileCategory::of("a.zip"), FileCategory::Archives);
        assert_eq!(
            FileCategory::from_db("disk_images"),
            FileCategory::DiskImages
        );
        assert_eq!(FileCategory::of("noext"), FileCategory::Other);
        assert_eq!(FileCategory::of(".hidden"), FileCategory::Other);
    }
}
