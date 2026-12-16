//! The filter panel under the search box on the Disks page: size range, file
//! types (ready-made groups plus any extensions typed in) and which disks.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use winnow_core::{DiskId, FileCategory};

use crate::util::format_bytes;

/// Sizes the sliders step through. Sizes in a catalog span nine orders of
/// magnitude, so the scale is not linear.
const STOPS: [u64; 14] = [
    0,
    1 << 10,
    10 << 10,
    100 << 10,
    1 << 20,
    10 << 20,
    100 << 20,
    500 << 20,
    1 << 30,
    5 << 30,
    10 << 30,
    50 << 30,
    100 << 30,
    500 << 30,
];
const LAST: usize = STOPS.len() - 1;

/// The ready-made type groups offered as toggles.
const GROUPS: [FileCategory; 6] = [
    FileCategory::Photos,
    FileCategory::Videos,
    FileCategory::Audio,
    FileCategory::Documents,
    FileCategory::Archives,
    FileCategory::DiskImages,
];

/// Which disks the search covers, by whether they are plugged in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Connection {
    All,
    PluggedIn,
    Shelved,
}

/// What the panel currently asks for.
pub struct Chosen {
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub extensions: Vec<String>,
    /// Types to leave out: the Leave Out buttons and anything typed with a `-`.
    pub exclude_extensions: Vec<String>,
    pub connection: Connection,
    pub disk: Option<DiskId>,
}

pub struct Filters {
    pub root: adw::ExpanderRow,
    min: gtk::Scale,
    max: gtk::Scale,
    min_row: adw::ActionRow,
    max_row: adw::ActionRow,
    toggles: Vec<gtk::ToggleButton>,
    /// The same groups, to leave out instead of keep.
    leave_out: Vec<gtk::ToggleButton>,
    other: adw::EntryRow,
    connection: adw::ComboRow,
    disk: adw::ComboRow,
    disks: RefCell<Vec<(DiskId, String)>>,
    reset: gtk::Button,
    /// Set while the panel changes its own widgets, so that does not search.
    quiet: Cell<bool>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
}

fn size_text(index: usize, any: &str) -> String {
    if index == 0 || index == LAST {
        any.to_string()
    } else {
        format_bytes(STOPS[index])
    }
}

fn slider(start: f64) -> gtk::Scale {
    let s = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, LAST as f64, 1.0);
    s.set_draw_value(false);
    s.set_round_digits(0);
    s.set_value(start);
    s.set_width_request(260);
    s.set_valign(gtk::Align::Center);
    s
}

