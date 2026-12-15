//! Directory walk with excludes and safety skips.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use jwalk::WalkDir;
use tracing::debug;

use crate::config::{ExcludeSet, ScanConfig, ScanRoot};
use crate::events::{ScanEvent, ScanWarning, Stage};
use crate::model::{FileEntry, RootId};

pub(crate) struct WalkOutcome {
    pub files: Vec<FileEntry>,
    pub files_seen: u64,
}

pub(crate) fn walk_roots(
    config: &ScanConfig,
    excludes: &ExcludeSet,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    events: &async_channel::Sender<ScanEvent>,
) -> WalkOutcome {
    let _ = events.send_blocking(ScanEvent::stage(Stage::FindingFiles));

    let mut files = Vec::new();
    let mut files_seen = 0u64;
    let mut last_sample = Instant::now() - Duration::from_secs(1);

    for (index, root) in config.roots.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        wait_if_paused(pause, cancel);

        let root_id = RootId(index as u32);
        let Ok(root_meta) = fs::metadata(&root.path) else {
            let _ = events.send_blocking(ScanEvent::Warning(ScanWarning::Unreadable {
                path: root.path.clone(),
                message: "could not read scan root".into(),
            }));
            continue;
        };
        let root_dev = root_meta.dev();

        let walker = WalkDir::new(&root.path)
            .follow_links(config.follow_symlinks)
            .skip_hidden(false)
            .process_read_dir({
                let excludes = excludes.clone();
                let include_hidden = config.include_hidden;
                let cross_fs = config.cross_filesystems;
                move |_, dir_path, _, children| {
                    children.retain(|child| match child {
                        Ok(entry) => {
                            let path = entry.path();
                            let file_type = entry.file_type;
                            !should_skip_dir_entry(
                                dir_path,
                                &path,
                                file_type.is_dir(),
                                include_hidden,
                                cross_fs,
                                root_dev,
                                &excludes,
                            )
                        }
                        Err(_) => true,
                    });
                }
            });

        for entry in walker {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            wait_if_paused(pause, cancel);

            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    let path = err
                        .path()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| root.path.clone());
                    let _ = events.send_blocking(ScanEvent::Warning(ScanWarning::Unreadable {
                        path,
                        message: err.to_string(),
                    }));
                    continue;
                }
            };

            let path = entry.path();
            if entry.file_type.is_dir() {
                continue;
            }

            // Symlinks to files: never treat as content duplicates of the target.
            if entry.file_type.is_symlink() && !config.follow_symlinks {
                continue;
            }

            if excludes.matches(&path) {
                continue;
            }

            if !config.include_hidden && is_hidden_name(&path) {
                continue;
            }

            if is_builtin_skip(&path) {
                continue;
            }

            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(err) => {
                    let _ = events.send_blocking(ScanEvent::Warning(ScanWarning::Unreadable {
                        path: path.clone(),
                        message: err.to_string(),
                    }));
                    continue;
                }
            };

            if meta.file_type().is_symlink() && !config.follow_symlinks {
                continue;
            }

            if !meta.is_file() {
                continue;
            }

            if !config.cross_filesystems && meta.dev() != root_dev {
                continue;
            }

            let size = meta.len();
            if size < config.min_size {
                continue;
            }
            // Zero-byte files are all "identical" — ignore in identical mode.
            if size == 0 {
                continue;
            }

            files_seen += 1;
            if last_sample.elapsed() >= Duration::from_millis(250) {
                let _ = events.send_blocking(ScanEvent::CurrentFile { path: path.clone() });
                let _ = events.send_blocking(ScanEvent::Progress {
                    done: files_seen,
                    total: files_seen,
                    bytes_done: 0,
                    eta_secs: None,
                    pass: 1,
                    passes: 1,
                });
                last_sample = Instant::now();
            }

            files.push(FileEntry {
                path,
                dev: meta.dev(),
                ino: meta.ino(),
                size,
                mtime_ns: mtime_ns(&meta),
                btime_ns: None,
                root: root_id,
                root_role: root.role,
            });
        }
    }

    debug!(files = files.len(), files_seen, "walk finished");
    WalkOutcome { files, files_seen }
}

fn should_skip_dir_entry(
    parent: &Path,
    path: &Path,
    is_dir: bool,
    include_hidden: bool,
    cross_fs: bool,
    root_dev: u64,
    excludes: &ExcludeSet,
) -> bool {
    if is_builtin_skip(path) {
        return true;
    }
    // Only the entry name — not ancestors. Temp dirs often live under `/tmp/.…`.
    if !include_hidden && is_hidden_name(path) {
        return true;
    }
    if excludes.matches(path) {
        return true;
    }
    if is_dir && !cross_fs {
        if let Ok(meta) = fs::metadata(path) {
            if meta.dev() != root_dev {
                return true;
            }
        }
    }
    // Avoid descending into the parent when the walk root itself is skipped.
    let _ = parent;
    false
}

