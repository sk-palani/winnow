//! Remembers the main window's size and whether it was maximized.
//!
//! DECISION: a small JSON file under `$XDG_STATE_HOME` instead of GSettings, so it
//! also works when running from `cargo run` (no compiled schema installed). The
//! position is not stored: Wayland does not let applications place their windows.

use std::fs;
use std::path::PathBuf;

use serde_json::json;

const MIN_SIZE: i64 = 360;
const MAX_SIZE: i64 = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

fn state_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("winnow").join("window.json"))
}

/// The last saved state, if any and sane.
pub fn load() -> Option<WindowState> {
    let text = fs::read_to_string(state_file()?).ok()?;
    parse(&text)
}

fn parse(text: &str) -> Option<WindowState> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let dim = |key: &str| {
        v.get(key)
            .and_then(|n| n.as_i64())
            .filter(|n| (MIN_SIZE..=MAX_SIZE).contains(n))
            .and_then(|n| i32::try_from(n).ok())
    };
    Some(WindowState {
        width: dim("width")?,
        height: dim("height")?,
        maximized: v
            .get("maximized")
            .and_then(|m| m.as_bool())
            .unwrap_or(false),
    })
}

pub fn save(state: WindowState) {
    let Some(file) = state_file() else {
        return;
    };
    if let Some(dir) = file.parent() {
        if fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    let body = json!({
        "width": state.width,
        "height": state.height,
        "maximized": state.maximized,
    });
    if let Err(err) = fs::write(&file, body.to_string()) {
        tracing::warn!("could not save window size: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_saved_state() {
        let s = parse(r#"{"width":1280,"height":800,"maximized":true}"#).unwrap();
        assert_eq!(
            s,
            WindowState {
                width: 1280,
                height: 800,
                maximized: true
            }
        );
    }

    #[test]
    fn rejects_nonsense() {
        assert!(parse("not json").is_none());
        assert!(parse(r#"{"width":10,"height":800}"#).is_none());
        assert!(parse(r#"{"width":1000}"#).is_none());
    }
}
