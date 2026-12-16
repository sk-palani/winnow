//! Export and import of Winnow's own data: preferences, saved sessions and the
//! per-disk settings of the catalog, in one `.winnow` file.
//!
//! A Configs export is one readable JSON document you can open in any editor.
//! Bigger levels will be SQLite files (no new dependency); import reads both, by
//! looking at the file's first bytes. Both load into the same table layout.
//!
//! DECISION: import only ever **adds or fills in blanks**. It never overwrites a
//! value that is already set, never deletes, and runs in one transaction, so a
//! failed import leaves the catalog as it was. Anything it skips is reported.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OpenFlags, TransactionBehavior};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::catalog::{Catalog, CatalogError, DiskId};
use crate::preferences::{Preferences, PreferencesStore};
use crate::sessions::{SavedSession, SessionStore};

/// Bump when the bundle layout changes in a way old readers cannot follow.
pub const BUNDLE_VERSION: u32 = 1;
const BUNDLE_KIND: &str = "winnow-bundle";

#[derive(Debug, Error)]
pub enum TransferError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("catalog error: {0}")]
    Catalog(#[from] CatalogError),
    #[error("this is not a Winnow export file")]
    NotABundle,
    #[error("this file was made by a newer Winnow (format {0})")]
    TooNew(u32),
    #[error("{0} export is not available yet")]
    LevelUnavailable(&'static str),
    #[error("nothing selected to export")]
    NothingSelected,
}

/// How much goes into an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportLevel {
    /// Settings only: preferences, saved sessions, per-disk settings and layout.
    Configs,
    /// Configs plus each disk's folder tree with sizes (no per-file rows).
    Sized,
    /// Everything, including every file row.
    Full,
}

impl ExportLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Configs => "Configs",
            Self::Sized => "Sized",
            Self::Full => "Full",
        }
    }

    /// Whether this build can write the level.
    pub fn available(self) -> bool {
        matches!(self, Self::Configs)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Configs => "configs",
            Self::Sized => "sized",
            Self::Full => "full",
        }
    }

    fn from_key(k: &str) -> Option<Self> {
        match k {
            "configs" => Some(Self::Configs),
            "sized" => Some(Self::Sized),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// One disk chosen for export, and what to take of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskChoice {
    pub disk: DiskId,
    /// Include the saved partition layout.
    pub layout: bool,
}

#[derive(Debug, Clone)]
pub struct ExportRequest {
    pub level: ExportLevel,
    pub preferences: bool,
    /// Saved-session ids.
    pub sessions: Vec<String>,
    pub disks: Vec<DiskChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportSummary {
    pub preferences: bool,
    pub sessions: usize,
    pub disks: usize,
    pub layouts: usize,
}

/// The per-disk columns carried in a bundle, in `disks` table order after `label`.
const DISK_COLS: [&str; 16] = [
    "label",
    "fs_uuid",
    "fs_label",
    "fs_type",
    "drive_serial",
    "wwn",
    "model",
    "size_bytes",
    "added",
    "excludes",
    "sample_pct",
    "index_only",
    "external",
    "removed",
    "media",
    "tech",
];
/// Columns an import may fill in when the catalog has them blank.
const FILLABLE: [&str; 11] = [
    "fs_label",
    "fs_type",
    "drive_serial",
    "wwn",
    "model",
    "size_bytes",
    "excludes",
    "sample_pct",
    "index_only",
    "media",
    "tech",
];

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE preferences (json TEXT NOT NULL);
         CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT NOT NULL, json TEXT NOT NULL);
         CREATE TABLE disks (
            src_id INTEGER PRIMARY KEY, label TEXT NOT NULL, fs_uuid TEXT, fs_label TEXT,
            fs_type TEXT, drive_serial TEXT, wwn TEXT, model TEXT, size_bytes INTEGER,
            added INTEGER, excludes TEXT, sample_pct INTEGER, index_only INTEGER,
            external INTEGER, removed INTEGER, media TEXT, tech TEXT);
         CREATE TABLE disk_layout (src_id INTEGER PRIMARY KEY, taken INTEGER NOT NULL, json TEXT NOT NULL);",
    )
}

/// Write an export file at `dest` (atomically: a temp file, then a rename).
pub fn export(
    dest: &Path,
    catalog: &Catalog,
    prefs: &PreferencesStore,
    sessions: &SessionStore,
    req: &ExportRequest,
) -> Result<ExportSummary, TransferError> {
    if !req.level.available() {
        return Err(TransferError::LevelUnavailable(req.level.label()));
    }
    if !req.preferences && req.sessions.is_empty() && req.disks.is_empty() {
        return Err(TransferError::NothingSelected);
    }
    // Built in memory first, so a failure never leaves a partial file.
    let (conn, summary) = build_bundle(catalog, prefs, sessions, req)?;
    let text = serde_json::to_string_pretty(&dump_json(&conn)?)?;
    let tmp = dest.with_extension("winnow.part");
    let written = fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, dest));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(summary)
}

