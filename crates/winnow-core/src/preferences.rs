//! User preferences: the defaults new scans start from.
//!
//! DECISION: a JSON file under `$XDG_CONFIG_HOME/winnow/` rather than GSettings,
//! so it works from `cargo run` (no compiled schema) and can be exported and
//! imported as plain data. Unknown or out-of-range values fall back to defaults
//! instead of failing, so an old or hand-edited file never blocks start-up.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Format version written into the file (for export/import and later changes).
pub const PREFERENCES_VERSION: u32 = 1;

/// Default minimum file size for duplicate scans: 16 KB.
pub const DEFAULT_MIN_SIZE: u64 = 16 * 1024;

/// Smallest and largest minimum-size a scan may be told to use (1 byte to 1 TiB).
const MAX_MIN_SIZE: u64 = 1 << 40;
/// Bounds for the dense-folder threshold: fewer than 10 is not "dense", and past ten
/// million no folder qualifies.
const MIN_DENSE_FILES: u64 = 10;
const MAX_DENSE_FILES: u64 = 10_000_000;

#[derive(Debug, Error)]
pub enum PreferencesError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("no configuration directory")]
    NoDir,
    #[error("preferences are from a newer Winnow (format {0})")]
    TooNew(u32),
}

/// How much of each file a disk scan reads (matches the Disks "Fingerprinting" choice).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FingerprintDefault {
    /// Every byte: proves copies identical.
    #[default]
    EveryByte,
    /// First and last few percent of each file.
    Fast,
    /// Names and sizes only.
    NamesOnly,
}

impl FingerprintDefault {
    pub const ALL: [FingerprintDefault; 3] = [Self::EveryByte, Self::Fast, Self::NamesOnly];

    /// Position in the Disks dialog's drop-down.
    pub fn index(self) -> u32 {
        match self {
            Self::EveryByte => 0,
            Self::Fast => 1,
            Self::NamesOnly => 2,
        }
    }

    pub fn from_index(i: u32) -> Self {
        Self::ALL.get(i as usize).copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub version: u32,
    /// Patterns a new scan skips (gitignore-like, as on the scan setup page).
    pub excludes: Vec<String>,
    /// Files smaller than this are ignored by duplicate scans.
    pub min_size: u64,
    pub include_hidden: bool,
    pub cross_filesystems: bool,
    /// Disks page: default fingerprinting.
    pub fingerprint: FingerprintDefault,
    /// Disks page: also fingerprint photos by default.
    pub fingerprint_photos: bool,
    /// Disks page: tick "read folders I cannot open" by default (still asks for the password).
    pub admin_scan: bool,
    /// A folder with at least this many files directly inside it is listed under
    /// "Dense Folders" when browsing a disk.
    pub dense_folder_files: u64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: PREFERENCES_VERSION,
            excludes: Vec::new(),
            min_size: DEFAULT_MIN_SIZE,
            include_hidden: false,
            cross_filesystems: false,
            // DECISION: Fast by default (quick to scan a whole shelf of disks); the
            // enum's own default stays EveryByte, the safer reading for bad input.
            fingerprint: FingerprintDefault::Fast,
            fingerprint_photos: false,
            admin_scan: false,
            dense_folder_files: crate::catalog::DEFAULT_DENSE_FOLDER_FILES,
        }
    }
}

impl Preferences {
    /// Trim and de-duplicate excludes, drop blanks, and clamp the minimum size.
    pub fn sanitized(mut self) -> Self {
        let mut seen = Vec::new();
        for p in self.excludes.drain(..) {
            let p = p.trim().to_string();
            if !p.is_empty() && !seen.contains(&p) {
                seen.push(p);
            }
        }
        self.excludes = seen;
        self.min_size = self.min_size.min(MAX_MIN_SIZE);
        self.dense_folder_files = self
            .dense_folder_files
            .clamp(MIN_DENSE_FILES, MAX_DENSE_FILES);
        self.version = PREFERENCES_VERSION;
        self
    }

    /// Parse JSON text. A newer format is refused; anything else is sanitized.
    pub fn parse(text: &str) -> Result<Self, PreferencesError> {
        let value: serde_json::Value = serde_json::from_str(text)?;
        let version = value
            .get("version")
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(1);
        if version > PREFERENCES_VERSION {
            return Err(PreferencesError::TooNew(version));
        }
        Ok(serde_json::from_value::<Preferences>(value)?.sanitized())
    }
}

