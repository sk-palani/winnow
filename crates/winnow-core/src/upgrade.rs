//! The catalog's file table, and the one-time rewrite from the older layout.
//!
//! Before version 8 a file row was keyed by its path text, and every index
//! repeated that path. Now a row is keyed by a 16-byte UUID v5 made from the disk
//! and the path (see `keys`), and the folder is a 16-byte key too, which makes the
//! catalog about a third of its former size.

use crate::catalog::CatalogError;
use crate::keys;
use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::path::{Path, PathBuf};

/// The current file table. `id` is the file's key and `dir_id` its folder's;
/// `path` is kept whole so searching by name stays a plain text match.
pub(crate) const FILES_V8: &str = "
CREATE TABLE IF NOT EXISTS files (
  disk_id  INTEGER NOT NULL REFERENCES disks(id) ON DELETE CASCADE,
  id       BLOB NOT NULL,
  dir_id   BLOB NOT NULL,
  path     TEXT NOT NULL,
  size     INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL,
  hash     BLOB NOT NULL,
  ino      INTEGER,
  nlink    INTEGER,
  partial  INTEGER NOT NULL DEFAULT 0,
  phash    BLOB,
  PRIMARY KEY (disk_id, id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS files_hash ON files(hash);
CREATE INDEX IF NOT EXISTS files_dir ON files(disk_id, dir_id);
CREATE INDEX IF NOT EXISTS files_size ON files(disk_id, size DESC);
";

/// The table exists and still has the path-keyed layout.
pub(crate) fn has_old_files_table(conn: &Connection) -> Result<bool, CatalogError> {
    let exists = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'files'")?
        .exists([])?;
    if !exists {
        return Ok(false);
    }
    let has_id = conn
        .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'dir_id'")?
        .exists([])?;
    Ok(!has_id)
}

/// Add the disk key column and fill it for the disks that have none.
pub(crate) fn add_disk_uid(conn: &Connection) -> Result<(), CatalogError> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('disks') WHERE name = 'uid'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE disks ADD COLUMN uid TEXT;")?;
    }
    let blank: Vec<i64> = {
        let mut st = conn.prepare("SELECT id FROM disks WHERE uid IS NULL")?;
        let rows = st.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in blank {
        disk_uid(conn, id)?;
    }
    Ok(())
}

/// The key of a disk, made from its filesystem UUID (or its name) the first time
/// it is needed and kept from then on, so renaming a disk never changes its rows' keys.
pub(crate) fn disk_uid(conn: &Connection, disk: i64) -> Result<String, CatalogError> {
    let row: Option<(Option<String>, Option<String>, String)> = conn
        .query_row(
            "SELECT uid, fs_uuid, label FROM disks WHERE id = ?1",
            [disk],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((uid, fs_uuid, label)) = row else {
        return Err(CatalogError::NoSuchDisk);
    };
    if let Some(uid) = uid {
        return Ok(uid);
    }
    let uid = keys::disk_key(fs_uuid.as_deref().unwrap_or(&label));
    conn.execute(
        "UPDATE disks SET uid = ?2 WHERE id = ?1",
        params![disk, uid],
    )?;
    Ok(uid)
}

/// Where the copy of a catalog made before the rewrite is kept.
pub fn backup_path(db: &Path) -> PathBuf {
    let mut name = db.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".before-v8");
    db.with_file_name(name)
}

/// Does this catalog file still have the older layout? (False for a new or missing one.)
pub fn upgrade_needed(db: &Path) -> bool {
    if !db.is_file() {
        return false;
    }
    let Ok(conn) = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return false;
    };
    has_old_files_table(&conn).unwrap_or(false)
}

/// Rewrite the file table into the current layout, keeping a copy of the old
/// catalog beside it first. All of it happens in one transaction, so a failure (a
/// full disk, a crash) leaves the old table exactly as it was.
pub(crate) fn rebuild_files(
    conn: &Connection,
    progress: &dyn Fn(u64, u64),
) -> Result<(), CatalogError> {
    let total: u64 =
        conn.query_row("SELECT COUNT(*) FROM files", [], |r| r.get::<_, i64>(0))? as u64;
    progress(0, total);

    // DECISION: no copy, no rewrite. Losing a shadow of a disk you cannot plug in
    // again is worse than being asked to free some space first.
    if total > 0 {
        if let Some(db) = conn.path().filter(|p| !p.is_empty()).map(PathBuf::from) {
            let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            let backup = backup_path(&db);
            if let Err(e) = fs::copy(&db, &backup) {
                let _ = fs::remove_file(&backup);
                return Err(CatalogError::Io(e));
            }
        }
    }

    let disks: Vec<(i64, String)> = {
        let mut st = conn.prepare("SELECT id FROM disks")?;
        let ids = st.query_map([], |r| r.get::<_, i64>(0))?;
        let ids: Vec<i64> = ids.collect::<Result<_, _>>()?;
        ids.into_iter()
            .map(|id| disk_uid(conn, id).map(|u| (id, u)))
            .collect::<Result<_, _>>()?
    };

    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("DROP TABLE IF EXISTS files_v8;")?;
    tx.execute_batch(
        &FILES_V8
            .replace("EXISTS files (", "EXISTS files_v8 (")
            .lines()
            .take_while(|l| !l.starts_with("CREATE INDEX"))
            .collect::<Vec<_>>()
            .join("\n"),
    )?;
    let mut done = 0u64;
    {
        let mut insert = tx.prepare(
            "INSERT OR REPLACE INTO files_v8
               (disk_id, id, dir_id, path, size, mtime_ns, hash, ino, nlink, partial, phash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for (disk, uid) in &disks {
            let mut read = tx.prepare(
                "SELECT path, size, mtime_ns, hash, ino, nlink, partial, phash
                 FROM files WHERE disk_id = ?1",
            )?;
            let mut rows = read.query([disk])?;
            while let Some(r) = rows.next()? {
                let path: String = r.get(0)?;
                let (id, dir_id) = keys::file_and_dir(uid, &path);
                insert.execute(params![
                    disk,
                    id.as_slice(),
                    dir_id.as_slice(),
                    path,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<Vec<u8>>>(7)?,
                ])?;
                done += 1;
                if done % 20_000 == 0 {
                    progress(done, total);
                }
            }
        }
    }
    tx.execute_batch("DROP TABLE files; ALTER TABLE files_v8 RENAME TO files;")?;
    // Built after the rows are in, so the indexes come out tightly packed.
    tx.execute_batch(FILES_V8)?;
    tx.execute_batch("PRAGMA user_version = 8;")?;
    tx.commit()?;
    progress(total, total);

    // Hand the freed pages back and pack the new table in key order. This copies the
    // file once more; if there is no room for that, the catalog is still complete.
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    let _ = conn.execute_batch("VACUUM;");
    Ok(())
}