impl Filters {
    pub fn new() -> Rc<Self> {
        let root = adw::ExpanderRow::new();
        root.set_title("Filters");
        root.set_subtitle("Size, type and disk");
        root.set_use_markup(false);
        root.add_prefix(&gtk::Image::from_icon_name("view-sort-ascending-symbolic"));

        let min = slider(0.0);
        let max = slider(LAST as f64);
        let min_row = adw::ActionRow::builder().title("At Least").build();
        let max_row = adw::ActionRow::builder().title("At Most").build();
        min_row.add_suffix(&min);
        max_row.add_suffix(&max);
        min.update_property(&[gtk::accessible::Property::Label("Smallest file size")]);
        max.update_property(&[gtk::accessible::Property::Label("Largest file size")]);
        root.add_row(&min_row);
        root.add_row(&max_row);

        // Types: toggles for the groups, and a box for anything else.
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_max_children_per_line(6);
        flow.set_row_spacing(6);
        flow.set_column_spacing(6);
        flow.set_homogeneous(false);
        let toggles: Vec<gtk::ToggleButton> = GROUPS
            .iter()
            .map(|c| {
                let t = gtk::ToggleButton::with_label(c.label());
                t.set_tooltip_text(Some(&format!("Only {}", c.label().to_lowercase())));
                flow.append(&t);
                t
            })
            .collect();
        let types = gtk::Box::new(gtk::Orientation::Vertical, 6);
        types.set_margin_top(10);
        types.set_margin_bottom(10);
        types.set_margin_start(12);
        types.set_margin_end(12);
        let heading = gtk::Label::new(Some("File Types"));
        heading.set_halign(gtk::Align::Start);
        types.append(&heading);
        types.append(&flow);
        root.add_row(&types);
        let other = adw::EntryRow::new();
        other.set_title("Other Types (for example iso, mkv, log, or -svg to leave one out)");
        root.add_row(&other);

        // The same groups again, to leave out. Turning one on here turns the
        // matching "keep" button off, and the other way round.
        let out_flow = gtk::FlowBox::new();
        out_flow.set_selection_mode(gtk::SelectionMode::None);
        out_flow.set_max_children_per_line(6);
        out_flow.set_row_spacing(6);
        out_flow.set_column_spacing(6);
        out_flow.set_homogeneous(false);
        let leave_out: Vec<gtk::ToggleButton> = GROUPS
            .iter()
            .map(|c| {
                let t = gtk::ToggleButton::with_label(c.label());
                t.set_tooltip_text(Some(&format!("Leave out {}", c.label().to_lowercase())));
                out_flow.append(&t);
                t
            })
            .collect();
        let out_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        out_box.set_margin_top(10);
        out_box.set_margin_bottom(10);
        out_box.set_margin_start(12);
        out_box.set_margin_end(12);
        let out_heading = gtk::Label::new(Some("Leave Out"));
        out_heading.set_halign(gtk::Align::Start);
        out_box.append(&out_heading);
        out_box.append(&out_flow);
        root.add_row(&out_box);

        let connection = adw::ComboRow::new();
        connection.set_title("Connection");
        connection.set_subtitle("Plugged in covers disks connected right now");
        connection.set_model(Some(&gtk::StringList::new(&[
            "All Disks",
            "Plugged In",
            "Shelved",
        ])));
        root.add_row(&connection);
        let disk = adw::ComboRow::new();
        disk.set_title("Disk");
        disk.set_model(Some(&gtk::StringList::new(&["Any Disk"])));
        root.add_row(&disk);

        let reset = gtk::Button::with_label("Reset");
        reset.add_css_class("flat");
        reset.set_valign(gtk::Align::Center);
        reset.set_tooltip_text(Some("Clear all filters"));
        reset.set_visible(false);
        root.add_suffix(&reset);

        let f = Rc::new(Self {
            root,
            min,
            max,
            min_row,
            max_row,
            toggles,
            leave_out,
            other,
            connection,
            disk,
            disks: RefCell::new(Vec::new()),
            reset,
            quiet: Cell::new(false),
            on_change: RefCell::new(None),
        });
        f.sync_labels();

        let w = f.clone();
        f.min.connect_value_changed(move |s| {
            // Keep the range sensible: pushing the lower end past the upper
            // end drags the upper end along.
            if (s.value() as usize) > w.max.value() as usize && !w.quiet.get() {
                w.quiet.set(true);
                w.max.set_value(s.value());
                w.quiet.set(false);
            }
            w.changed();
        });
        let w = f.clone();
        f.max.connect_value_changed(move |s| {
            if (s.value() as usize) < w.min.value() as usize && !w.quiet.get() {
                w.quiet.set(true);
                w.min.set_value(s.value());
                w.quiet.set(false);
            }
            w.changed();
        });
        for (i, t) in f.toggles.iter().enumerate() {
            let w = f.clone();
            t.connect_toggled(move |b| {
                if b.is_active() && !w.quiet.get() {
                    // Keeping and leaving out the same group cancel out.
                    w.quiet.set(true);
                    w.leave_out[i].set_active(false);
                    w.quiet.set(false);
                }
                w.changed();
            });
        }
        for (i, t) in f.leave_out.iter().enumerate() {
            let w = f.clone();
            t.connect_toggled(move |b| {
                if b.is_active() && !w.quiet.get() {
                    w.quiet.set(true);
                    w.toggles[i].set_active(false);
                    w.quiet.set(false);
                }
                w.changed();
            });
        }
        let w = f.clone();
        f.other.connect_changed(move |_| w.changed());
        let w = f.clone();
        f.connection.connect_selected_notify(move |_| w.changed());
        let w = f.clone();
        f.disk.connect_selected_notify(move |_| w.changed());
        let w = f.clone();
        f.reset.connect_clicked(move |_| w.clear());
        f
    }