/// Where the preferences file lives, and reading/writing it.
#[derive(Debug, Clone)]
pub struct PreferencesStore {
    file: PathBuf,
}

impl PreferencesStore {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        Self { file: file.into() }
    }

    /// `$XDG_CONFIG_HOME/winnow/preferences.json`.
    pub fn default_location() -> Result<Self, PreferencesError> {
        let dir = dirs::config_dir().ok_or(PreferencesError::NoDir)?;
        Ok(Self::new(dir.join("winnow").join("preferences.json")))
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// The saved preferences, or the defaults when there is no usable file.
    pub fn load(&self) -> Preferences {
        fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| Preferences::parse(&t).ok())
            .unwrap_or_default()
    }

    /// Whether a preferences file exists (an import must not replace it).
    pub fn exists(&self) -> bool {
        self.file.is_file()
    }

    /// Write atomically (temp file, then rename), so a crash never leaves half a file.
    pub fn save(&self, prefs: &Preferences) -> Result<(), PreferencesError> {
        let prefs = prefs.clone().sanitized();
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&prefs)?)?;
        fs::rename(&tmp, &self.file)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_defaults() {
        let d = Preferences::default();
        assert_eq!(d.min_size, 16 * 1024);
        assert_eq!(d.fingerprint, FingerprintDefault::Fast);
        assert!(!d.include_hidden && !d.cross_filesystems);
        assert!(!d.fingerprint_photos && !d.admin_scan);
        assert!(d.excludes.is_empty());
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(dir.path().join("p.json"));
        assert_eq!(store.load(), Preferences::default());
        assert!(!store.exists());
    }

    #[test]
    fn saves_and_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(dir.path().join("sub").join("p.json"));
        let prefs = Preferences {
            excludes: vec![".cache".into(), "lost+found".into()],
            min_size: 4096,
            include_hidden: true,
            fingerprint: FingerprintDefault::Fast,
            admin_scan: true,
            ..Preferences::default()
        };
        store.save(&prefs).unwrap();
        assert!(store.exists());
        assert_eq!(store.load(), prefs);
    }

    #[test]
    fn sanitizing_trims_dedupes_and_clamps() {
        let prefs = Preferences {
            excludes: vec![" a ".into(), "a".into(), "".into(), "  ".into(), "b".into()],
            min_size: u64::MAX,
            ..Preferences::default()
        }
        .sanitized();
        assert_eq!(prefs.excludes, vec!["a", "b"]);
        assert_eq!(prefs.min_size, MAX_MIN_SIZE);
    }

    #[test]
    fn dense_folder_threshold_defaults_and_stays_in_range() {
        assert_eq!(Preferences::default().dense_folder_files, 1000);
        // An older file without the setting gets the default.
        assert_eq!(
            Preferences::parse(r#"{"min_size": 10}"#)
                .unwrap()
                .dense_folder_files,
            1000
        );
        let low = Preferences::parse(r#"{"dense_folder_files": 0}"#).unwrap();
        assert_eq!(low.dense_folder_files, MIN_DENSE_FILES);
        let high = Preferences::parse(r#"{"dense_folder_files": 99999999999}"#).unwrap();
        assert_eq!(high.dense_folder_files, MAX_DENSE_FILES);
    }

    #[test]
    fn partial_and_garbled_files_never_block_start_up() {
        let p = Preferences::parse(r#"{"min_size": 10}"#).unwrap();
        assert_eq!(p.min_size, 10);
        assert!(p.excludes.is_empty());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p.json");
        fs::write(&file, "not json").unwrap();
        assert_eq!(PreferencesStore::new(&file).load(), Preferences::default());
    }

    #[test]
    fn a_newer_format_is_refused() {
        assert!(matches!(
            Preferences::parse(r#"{"version": 99}"#),
            Err(PreferencesError::TooNew(99))
        ));
    }

    #[test]
    fn fingerprint_index_round_trips() {
        for f in FingerprintDefault::ALL {
            assert_eq!(FingerprintDefault::from_index(f.index()), f);
        }
        assert_eq!(
            FingerprintDefault::from_index(77),
            FingerprintDefault::EveryByte
        );
    }
}
