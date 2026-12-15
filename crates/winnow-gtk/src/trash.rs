//! Move to Trash via GIO (preferred) or XDG Trash directories (fallback).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::gio;
use gtk::prelude::*;

use crate::paths::prefer_host_path;

#[derive(Debug)]
pub struct TrashError {
    pub message: String,
}

impl std::fmt::Display for TrashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TrashError {}

impl From<std::io::Error> for TrashError {
    fn from(value: std::io::Error) -> Self {
        Self {
            message: value.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrashedItem {
    pub original: PathBuf,
    pub size: u64,
    pub trash_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct TrashBatch {
    pub items: Vec<TrashedItem>,
}

impl TrashBatch {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

fn xdg_trash_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Trash")
}

pub fn trash_paths(paths: &[(PathBuf, u64)]) -> Result<TrashBatch, TrashError> {
    let (batch, errors) = trash_paths_lenient(paths);
    if batch.is_empty() {
        return Err(TrashError {
            message: if errors.is_empty() {
                "nothing to trash".into()
            } else {
                errors.join("\n")
            },
        });
    }
    Ok(batch)
}

/// Trash what we can. Returns successful items plus per-path error messages.
/// SPEC: re-stat first — skip missing/changed paths instead of failing the whole batch.
pub fn trash_paths_lenient(paths: &[(PathBuf, u64)]) -> (TrashBatch, Vec<String>) {
    let mut batch = TrashBatch::default();
    let mut errors = Vec::new();
    for (path, size) in paths {
        let Some(host) = resolve_existing_path(path) else {
            errors.push(format!(
                "skipped {}: file is missing (moved or already removed)",
                prefer_host_path(path).display()
            ));
            continue;
        };
        match trash_one(&host) {
            Ok(()) => {
                batch.items.push(TrashedItem {
                    original: host.clone(),
                    size: *size,
                    trash_file: find_trashed_file(&host),
                });
            }
            Err(e) => errors.push(format!("could not trash {}: {e}", host.display())),
        }
    }
    (batch, errors)
}

/// Resolve a path that still exists on disk (host portal path, then basename recovery).
pub fn resolve_existing_path(path: &Path) -> Option<PathBuf> {
    let host = prefer_host_path(path);
    if host.is_file() {
        return Some(host);
    }
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    // File may have been moved up a directory (e.g. Pictures/wallpaper/a.png → Pictures/a.png).
    let name = path.file_name()?;
    for ancestor in path.ancestors().skip(1) {
        let candidate = ancestor.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        let host_ancestor = prefer_host_path(ancestor).join(name);
        if host_ancestor.is_file() {
            return Some(host_ancestor);
        }
    }
    None
}

fn trash_one(path: &Path) -> Result<(), String> {
    let file = gio::File::for_path(path);
    match file.trash(gio::Cancellable::NONE) {
        Ok(()) => Ok(()),
        Err(gio_err) => {
            // DECISION: GIO Trash portal fails on some sandboxed / fuse paths even
            // after resolving to $HOME. Fall back to XDG Trash move when we can
            // write the host file (SPEC still: never permanent delete).
            trash_via_xdg(path).map_err(|xdg_err| format!("{gio_err}; xdg fallback: {xdg_err}"))
        }
    }
}

fn trash_via_xdg(path: &Path) -> Result<(), String> {
    let trash = xdg_trash_home();
    let files_dir = trash.join("files");
    let info_dir = trash.join("info");
    fs::create_dir_all(&files_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&info_dir).map_err(|e| e.to_string())?;

    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("trashed-file");
    let mut dest_name = base.to_string();
    let mut n = 1u32;
    while files_dir.join(&dest_name).exists()
        || info_dir.join(format!("{dest_name}.trashinfo")).exists()
    {
        dest_name = format!("{base}.{n}");
        n += 1;
    }

    let dest = files_dir.join(&dest_name);
    match fs::rename(path, &dest) {
        Ok(()) => {}
        Err(_) => {
            fs::copy(path, &dest).map_err(|e| e.to_string())?;
            fs::remove_file(path).map_err(|e| e.to_string())?;
        }
    }

    let info_path = info_dir.join(format!("{dest_name}.trashinfo"));
    let mut info = fs::File::create(&info_path).map_err(|e| e.to_string())?;
    let deleted = chrono_like_now();
    writeln!(info, "[Trash Info]").map_err(|e| e.to_string())?;
    writeln!(info, "Path={}", percent_encode(&path.display().to_string()))
        .map_err(|e| e.to_string())?;
    writeln!(info, "DeletionDate={deleted}").map_err(|e| e.to_string())?;
    Ok(())
}

fn chrono_like_now() -> String {
    // Local time approximation for trashinfo; good enough for undo lookup.
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'.' | b'_' | b'-' => {
                out.push(char::from(b));
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Every Trash folder the file may have gone to: the home Trash, plus the ones GIO
/// keeps on the file's own disk (`<disk>/.Trash-<uid>` and `<disk>/.Trash/<uid>`).
/// Each comes with the disk's top folder, since `Path=` is relative to it there.
fn trash_roots(original: &Path) -> Vec<(PathBuf, Option<PathBuf>)> {
    use std::os::unix::fs::MetadataExt;
    let mut roots = vec![(xdg_trash_home(), None)];
    let Some(parent) = original.parent() else {
        return roots;
    };
    let Ok(dev) = fs::metadata(parent).map(|m| m.dev()) else {
        return roots;
    };
    // The top folder of the disk is the highest ancestor still on the same device.
    let mut top = parent.to_path_buf();
    for ancestor in parent.ancestors().skip(1) {
        match fs::metadata(ancestor) {
            Ok(m) if m.dev() == dev => top = ancestor.to_path_buf(),
            _ => break,
        }
    }
    // /proc/self belongs to the current user.
    let Ok(uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
        return roots;
    };
    roots.push((top.join(format!(".Trash-{uid}")), Some(top.clone())));
    roots.push((top.join(".Trash").join(uid.to_string()), Some(top)));
    roots
}

fn find_trashed_file(original: &Path) -> Option<PathBuf> {
    find_trashed_file_in(original, trash_roots(original))
}

fn find_trashed_file_in(
    original: &Path,
    roots: Vec<(PathBuf, Option<PathBuf>)>,
) -> Option<PathBuf> {
    let original_s = original.to_string_lossy().into_owned();
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for (trash, top) in roots {
        let info_dir = trash.join("info");
        let files_dir = trash.join("files");
        let Ok(entries) = fs::read_dir(&info_dir) else {
            continue;
        };
        let relative = top
            .as_deref()
            .and_then(|t| original.strip_prefix(t).ok())
            .map(|r| r.to_string_lossy().into_owned());
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("trashinfo") {
                continue;
            }
            let mut body = String::new();
            if fs::File::open(&path)
                .and_then(|mut f| f.read_to_string(&mut body))
                .is_err()
            {
                continue;
            }
            let matches = body.lines().any(|line| {
                line.strip_prefix("Path=").is_some_and(|rest| {
                    let decoded = percent_decode(rest);
                    decoded == original_s || relative.as_deref() == Some(decoded.as_str())
                })
            });
            if !matches {
                continue;
            }
            let Some(stem) = path.file_stem() else {
                continue;
            };
            let candidate = files_dir.join(stem);
            if !candidate.exists() {
                continue;
            }
            // The newest matching entry wins.
            let when = fs::metadata(&path)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| when >= *t) {
                best = Some((when, candidate));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (from_hex(bytes[i + 1]), from_hex(bytes[i + 2])) {
                out.push(char::from(h * 16 + l));
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn undo_trash(batch: &TrashBatch) -> Result<usize, TrashError> {
    let mut restored = 0;
    for item in &batch.items {
        let trash_file = item
            .trash_file
            .as_ref()
            .filter(|p| p.exists())
            .cloned()
            .or_else(|| find_trashed_file(&item.original));
        let Some(trash_file) = trash_file else {
            return Err(TrashError {
                message: format!(
                    "could not restore {}: file not found in Trash",
                    item.original.display()
                ),
            });
        };

        if let Some(parent) = item.original.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::rename(&trash_file, &item.original) {
            Ok(()) => {}
            Err(_) => {
                fs::copy(&trash_file, &item.original).map_err(|e| TrashError {
                    message: format!("could not restore {}: {e}", item.original.display()),
                })?;
                let _ = fs::remove_file(&trash_file);
            }
        }
        // The .trashinfo sits next to the `files` folder the item was in.
        if let (Some(name), Some(root)) = (
            trash_file.file_name(),
            trash_file.parent().and_then(Path::parent),
        ) {
            let info = root
                .join("info")
                .join(format!("{}.trashinfo", Path::new(name).display()));
            let _ = fs::remove_file(info);
        }
        restored += 1;
    }
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn percent_decode_spaces() {
        assert_eq!(percent_decode("/tmp/foo%20bar"), "/tmp/foo bar");
    }

    #[test]
    fn resolve_existing_finds_file_moved_up_a_directory() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("wallpaper");
        fs::create_dir_all(&sub).unwrap();
        let real = dir.path().join("photo.png");
        fs::write(&real, b"img").unwrap();
        let stale = sub.join("photo.png");
        assert!(!stale.exists());
        let resolved = resolve_existing_path(&stale).expect("should find parent photo.png");
        assert_eq!(resolved, real);
    }

    #[test]
    fn xdg_trash_roundtrip() {
        let dir = tempdir().unwrap();
        // Point XDG trash at the temp dir for this test.
        // SAFETY: test-only env mutation.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", dir.path());
        }
        let file = dir.path().join("keep-me.bin");
        fs::write(&file, b"payload").unwrap();
        trash_via_xdg(&file).unwrap();
        assert!(!file.exists());
        let batch = TrashBatch {
            items: vec![TrashedItem {
                original: file.clone(),
                size: 7,
                trash_file: find_trashed_file(&file),
            }],
        };
        assert!(batch.trash_file_is_some());
        undo_trash(&batch).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"payload");
    }

    #[test]
    fn finds_and_restores_from_a_trash_on_the_files_own_disk() {
        use std::os::unix::fs::MetadataExt;
        let disk = tempdir().unwrap();
        let Ok(uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
            return;
        };
        let trash = disk.path().join(format!(".Trash-{uid}"));
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let dir = disk.path().join("backups");
        fs::create_dir_all(&dir).unwrap();
        let original = dir.join("Sample Paper (1).pdf");
        // As GIO writes it: Path= relative to the disk's top folder.
        fs::write(trash.join("files/Sample Paper (1).pdf"), b"pdf").unwrap();
        fs::write(
            trash.join("info/Sample Paper (1).pdf.trashinfo"),
            "[Trash Info]\nPath=backups/Sample%20Paper%20%281%29.pdf\nDeletionDate=2026-12-15T12:00:00\n",
        )
        .unwrap();
        let roots = vec![(trash.clone(), Some(disk.path().to_path_buf()))];
        let found = find_trashed_file_in(&original, roots).expect("trash on the disk is searched");
        let batch = TrashBatch {
            items: vec![TrashedItem {
                original: original.clone(),
                size: 3,
                trash_file: Some(found),
            }],
        };
        undo_trash(&batch).unwrap();
        assert_eq!(fs::read(&original).unwrap(), b"pdf");
        assert!(!trash.join("info/Sample Paper (1).pdf.trashinfo").exists());
    }

    impl TrashBatch {
        fn trash_file_is_some(&self) -> bool {
            self.items.iter().any(|i| i.trash_file.is_some())
        }
    }
}