fn is_hidden_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
}

/// Paths we never scan (safety / noise).
pub fn is_builtin_skip(path: &Path) -> bool {
    let mut components = path.components();
    let Some(std::path::Component::RootDir) = components.next() else {
        return is_trash_name(path);
    };
    let Some(std::path::Component::Normal(first)) = components.next() else {
        return false;
    };
    match first.to_string_lossy().as_ref() {
        "proc" | "sys" | "dev" => true,
        "run" => !is_allowed_run_path(&mut components),
        _ => is_trash_name(path),
    }
}

/// Paths under `/run` that are real user files, not pseudo-filesystems.
///
/// The file chooser inside a sandbox returns `/run/user/<uid>/doc/…`.
/// Canonicalizing that lands on `/run/flatpak/doc/…`. Both must be scanned.
fn is_allowed_run_path(components: &mut std::path::Components<'_>) -> bool {
    match components.next() {
        Some(std::path::Component::Normal(c)) if c == "media" => true,
        Some(std::path::Component::Normal(c)) if c == "user" => {
            let _uid = components.next();
            matches!(
                components.next(),
                Some(std::path::Component::Normal(c)) if c == "doc"
            )
        }
        Some(std::path::Component::Normal(c)) if c == "flatpak" => matches!(
            components.next(),
            Some(std::path::Component::Normal(c)) if c == "doc"
        ),
        _ => false,
    }
}

fn is_trash_name(path: &Path) -> bool {
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s == ".Trash" || s.starts_with(".Trash-") || s == "Trash"
    })
}

fn mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.mtime_nsec())
}

pub(crate) fn wait_if_paused(pause: &AtomicBool, cancel: &AtomicBool) {
    while pause.load(Ordering::Relaxed) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Resolve and validate roots exist.
pub fn prepare_roots(roots: &[ScanRoot]) -> Vec<ScanRoot> {
    roots
        .iter()
        .filter_map(|r| {
            let path = fs::canonicalize(&r.path).unwrap_or_else(|_| r.path.clone());
            if path.is_dir() {
                Some(ScanRoot { path, role: r.role })
            } else {
                None
            }
        })
        .collect()
}

/// Collapse hard links: same (dev, ino) → one entry (first path wins).
pub fn collapse_hard_links(files: Vec<FileEntry>) -> Vec<FileEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        if seen.insert((file.dev, file.ino)) {
            out.push(file);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FolderRole;
    use tempfile::tempdir;

    #[test]
    fn skips_pseudo_and_trash_paths() {
        assert!(is_builtin_skip(Path::new("/proc/1/fd")));
        assert!(is_builtin_skip(Path::new("/sys/block")));
        assert!(is_builtin_skip(Path::new("/dev/null")));
        assert!(is_builtin_skip(Path::new("/run/user/1000")));
        assert!(is_builtin_skip(Path::new("/run/user/1000/gvfs")));
        assert!(!is_builtin_skip(Path::new(
            "/run/user/1000/doc/abc/Downloads/file.deb"
        )));
        assert!(!is_builtin_skip(Path::new(
            "/run/flatpak/doc/abc/Downloads/file.deb"
        )));
        assert!(is_builtin_skip(Path::new("/run/flatpak/runtime")));
        assert!(!is_builtin_skip(Path::new("/run/media/usb")));
        assert!(is_builtin_skip(Path::new(
            "/home/me/.local/share/Trash/files"
        )));
        assert!(is_builtin_skip(Path::new(
            "/media/disk/.Trash-1000/files/x"
        )));
    }

    #[test]
    fn hard_links_collapse_to_one_entry() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"hello-hardlink").unwrap();
        fs::hard_link(&a, &b).unwrap();
        let meta = fs::metadata(&a).unwrap();
        let files = vec![
            FileEntry {
                path: a,
                dev: meta.dev(),
                ino: meta.ino(),
                size: meta.len(),
                mtime_ns: 0,
                btime_ns: None,
                root: RootId(0),
                root_role: FolderRole::Normal,
            },
            FileEntry {
                path: b,
                dev: meta.dev(),
                ino: meta.ino(),
                size: meta.len(),
                mtime_ns: 0,
                btime_ns: None,
                root: RootId(0),
                root_role: FolderRole::Normal,
            },
        ];
        let collapsed = collapse_hard_links(files);
        assert_eq!(collapsed.len(), 1);
    }
}