fn build_bundle(
    catalog: &Catalog,
    prefs: &PreferencesStore,
    sessions: &SessionStore,
    req: &ExportRequest,
) -> Result<(Connection, ExportSummary), TransferError> {
    let mut conn = Connection::open_in_memory()?;
    schema(&conn)?;
    let tx = conn.transaction()?;
    let mut summary = ExportSummary::default();
    for (k, v) in [
        ("kind", BUNDLE_KIND.to_string()),
        ("version", BUNDLE_VERSION.to_string()),
        ("level", req.level.key().to_string()),
        ("created", now_secs().to_string()),
        ("app_version", env!("CARGO_PKG_VERSION").to_string()),
    ] {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![k, v],
        )?;
    }
    if req.preferences {
        tx.execute(
            "INSERT INTO preferences (json) VALUES (?1)",
            [serde_json::to_string(&prefs.load())?.as_str()],
        )?;
        summary.preferences = true;
    }
    for id in &req.sessions {
        let s = sessions
            .load(id)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        tx.execute(
            "INSERT INTO sessions (id, name, json) VALUES (?1, ?2, ?3)",
            params![s.id, s.name, serde_json::to_string(&s)?],
        )?;
        summary.sessions += 1;
    }
    let select = format!("SELECT {} FROM disks WHERE id = ?1", DISK_COLS.join(", "));
    let insert = format!(
        "INSERT INTO disks (src_id, {}) VALUES (?1{})",
        DISK_COLS.join(", "),
        (2..=DISK_COLS.len() + 1)
            .map(|i| format!(", ?{i}"))
            .collect::<String>()
    );
    for choice in &req.disks {
        let values: Vec<Value> = catalog
            .conn
            .query_row(&select, [choice.disk.0], |r| {
                (0..DISK_COLS.len()).map(|i| r.get::<_, Value>(i)).collect()
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => CatalogError::NoSuchDisk.into(),
                other => TransferError::Sqlite(other),
            })?;
        tx.execute(
            &insert,
            params_from_iter(std::iter::once(Value::Integer(choice.disk.0)).chain(values)),
        )?;
        summary.disks += 1;
        if choice.layout {
            let layout: Option<(i64, String)> = catalog
                .conn
                .query_row(
                    "SELECT taken, json FROM disk_layout WHERE disk_id = ?1",
                    [choice.disk.0],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            if let Some((taken, json)) = layout {
                tx.execute(
                    "INSERT INTO disk_layout (src_id, taken, json) VALUES (?1, ?2, ?3)",
                    params![choice.disk.0, taken, json],
                )?;
                summary.layouts += 1;
            }
        }
    }
    tx.commit()?;
    Ok((conn, summary))
}

fn sql_to_json(v: Value) -> serde_json::Value {
    match v {
        Value::Null | Value::Blob(_) => serde_json::Value::Null,
        Value::Integer(i) => i.into(),
        Value::Real(f) => serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Text(t) => t.into(),
    }
}

fn json_to_sql(v: &serde_json::Value) -> Result<Value, TransferError> {
    Ok(match v {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Integer(*b as i64),
        serde_json::Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Value::Integer(i),
            (None, Some(f)) => Value::Real(f),
            _ => return Err(TransferError::NotABundle),
        },
        serde_json::Value::String(t) => Value::Text(t.clone()),
        _ => return Err(TransferError::NotABundle),
    })
}

/// The readable file form of a bundle: one JSON document.
fn dump_json(conn: &Connection) -> Result<serde_json::Value, TransferError> {
    let mut doc = serde_json::Map::new();
    let mut stmt = conn.prepare("SELECT key, value FROM meta ORDER BY key")?;
    let meta: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (k, v) in meta {
        let value = if k == "version" || k == "created" {
            v.parse::<i64>()
                .map(Into::into)
                .unwrap_or_else(|_| v.into())
        } else {
            v.into()
        };
        doc.insert(k, value);
    }
    let prefs: Option<String> = conn
        .query_row("SELECT json FROM preferences LIMIT 1", [], |r| r.get(0))
        .ok();
    doc.insert(
        "preferences".into(),
        prefs
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or(serde_json::Value::Null),
    );
    let mut stmt = conn.prepare("SELECT json FROM sessions ORDER BY name")?;
    let sessions: Vec<serde_json::Value> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .filter_map(|j| j.ok().and_then(|j| serde_json::from_str(&j).ok()))
        .collect();
    doc.insert("sessions".into(), sessions.into());
    let mut stmt = conn.prepare(&format!(
        "SELECT src_id, {} FROM disks ORDER BY label",
        DISK_COLS.join(", ")
    ))?;
    let mut disks = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let mut d = serde_json::Map::new();
        let src: i64 = r.get(0)?;
        d.insert("src_id".into(), src.into());
        for (i, name) in DISK_COLS.iter().enumerate() {
            d.insert((*name).into(), sql_to_json(r.get::<_, Value>(i + 1)?));
        }
        let layout: Option<(i64, String)> = conn
            .query_row(
                "SELECT taken, json FROM disk_layout WHERE src_id = ?1",
                [src],
                |l| Ok((l.get(0)?, l.get(1)?)),
            )
            .ok();
        d.insert(
            "layout".into(),
            match layout {
                Some((taken, json)) => serde_json::json!({
                    "taken": taken,
                    "partitions": serde_json::from_str::<serde_json::Value>(&json)
                        .unwrap_or(serde_json::Value::Null),
                }),
                None => serde_json::Value::Null,
            },
        );
        disks.push(serde_json::Value::Object(d));
    }
    doc.insert("disks".into(), disks.into());
    Ok(serde_json::Value::Object(doc))
}

