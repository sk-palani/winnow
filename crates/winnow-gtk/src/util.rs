//! Small UI helpers.

use std::path::Path;

use gtk::gio;
use gtk::prelude::*;

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.1} TB", b / TB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// The end of a path, cut to at most `max` characters (for lists where a full
/// path will not fit, such as the scan warnings).
pub fn shorten_path(path: &Path, max: usize) -> String {
    let s = path.display().to_string();
    let len = s.chars().count();
    if len <= max {
        return s;
    }
    let keep = max.saturating_sub(1);
    format!("…{}", s.chars().skip(len - keep).collect::<String>())
}

/// A string cut to at most `max` characters by dropping its middle, so the start
/// and the end (the file name) both stay visible.
pub fn shorten_middle(s: &str, max: usize) -> String {
    let len = s.chars().count();
    if len <= max || max < 3 {
        return s.to_string();
    }
    let keep = max - 1;
    let tail = keep * 2 / 3;
    let head = keep - tail;
    let start: String = s.chars().take(head).collect();
    let end: String = s.chars().skip(len - tail).collect();
    format!("{start}…{end}")
}

/// GIcon for a path using the content-type / file info icon theme.
pub fn icon_for_path(path: &Path) -> gio::Icon {
    let file = gio::File::for_path(path);
    if let Ok(info) = file.query_info(
        "standard::icon,standard::content-type",
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    ) {
        if let Some(icon) = info.icon() {
            return icon;
        }
        if let Some(ctype) = info.content_type() {
            return gio::content_type_get_icon(&ctype);
        }
    }
    icon_for_path_guess(path)
}

/// Fast icon from extension / name only — no filesystem `query_info`.
/// Used when binding tens of thousands of sidebar rows.
pub fn icon_for_path_guess(path: &Path) -> gio::Icon {
    let (ctype, _uncertain) = gio::content_type_guess(Some(path), None);
    gio::content_type_get_icon(&ctype)
}

/// How the identical-files sidebar is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupSort {
    LargestSavings,
    MostCopies,
    NameAsc,
}

impl GroupSort {
    pub const LABELS: [&'static str; 3] =
        ["Largest savings first", "Most copies first", "Name A–Z"];

    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::MostCopies,
            2 => Self::NameAsc,
            _ => Self::LargestSavings,
        }
    }
}

pub fn group_sort_key_name(group: &winnow_core::DuplicateGroup) -> String {
    group
        .files
        .first()
        .and_then(|m| m.file.path.file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn sort_groups(groups: &mut [winnow_core::DuplicateGroup], sort: GroupSort) {
    match sort {
        GroupSort::LargestSavings => {
            groups.sort_by(|a, b| {
                b.reclaimable_bytes
                    .cmp(&a.reclaimable_bytes)
                    .then_with(|| group_sort_key_name(a).cmp(&group_sort_key_name(b)))
            });
        }
        GroupSort::MostCopies => {
            groups.sort_by(|a, b| {
                b.files
                    .len()
                    .cmp(&a.files.len())
                    .then_with(|| b.reclaimable_bytes.cmp(&a.reclaimable_bytes))
                    .then_with(|| group_sort_key_name(a).cmp(&group_sort_key_name(b)))
            });
        }
        GroupSort::NameAsc => {
            groups.sort_by(|a, b| {
                group_sort_key_name(a)
                    .cmp(&group_sort_key_name(b))
                    .then_with(|| b.reclaimable_bytes.cmp(&a.reclaimable_bytes))
            });
        }
    }
}
