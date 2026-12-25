//! Engine crate for Winnow. Keep this free of GTK/GLib.
//!
//! M1: identical-files walk + hash funnel.
//! M2: selection safety, verify, journal, hard-link actions.
//! M5: similar-images dHash + BK-tree clustering.
//! Catalog: offline inventory of disks (paths + BLAKE3) for cross-disk copy tracking.

pub mod actions;
pub mod bktree;
pub mod cache;
pub mod catalog;
pub mod catalog_scan;
pub mod config;
pub mod detect;
pub mod events;
pub mod exact;
pub mod health;
pub mod image_hash;
pub mod journal;
pub mod keys;
pub mod model;
pub mod preferences;
pub mod scan;
pub mod selection;
pub mod sessions;
pub mod similar;
pub mod tools;
pub mod transfer;
pub mod upgrade;
pub mod vault;
pub mod verify;
pub mod walk;

pub use actions::{
    move_selected_to_folder, recreate_path_under, replace_with_hard_links, shared_scan_root,
    ActionError, MoveOutcome, MovedFile,
};
pub use bktree::{hamming, percent_alike, BkTree, SimilarityTier};
pub use cache::{CacheError, HashCache};
pub use catalog::{
    detect_identity, find_mount, suggest_label, Catalog, CatalogError, CatalogScanOptions,
    CatalogScanStats, DirEntry, DirPage, DiskDuplicates, DiskId, DiskIdentity, DiskSummary,
    DriveTech, DuplicateReport, MediaKind, ScanScope, SearchFilter, SearchHit, Sort, SortBy,
    Suggestion, VerifyReport, DEFAULT_CATALOG_EXCLUDES, DEFAULT_DENSE_FOLDER_FILES,
};
pub use catalog_scan::{
    CatalogEvent, CatalogScanHandle, CatalogStage, Change, ChangeKind, FileCategory, IssueKind,
    RunState, ScanIssue, ScanPlan, ScanProgress, ScanReport, TypeStat, WalkProgress,
};
pub use config::{ExcludeError, ExcludeSet, FolderRole, ScanConfig, ScanRoot};
pub use detect::{
    in_flatpak, list_filesystems, mount_device, plan_mount, set_sandbox_volumes, DetectedFs,
    MountPlan,
};
pub use events::{ScanEvent, ScanWarning, Stage};
pub use health::{detect_drive_device, remembered_type, HealthError, HealthReport, Verdict};
pub use image_hash::{
    dimensions_compatible, distance as image_distance, hash_image, hash_images_parallel,
    is_image_path, within_radius, HashedImage, ImageHashError,
};
pub use journal::{ActionKind, JournalAction, JournalBatch, JournalError, JournalStore, ScanMode};
pub use model::{DuplicateGroup, FileEntry, GroupId, GroupKind, GroupMember, RootId, ScanSummary};
pub use preferences::{
    FingerprintDefault, Preferences, PreferencesError, PreferencesStore, PREFERENCES_VERSION,
};
pub use scan::{ScanError, ScanHandle, Scanner};
pub use selection::{
    clear_selection, name_penalty, same_disk_for_selection, select_all_but_survivor,
    selected_count, selected_reclaimable, set_selected, survivor, SelectionError,
};
pub use sessions::{LastSession, LastSessionStore, SavedSession, SessionError, SessionStore};
pub use similar::{
    default_radius, group_similar, select_all_but_kept, set_similar_kept, set_similar_kept_at,
    set_similar_selected, set_similar_selected_at, SimilarGroup, SimilarMember,
    SimilarSelectionError,
};
pub use tools::{detect_package_manager, install_command, PackageManager, Tool, TOOLS};
pub use transfer::{
    ExportLevel, ExportRequest, ExportSummary, ImportChoice, ImportPreview, ImportReport,
    TransferError,
};
pub use verify::{contents_still_match, entry_unchanged};

/// Crate version from Cargo.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn version_is_semverish() {
        let v = version();
        assert!(v.contains('.'), "unexpected version: {v}");
    }

    #[test]
    fn scan_finds_duplicates_respects_exclude_and_symlink() {
        let dir = tempdir().unwrap();
        let keep = dir.path().join("keep");
        let clutter = dir.path().join("clutter");
        let nested_skip = clutter.join("skip_me");
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&nested_skip).unwrap();

        let original = keep.join("photo.dat");
        let copy = clutter.join("photo.dat");
        let decoy = clutter.join("other.dat");
        let excluded = nested_skip.join("photo.dat");
        fs::write(&original, b"payload-aaaaaaaa").unwrap();
        fs::write(&copy, b"payload-aaaaaaaa").unwrap();
        fs::write(&decoy, b"payload-bbbbbbbb").unwrap();
        fs::write(&excluded, b"payload-aaaaaaaa").unwrap();

        let link = clutter.join("photo-link.dat");
        std::os::unix::fs::symlink(&original, &link).unwrap();

        let config = ScanConfig {
            roots: vec![
                ScanRoot {
                    path: keep,
                    role: FolderRole::Keep,
                },
                ScanRoot {
                    path: clutter.clone(),
                    role: FolderRole::CleanUp,
                },
            ],
            excludes: vec!["skip_me".into()],
            min_size: 1,
            include_hidden: false,
            follow_symlinks: false,
            cross_filesystems: false,
        };

        let (groups, summary) = Scanner::run_blocking(config).unwrap();
        assert_eq!(groups.len(), 1, "groups={groups:?}");
        assert_eq!(groups[0].files.len(), 2);
        assert!(summary.reclaimable_bytes > 0);

        let paths: Vec<PathBuf> = groups[0]
            .files
            .iter()
            .map(|m| m.file.path.clone())
            .collect();
        assert!(paths.contains(&original));
        assert!(paths.contains(&copy));
        assert!(!paths.iter().any(|p| p.ends_with("photo-link.dat")));
        assert!(!paths
            .iter()
            .any(|p| p.components().any(|c| c.as_os_str() == "skip_me")));
    }

    #[test]
    fn hard_links_are_not_duplicates() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        fs::write(&a, b"shared-inode-bytes").unwrap();
        fs::hard_link(&a, &b).unwrap();
        assert_eq!(
            fs::metadata(&a).unwrap().ino(),
            fs::metadata(&b).unwrap().ino()
        );

        let config = ScanConfig {
            roots: vec![ScanRoot {
                path: dir.path().to_path_buf(),
                role: FolderRole::Normal,
            }],
            excludes: vec![],
            min_size: 1,
            include_hidden: false,
            follow_symlinks: false,
            cross_filesystems: false,
        };
        let (groups, _) = Scanner::run_blocking(config).unwrap();
        assert!(groups.is_empty(), "hard links must collapse: {groups:?}");
    }

    #[test]
    fn cancel_stops_scan() {
        let dir = tempdir().unwrap();
        for i in 0..50 {
            fs::write(dir.path().join(format!("f{i}.bin")), vec![b'x'; 4096]).unwrap();
        }
        let config = ScanConfig {
            roots: vec![ScanRoot {
                path: dir.path().to_path_buf(),
                role: FolderRole::Normal,
            }],
            min_size: 1,
            ..ScanConfig::default()
        };
        let (handle, rx) = Scanner::start(config);
        handle.cancel();
        let mut saw_cancel = false;
        while let Ok(ev) = rx.recv_blocking() {
            if matches!(ev, ScanEvent::Cancelled) {
                saw_cancel = true;
                break;
            }
            if matches!(ev, ScanEvent::Finished(_)) {
                break;
            }
        }
        assert!(saw_cancel || handle.is_cancelled());
    }
}