/// Read a JSON bundle into an in-memory database with the bundle layout.
fn load_json(text: &str) -> Result<Connection, TransferError> {
    let doc: serde_json::Value =
        serde_json::from_str(text).map_err(|_| TransferError::NotABundle)?;
    let obj = doc.as_object().ok_or(TransferError::NotABundle)?;
    let conn = Connection::open_in_memory()?;
    schema(&conn)?;
    let meta = |k: &str| {
        obj.get(k).and_then(|v| {
            v.as_str()
                .map(String::from)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    };
    for k in ["kind", "version", "level", "created", "app_version"] {
        if let Some(v) = meta(k) {
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![k, v],
            )?;
        }
    }
    if let Some(p) = obj.get("preferences").filter(|p| p.is_object()) {
        conn.execute(
            "INSERT INTO preferences (json) VALUES (?1)",
            [p.to_string()],
        )?;
    }
    for s in obj
        .get("sessions")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
    {
        let (Some(id), Some(name)) = (
            s.get("id").and_then(|v| v.as_str()),
            s.get("name").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        conn.execute(
            "INSERT OR IGNORE INTO sessions (id, name, json) VALUES (?1, ?2, ?3)",
            params![id, name, s.to_string()],
        )?;
    }
    let insert = format!(
        "INSERT OR IGNORE INTO disks (src_id, {}) VALUES (?1{})",
        DISK_COLS.join(", "),
        (2..=DISK_COLS.len() + 1)
            .map(|i| format!(", ?{i}"))
            .collect::<String>()
    );
    for d in obj
        .get("disks")
        .and_then(|d| d.as_array())
        .into_iter()
        .flatten()
    {
        let Some(src) = d.get("src_id").and_then(|v| v.as_i64()) else {
            continue;
        };
        let mut values = vec![Value::Integer(src)];
        for name in DISK_COLS {
            values.push(json_to_sql(
                d.get(name).unwrap_or(&serde_json::Value::Null),
            )?);
        }
        conn.execute(&insert, params_from_iter(values))?;
        if let Some(l) = d.get("layout").filter(|l| l.is_object()) {
            let taken = l.get("taken").and_then(|t| t.as_i64()).unwrap_or(0);
            if let Some(parts) = l.get("partitions").filter(|p| !p.is_null()) {
                conn.execute(
                    "INSERT OR IGNORE INTO disk_layout (src_id, taken, json) VALUES (?1, ?2, ?3)",
                    params![src, taken, parts.to_string()],
                )?;
            }
        }
    }
    Ok(conn)
}

/// A disk listed in a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleDisk {
    pub src_id: i64,
    pub label: String,
    pub model: Option<String>,
    pub size_bytes: Option<u64>,
    pub has_layout: bool,
}

/// What a bundle holds, read without changing anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleInfo {
    pub level: ExportLevel,
    pub created: i64,
    pub app_version: String,
    pub has_preferences: bool,
    /// `(id, name)`.
    pub sessions: Vec<(String, String)>,
    pub disks: Vec<BundleDisk>,
}

fn open_bundle(path: &Path) -> Result<Connection, TransferError> {
    use std::io::Read;
    let mut head = [0u8; 16];
    let n = fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|_| TransferError::NotABundle)?;
    let conn = if head[..n].starts_with(b"SQLite format 3") {
        // Larger (Sized / Full) bundles are SQLite files.
        Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| TransferError::NotABundle)?
    } else {
        // Configs bundles are plain JSON text.
        const MAX_JSON: u64 = 64 << 20;
        let size = fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX);
        if size > MAX_JSON {
            return Err(TransferError::NotABundle);
        }
        let text = fs::read_to_string(path).map_err(|_| TransferError::NotABundle)?;
        load_json(&text)?
    };
    let meta = |k: &str| -> Option<String> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
            .ok()
    };
    if meta("kind").as_deref() != Some(BUNDLE_KIND) {
        return Err(TransferError::NotABundle);
    }
    let version: u32 = meta("version").and_then(|v| v.parse().ok()).unwrap_or(0);
    if version == 0 {
        return Err(TransferError::NotABundle);
    }
    if version > BUNDLE_VERSION {
        return Err(TransferError::TooNew(version));
    }
    Ok(conn)
}

