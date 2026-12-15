//! In-memory UI session for one scan / review flow.

use std::path::PathBuf;

use winnow_core::{
    DuplicateGroup, FolderRole, HashedImage, JournalBatch, JournalStore, LastSession,
    LastSessionStore, SavedSession, ScanConfig, ScanHandle, ScanMode, ScanRoot, ScanSummary,
    SessionStore, SimilarGroup, SimilarityTier, Stage,
};

use crate::trash::TrashBatch;

/// Groups and photos as they were before a Trash batch (for Undo).
#[derive(Debug, Default)]
pub struct UndoGroups {
    pub groups: Vec<winnow_core::DuplicateGroup>,
    pub similar: Vec<winnow_core::SimilarGroup>,
    pub similar_images: Vec<winnow_core::HashedImage>,
}

#[derive(Debug)]
pub struct Session {
    pub roots: Vec<ScanRoot>,
    pub excludes: Vec<String>,
    pub min_size: u64,
    pub include_hidden: bool,
    pub cross_filesystems: bool,
    pub mode: ScanMode,
    /// Hamming radius for similar images (1 / 2 / 5 / 8 / 12).
    pub similar_threshold: u32,
    pub groups: Vec<DuplicateGroup>,
    pub similar_groups: Vec<SimilarGroup>,
    /// All hashed images from the last similar scan (slider re-clusters these).
    pub similar_images: Vec<HashedImage>,
    pub summary: Option<ScanSummary>,
    pub handle: Option<ScanHandle>,
    pub stage: Option<Stage>,
    pub progress_done: u64,
    pub progress_total: u64,
    pub current_file: Option<PathBuf>,
    pub selected_group: Option<usize>,
    pub journal: JournalStore,
    pub sessions: SessionStore,
    /// Folders and scan options restored on the next launch.
    pub last: LastSessionStore,
    /// Currently loaded saved-session id, if any.
    pub active_saved_id: Option<String>,
    pub active_saved_name: Option<String>,
    pub active_journal: Option<JournalBatch>,
    pub undo: Option<TrashBatch>,
    /// The groups (and similar photos) the last Trash batch touched, as they were
    /// before it, so Undo can put the entries back in the results list.
    pub undo_groups: UndoGroups,
    pub scanning: bool,
    pub paused: bool,
}

impl Session {
    pub fn new() -> Self {
        let journal = JournalStore::default_location().unwrap_or_else(|_| {
            let fallback = std::env::temp_dir().join("winnow-journal");
            JournalStore::new(&fallback)
                .unwrap_or_else(|_| JournalStore::new(std::env::temp_dir()).expect("tmp journal"))
        });
        let sessions = SessionStore::default_location().unwrap_or_else(|_| {
            let fallback = std::env::temp_dir().join("winnow-sessions");
            SessionStore::new(&fallback)
                .unwrap_or_else(|_| SessionStore::new(std::env::temp_dir()).expect("tmp sessions"))
        });
        let last = LastSessionStore::default_location().unwrap_or_else(|_| {
            LastSessionStore::new(std::env::temp_dir().join("winnow-last-session.json"))
        });
        Self {
            roots: Vec::new(),
            excludes: Vec::new(),
            min_size: winnow_core::preferences::DEFAULT_MIN_SIZE,
            include_hidden: false,
            cross_filesystems: false,
            mode: ScanMode::Identical,
            similar_threshold: SimilarityTier::VerySimilar.radius(),
            groups: Vec::new(),
            similar_groups: Vec::new(),
            similar_images: Vec::new(),
            summary: None,
            handle: None,
            stage: None,
            progress_done: 0,
            progress_total: 0,
            current_file: None,
            selected_group: None,
            journal,
            sessions,
            last,
            active_saved_id: None,
            active_saved_name: None,
            active_journal: None,
            undo: None,
            undo_groups: UndoGroups::default(),
            scanning: false,
            paused: false,
        }
    }

    pub fn roots_label(&self) -> String {
        if self.roots.is_empty() {
            return "No folders".into();
        }
        self.roots
            .iter()
            .filter_map(|r| {
                r.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .or_else(|| Some(r.path.display().to_string()))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn add_root(&mut self, path: PathBuf, role: FolderRole) {
        if self.roots.iter().any(|r| r.path == path) {
            return;
        }
        self.roots.push(ScanRoot { path, role });
    }

    pub fn scan_config(&self) -> ScanConfig {
        ScanConfig {
            roots: self.roots.clone(),
            excludes: self.excludes.clone(),
            min_size: self.min_size,
            include_hidden: self.include_hidden,
            follow_symlinks: false,
            cross_filesystems: self.cross_filesystems,
        }
    }

    pub fn apply_saved(&mut self, saved: &SavedSession) {
        self.roots = saved.config.roots.clone();
        self.excludes = saved.config.excludes.clone();
        self.min_size = saved.config.min_size;
        self.include_hidden = saved.config.include_hidden;
        self.cross_filesystems = saved.config.cross_filesystems;
        self.mode = saved.mode;
        self.similar_threshold = saved.similar_threshold;
        self.active_saved_id = Some(saved.id.clone());
        self.active_saved_name = Some(saved.name.clone());
    }

    pub fn apply_last(&mut self, last: &LastSession) {
        self.roots = last.config.roots.clone();
        self.excludes = last.config.excludes.clone();
        self.min_size = last.config.min_size;
        self.include_hidden = last.config.include_hidden;
        self.cross_filesystems = last.config.cross_filesystems;
        self.mode = last.mode;
        self.similar_threshold = last.similar_threshold;
        self.active_saved_id = last.saved_id.clone();
        self.active_saved_name = last.saved_name.clone();
    }

    pub fn last_snapshot(&self) -> LastSession {
        LastSession {
            mode: self.mode,
            similar_threshold: self.similar_threshold,
            config: self.scan_config(),
            saved_id: self.active_saved_id.clone(),
            saved_name: self.active_saved_name.clone(),
        }
    }

    pub fn build_saved_session(&self, name: &str) -> SavedSession {
        let mut session = SavedSession::with_threshold(
            name,
            self.mode,
            self.similar_threshold,
            self.scan_config(),
        );
        if let Some(id) = &self.active_saved_id {
            if self
                .active_saved_name
                .as_ref()
                .is_some_and(|n| n.eq_ignore_ascii_case(name.trim()))
            {
                session.id = id.clone();
            }
        }
        session
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}
