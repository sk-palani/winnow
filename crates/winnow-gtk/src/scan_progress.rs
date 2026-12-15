//! Progress-page helpers for screen 3 (ring + step chrome).

use adw::prelude::*;
use gtk::cairo;
use gtk::gdk;

/// Paint a circular progress ring. `fraction` is 0.0..=1.0.
pub fn paint_ring(
    cr: &cairo::Context,
    width: i32,
    height: i32,
    fraction: f64,
    accent: Option<gdk::RGBA>,
) {
    let w = width as f64;
    let h = height as f64;
    let cx = w / 2.0;
    let cy = h / 2.0;
    let radius = (w.min(h) / 2.0) - 10.0;
    let track = 16.0;

    // Track — muted so it works in light and dark.
    cr.set_line_width(track);
    cr.set_source_rgba(0.5, 0.5, 0.55, 0.28);
    cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();

    let frac = fraction.clamp(0.0, 1.0);
    if frac <= 0.0 {
        return;
    }
    if let Some(c) = accent {
        cr.set_source_rgba(
            f64::from(c.red()),
            f64::from(c.green()),
            f64::from(c.blue()),
            f64::from(c.alpha()),
        );
    } else {
        // Fallback only if the style manager has no accent yet.
        cr.set_source_rgba(0.208, 0.518, 0.894, 1.0);
    }
    cr.set_line_cap(cairo::LineCap::Round);
    let start = -std::f64::consts::FRAC_PI_2;
    let end = start + std::f64::consts::TAU * frac;
    cr.arc(cx, cy, radius, start, end);
    let _ = cr.stroke();
}

/// "1 file" / "1,923 files".
pub fn count_label(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", format_count(n), if n == 1 { one } else { many })
}

pub fn format_eta(secs: Option<u64>) -> Option<String> {
    match secs {
        None => None,
        Some(0..=44) => Some("less than a minute left".into()),
        Some(45..=89) => Some("about a minute left".into()),
        Some(s) => {
            let mins = ((s as f64) / 60.0).round().max(2.0) as u64;
            Some(format!("about {mins} minutes left"))
        }
    }
}

pub fn format_count(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub fn step_icon(kind: StepKind) -> (&'static str, &'static [&'static str]) {
    match kind {
        StepKind::Done => ("emblem-ok-symbolic", &["success"]),
        StepKind::Active => ("emblem-synchronizing-symbolic", &["accent"]),
        StepKind::Todo => ("media-record-symbolic", &["dim-label"]),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Done,
    Active,
    Todo,
}

/// Build one stage row: status icon · title · trailing detail.
pub fn make_step_row(title: &str) -> (adw::ActionRow, gtk::Image, gtk::Label) {
    let row = adw::ActionRow::new();
    row.set_title(title);
    row.set_activatable(false);
    let icon = gtk::Image::from_icon_name("media-record-symbolic");
    icon.add_css_class("dim-label");
    icon.set_pixel_size(16);
    row.add_prefix(&icon);
    let detail = gtk::Label::new(Some("Waiting"));
    detail.add_css_class("dim-label");
    detail.set_valign(gtk::Align::Center);
    row.add_suffix(&detail);
    (row, icon, detail)
}

pub fn set_step_kind(icon: &gtk::Image, kind: StepKind) {
    let (name, classes) = step_icon(kind);
    icon.set_icon_name(Some(name));
    for c in ["success", "accent", "dim-label", "warning"] {
        icon.remove_css_class(c);
    }
    for c in classes {
        icon.add_css_class(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_use_singular_for_one() {
        assert_eq!(count_label(1, "file", "files"), "1 file");
        assert_eq!(count_label(1923, "file", "files"), "1,923 files");
        assert_eq!(count_label(0, "group", "groups"), "0 groups");
    }

    #[test]
    fn shortens_the_middle_of_long_paths() {
        use crate::util::shorten_middle;
        assert_eq!(shorten_middle("/a/b.txt", 20), "/a/b.txt");
        let long = format!("/run/media/{}/file.pyc", "x".repeat(300));
        let short = shorten_middle(&long, 130);
        assert_eq!(short.chars().count(), 130);
        assert!(short.starts_with("/run/media/"));
        assert!(short.ends_with("/file.pyc"));
        assert!(short.contains('…'));
    }

    #[test]
    fn formats_counts_and_eta() {
        assert_eq!(format_count(12), "12");
        assert_eq!(format_count(148_220), "148,220");
        assert!(format_eta(None).is_none());
        assert_eq!(
            format_eta(Some(30)).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(
            format_eta(Some(130)).as_deref(),
            Some("about 2 minutes left")
        );
    }
}