/// Read what a bundle contains.
pub fn inspect(path: &Path) -> Result<BundleInfo, TransferError> {
    let conn = open_bundle(path)?;
    let meta = |k: &str| -> Option<String> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
            .ok()
    };
    let level = meta("level")
        .and_then(|l| ExportLevel::from_key(&l))
        .ok_or(TransferError::NotABundle)?;
    let has_preferences: bool = conn.query_row("SELECT COUNT(*) FROM preferences", [], |r| {
        r.get::<_, i64>(0)
    })? > 0;
    let mut stmt = conn.prepare("SELECT id, name FROM sessions ORDER BY name")?;
    let sessions = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<(String, String)>, _>>()?;
    let mut stmt = conn.prepare(
        "SELECT d.src_id, d.label, d.model, d.size_bytes,
                EXISTS(SELECT 1 FROM disk_layout l WHERE l.src_id = d.src_id)
         FROM disks d ORDER BY d.label",
    )?;
    let disks = stmt
        .query_map([], |r| {
            Ok(BundleDisk {
                src_id: r.get(0)?,
                label: r.get(1)?,
                model: r.get(2)?,
                size_bytes: r
                    .get::<_, Option<i64>>(3)?
                    .and_then(|v| u64::try_from(v).ok()),
                has_layout: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(BundleInfo {
        level,
        created: meta("created").and_then(|c| c.parse().ok()).unwrap_or(0),
        app_version: meta("app_version").unwrap_or_default(),
        has_preferences,
        sessions,
        disks,
    })
}

/// What import would do with one disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskPlan {
    /// Not in the catalog: it will be added (under `label`, which may differ
    /// from the bundle's name if that name is taken by another disk).
    Add { label: String },
    /// The same disk is already catalogued; only blanks are filled in.
    Merge { existing: DiskId, label: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Add,
    /// Already present: left alone.
    Skip(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    pub info: BundleInfo,
    pub preferences: Plan,
    /// `(id, name, plan)`.
    pub sessions: Vec<(String, String, Plan)>,
    /// `(src_id, plan)`.
    pub disks: Vec<(i64, DiskPlan)>,
}

/// Which parts of a bundle to bring in.
#[derive(Debug, Clone, Default)]
pub struct ImportChoice {
    pub preferences: bool,
    pub sessions: Vec<String>,
    pub disks: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub preferences: bool,
    pub sessions_added: Vec<String>,
    pub disks_added: Vec<String>,
    /// `(label, fields filled in)`.
    pub disks_merged: Vec<(String, Vec<String>)>,
    pub layouts_added: usize,
    /// Things left alone, with the reason.
    pub skipped: Vec<String>,
}

fn clean_label(raw: &str) -> Option<String> {
    let t: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    (!t.is_empty() && t.chars().count() <= 200).then(|| t.to_string())
}

fn blank(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Text(t) => t.trim().is_empty(),
        _ => false,
    }
}

type Row = Vec<Value>;

fn bundle_disk_row(conn: &Connection, src: i64) -> Result<Option<Row>, TransferError> {
    let sql = format!(
        "SELECT {} FROM disks WHERE src_id = ?1",
        DISK_COLS.join(", ")
    );
    match conn.query_row(&sql, [src], |r| {
        (0..DISK_COLS.len()).map(|i| r.get::<_, Value>(i)).collect()
    }) {
        Ok(row) => Ok(Some(row)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn col(name: &str) -> usize {
    DISK_COLS.iter().position(|c| *c == name).unwrap_or(0)
}

fn text(row: &Row, name: &str) -> Option<String> {
    match &row[col(name)] {
        Value::Text(t) if !t.trim().is_empty() => Some(t.clone()),
        _ => None,
    }
}

/// The catalogued disk that is the same physical filesystem as `row`, if any.
///
/// A drive's serial is shared by all its partitions, and each partition is its
/// own catalog entry, so serial / WWN / name only count when one side has no
/// filesystem UUID to compare.
fn find_existing(conn: &Connection, row: &Row) -> rusqlite::Result<Option<(i64, String)>> {
    let one = |sql: &str, p: &str| -> rusqlite::Result<Option<(i64, String)>> {
        match conn.query_row(sql, [p], |r| Ok((r.get(0)?, r.get(1)?))) {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    };
    let uuid = text(row, "fs_uuid");
    if let Some(u) = &uuid {
        if let Some(found) = one("SELECT id, label FROM disks WHERE fs_uuid = ?1", u)? {
            return Ok(Some(found));
        }
    }
    let uuid_free = if uuid.is_some() {
        // Only an existing disk without a UUID can be the same one.
        "AND fs_uuid IS NULL"
    } else {
        ""
    };
    for (column, key) in [
        ("drive_serial", "drive_serial"),
        ("wwn", "wwn"),
        ("label", "label"),
    ] {
        if let Some(v) = text(row, key) {
            let sql =
                format!("SELECT id, label FROM disks WHERE {column} = ?1 {uuid_free} LIMIT 1");
            if let Some(found) = one(&sql, &v)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

fn label_taken(conn: &Connection, label: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT 1 FROM disks WHERE label = ?1", [label], |_| Ok(()))
        .map(|_| true)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(false),
            other => Err(other),
        })
}

fn free_label(conn: &Connection, base: &str) -> rusqlite::Result<String> {
    if !label_taken(conn, base)? {
        return Ok(base.to_string());
    }
    let mut n = 1;
    loop {
        let candidate = if n == 1 {
            format!("{base} (imported)")
        } else {
            format!("{base} (imported {n})")
        };
        if !label_taken(conn, &candidate)? {
            return Ok(candidate);
        }
        n += 1;
    }
}

/// Work out, without changing anything, what importing `path` would do.
pub fn preview(
    path: &Path,
    catalog: &Catalog,
    prefs: &PreferencesStore,
    sessions: &SessionStore,
) -> Result<ImportPreview, TransferError> {
    let info = inspect(path)?;
    let conn = open_bundle(path)?;
    let preferences = if !info.has_preferences {
        Plan::Skip("not in the file".into())
    } else if prefs.exists() {
        Plan::Skip("you already have preferences".into())
    } else {
        Plan::Add
    };
    let existing = sessions.list().unwrap_or_default();
    let session_plans = info
        .sessions
        .iter()
        .map(|(id, name)| {
            let plan = if existing
                .iter()
                .any(|s| s.id == *id || s.name.eq_ignore_ascii_case(name))
            {
                Plan::Skip("a session with this name exists".into())
            } else {
                Plan::Add
            };
            (id.clone(), name.clone(), plan)
        })
        .collect();
    let mut disks = Vec::new();
    for d in &info.disks {
        let Some(row) = bundle_disk_row(&conn, d.src_id)? else {
            continue;
        };
        let label = text(&row, "label")
            .and_then(|l| clean_label(&l))
            .unwrap_or_else(|| format!("Disk {}", d.src_id));
        let plan = match find_existing(&catalog.conn, &row)? {
            Some((id, existing_label)) => DiskPlan::Merge {
                existing: DiskId(id),
                label: existing_label,
            },
            None => DiskPlan::Add {
                label: free_label(&catalog.conn, &label)?,
            },
        };
        disks.push((d.src_id, plan));
    }
    Ok(ImportPreview {
        info,
        preferences,
        sessions: session_plans,
        disks,
    })
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Bring the chosen parts of `path` into this installation. Merge only.
pub fn import(
    path: &Path,
    catalog: &mut Catalog,
    prefs: &PreferencesStore,
    sessions: &SessionStore,
    choice: &ImportChoice,
) -> Result<ImportReport, TransferError> {
    let bundle = open_bundle(path)?;
    let mut report = ImportReport::default();

    // Disks first, in one transaction: if anything fails, nothing is added.
    let tx = catalog
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    for src in &choice.disks {
        let Some(row) = bundle_disk_row(&bundle, *src)? else {
            report.skipped.push(format!("disk #{src}: not in the file"));
            continue;
        };
        let Some(label) = text(&row, "label").and_then(|l| clean_label(&l)) else {
            report
                .skipped
                .push(format!("disk #{src}: it has no usable name"));
            continue;
        };
        let layout: Option<(i64, String)> = bundle
            .query_row(
                "SELECT taken, json FROM disk_layout WHERE src_id = ?1",
                [src],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let disk_id = match find_existing(&tx, &row)? {
            Some((id, existing_label)) => {
                let filled = fill_blanks(&tx, id, &row)?;
                report.disks_merged.push((existing_label, filled));
                id
            }
            None => {
                let label = free_label(&tx, &label)?;
                let mut values = row.clone();
                values[col("label")] = Value::Text(label.clone());
                // No scan came with it, so it has not been scanned here.
                let sql = format!(
                    "INSERT INTO disks ({}, last_scanned) VALUES ({}, NULL)",
                    DISK_COLS.join(", "),
                    (1..=DISK_COLS.len())
                        .map(|i| format!("?{i}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                tx.execute(&sql, params_from_iter(values))?;
                report.disks_added.push(label);
                tx.last_insert_rowid()
            }
        };
        if let Some((taken, json)) = layout {
            let has: bool = tx.query_row(
                "SELECT COUNT(*) FROM disk_layout WHERE disk_id = ?1",
                [disk_id],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if !has && serde_json::from_str::<serde_json::Value>(&json).is_ok() {
                tx.execute(
                    "INSERT INTO disk_layout (disk_id, taken, json) VALUES (?1, ?2, ?3)",
                    params![disk_id, taken, json],
                )?;
                report.layouts_added += 1;
            }
        }
    }
    tx.commit()?;

    // Preferences: never replace a file that exists.
    if choice.preferences {
        let json: Option<String> = bundle
            .query_row("SELECT json FROM preferences LIMIT 1", [], |r| r.get(0))
            .ok();
        match json {
            None => report.skipped.push("preferences: not in the file".into()),
            Some(_) if prefs.exists() => report
                .skipped
                .push("preferences: you already have some".into()),
            Some(json) => match Preferences::parse(&json) {
                Ok(p) => {
                    let _ = prefs.save(&p);
                    report.preferences = true;
                }
                Err(e) => report.skipped.push(format!("preferences: {e}")),
            },
        }
    }

    // Sessions: never replace one with the same name or id.
    let existing = sessions.list().unwrap_or_default();
    for id in &choice.sessions {
        let json: Option<String> = bundle
            .query_row("SELECT json FROM sessions WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .ok();
        let Some(session) = json.and_then(|j| serde_json::from_str::<SavedSession>(&j).ok()) else {
            report.skipped.push(format!("session {id}: unreadable"));
            continue;
        };
        if !safe_id(&session.id) {
            report
                .skipped
                .push(format!("session \"{}\": unsafe id", session.name));
            continue;
        }
        if existing
            .iter()
            .any(|s| s.id == session.id || s.name.eq_ignore_ascii_case(&session.name))
        {
            report
                .skipped
                .push(format!("session \"{}\": already exists", session.name));
            continue;
        }
        match sessions.save(session.clone()) {
            Ok(saved) => report.sessions_added.push(saved.name),
            Err(e) => report
                .skipped
                .push(format!("session \"{}\": {e}", session.name)),
        }
    }
    Ok(report)
}

/// Set the blank fields of catalog disk `id` from `row`; return their names.
fn fill_blanks(conn: &Connection, id: i64, row: &Row) -> Result<Vec<String>, TransferError> {
    let current: Row = conn.query_row(
        &format!("SELECT {} FROM disks WHERE id = ?1", DISK_COLS.join(", ")),
        [id],
        |r| (0..DISK_COLS.len()).map(|i| r.get::<_, Value>(i)).collect(),
    )?;
    let mut filled = Vec::new();
    for name in FILLABLE {
        let i = col(name);
        if blank(&current[i]) && !blank(&row[i]) {
            conn.execute(
                &format!("UPDATE disks SET {name} = ?1 WHERE id = ?2"),
                params![row[i], id],
            )?;
            filled.push(name.to_string());
        }
    }
    Ok(filled)
}

/// A suggested file name for an export made now.
pub fn suggested_name(level: ExportLevel) -> PathBuf {
    PathBuf::from(format!("winnow-{}-{}.winnow", level.key(), date_stamp()))
}

fn date_stamp() -> String {
    // Days since the epoch to a civil date (Howard Hinnant's algorithm).
    let days = now_secs().div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::DiskIdentity;
    use crate::config::ScanConfig;
    use crate::journal::ScanMode;
    use tempfile::{tempdir, TempDir};

    struct Env {
        _dir: TempDir,
        root: PathBuf,
    }

    impl Env {
        fn new() -> Self {
            let dir = tempdir().unwrap();
            let root = dir.path().to_path_buf();
            Self { _dir: dir, root }
        }
        fn catalog(&self, name: &str) -> Catalog {
            Catalog::open(self.root.join(format!("{name}.db"))).unwrap()
        }
        fn prefs(&self, name: &str) -> PreferencesStore {
            PreferencesStore::new(self.root.join(format!("{name}-prefs.json")))
        }
        fn sessions(&self, name: &str) -> SessionStore {
            SessionStore::new(self.root.join(format!("{name}-sessions"))).unwrap()
        }
    }

    fn ident(uuid: &str, serial: Option<&str>, model: Option<&str>) -> DiskIdentity {
        DiskIdentity {
            fs_uuid: Some(uuid.into()),
            drive_serial: serial.map(String::from),
            model: model.map(String::from),
            ..DiskIdentity::default()
        }
    }

    fn add_layout(cat: &Catalog, disk: DiskId, json: &str) {
        cat.conn
            .execute(
                "INSERT OR REPLACE INTO disk_layout (disk_id, taken, json) VALUES (?1, 5, ?2)",
                params![disk.0, json],
            )
            .unwrap();
    }

    fn request(disks: Vec<DiskChoice>) -> ExportRequest {
        ExportRequest {
            level: ExportLevel::Configs,
            preferences: true,
            sessions: vec![],
            disks,
        }
    }

    fn import_all(info: &BundleInfo) -> ImportChoice {
        ImportChoice {
            preferences: info.has_preferences,
            sessions: info.sessions.iter().map(|s| s.0.clone()).collect(),
            disks: info.disks.iter().map(|d| d.src_id).collect(),
        }
    }

    #[test]
    fn exports_only_the_chosen_disks_and_layouts() {
        let env = Env::new();
        let mut cat = env.catalog("a");
        let one = cat
            .upsert_disk("one", &ident("U1", Some("S1"), None))
            .unwrap();
        let two = cat
            .upsert_disk("two", &ident("U2", None, Some("M")))
            .unwrap();
        let _three = cat.upsert_disk("three", &ident("U3", None, None)).unwrap();
        add_layout(&cat, one, r#"{"blockdevices":[]}"#);
        add_layout(&cat, two, r#"{"blockdevices":[]}"#);
        let file = env.root.join("x.winnow");
        let summary = export(
            &file,
            &cat,
            &env.prefs("a"),
            &env.sessions("a"),
            &request(vec![
                DiskChoice {
                    disk: one,
                    layout: true,
                },
                DiskChoice {
                    disk: two,
                    layout: false,
                },
            ]),
        )
        .unwrap();
        assert_eq!((summary.disks, summary.layouts), (2, 1));
        let info = inspect(&file).unwrap();
        assert_eq!(info.level, ExportLevel::Configs);
        let labels: Vec<_> = info.disks.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, ["one", "two"]);
        assert!(info.disks[0].has_layout && !info.disks[1].has_layout);
    }

    #[test]
    fn round_trip_adds_disks_with_their_settings() {
        let env = Env::new();
        let mut src = env.catalog("src");
        let d = src
            .upsert_disk("photos", &ident("U1", Some("S1"), Some("WD")))
            .unwrap();
        src.set_disk_excludes(d, &["lost+found".to_string()])
            .unwrap();
        add_layout(&src, d, r#"{"blockdevices":[]}"#);
        let file = env.root.join("x.winnow");
        export(
            &file,
            &src,
            &env.prefs("src"),
            &env.sessions("src"),
            &request(vec![DiskChoice {
                disk: d,
                layout: true,
            }]),
        )
        .unwrap();

        let mut dst = env.catalog("dst");
        let (p, s) = (env.prefs("dst"), env.sessions("dst"));
        let info = inspect(&file).unwrap();
        let report = import(&file, &mut dst, &p, &s, &import_all(&info)).unwrap();
        assert_eq!(report.disks_added, ["photos"]);
        assert_eq!(report.layouts_added, 1);
        let disks = dst.list_disks().unwrap();
        assert_eq!(disks.len(), 1);
        let id = disks[0].id;
        assert_eq!(disks[0].identity.fs_uuid.as_deref(), Some("U1"));
        assert_eq!(disks[0].identity.model.as_deref(), Some("WD"));
        assert_eq!(dst.disk_excludes(id).unwrap(), ["lost+found"]);
        assert!(dst.disk_layout(id).unwrap().is_some());
        assert!(disks[0].last_scanned.is_none());
    }

    #[test]
    fn importing_twice_changes_nothing_the_second_time() {
        let env = Env::new();
        let mut src = env.catalog("src");
        let d = src.upsert_disk("a", &ident("U1", None, None)).unwrap();
        let file = env.root.join("x.winnow");
        export(
            &file,
            &src,
            &env.prefs("src"),
            &env.sessions("src"),
            &request(vec![DiskChoice {
                disk: d,
                layout: false,
            }]),
        )
        .unwrap();
        let mut dst = env.catalog("dst");
        let (p, s) = (env.prefs("dst"), env.sessions("dst"));
        let all = import_all(&inspect(&file).unwrap());
        import(&file, &mut dst, &p, &s, &all).unwrap();
        let again = import(&file, &mut dst, &p, &s, &all).unwrap();
        assert!(again.disks_added.is_empty());
        assert_eq!(dst.list_disks().unwrap().len(), 1);
        assert!(
            !again.preferences,
            "existing preferences are never replaced"
        );
    }

    #[test]
    fn merge_fills_blanks_but_never_overwrites() {
        let env = Env::new();
        let mut src = env.catalog("src");
        let d = src
            .upsert_disk("shelf", &ident("U1", Some("SER"), Some("Bundle Model")))
            .unwrap();
        src.set_disk_excludes(d, &["from-bundle".to_string()])
            .unwrap();
        let file = env.root.join("x.winnow");
        export(
            &file,
            &src,
            &env.prefs("src"),
            &env.sessions("src"),
            &request(vec![DiskChoice {
                disk: d,
                layout: false,
            }]),
        )
        .unwrap();

        let mut dst = env.catalog("dst");
        let local = dst
            .upsert_disk("my-name", &ident("U1", None, Some("Local Model")))
            .unwrap();
        let (p, s) = (env.prefs("dst"), env.sessions("dst"));
        let report = import(
            &file,
            &mut dst,
            &p,
            &s,
            &import_all(&inspect(&file).unwrap()),
        )
        .unwrap();
        assert!(report.disks_added.is_empty());
        let (label, filled) = &report.disks_merged[0];
        assert_eq!(label, "my-name");
        assert!(filled.contains(&"drive_serial".to_string()));
        assert!(filled.contains(&"excludes".to_string()));
        assert!(!filled.contains(&"model".to_string()));
        let disks = dst.list_disks().unwrap();
        assert_eq!(disks[0].label, "my-name");
        assert_eq!(disks[0].identity.model.as_deref(), Some("Local Model"));
        assert_eq!(disks[0].identity.drive_serial.as_deref(), Some("SER"));
        assert_eq!(dst.disk_excludes(local).unwrap(), ["from-bundle"]);
    }

    #[test]
    fn same_name_on_a_different_disk_is_renamed_not_merged() {
        let env = Env::new();
        let mut src = env.catalog("src");
        let d = src
            .upsert_disk("backup", &ident("U-NEW", None, None))
            .unwrap();
        let file = env.root.join("x.winnow");
        export(
            &file,
            &src,
            &env.prefs("src"),
            &env.sessions("src"),
            &request(vec![DiskChoice {
                disk: d,
                layout: false,
            }]),
        )
        .unwrap();
        let mut dst = env.catalog("dst");
        dst.upsert_disk("backup", &ident("U-OLD", None, None))
            .unwrap();
        let (p, s) = (env.prefs("dst"), env.sessions("dst"));
        let prev = preview(&file, &dst, &p, &s).unwrap();
        assert_eq!(
            prev.disks[0].1,
            DiskPlan::Add {
                label: "backup (imported)".into()
            }
        );
        import(&file, &mut dst, &p, &s, &import_all(&prev.info)).unwrap();
        let labels: Vec<_> = dst
            .list_disks()
            .unwrap()
            .into_iter()
            .map(|d| d.label)
            .collect();
        assert_eq!(labels, ["backup", "backup (imported)"]);
    }

    #[test]
    fn partitions_of_one_drive_are_not_merged_by_serial() {
        let env = Env::new();
        let mut src = env.catalog("src");
        let d = src
            .upsert_disk("part2", &ident("U2", Some("SHARED"), None))
            .unwrap();
        let file = env.root.join("x.winnow");
        export(
            &file,
            &src,
            &env.prefs("src"),
            &env.sessions("src"),
            &request(vec![DiskChoice {
                disk: d,
                layout: false,
            }]),
        )
        .unwrap();
        let mut dst = env.catalog("dst");
        dst.upsert_disk("part1", &ident("U1", Some("SHARED"), None))
            .unwrap();
        let (p, s) = (env.prefs("dst"), env.sessions("dst"));
        let report = import(
            &file,
            &mut dst,
            &p,
            &s,
            &import_all(&inspect(&file).unwrap()),
        )
        .unwrap();
        assert_eq!(report.disks_added, ["part2"]);
        assert_eq!(dst.list_disks().unwrap().len(), 2);
    }

    #[test]
    fn sessions_and_preferences_are_added_but_never_replaced() {
        let env = Env::new();
        let src_sessions = env.sessions("src");
        let mine = src_sessions
            .save(SavedSession::new(
                "Weekly",
                ScanMode::Identical,
                ScanConfig::default(),
            ))
            .unwrap();
        let src_prefs = env.prefs("src");
        src_prefs
            .save(&Preferences {
                min_size: 99,
                ..Preferences::default()
            })
            .unwrap();
        let src = env.catalog("src");
        let file = env.root.join("x.winnow");
        export(
            &file,
            &src,
            &src_prefs,
            &src_sessions,
            &ExportRequest {
                level: ExportLevel::Configs,
                preferences: true,
                sessions: vec![mine.id.clone()],
                disks: vec![],
            },
        )
        .unwrap();

        // Fresh install: both come in.
        let mut dst = env.catalog("dst");
        let (p, s) = (env.prefs("dst"), env.sessions("dst"));
        let info = inspect(&file).unwrap();
        let report = import(&file, &mut dst, &p, &s, &import_all(&info)).unwrap();
        assert!(report.preferences);
        assert_eq!(report.sessions_added, ["Weekly"]);
        assert_eq!(p.load().min_size, 99);

        // Existing install with its own: left alone and reported.
        let other_p = env.prefs("other");
        other_p
            .save(&Preferences {
                min_size: 7,
                ..Preferences::default()
            })
            .unwrap();
        let other_s = env.sessions("other");
        other_s
            .save(SavedSession::new(
                "weekly",
                ScanMode::Identical,
                ScanConfig::default(),
            ))
            .unwrap();
        let mut other = env.catalog("other");
        let prev = preview(&file, &other, &other_p, &other_s).unwrap();
        assert!(matches!(prev.preferences, Plan::Skip(_)));
        assert!(matches!(prev.sessions[0].2, Plan::Skip(_)));
        let report = import(&file, &mut other, &other_p, &other_s, &import_all(&info)).unwrap();
        assert!(!report.preferences && report.sessions_added.is_empty());
        assert_eq!(other_p.load().min_size, 7);
        assert_eq!(other_s.list().unwrap().len(), 1);
    }

    #[test]
    fn hostile_session_ids_are_refused() {
        let env = Env::new();
        let file = env.root.join("evil.winnow");
        let conn = Connection::open(&file).unwrap();
        schema(&conn).unwrap();
        for (k, v) in [
            ("kind", BUNDLE_KIND),
            ("version", "1"),
            ("level", "configs"),
        ] {
            conn.execute("INSERT INTO meta VALUES (?1, ?2)", [k, v])
                .unwrap();
        }
        let mut s = SavedSession::new("Evil", ScanMode::Identical, ScanConfig::default());
        s.id = "../../escape".into();
        conn.execute(
            "INSERT INTO sessions VALUES (?1, 'Evil', ?2)",
            params![s.id, serde_json::to_string(&s).unwrap()],
        )
        .unwrap();
        drop(conn);
        let mut cat = env.catalog("dst");
        let (p, st) = (env.prefs("dst"), env.sessions("dst"));
        let report = import(
            &file,
            &mut cat,
            &p,
            &st,
            &ImportChoice {
                sessions: vec!["../../escape".into()],
                ..ImportChoice::default()
            },
        )
        .unwrap();
        assert!(report.sessions_added.is_empty());
        assert!(report.skipped[0].contains("unsafe"));
        assert!(st.list().unwrap().is_empty());
    }

    #[test]
    fn rejects_other_files_and_newer_formats() {
        let env = Env::new();
        let junk = env.root.join("junk.winnow");
        fs::write(&junk, "hello").unwrap();
        assert!(matches!(inspect(&junk), Err(TransferError::NotABundle)));
        assert!(matches!(
            inspect(&env.root.join("missing")),
            Err(TransferError::NotABundle)
        ));
        let newer = env.root.join("new.winnow");
        let conn = Connection::open(&newer).unwrap();
        schema(&conn).unwrap();
        for (k, v) in [
            ("kind", BUNDLE_KIND),
            ("version", "99"),
            ("level", "configs"),
        ] {
            conn.execute("INSERT INTO meta VALUES (?1, ?2)", [k, v])
                .unwrap();
        }
        drop(conn);
        assert!(matches!(inspect(&newer), Err(TransferError::TooNew(99))));
    }

    #[test]
    fn export_refuses_empty_and_unavailable_requests() {
        let env = Env::new();
        let cat = env.catalog("a");
        let f = env.root.join("x.winnow");
        let none = ExportRequest {
            level: ExportLevel::Configs,
            preferences: false,
            sessions: vec![],
            disks: vec![],
        };
        assert!(matches!(
            export(&f, &cat, &env.prefs("a"), &env.sessions("a"), &none),
            Err(TransferError::NothingSelected)
        ));
        let full = ExportRequest {
            level: ExportLevel::Full,
            preferences: true,
            ..none
        };
        assert!(matches!(
            export(&f, &cat, &env.prefs("a"), &env.sessions("a"), &full),
            Err(TransferError::LevelUnavailable(_))
        ));
        assert!(!f.exists(), "a refused export leaves no file");
    }

    #[test]
    fn export_of_a_missing_disk_leaves_no_file() {
        let env = Env::new();
        let cat = env.catalog("a");
        let f = env.root.join("x.winnow");
        let r = export(
            &f,
            &cat,
            &env.prefs("a"),
            &env.sessions("a"),
            &request(vec![DiskChoice {
                disk: DiskId(999),
                layout: false,
            }]),
        );
        assert!(r.is_err());
        assert!(!f.exists());
        assert!(!f.with_extension("winnow.part").exists());
    }

    #[test]
    fn suggested_name_has_a_date() {
        let n = suggested_name(ExportLevel::Configs);
        let n = n.to_string_lossy();
        assert!(n.starts_with("winnow-configs-20") && n.ends_with(".winnow"));
    }

    #[test]
    fn configs_export_is_readable_json() {
        let env = Env::new();
        let mut cat = env.catalog("a");
        let d = cat
            .upsert_disk("photos", &ident("U1", Some("S1"), Some("WD")))
            .unwrap();
        add_layout(&cat, d, r#"{"blockdevices":[{"name":"sdb"}]}"#);
        let file = env.root.join("x.winnow");
        export(
            &file,
            &cat,
            &env.prefs("a"),
            &env.sessions("a"),
            &request(vec![DiskChoice {
                disk: d,
                layout: true,
            }]),
        )
        .unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["kind"], "winnow-bundle");
        assert_eq!(doc["level"], "configs");
        assert_eq!(doc["disks"][0]["label"], "photos");
        assert_eq!(doc["disks"][0]["model"], "WD");
        assert_eq!(
            doc["disks"][0]["layout"]["partitions"]["blockdevices"][0]["name"],
            "sdb"
        );
        assert!(doc["preferences"].is_object());
    }

    #[test]
    fn a_json_file_that_is_not_a_bundle_is_refused() {
        let env = Env::new();
        for body in [
            "[]",
            "{}",
            r#"{"kind":"other","version":1}"#,
            r#"{"kind":"winnow-bundle","version":1,"level":"configs","disks":[{"src_id":1,"label":{"x":1}}]}"#,
        ] {
            let f = env.root.join("t.winnow");
            fs::write(&f, body).unwrap();
            assert!(inspect(&f).is_err(), "{body}");
        }
    }
}