    /// Called after any change to the panel.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(f));
    }

    fn changed(&self) {
        if self.quiet.get() {
            return;
        }
        self.sync_labels();
        let cb = self.on_change.borrow().clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    pub fn clear(&self) {
        self.quiet.set(true);
        self.min.set_value(0.0);
        self.max.set_value(LAST as f64);
        for t in self.toggles.iter().chain(&self.leave_out) {
            t.set_active(false);
        }
        self.other.set_text("");
        self.connection.set_selected(0);
        self.disk.set_selected(0);
        self.quiet.set(false);
        self.changed();
    }

    /// Offer the catalog's disks in the Disk row, keeping the choice if that
    /// disk is still there.
    pub fn set_disks(&self, disks: &[(DiskId, String)]) {
        let keep = self.chosen().disk;
        self.quiet.set(true);
        let mut names = vec!["Any Disk".to_string()];
        names.extend(disks.iter().map(|(_, l)| l.clone()));
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        self.disk.set_model(Some(&gtk::StringList::new(&refs)));
        *self.disks.borrow_mut() = disks.to_vec();
        let at = keep
            .and_then(|k| disks.iter().position(|(id, _)| *id == k))
            .map_or(0, |i| i as u32 + 1);
        self.disk.set_selected(at);
        self.quiet.set(false);
    }

    pub fn chosen(&self) -> Chosen {
        let (lo, hi) = (self.min.value() as usize, self.max.value() as usize);
        let mut extensions: Vec<String> = Vec::new();
        let mut exclude_extensions: Vec<String> = Vec::new();
        for (t, c) in self.toggles.iter().zip(GROUPS) {
            if t.is_active() {
                extensions.extend(c.extensions().iter().map(|e| e.to_string()));
            }
        }
        for (t, c) in self.leave_out.iter().zip(GROUPS) {
            if t.is_active() {
                exclude_extensions.extend(c.extensions().iter().map(|e| e.to_string()));
            }
        }
        // Typed types: `iso` keeps, `-svg` leaves out.
        for word in self
            .other
            .text()
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter(|w| !w.is_empty())
        {
            let (list, word) = match word.strip_prefix('-') {
                Some(rest) => (&mut exclude_extensions, rest),
                None => (&mut extensions, word),
            };
            let ext = word.trim_start_matches(['.', '*']).to_lowercase();
            if !ext.is_empty() {
                list.push(ext);
            }
        }
        extensions.sort();
        extensions.dedup();
        exclude_extensions.sort();
        exclude_extensions.dedup();
        let disk = match self.disk.selected() {
            0 | gtk::INVALID_LIST_POSITION => None,
            n => self.disks.borrow().get(n as usize - 1).map(|(id, _)| *id),
        };
        Chosen {
            min_size: (lo > 0).then(|| STOPS[lo]),
            max_size: (hi < LAST).then(|| STOPS[hi]),
            extensions,
            exclude_extensions,
            connection: match self.connection.selected() {
                1 => Connection::PluggedIn,
                2 => Connection::Shelved,
                _ => Connection::All,
            },
            disk,
        }
    }

    /// Update the value texts, the summary line and the Reset button.
    fn sync_labels(&self) {
        let (lo, hi) = (self.min.value() as usize, self.max.value() as usize);
        self.min_row.set_subtitle(&size_text(lo, "Any size"));
        self.max_row.set_subtitle(&size_text(hi, "Any size"));
        let c = self.chosen();
        let mut parts: Vec<String> = Vec::new();
        match (c.min_size, c.max_size) {
            (Some(a), Some(b)) => parts.push(format!("{} to {}", format_bytes(a), format_bytes(b))),
            (Some(a), None) => parts.push(format!("over {}", format_bytes(a))),
            (None, Some(b)) => parts.push(format!("under {}", format_bytes(b))),
            _ => {}
        }
        if !c.extensions.is_empty() {
            parts.push("types".into());
        }
        if !c.exclude_extensions.is_empty() {
            parts.push("types left out".into());
        }
        match c.connection {
            Connection::PluggedIn => parts.push("plugged in".into()),
            Connection::Shelved => parts.push("shelved".into()),
            Connection::All => {}
        }
        if c.disk.is_some() {
            parts.push("one disk".into());
        }
        self.root.set_subtitle(&if parts.is_empty() {
            "Size, type and disk".to_string()
        } else {
            parts.join(" · ")
        });
        self.reset.set_visible(!parts.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_stops_grow_and_end_at_a_known_cap() {
        assert!(STOPS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(STOPS[0], 0);
        assert_eq!(size_text(0, "Any size"), "Any size");
        assert_eq!(size_text(LAST, "Any size"), "Any size");
    }
}
