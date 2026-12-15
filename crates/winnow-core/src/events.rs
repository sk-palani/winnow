//! Events sent from the engine to the UI / CLI.

use std::path::PathBuf;

use crate::model::{DuplicateGroup, ScanSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    FindingFiles,
    ComparingSizes,
    CheckingContents,
    GroupingResults,
}

impl Stage {
    pub fn index(self) -> u8 {
        match self {
            Self::FindingFiles => 1,
            Self::ComparingSizes => 2,
            Self::CheckingContents => 3,
            Self::GroupingResults => 4,
        }
    }

    pub fn total() -> u8 {
        4
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::FindingFiles => "Finding files",
            Self::ComparingSizes => "Comparing sizes",
            Self::CheckingContents => "Checking contents",
            Self::GroupingResults => "Grouping results",
        }
    }

    /// Larger progress-page heading (screen 3).
    pub fn headline(self) -> &'static str {
        match self {
            Self::FindingFiles => "Finding files",
            Self::ComparingSizes => "Comparing sizes",
            Self::CheckingContents => "Checking file contents",
            Self::GroupingResults => "Grouping results",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanWarning {
    Unreadable { path: PathBuf, message: String },
    Skipped { path: PathBuf, reason: String },
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScanEvent {
    StageChanged {
        stage: Stage,
        index: u8,
        total: u8,
    },
    Progress {
        done: u64,
        total: u64,
        bytes_done: u64,
        eta_secs: Option<u64>,
        /// Which pass of the stage this is (1-based). Checking contents runs three:
        /// start of file, end of file, whole file; `done`/`total` restart in each.
        #[serde(default = "one")]
        pass: u8,
        #[serde(default = "one")]
        passes: u8,
    },
    CurrentFile {
        path: PathBuf,
    },
    /// A large file is being read in full: how far along it is. Sent every so
    /// often so a multi-gigabyte file does not look like a stall.
    Reading {
        path: PathBuf,
        done: u64,
        total: u64,
    },
    GroupsFound(Vec<DuplicateGroup>),
    Warning(ScanWarning),
    Finished(ScanSummary),
    Cancelled,
}

impl ScanEvent {
    pub fn stage(stage: Stage) -> Self {
        Self::StageChanged {
            stage,
            index: stage.index(),
            total: Stage::total(),
        }
    }
}
