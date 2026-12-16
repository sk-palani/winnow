//! Main window: welcome → setup → scanning → identical results (M2).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::gio;
use gtk::glib;
use winnow_core::{
    clear_selection, move_selected_to_folder, recreate_path_under, replace_with_hard_links,
    same_disk_for_selection, select_all_but_kept, select_all_but_survivor, selected_count,
    selected_reclaimable, set_selected, set_similar_kept, set_similar_kept_at,
    set_similar_selected, set_similar_selected_at, shared_scan_root, survivor, ActionKind,
    FolderRole, JournalAction, JournalBatch, ScanConfig, ScanEvent, ScanMode, Scanner,
    SimilarityTier, Stage,
};

use crate::group_item::GroupItem;
use crate::session::Session;
use crate::trash::{self, TrashBatch};
use crate::util::{
    format_bytes, icon_for_path, icon_for_path_guess, shorten_path, sort_groups, GroupSort,
};

mod imp {
    /// Handles for one similar-image tile so selection can update without reloading thumbs.
    #[derive(Debug)]
    pub struct SimilarTileWidgets {
        pub card: gtk::Box,
        pub badge: gtk::Label,
        pub check: Option<gtk::CheckButton>,
    }

    use super::*;

    #[derive(Debug)]
    pub struct WinnowWindow {
        pub session: RefCell<Session>,
        pub toast_overlay: adw::ToastOverlay,
        pub nav: adw::NavigationView,
        pub saved_list: gtk::ListBox,
        pub recent_list: gtk::ListBox,
        pub continue_btn: gtk::Button,
        pub continue_hint: gtk::Label,
        pub add_folders_btn: gtk::Button,
        /// Skip writing last-session.json while startup is applying it.
        pub restoring_last: Cell<bool>,
        pub folder_list: gtk::ListBox,
        pub excludes_status: gtk::Label,
        pub exclude_entry: gtk::Entry,
        pub exclude_chips: gtk::FlowBox,
        pub min_size_spin: gtk::SpinButton,
        pub hidden_switch: adw::SwitchRow,
        pub cross_fs_switch: adw::SwitchRow,
        pub scan_status: gtk::Label,
        pub scan_subtitle: gtk::Label,
        pub scan_file: gtk::Label,
        /// How far the one big file being read has got (hidden otherwise).
        pub scan_file_bar: gtk::ProgressBar,
        pub scan_ring: gtk::DrawingArea,
        pub scan_percent: gtk::Label,
        pub scan_fraction: Cell<f64>,
        pub scan_steps_list: gtk::ListBox,
        pub scan_step_icons: RefCell<Vec<gtk::Image>>,
        pub scan_step_details: RefCell<Vec<gtk::Label>>,
        pub scan_stat_dupes: gtk::Label,
        pub scan_stat_groups: gtk::Label,
        pub scan_stat_reclaim: gtk::Label,
        pub scan_warning_btn: gtk::Button,
        pub scan_warnings: RefCell<Vec<(PathBuf, String)>>,
        pub scan_files_found: Cell<u64>,
        pub scan_candidates: Cell<u64>,
        pub pause_btn: gtk::Button,
        pub cancel_btn: gtk::Button,
        pub review_btn: gtk::Button,
        pub results_header_btn: gtk::Button,
        /// Virtualised identical-results sidebar (ListView + ListStore).
        pub group_store: gio::ListStore,
        pub group_selection: gtk::SingleSelection,
        pub group_view: gtk::ListView,
        /// Skip selection → detail when we set selection programmatically.
        pub suppress_group_selection: Cell<bool>,
        pub results_sort: gtk::DropDown,
        pub detail_title: gtk::Label,
        pub detail_list: gtk::ListBox,
        pub action_summary: gtk::Label,
        pub hardlink_row: adw::ActionRow,
        pub move_folder_row: adw::ActionRow,
        pub trash_btn: gtk::Button,
        pub results_status: gtk::Label,
        /// Active group UI vs empty-after-trash (or no matches) state.
        pub results_detail_stack: gtk::Stack,
        pub exclude_patterns: RefCell<Vec<String>>,
        /// Ignore CheckButton toggled while detail rows are rebuilt.
        pub suppress_detail_toggles: Cell<bool>,
        pub identical_radio: gtk::CheckButton,
        pub similar_radio: gtk::CheckButton,
        pub setup_similarity_box: gtk::Box,
        pub setup_similarity_scale: gtk::Scale,
        pub setup_similarity_label: gtk::Label,
        pub similar_group_list: gtk::ListBox,
        pub similar_status: gtk::Label,
        pub similar_detail_title: gtk::Label,
        pub similar_tier_label: gtk::Label,
        pub similar_scale: gtk::Scale,
        pub similar_flow: gtk::FlowBox,
        pub similar_action_summary: gtk::Label,
        pub similar_move_folder_row: adw::ActionRow,
        pub similar_trash_btn: gtk::Button,
        pub similar_compare_btn: gtk::Button,
        /// Active group UI vs empty-after-trash (or no matches) state.
        pub similar_detail_stack: gtk::Stack,
        pub suppress_similar_toggles: Cell<bool>,
        /// Wipe compare: two index-selected photos, divider dragged on the image.
        pub compare_overlay: gtk::Overlay,
        pub compare_area: gtk::DrawingArea,
        pub compare_handle: gtk::Box,
        pub compare_frac: Cell<f64>,
        /// Zoom 1.0 fits the photo. Pan is in view pixels.
        pub compare_zoom: Cell<f64>,
        pub compare_pan_x: Cell<f64>,
        pub compare_pan_y: Cell<f64>,
        pub compare_drag_pan: Cell<bool>,
        pub compare_pan_at_drag: Cell<(f64, f64)>,
        pub compare_zoom_label: gtk::Label,
        pub compare_pixbuf_kept: RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>,
        pub compare_pixbuf_other: RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>,
        /// EXPERIMENT: compare diff — checkbox and cached tint. Delete with `compare_diff.rs`.
        pub compare_diff_toggle: gtk::ToggleButton,
        pub compare_diff_cache: RefCell<Option<(i32, i32, gtk::gdk_pixbuf::Pixbuf)>>,
        /// True while the pointer is held on the photo, so the outline is hidden.
        pub compare_diff_held: Cell<bool>,
        pub compare_left_name: gtk::Label,
        pub compare_left_path: gtk::Label,
        pub compare_left_dims: gtk::Label,
        pub compare_right_name: gtk::Label,
        pub compare_right_path: gtk::Label,
        pub compare_right_dims: gtk::Label,
        pub compare_paths: RefCell<Option<(std::path::PathBuf, std::path::PathBuf)>>,
        /// Member indexes currently shown in Compare (left, right).
        pub compare_indexes: RefCell<Option<(usize, usize)>>,
        pub compare_left_trash: gtk::CheckButton,
        pub compare_right_trash: gtk::CheckButton,
        pub suppress_compare_trash: Cell<bool>,
        /// Up to two member indexes in the current group for the Compare wipe.
        /// Indexes (not paths) so identical filenames/paths cannot select multiple tiles.
        pub compare_selection: RefCell<Vec<usize>>,
        /// Deferred single-click Compare toggle so double-click can open Preview first.
        pub pending_compare: RefCell<Option<glib::SourceId>>,
        /// Live tile widgets for the current similar group (avoid full rebuild on click).
        pub similar_tiles: RefCell<Vec<SimilarTileWidgets>>,
    }

    impl Default for WinnowWindow {
        fn default() -> Self {
            let identical_radio = gtk::CheckButton::new();
            let similar_radio = gtk::CheckButton::new();
            similar_radio.set_group(Some(&identical_radio));
            identical_radio.set_active(true);

            let setup_similarity_scale =
                gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 4.0, 1.0);
            setup_similarity_scale.set_draw_value(false);
            setup_similarity_scale.set_hexpand(true);
            setup_similarity_scale.set_value(2.0); // Very similar

            let similar_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 4.0, 1.0);
            similar_scale.set_draw_value(false);
            similar_scale.set_hexpand(true);
            similar_scale.set_value(2.0); // Very similar

            let group_store = gio::ListStore::new::<GroupItem>();
            let group_selection = gtk::SingleSelection::new(Some(group_store.clone()));
            group_selection.set_autoselect(true);
            group_selection.set_can_unselect(false);
            let group_view = gtk::ListView::new(
                Some(group_selection.clone()),
                None::<gtk::SignalListItemFactory>,
            );

            Self {
                session: RefCell::new(Session::new()),
                toast_overlay: adw::ToastOverlay::new(),
                nav: adw::NavigationView::new(),
                saved_list: gtk::ListBox::new(),
                recent_list: gtk::ListBox::new(),
                continue_btn: gtk::Button::with_label("Continue"),
                continue_hint: gtk::Label::new(None),
                add_folders_btn: gtk::Button::with_label("Add Folders…"),
                restoring_last: Cell::new(false),
                folder_list: gtk::ListBox::new(),
                excludes_status: gtk::Label::new(None),
                exclude_entry: gtk::Entry::new(),
                exclude_chips: gtk::FlowBox::new(),
                min_size_spin: gtk::SpinButton::with_range(0.0, 1_000_000_000.0, 1024.0),
                hidden_switch: adw::SwitchRow::new(),
                cross_fs_switch: adw::SwitchRow::new(),
                scan_status: gtk::Label::new(None),
                scan_subtitle: gtk::Label::new(None),
                scan_file: gtk::Label::new(None),
                scan_file_bar: gtk::ProgressBar::new(),
                scan_ring: gtk::DrawingArea::new(),
                scan_percent: gtk::Label::new(Some("0%")),
                scan_fraction: Cell::new(0.0),
                scan_steps_list: gtk::ListBox::new(),
                scan_step_icons: RefCell::new(Vec::new()),
                scan_step_details: RefCell::new(Vec::new()),
                scan_stat_dupes: gtk::Label::new(Some("0")),
                scan_stat_groups: gtk::Label::new(Some("0")),
                scan_stat_reclaim: gtk::Label::new(Some("0 B")),
                scan_warning_btn: gtk::Button::new(),
                scan_warnings: RefCell::new(Vec::new()),
                scan_files_found: Cell::new(0),
                scan_candidates: Cell::new(0),
                pause_btn: gtk::Button::with_label("Pause"),
                cancel_btn: gtk::Button::with_label("Cancel"),
                review_btn: gtk::Button::with_label("Review results so far"),
                results_header_btn: gtk::Button::with_label("Results"),
                group_store,
                group_selection,
                group_view,
                suppress_group_selection: Cell::new(false),
                results_sort: gtk::DropDown::from_strings(&GroupSort::LABELS),
                detail_title: gtk::Label::new(None),
                detail_list: gtk::ListBox::new(),
                action_summary: gtk::Label::new(None),
                hardlink_row: adw::ActionRow::new(),
                move_folder_row: adw::ActionRow::new(),
                trash_btn: gtk::Button::with_label("Move to Trash"),
                results_status: gtk::Label::new(None),
                results_detail_stack: gtk::Stack::new(),
                exclude_patterns: RefCell::new(Vec::new()),
                suppress_detail_toggles: Cell::new(false),
                identical_radio,
                similar_radio,
                setup_similarity_box: gtk::Box::new(gtk::Orientation::Vertical, 6),
                setup_similarity_scale,
                setup_similarity_label: gtk::Label::new(Some("Very similar")),
                similar_group_list: gtk::ListBox::new(),
                similar_status: gtk::Label::new(None),
                similar_detail_title: gtk::Label::new(None),
                similar_tier_label: gtk::Label::new(Some("Very similar")),
                similar_scale,
                similar_flow: gtk::FlowBox::new(),
                similar_action_summary: gtk::Label::new(None),
                similar_move_folder_row: adw::ActionRow::new(),
                similar_trash_btn: gtk::Button::with_label("Move to Trash"),
                similar_compare_btn: gtk::Button::with_label("Compare"),
                similar_detail_stack: gtk::Stack::new(),
                suppress_similar_toggles: Cell::new(false),
                compare_overlay: gtk::Overlay::new(),
                compare_area: gtk::DrawingArea::new(),
                compare_handle: gtk::Box::new(gtk::Orientation::Vertical, 0),
                compare_frac: Cell::new(0.5),
                compare_zoom: Cell::new(1.0),
                compare_pan_x: Cell::new(0.0),
                compare_pan_y: Cell::new(0.0),
                compare_drag_pan: Cell::new(false),
                compare_pan_at_drag: Cell::new((0.0, 0.0)),
                compare_zoom_label: gtk::Label::new(Some("Fit")),
                compare_pixbuf_kept: RefCell::new(None),
                compare_pixbuf_other: RefCell::new(None),
                // EXPERIMENT: compare diff — on by default so the tint is visible; uncheck to revert the view.
                compare_diff_toggle: gtk::ToggleButton::with_label("Outline differences"),
                compare_diff_cache: RefCell::new(None),
                compare_diff_held: Cell::new(false),
                compare_left_name: gtk::Label::new(None),
                compare_left_path: gtk::Label::new(None),
                compare_left_dims: gtk::Label::new(None),
                compare_right_name: gtk::Label::new(None),
                compare_right_path: gtk::Label::new(None),
                compare_right_dims: gtk::Label::new(None),
                compare_paths: RefCell::new(None),
                compare_indexes: RefCell::new(None),
                compare_left_trash: gtk::CheckButton::with_label("Select for Trash"),
                compare_right_trash: gtk::CheckButton::with_label("Select for Trash"),
                suppress_compare_trash: Cell::new(false),
                compare_selection: RefCell::new(Vec::new()),
                pending_compare: RefCell::new(None),
                similar_tiles: RefCell::new(Vec::new()),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WinnowWindow {
        const NAME: &'static str = "WinnowWindow";
        type Type = super::WinnowWindow;
        type ParentType = adw::ApplicationWindow;
    }

    impl ObjectImpl for WinnowWindow {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_title(Some("Winnow"));
            match crate::window_state::load() {
                Some(state) => {
                    obj.set_default_size(state.width, state.height);
                    if state.maximized {
                        obj.maximize();
                    }
                }
                None => {
                    obj.set_default_width(1000);
                    obj.set_default_height(700);
                }
            }

            let prefs = crate::preferences_ui::load();
            self.min_size_spin.set_value(prefs.min_size as f64);
            self.hidden_switch.set_active(prefs.include_hidden);
            self.cross_fs_switch.set_active(prefs.cross_filesystems);
            {
                let mut session = self.session.borrow_mut();
                session.min_size = prefs.min_size;
                session.include_hidden = prefs.include_hidden;
                session.cross_filesystems = prefs.cross_filesystems;
                session.excludes = prefs.excludes.clone();
            }
            *self.exclude_patterns.borrow_mut() = prefs.excludes;
            self.hidden_switch.set_title("Include hidden files");
            self.cross_fs_switch.set_title("Scan across filesystems");
            self.pause_btn.set_tooltip_text(Some("Pause"));
            self.pause_btn.add_css_class("flat");
            self.cancel_btn.add_css_class("flat");
            self.cancel_btn.set_tooltip_text(Some("Cancel scan"));
            self.review_btn.add_css_class("suggested-action");
            self.review_btn.add_css_class("pill");
            self.review_btn.set_sensitive(false);
            self.results_header_btn.set_sensitive(false);
            {
                let content = adw::ButtonContent::new();
                content.set_icon_name("go-previous-symbolic");
                content.set_label("Results");
                self.results_header_btn.set_child(Some(&content));
            }
            self.results_header_btn.add_css_class("flat");
            self.results_header_btn
                .set_tooltip_text(Some("Review results without stopping the scan"));
            self.scan_percent.add_css_class("title-1");
            self.scan_percent.set_halign(gtk::Align::Center);
            self.scan_percent.set_valign(gtk::Align::Center);
            self.scan_subtitle.add_css_class("dim-label");
            self.scan_subtitle.set_halign(gtk::Align::Center);
            self.scan_subtitle.set_justify(gtk::Justification::Center);
            self.scan_warning_btn.add_css_class("flat");
            self.scan_warning_btn.add_css_class("warning");
            self.scan_warning_btn.set_halign(gtk::Align::Center);
            self.scan_warning_btn.set_visible(false);
            self.hardlink_row
                .set_title("Replace Copies with Hard Links");
            self.hardlink_row.set_activatable(true);
            self.move_folder_row.set_title("Move to a Folder…");
            self.move_folder_row.set_activatable(true);
            self.similar_move_folder_row.set_title("Move to a Folder…");
            self.similar_move_folder_row.set_activatable(true);
            self.trash_btn.add_css_class("destructive-action");
            self.similar_trash_btn.add_css_class("destructive-action");
            self.similar_compare_btn.add_css_class("suggested-action");
            self.similar_compare_btn
                .set_tooltip_text(Some("Click two photos to select them, then Compare"));
            self.similar_flow.set_valign(gtk::Align::Start);
            self.similar_flow.set_max_children_per_line(5);
            self.similar_flow.set_min_children_per_line(2);
            self.similar_flow.set_row_spacing(10);
            self.similar_flow.set_column_spacing(10);
            self.similar_flow
                .set_selection_mode(gtk::SelectionMode::None);
            self.similar_flow.set_homogeneous(true);
            self.setup_similarity_label.add_css_class("dim-label");
            self.similar_tier_label.add_css_class("accent");
            self.similar_tier_label.add_css_class("heading");
            self.compare_overlay.set_hexpand(true);
            self.compare_overlay.set_vexpand(true);
            self.compare_overlay.set_size_request(-1, 420);
            self.compare_overlay.add_css_class("card");
            self.compare_overlay
                .add_css_class("winnow-compare-viewport");
            self.compare_overlay.set_overflow(gtk::Overflow::Hidden);
            self.compare_area.set_hexpand(true);
            self.compare_area.set_vexpand(true);
            self.compare_area.set_content_width(640);
            self.compare_area.set_content_height(420);
            // EXPERIMENT: compare diff
            self.compare_diff_toggle.set_active(true);
            self.compare_diff_toggle.add_css_class("pill");
            self.compare_diff_toggle.set_valign(gtk::Align::Center);
            self.compare_diff_toggle.set_margin_start(12);
            self.compare_diff_toggle.set_tooltip_text(Some(
                "Draw a translucent line around pixels that don't match. Press and hold the photo to hide it.",
            ));
            self.compare_handle.set_size_request(28, -1);
            self.compare_handle.set_halign(gtk::Align::Start);
            self.compare_handle.set_valign(gtk::Align::Fill);
            self.compare_handle.set_hexpand(false);
            self.compare_handle.set_vexpand(true);
            self.compare_handle.set_cursor_from_name(Some("col-resize"));
            self.compare_overlay.set_focusable(true);
            self.compare_overlay.set_focus_on_click(true);
            self.compare_zoom_label.add_css_class("heading");
            self.compare_zoom_label.set_width_chars(5);
            self.compare_zoom_label.set_xalign(0.5);
            self.compare_zoom_label
                .set_tooltip_text(Some("Fit, or magnification against actual size"));
            let provider = gtk::CssProvider::new();
            // DECISION: single-tone wipe + soft cast shadow to the right only
            // (matches viewport inset shadows drawn in cairo). Fixed square knob
            // so border-radius yields a true circle. overflow:hidden clips CSS
            // outer shadows, so viewport depth is painted inset instead.
            // Viewport corners: 12px = Adwaita .card / window radius.
            provider.load_from_string(
                ".winnow-compare-viewport { \
                    border-radius: 12px; \
                 } \
                 .winnow-compare-handle { \
                    background: mix(@window_fg_color, @window_bg_color, 0.5); \
                    min-width: 2px; \
                    margin: 0 15px; \
                    border-radius: 2px; \
                    box-shadow: 2px 0 4px alpha(#1c1c1e, 0.35); \
                 } \
                 .winnow-compare-knob { \
                    background: @window_fg_color; \
                    color: mix(@window_fg_color, @window_bg_color, 0.35); \
                    min-width: 32px; \
                    min-height: 32px; \
                    border-radius: 9999px; \
                    border: 2px solid mix(@window_fg_color, @window_bg_color, 0.5); \
                    box-shadow: 2px 0 5px alpha(#1c1c1e, 0.4), \
                                0 1px 3px alpha(#1c1c1e, 0.25); \
                 } \
                 .winnow-compare-knob label { \
                    font-weight: 700; \
                    padding: 0; \
                 } \
                 /* Trash: warm fill. Compare (max 2): accent outline. Pin: muted vs accent when Kept. */ \
                 .winnow-trash-selected { background: alpha(@destructive_color, 0.14); } \
                 .winnow-compare-pick { outline: 2px solid @accent_color; outline-offset: -2px; } \
                 .winnow-tile-check { background: alpha(@window_bg_color, 0.9); border-radius: 999px; padding: 4px; margin: 4px; } \
                 .winnow-keep-btn { \
                    background: alpha(@window_bg_color, 0.88); \
                    color: alpha(@window_fg_color, 0.55); \
                    border-radius: 999px; \
                    padding: 4px; \
                    margin: 4px; \
                    min-width: 28px; \
                    min-height: 28px; \
                 } \
                 .winnow-keep-btn.winnow-keep-active { \
                    background: @accent_bg_color; \
                    color: @accent_fg_color; \
                 } \
                 /* FlowBox focus/selection rings look like Compare outlines — kill them. */ \
                 flowboxchild { outline: none; border: none; box-shadow: none; padding: 0; } \
                 flowboxchild:selected, flowboxchild:focus, flowboxchild:focus-within { \
                    outline: none; border: none; box-shadow: none; background: transparent; \
                 } \
                 .winnow-action-bar button { min-height: 34px; padding-left: 14px; padding-right: 14px; }",
            );
            if let Some(display) = gtk::gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
            bar.add_css_class("winnow-compare-handle");
            bar.set_hexpand(true);
            bar.set_vexpand(true);
            // Fixed square box → circular with border-radius (Label padding made a pill).
            let knob = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            knob.add_css_class("winnow-compare-knob");
            knob.set_size_request(32, 32);
            knob.set_halign(gtk::Align::Center);
            knob.set_valign(gtk::Align::Center);
            knob.set_hexpand(false);
            knob.set_vexpand(false);
            let chevrons = gtk::Label::new(Some("‹ ›"));
            chevrons.set_halign(gtk::Align::Center);
            chevrons.set_valign(gtk::Align::Center);
            chevrons.set_hexpand(true);
            chevrons.set_vexpand(true);
            knob.append(&chevrons);
            let handle_inner = gtk::Overlay::new();
            handle_inner.set_hexpand(true);
            handle_inner.set_vexpand(true);
            handle_inner.set_child(Some(&bar));
            handle_inner.add_overlay(&knob);
            self.compare_handle.append(&handle_inner);

            obj.restore_last_session();

            let welcome = obj.build_welcome_page();
            let setup = obj.build_setup_page();
            let scanning = obj.build_scanning_page();
            let results = obj.build_results_page();
            let similar = obj.build_similar_results_page();
            let compare = obj.build_similar_compare_page();

            // First add() becomes the visible root. Later pages stay registered
            // until push_by_tag(), so they are not already on the stack.
            self.nav.add(&welcome);
            self.nav.add(&setup);
            self.nav.add(&scanning);
            self.nav.add(&results);
            self.nav.add(&similar);
            self.nav.add(&compare);
            self.toast_overlay.set_child(Some(&self.nav));
            obj.set_content(Some(&self.toast_overlay));

            obj.wire_signals();
            obj.refresh_folder_list();
            obj.refresh_excludes_status();
            obj.refresh_continue();
            obj.refresh_saved_sessions();
            obj.refresh_recent();
            obj.add_actions();
            let win = obj.clone();
            obj.connect_close_request(move |w| {
                // While maximized, `default_size` still holds the normal size.
                let (width, height) = w.default_size();
                crate::window_state::save(crate::window_state::WindowState {
                    width,
                    height,
                    maximized: w.is_maximized(),
                });
                win.persist_last_session();
                glib::Propagation::Proceed
            });
            let win = obj.clone();
            self.nav.connect_popped(move |nav, _| {
                let on_welcome = nav
                    .visible_page()
                    .and_then(|page| page.tag())
                    .is_some_and(|tag| tag == "welcome");
                if on_welcome {
                    win.refresh_continue();
                }
            });
        }
    }

    impl WidgetImpl for WinnowWindow {}
    impl WindowImpl for WinnowWindow {}
    impl ApplicationWindowImpl for WinnowWindow {}
    impl AdwApplicationWindowImpl for WinnowWindow {}
}

glib::wrapper! {
    pub struct WinnowWindow(ObjectSubclass<imp::WinnowWindow>)
        @extends gtk::Widget, gtk::Window, gtk::ApplicationWindow, adw::ApplicationWindow,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
                    gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl WinnowWindow {
    pub fn new(app: &adw::Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }

    fn imp(&self) -> &imp::WinnowWindow {
        imp::WinnowWindow::from_obj(self)
    }

    fn add_actions(&self) {
        let win = self.clone();
        let prefs = gio::SimpleAction::new("preferences", None);
        prefs.connect_activate(move |_, _| {
            let toast: std::rc::Rc<dyn Fn(&str)> = {
                let w = win.clone();
                std::rc::Rc::new(move |m| w.toast(m))
            };
            crate::preferences_ui::show(win.upcast_ref(), toast);
        });
        self.add_action(&prefs);

        let win = self.clone();
        let new_scan = gio::SimpleAction::new("new-scan", None);
        new_scan.connect_activate(move |_, _| {
            win.open_setup();
        });
        self.add_action(&new_scan);

        let win = self.clone();
        let undo = gio::SimpleAction::new("undo-trash", None);
        undo.connect_activate(move |_, _| win.undo_last_trash());
        self.add_action(&undo);

        let win = self.clone();
        let preview = gio::SimpleAction::new("preview", None);
        preview.connect_activate(move |_, _| win.preview_focused());
        self.add_action(&preview);

        let win = self.clone();
        let select_all = gio::SimpleAction::new("select-all-but-kept", None);
        select_all.connect_activate(move |_, _| win.select_all_groups());
        self.add_action(&select_all);

        let win = self.clone();
        let select_all_similar = gio::SimpleAction::new("select-all-similar-groups", None);
        select_all_similar.connect_activate(move |_, _| win.select_all_similar_groups());
        self.add_action(&select_all_similar);

        let win = self.clone();
        let clear_all_similar = gio::SimpleAction::new("clear-all-similar-selections", None);
        clear_all_similar.connect_activate(move |_, _| win.clear_all_similar_selections());
        self.add_action(&clear_all_similar);

        let win = self.clone();
        let trash = gio::SimpleAction::new("trash-selected", None);
        trash.connect_activate(move |_, _| win.trash_selected());
        self.add_action(&trash);

        // Shortcuts (SPEC §5) via a window-level controller.
        let controller = gtk::ShortcutController::new();
        controller.set_scope(gtk::ShortcutScope::Local);
        controller.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("space"),
            Some(gtk::NamedAction::new("win.preview")),
        ));
        controller.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>a"),
            Some(gtk::NamedAction::new("win.select-all-but-kept")),
        ));
        controller.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Delete"),
            Some(gtk::NamedAction::new("win.trash-selected")),
        ));
        self.add_controller(controller);
    }

    fn wire_signals(&self) {
        let imp = self.imp();
        let win = self.clone();
        imp.pause_btn.connect_clicked(move |_| win.toggle_pause());

        let win = self.clone();
        imp.review_btn
            .connect_clicked(move |_| win.show_results_page());

        let win = self.clone();
        imp.results_header_btn
            .connect_clicked(move |_| win.show_results_page());

        let win = self.clone();
        imp.trash_btn.connect_clicked(move |_| win.trash_selected());

        let win = self.clone();
        imp.hardlink_row
            .connect_activated(move |_| win.confirm_hard_links());

        let win = self.clone();
        imp.move_folder_row
            .connect_activated(move |_| win.pick_move_folder());

        let win = self.clone();
        imp.group_selection
            .connect_notify_local(Some("selected"), move |sel, _| {
                if win.imp().suppress_group_selection.get() {
                    return;
                }
                let idx = sel.selected();
                if idx != gtk::INVALID_LIST_POSITION {
                    win.select_group_index(idx as usize);
                }
            });

        let win = self.clone();
        imp.results_sort
            .connect_selected_notify(move |_| win.apply_group_sort());

        let win = self.clone();
        imp.exclude_entry.connect_activate(move |entry| {
            let text = entry.text();
            if !text.is_empty() {
                win.add_exclude(&text);
                entry.set_text("");
            }
        });

        let win = self.clone();
        imp.similar_radio.connect_toggled(move |btn| {
            win.imp().setup_similarity_box.set_visible(btn.is_active());
            if btn.is_active() {
                win.imp().session.borrow_mut().mode = ScanMode::Similar;
                win.persist_last_session();
            }
        });
        let win = self.clone();
        imp.identical_radio.connect_toggled(move |btn| {
            if btn.is_active() {
                win.imp().session.borrow_mut().mode = ScanMode::Identical;
                win.imp().setup_similarity_box.set_visible(false);
                win.persist_last_session();
            }
        });

        let win = self.clone();
        imp.setup_similarity_scale
            .connect_value_changed(move |scale| {
                let tier = crate::similar_scan::tier_from_scale(scale.value());
                win.imp().setup_similarity_label.set_text(tier.label());
                win.imp().session.borrow_mut().similar_threshold = tier.radius();
                win.persist_last_session();
            });
        let win = self.clone();
        imp.min_size_spin
            .connect_value_changed(move |_| win.persist_last_session());
        let win = self.clone();
        imp.hidden_switch
            .connect_active_notify(move |_| win.persist_last_session());
        let win = self.clone();
        imp.cross_fs_switch
            .connect_active_notify(move |_| win.persist_last_session());

        let win = self.clone();
        imp.similar_scale.connect_value_changed(move |scale| {
            let tier = crate::similar_scan::tier_from_scale(scale.value());
            win.imp().similar_tier_label.set_text(tier.label());
            win.on_similar_threshold_changed(tier.radius());
        });

        let win = self.clone();
        imp.similar_group_list.connect_row_selected(move |_, row| {
            if let Some(row) = row {
                win.select_similar_group(row.index() as usize);
            }
        });

        let win = self.clone();
        imp.similar_trash_btn
            .connect_clicked(move |_| win.trash_similar_selected());

        let win = self.clone();
        imp.similar_move_folder_row
            .connect_activated(move |_| win.pick_move_folder());

        let win = self.clone();
        imp.similar_compare_btn
            .connect_clicked(move |_| win.open_similar_compare());

        // EXPERIMENT: compare diff
        let win = self.clone();
        imp.compare_diff_toggle.connect_toggled(move |_| {
            win.imp().compare_diff_cache.borrow_mut().take();
            win.imp().compare_area.queue_draw();
        });

        let win = self.clone();
        imp.compare_left_trash.connect_toggled(move |btn| {
            win.on_compare_trash_toggled(true, btn.is_active());
        });
        let win = self.clone();
        imp.compare_right_trash.connect_toggled(move |btn| {
            win.on_compare_trash_toggled(false, btn.is_active());
        });

        let win = self.clone();
        imp.compare_area.set_draw_func(move |_area, cr, w, h| {
            win.paint_compare(cr, w, h);
        });

        let drag = gtk::GestureDrag::new();
        drag.set_button(1);
        let win = self.clone();
        drag.connect_drag_begin(move |_, x, _y| {
            win.begin_compare_drag(x);
        });
        let win = self.clone();
        drag.connect_drag_update(move |g, _, _| {
            win.update_compare_drag(g);
        });
        let win = self.clone();
        drag.connect_drag_end(move |_, _, _| {
            win.set_compare_diff_held(false);
        });
        // Press hides the outline immediately. Drag keeps its own threshold for pan and wipe.
        drag.set_exclusive(false);
        let press = gtk::GestureClick::new();
        press.set_button(1);
        press.set_exclusive(false);
        press.group_with(&drag);
        let win = self.clone();
        press.connect_pressed(move |_, _, _, _| {
            win.set_compare_diff_held(true);
        });
        let win = self.clone();
        press.connect_released(move |_, _, _, _| {
            win.set_compare_diff_held(false);
        });
        let win = self.clone();
        press.connect_unpaired_release(move |_, _, _, _, _| {
            win.set_compare_diff_held(false);
        });
        let win = self.clone();
        press.connect_cancel(move |_, _| {
            win.set_compare_diff_held(false);
        });
        imp.compare_overlay.add_controller(drag);
        imp.compare_overlay.add_controller(press);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let win = self.clone();
        scroll.connect_scroll(move |controller, _dx, dy| {
            win.zoom_compare_by_scroll(controller, dy);
            glib::Propagation::Stop
        });
        imp.compare_overlay.add_controller(scroll);

        let keys = gtk::EventControllerKey::new();
        let win = self.clone();
        keys.connect_key_pressed(move |_, key, _, _| win.pan_compare_key(key));
        imp.compare_overlay.add_controller(keys);

        let win = self.clone();
        imp.compare_overlay.connect_realize(move |_| {
            win.layout_compare_handle();
        });
        let win = self.clone();
        imp.compare_overlay
            .connect_notify_local(Some("width"), move |_, _| {
                win.layout_compare_handle();
                win.clamp_compare_view();
            });

        // Any pop off Compare (back button, gesture, etc.) must refresh Trash ticks on the grid.
        let win = self.clone();
        imp.nav.connect_popped(move |_, page| {
            if page.tag().as_deref() == Some("similar-compare") {
                win.refresh_similar_grid();
            }
        });
    }

    fn leave_similar_compare(&self) {
        let _ = self.imp().nav.pop();
        // Popped handler also refreshes; call explicitly so the grid is current immediately.
        self.refresh_similar_grid();
    }

    fn toast(&self, title: &str) {
        self.imp().toast_overlay.add_toast(adw::Toast::new(title));
    }

    fn open_disks(&self) {
        let win = self.clone();
        let toast: crate::catalog_ui::Toast = std::rc::Rc::new(move |msg| win.toast(msg));
        let win = self.clone();
        let find: crate::catalog_ui::FindDuplicates =
            std::rc::Rc::new(move |folders| win.open_setup_with_folders(folders));
        crate::catalog_ui::push_disks_page(&self.imp().nav, self.upcast_ref(), toast, find);
    }

    /// Duplicate finder setup (identical files) with exactly these folders to scan.
    fn open_setup_with_folders(&self, folders: Vec<PathBuf>) {
        {
            let mut session = self.imp().session.borrow_mut();
            session.roots.clear();
            for f in folders {
                session.add_root(f, FolderRole::Normal);
            }
        }
        let threshold = self.imp().session.borrow().similar_threshold;
        self.apply_mode_to_setup_widgets(ScanMode::Identical, threshold);
        self.open_setup();
        self.persist_last_session();
    }

    fn toast_undo(&self, title: &str) {
        let toast = adw::Toast::new(title);
        toast.set_button_label(Some("Undo"));
        toast.set_action_name(Some("win.undo-trash"));
        toast.set_timeout(10);
        self.imp().toast_overlay.add_toast(toast);
    }

    fn build_welcome_page(&self) -> adw::NavigationPage {
        let imp = self.imp();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let disks_btn = gtk::Button::with_label("Disks");
        disks_btn.set_tooltip_text(Some(
            "Catalog your disks, check their health and find where copies live",
        ));
        let win = self.clone();
        disks_btn.connect_clicked(move |_| win.open_disks());
        header.pack_start(&disks_btn);
        let menu = gio::Menu::new();
        menu.append(Some("Preferences"), Some("win.preferences"));
        let menu_btn = gtk::MenuButton::new();
        menu_btn.set_icon_name("open-menu-symbolic");
        menu_btn.set_menu_model(Some(&menu));
        menu_btn.set_primary(true);
        menu_btn.set_tooltip_text(Some("Main menu"));
        menu_btn.update_property(&[gtk::accessible::Property::Label("Main menu")]);
        header.pack_end(&menu_btn);
        toolbar.add_top_bar(&header);

        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(640);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 18);
        col.set_margin_top(28);
        col.set_margin_bottom(36);
        col.set_margin_start(24);
        col.set_margin_end(24);

        let hero = gtk::Box::new(gtk::Orientation::Vertical, 10);
        hero.set_halign(gtk::Align::Center);
        let mark = gtk::Image::from_icon_name("io.github.sk_palani.Winnow");
        mark.set_pixel_size(96);
        mark.set_accessible_role(gtk::AccessibleRole::Presentation);
        let title = gtk::Label::new(Some("Find Duplicate Files"));
        title.add_css_class("title-1");
        title.set_wrap(true);
        title.set_justify(gtk::Justification::Center);
        let blurb = gtk::Label::new(Some(
            "Add the folders you want to check. Identical copies are grouped so you can choose. \
             Removed files go to the Trash, and you can put them back.",
        ));
        blurb.add_css_class("dim-label");
        blurb.set_wrap(true);
        blurb.set_justify(gtk::Justification::Center);
        blurb.set_max_width_chars(48);
        imp.continue_btn.add_css_class("pill");
        imp.continue_btn.set_halign(gtk::Align::Center);
        imp.continue_btn.set_margin_top(8);
        imp.continue_btn
            .set_tooltip_text(Some("Open the last folders and scan settings"));
        let win = self.clone();
        imp.continue_btn.connect_clicked(move |_| win.open_setup());
        imp.continue_hint.add_css_class("dim-label");
        imp.continue_hint.set_halign(gtk::Align::Center);
        imp.continue_hint.set_justify(gtk::Justification::Center);
        imp.continue_hint.set_wrap(true);
        imp.continue_hint.set_max_width_chars(48);

        imp.add_folders_btn.add_css_class("pill");
        imp.add_folders_btn.add_css_class("suggested-action");
        imp.add_folders_btn.set_halign(gtk::Align::Center);
        imp.add_folders_btn.set_margin_top(8);
        let win = self.clone();
        imp.add_folders_btn.connect_clicked(move |_| {
            win.open_setup();
            // Same label as the setup header action — open the picker immediately.
            win.pick_folders();
        });
        hero.append(&mark);
        hero.append(&title);
        hero.append(&blurb);
        hero.append(&imp.continue_btn);
        hero.append(&imp.continue_hint);
        hero.append(&imp.add_folders_btn);

        let saved_label = gtk::Label::new(Some("Saved Sessions"));
        saved_label.add_css_class("heading");
        saved_label.set_halign(gtk::Align::Start);
        saved_label.set_margin_top(12);
        let saved_hint = gtk::Label::new(Some(
            "Open a setup you reuse — folders, roles and exclude patterns.",
        ));
        saved_hint.add_css_class("dim-label");
        saved_hint.set_halign(gtk::Align::Start);
        saved_hint.set_wrap(true);
        imp.saved_list.add_css_class("boxed-list");
        imp.saved_list.set_selection_mode(gtk::SelectionMode::None);

        let recent_label = gtk::Label::new(Some("Recent Scans"));
        recent_label.add_css_class("heading");
        recent_label.set_halign(gtk::Align::Start);
        recent_label.set_margin_top(8);
        let recent_hint = gtk::Label::new(Some("Restore puts files back from the Trash."));
        recent_hint.add_css_class("dim-label");
        recent_hint.set_halign(gtk::Align::Start);
        recent_hint.set_wrap(true);

        imp.recent_list.add_css_class("boxed-list");
        imp.recent_list.set_selection_mode(gtk::SelectionMode::None);

        col.append(&hero);
        col.append(&saved_label);
        col.append(&saved_hint);
        col.append(&imp.saved_list);
        col.append(&recent_label);
        col.append(&recent_hint);
        col.append(&imp.recent_list);
        clamp.set_hexpand(true);
        clamp.set_child(Some(&col));

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&clamp));
        toolbar.set_content(Some(&scroll));

        adw::NavigationPage::builder()
            .child(&toolbar)
            .title("Winnow")
            .tag("welcome")
            .build()
    }

    fn build_setup_page(&self) -> adw::NavigationPage {
        let imp = self.imp();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let save_session = gtk::Button::with_label("Save Session…");
        save_session.add_css_class("flat");
        save_session.set_tooltip_text(Some(
            "Save folders, roles, excludes, Find mode and similarity",
        ));
        let win = self.clone();
        save_session.connect_clicked(move |_| win.prompt_save_session());
        header.pack_start(&save_session);

        // Primary action lives in the header so toasts cannot cover it.
        let start = gtk::Button::with_label("Start Scan");
        start.add_css_class("suggested-action");
        start.add_css_class("pill");
        let win = self.clone();
        start.connect_clicked(move |_| win.start_scan());
        header.pack_end(&start);
        toolbar.add_top_bar(&header);

        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(720);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 18);
        col.set_margin_top(18);
        col.set_margin_bottom(24);
        col.set_margin_start(18);
        col.set_margin_end(18);

        let folders_header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let fl = gtk::Label::new(Some("Folders"));
        fl.add_css_class("heading");
        fl.set_hexpand(true);
        fl.set_halign(gtk::Align::Start);
        let add_btn = gtk::Button::with_label("Add Folders…");
        let win = self.clone();
        add_btn.connect_clicked(move |_| win.pick_folders());
        folders_header.append(&fl);
        folders_header.append(&add_btn);

        imp.folder_list.add_css_class("boxed-list");
        imp.folder_list.set_selection_mode(gtk::SelectionMode::None);

        let ex_label = gtk::Label::new(Some("Exclude"));
        ex_label.add_css_class("heading");
        ex_label.set_halign(gtk::Align::Start);
        imp.exclude_chips
            .set_selection_mode(gtk::SelectionMode::None);
        imp.exclude_chips.set_homogeneous(false);
        imp.exclude_chips.set_max_children_per_line(20);
        imp.exclude_chips.set_column_spacing(6);
        imp.exclude_chips.set_row_spacing(6);
        self.rebuild_exclude_chips();
        imp.exclude_entry
            .set_placeholder_text(Some("Add pattern and press Enter"));
        imp.excludes_status.add_css_class("dim-label");
        imp.excludes_status.set_halign(gtk::Align::Start);
        imp.excludes_status.set_wrap(true);
        imp.excludes_status.set_text("No exclude patterns yet");

        let mode_label = gtk::Label::new(Some("Find"));
        mode_label.add_css_class("heading");
        mode_label.set_halign(gtk::Align::Start);

        let identical_row = adw::ActionRow::new();
        identical_row.set_title("Identical files");
        identical_row.set_subtitle("Same contents, byte for byte");
        identical_row.set_activatable(true);
        identical_row.add_prefix(&imp.identical_radio);
        let win = self.clone();
        identical_row.connect_activated(move |_| {
            win.imp().identical_radio.set_active(true);
        });

        let similar_row = adw::ActionRow::new();
        similar_row.set_title("Similar images");
        similar_row.set_subtitle("Looks alike — resized, recompressed, cropped");
        similar_row.set_activatable(true);
        similar_row.add_prefix(&imp.similar_radio);
        let win = self.clone();
        similar_row.connect_activated(move |_| {
            win.imp().similar_radio.set_active(true);
        });

        let mode_list = gtk::ListBox::new();
        mode_list.add_css_class("boxed-list");
        mode_list.append(&identical_row);
        mode_list.append(&similar_row);

        let sim_heading = gtk::Label::new(Some("Similarity"));
        sim_heading.add_css_class("heading");
        sim_heading.set_halign(gtk::Align::Start);
        imp.setup_similarity_label.set_halign(gtk::Align::Start);
        imp.setup_similarity_box.append(&sim_heading);
        imp.setup_similarity_box.append(&imp.setup_similarity_scale);
        imp.setup_similarity_box.append(&imp.setup_similarity_label);
        imp.setup_similarity_box.set_visible(false);

        let adv = adw::PreferencesGroup::new();
        adv.set_title("This scan");
        let min_row = adw::ActionRow::new();
        min_row.set_title("Minimum file size (bytes)");
        min_row.add_suffix(&imp.min_size_spin);
        adv.add(&min_row);
        adv.add(&imp.hidden_switch);
        adv.add(&imp.cross_fs_switch);

        col.append(&folders_header);
        col.append(&imp.folder_list);
        col.append(&ex_label);
        col.append(&imp.exclude_chips);
        col.append(&imp.exclude_entry);
        col.append(&imp.excludes_status);
        col.append(&mode_label);
        col.append(&mode_list);
        col.append(&imp.setup_similarity_box);
        col.append(&adv);
        clamp.set_child(Some(&col));

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&clamp));
        toolbar.set_content(Some(&scroll));

        adw::NavigationPage::builder()
            .child(&toolbar)
            .title("New Scan")
            .tag("setup")
            .build()
    }

    fn build_scanning_page(&self) -> adw::NavigationPage {
        let imp = self.imp();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        header.pack_start(&imp.results_header_btn);
        // Screen 3: Pause and Cancel live in the header, not under the progress body.
        header.pack_end(&imp.cancel_btn);
        header.pack_end(&imp.pause_btn);
        let win = self.clone();
        imp.cancel_btn.connect_clicked(move |_| win.cancel_scan());
        toolbar.add_top_bar(&header);

        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(560);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 18);
        col.set_margin_top(28);
        col.set_margin_bottom(36);
        col.set_margin_start(24);
        col.set_margin_end(24);
        col.set_halign(gtk::Align::Fill);
        col.set_valign(gtk::Align::Center);

        // Progress ring with percent in the middle (3-scanning.svg).
        let ring_box = gtk::Overlay::new();
        ring_box.set_halign(gtk::Align::Center);
        ring_box.set_size_request(180, 180);
        imp.scan_ring.set_content_width(180);
        imp.scan_ring.set_content_height(180);
        imp.scan_ring.set_hexpand(false);
        imp.scan_ring.set_vexpand(false);
        let win = self.clone();
        imp.scan_ring.set_draw_func(move |_, cr, w, h| {
            let accent = adw::StyleManager::default().accent_color_rgba();
            crate::scan_progress::paint_ring(cr, w, h, win.imp().scan_fraction.get(), Some(accent));
        });
        ring_box.set_child(Some(&imp.scan_ring));
        ring_box.add_overlay(&imp.scan_percent);

        imp.scan_status.add_css_class("title-2");
        imp.scan_status.set_halign(gtk::Align::Center);
        imp.scan_status.set_wrap(true);
        imp.scan_status.set_justify(gtk::Justification::Center);
        imp.scan_file.add_css_class("dim-label");
        imp.scan_file.set_halign(gtk::Align::Center);
        // The whole path, wrapped when it is long.
        imp.scan_file.set_wrap(true);
        imp.scan_file.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        imp.scan_file.set_justify(gtk::Justification::Center);
        // A fixed three-line slot, so paths of different lengths never move the
        // widgets below. Longer paths lose their middle (see `set_scan_path`).
        imp.scan_file.set_lines(3);
        imp.scan_file.set_ellipsize(gtk::pango::EllipsizeMode::End);
        imp.scan_file.set_valign(gtk::Align::Start);
        let line_height = imp.scan_file.create_pango_layout(Some("Ag")).pixel_size().1;
        imp.scan_file.set_height_request(line_height * 3 + 4);
        imp.scan_file_bar.set_show_text(true);
        imp.scan_file_bar.set_visible(false);

        // Named stages card.
        imp.scan_steps_list.add_css_class("boxed-list");
        imp.scan_steps_list
            .set_selection_mode(gtk::SelectionMode::None);
        let titles = [
            Stage::FindingFiles.title(),
            Stage::ComparingSizes.title(),
            Stage::CheckingContents.title(),
            Stage::GroupingResults.title(),
        ];
        let mut icons = Vec::with_capacity(4);
        let mut details = Vec::with_capacity(4);
        for title in titles {
            let (row, icon, detail) = crate::scan_progress::make_step_row(title);
            imp.scan_steps_list.append(&row);
            icons.push(icon);
            details.push(detail);
        }
        *imp.scan_step_icons.borrow_mut() = icons;
        *imp.scan_step_details.borrow_mut() = details;

        // Live stats: duplicates · groups · reclaimable.
        let stats = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        stats.set_homogeneous(true);
        for (value, caption) in [
            (&imp.scan_stat_dupes, "duplicates found"),
            (&imp.scan_stat_groups, "groups"),
            (&imp.scan_stat_reclaim, "can be freed"),
        ] {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
            card.add_css_class("card");
            value.set_margin_top(16);
            value.add_css_class("title-1");
            value.set_halign(gtk::Align::Center);
            let cap = gtk::Label::new(Some(caption));
            cap.add_css_class("dim-label");
            cap.set_halign(gtk::Align::Center);
            cap.set_margin_bottom(16);
            card.append(value);
            card.append(&cap);
            stats.append(&card);
        }

        imp.review_btn.set_halign(gtk::Align::Center);

        let note = gtk::Label::new(Some(
            "Feel free to switch apps — you’ll get a notification when the scan finishes.",
        ));
        note.add_css_class("dim-label");
        note.set_wrap(true);
        note.set_justify(gtk::Justification::Center);
        note.set_halign(gtk::Align::Center);
        // DECISION: desktop notification lands with M4; the note matches screen 3 now.

        let win = self.clone();
        imp.scan_warning_btn
            .connect_clicked(move |_| win.show_scan_warnings());

        col.append(&ring_box);
        col.append(&imp.scan_status);
        col.append(&imp.scan_subtitle);
        col.append(&imp.scan_file);
        col.append(&imp.scan_file_bar);
        col.append(&imp.scan_steps_list);
        col.append(&stats);
        col.append(&imp.review_btn);
        col.append(&note);
        col.append(&imp.scan_warning_btn);

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_child(Some(&clamp));
        clamp.set_child(Some(&col));
        toolbar.set_content(Some(&scroll));

        adw::NavigationPage::builder()
            .child(&toolbar)
            .title("Scanning…")
            .tag("scanning")
            .build()
    }

    fn build_results_page(&self) -> adw::NavigationPage {
        let imp = self.imp();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let home = gtk::Button::from_icon_name("go-home-symbolic");
        home.set_tooltip_text(Some("Home"));
        let win = self.clone();
        home.connect_clicked(move |_| {
            win.imp().nav.pop_to_tag("welcome");
            win.refresh_saved_sessions();
            win.refresh_recent();
        });
        header.pack_end(&home);
        toolbar.add_top_bar(&header);

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_wide_handle(true);

        let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
        side.set_size_request(280, -1);
        side.set_margin_top(8);
        side.set_margin_bottom(8);
        side.set_margin_start(8);
        side.set_margin_end(8);
        imp.results_status.add_css_class("heading");
        imp.results_status.set_halign(gtk::Align::Start);
        imp.results_status.set_xalign(0.0);
        imp.results_status.set_wrap(true);
        imp.results_status.set_margin_start(6);
        imp.results_status.set_margin_end(6);
        imp.results_status.set_margin_top(6);
        imp.results_sort.set_halign(gtk::Align::Start);
        imp.results_sort.set_margin_start(6);
        imp.results_sort.set_tooltip_text(Some("Sort groups"));
        // Virtualised ListView — only visible rows get widgets (SPEC §4; 10k+ groups).
        imp.group_view.set_single_click_activate(false);
        imp.group_view.add_css_class("navigation-sidebar");
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.set_margin_top(6);
            row.set_margin_bottom(6);
            row.set_margin_start(8);
            row.set_margin_end(8);
            let image = gtk::Image::new();
            image.set_icon_size(gtk::IconSize::Large);
            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text.set_hexpand(true);
            let title = gtk::Label::new(None);
            title.set_halign(gtk::Align::Start);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.add_css_class("heading");
            let subtitle = gtk::Label::new(None);
            subtitle.set_halign(gtk::Align::Start);
            subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
            subtitle.add_css_class("dim-label");
            subtitle.add_css_class("caption");
            text.append(&title);
            text.append(&subtitle);
            row.append(&image);
            row.append(&text);
            list_item.set_child(Some(&row));
        });
        factory.connect_bind(|_, item| {
            let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(group_item) = list_item.item().and_downcast::<GroupItem>() else {
                return;
            };
            let Some(row) = list_item.child().and_downcast::<gtk::Box>() else {
                return;
            };
            let Some(image) = row.first_child().and_downcast::<gtk::Image>() else {
                return;
            };
            let Some(text) = image.next_sibling().and_downcast::<gtk::Box>() else {
                return;
            };
            let Some(title) = text.first_child().and_downcast::<gtk::Label>() else {
                return;
            };
            let Some(subtitle) = title.next_sibling().and_downcast::<gtk::Label>() else {
                return;
            };
            title.set_text(&group_item.title());
            subtitle.set_text(&group_item.subtitle());
            let path = PathBuf::from(group_item.icon_path());
            image.set_from_gicon(&icon_for_path_guess(&path));
            let title_binding = group_item
                .bind_property("title", &title, "label")
                .sync_create()
                .build();
            let subtitle_binding = group_item
                .bind_property("subtitle", &subtitle, "label")
                .sync_create()
                .build();
            // SAFETY: bindings are dropped on unbind; ListItem is the owner key.
            unsafe {
                list_item.set_data(
                    "winnow-bindings",
                    Box::new((title_binding, subtitle_binding)),
                );
            }
        });
        factory.connect_unbind(|_, item| {
            let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            unsafe {
                let _: Option<Box<(glib::Binding, glib::Binding)>> =
                    list_item.steal_data("winnow-bindings");
            }
        });
        imp.group_view.set_factory(Some(&factory));
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&imp.group_view));

        // Cross-group actions sit under the group list (same pattern as Similar).
        let select_across = gtk::Button::with_label("Select across groups");
        select_across.add_css_class("flat");
        select_across.set_tooltip_text(Some(
            "In every group, keep one copy and select the rest for Trash (Ctrl+A)",
        ));
        select_across.set_action_name(Some("win.select-all-but-kept"));
        let clear_across = gtk::Button::with_label("Clear all");
        clear_across.add_css_class("flat");
        clear_across.set_tooltip_text(Some("Clear selection in every group"));
        let win = self.clone();
        clear_across.connect_clicked(move |_| win.clear_all_selections());
        // Let the label shrink instead of pushing the sidebar wider than its pane.
        if let Some(label) = select_across.child().and_downcast::<gtk::Label>() {
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
        select_across.set_hexpand(true);
        let across_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        across_row.append(&select_across);
        across_row.append(&clear_across);

        side.append(&imp.results_status);
        side.append(&imp.results_sort);
        side.append(&scroll);
        side.append(&across_row);

        let detail = gtk::Box::new(gtk::Orientation::Vertical, 12);
        imp.detail_title.add_css_class("title-3");
        imp.detail_title.set_halign(gtk::Align::Start);
        imp.detail_list.add_css_class("boxed-list");
        let dscroll = gtk::ScrolledWindow::new();
        dscroll.set_vexpand(true);
        dscroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        dscroll.set_child(Some(&imp.detail_list));

        let select_group = gtk::Button::with_label("Select others in group");
        select_group.add_css_class("flat");
        select_group.set_tooltip_text(Some(
            "In this group only: keep one copy and select the rest for Trash",
        ));
        let win = self.clone();
        select_group.connect_clicked(move |_| win.select_current_group_others());
        let clear_group = gtk::Button::with_label("Clear group");
        clear_group.add_css_class("flat");
        clear_group.set_tooltip_text(Some("Clear selection in this group only"));
        let win = self.clone();
        clear_group.connect_clicked(move |_| win.clear_current_group_selection());
        let preview = gtk::Button::with_label("Preview");
        preview.add_css_class("flat");
        preview.set_tooltip_text(Some("Preview the focused file (Space or double-click)"));
        let win = self.clone();
        preview.connect_clicked(move |_| win.preview_focused());
        let btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        btn_row.append(&select_group);
        btn_row.append(&clear_group);
        btn_row.append(&preview);

        let opts = adw::PreferencesGroup::new();
        opts.set_title("Instead of Moving to Trash");
        opts.add(&imp.hardlink_row);
        opts.add(&imp.move_folder_row);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        imp.action_summary.set_hexpand(true);
        imp.action_summary.set_halign(gtk::Align::Start);
        bar.append(&imp.action_summary);
        bar.append(&imp.trash_btn);

        detail.append(&imp.detail_title);
        detail.append(&btn_row);
        detail.append(&dscroll);
        detail.append(&opts);
        detail.append(&bar);

        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("object-select-symbolic"));
        empty.set_title("All cleaned up");
        empty.set_description(Some(
            "No duplicate groups left. Undo from the toast if that was a mistake, go home, or run a new scan.",
        ));
        let empty_actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        empty_actions.set_halign(gtk::Align::Center);
        let home_empty = gtk::Button::with_label("Home");
        home_empty.add_css_class("pill");
        home_empty.add_css_class("suggested-action");
        let win = self.clone();
        home_empty.connect_clicked(move |_| {
            win.imp().nav.pop_to_tag("welcome");
            win.refresh_saved_sessions();
            win.refresh_recent();
        });
        let new_scan_empty = gtk::Button::with_label("New Scan");
        new_scan_empty.add_css_class("pill");
        let win = self.clone();
        new_scan_empty.connect_clicked(move |_| {
            win.open_setup();
        });
        empty_actions.append(&home_empty);
        empty_actions.append(&new_scan_empty);
        empty.set_child(Some(&empty_actions));

        imp.results_detail_stack.set_vexpand(true);
        imp.results_detail_stack.set_hexpand(true);
        imp.results_detail_stack
            .set_transition_type(gtk::StackTransitionType::Crossfade);
        imp.results_detail_stack.add_named(&detail, Some("active"));
        imp.results_detail_stack.add_named(&empty, Some("empty"));
        imp.results_detail_stack.set_visible_child_name("active");

        let end = gtk::Box::new(gtk::Orientation::Vertical, 0);
        end.set_margin_top(12);
        end.set_margin_bottom(12);
        end.set_margin_start(12);
        end.set_margin_end(12);
        end.append(&imp.results_detail_stack);

        paned.set_start_child(Some(&side));
        paned.set_end_child(Some(&end));
        paned.set_position(320);
        toolbar.set_content(Some(&paned));

        adw::NavigationPage::builder()
            .child(&toolbar)
            .title("Results")
            .tag("results")
            .build()
    }

    fn build_similar_results_page(&self) -> adw::NavigationPage {
        let imp = self.imp();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let home = gtk::Button::from_icon_name("go-home-symbolic");
        home.set_tooltip_text(Some("Home"));
        let win = self.clone();
        home.connect_clicked(move |_| {
            win.imp().nav.pop_to_tag("welcome");
            win.refresh_saved_sessions();
            win.refresh_recent();
        });
        header.pack_end(&home);
        toolbar.add_top_bar(&header);

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_wide_handle(true);

        let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
        side.set_size_request(280, -1);
        side.set_margin_top(8);
        side.set_margin_bottom(8);
        side.set_margin_start(8);
        side.set_margin_end(8);
        imp.similar_status.add_css_class("heading");
        imp.similar_status.set_halign(gtk::Align::Start);
        imp.similar_status.set_xalign(0.0);
        imp.similar_status.set_wrap(true);
        imp.similar_status.set_margin_start(6);
        imp.similar_status.set_margin_end(6);
        imp.similar_status.set_margin_top(6);
        imp.similar_group_list
            .set_selection_mode(gtk::SelectionMode::Single);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&imp.similar_group_list));

        // Cross-group actions sit under the group list (not the header ⋮).
        let select_across = gtk::Button::with_label("Select across groups");
        select_across.add_css_class("flat");
        select_across.set_tooltip_text(Some(
            "In every group, keep one photo and tick the rest for Trash",
        ));
        select_across.set_action_name(Some("win.select-all-similar-groups"));
        let clear_across = gtk::Button::with_label("Clear all");
        clear_across.add_css_class("flat");
        clear_across.set_tooltip_text(Some("Clear Trash ticks in every group"));
        clear_across.set_action_name(Some("win.clear-all-similar-selections"));
        // Let the label shrink instead of pushing the sidebar wider than its pane.
        if let Some(label) = select_across.child().and_downcast::<gtk::Label>() {
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
        select_across.set_hexpand(true);
        let across_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        across_row.append(&select_across);
        across_row.append(&clear_across);

        side.append(&imp.similar_status);
        side.append(&scroll);
        side.append(&across_row);

        let detail = gtk::Box::new(gtk::Orientation::Vertical, 10);
        imp.similar_detail_title.add_css_class("title-3");
        imp.similar_detail_title.set_halign(gtk::Align::Start);

        let slider_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let sim_lab = gtk::Label::new(Some("Similarity"));
        sim_lab.add_css_class("heading");
        slider_row.append(&sim_lab);
        slider_row.append(&imp.similar_scale);
        slider_row.append(&imp.similar_tier_label);
        let hint = gtk::Label::new(Some("Groups update instantly"));
        hint.add_css_class("dim-label");
        hint.set_halign(gtk::Align::End);
        hint.set_hexpand(true);

        let note = gtk::Label::new(Some(
            "Keep is a radio (best quality by default — choose Keep on another photo to change). Click up to two photos to Compare; double-click to Preview. Tick for Trash.",
        ));
        note.add_css_class("dim-label");
        note.set_wrap(true);
        note.set_halign(gtk::Align::Start);

        let select_group = gtk::Button::with_label("Select others in group");
        select_group.set_tooltip_text(Some(
            "In this group only: tick every photo except Kept for Trash",
        ));
        let win = self.clone();
        select_group.connect_clicked(move |_| win.select_similar_group_others());
        let clear_group = gtk::Button::with_label("Clear group");
        clear_group.set_tooltip_text(Some("Clear Trash ticks in this group only"));
        let win = self.clone();
        clear_group.connect_clicked(move |_| win.clear_similar_group_selection());
        let btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        btn_row.add_css_class("winnow-action-bar");
        btn_row.append(&select_group);
        btn_row.append(&clear_group);
        btn_row.append(&imp.similar_compare_btn);

        let dscroll = gtk::ScrolledWindow::new();
        dscroll.set_vexpand(true);
        dscroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        dscroll.set_child(Some(&imp.similar_flow));

        let opts = adw::PreferencesGroup::new();
        opts.set_title("Instead of Moving to Trash");
        opts.add(&imp.similar_move_folder_row);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        imp.similar_action_summary.set_hexpand(true);
        imp.similar_action_summary.set_halign(gtk::Align::Start);
        bar.append(&imp.similar_action_summary);
        bar.append(&imp.similar_trash_btn);

        detail.append(&imp.similar_detail_title);
        detail.append(&note);
        detail.append(&btn_row);
        detail.append(&dscroll);
        detail.append(&opts);
        detail.append(&bar);

        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("object-select-symbolic"));
        empty.set_title("All cleaned up");
        empty.set_description(Some(
            "No similar photo groups left. Undo from the toast if that was a mistake, loosen Similarity above to find more, go home, or run a new scan.",
        ));
        let empty_actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        empty_actions.set_halign(gtk::Align::Center);
        let home_empty = gtk::Button::with_label("Home");
        home_empty.add_css_class("pill");
        home_empty.add_css_class("suggested-action");
        let win = self.clone();
        home_empty.connect_clicked(move |_| {
            win.imp().nav.pop_to_tag("welcome");
            win.refresh_saved_sessions();
            win.refresh_recent();
        });
        let new_scan_empty = gtk::Button::with_label("New Scan");
        new_scan_empty.add_css_class("pill");
        let win = self.clone();
        new_scan_empty.connect_clicked(move |_| {
            win.open_setup();
        });
        empty_actions.append(&home_empty);
        empty_actions.append(&new_scan_empty);
        empty.set_child(Some(&empty_actions));

        imp.similar_detail_stack.set_vexpand(true);
        imp.similar_detail_stack.set_hexpand(true);
        imp.similar_detail_stack
            .set_transition_type(gtk::StackTransitionType::Crossfade);
        imp.similar_detail_stack.add_named(&detail, Some("active"));
        imp.similar_detail_stack.add_named(&empty, Some("empty"));
        imp.similar_detail_stack.set_visible_child_name("active");

        // Slider stays above the stack so it remains usable when groups are empty.
        let end = gtk::Box::new(gtk::Orientation::Vertical, 10);
        end.set_margin_top(12);
        end.set_margin_bottom(12);
        end.set_margin_start(12);
        end.set_margin_end(12);
        end.append(&slider_row);
        end.append(&hint);
        end.append(&imp.similar_detail_stack);

        paned.set_start_child(Some(&side));
        paned.set_end_child(Some(&end));
        paned.set_position(320);
        toolbar.set_content(Some(&paned));

        adw::NavigationPage::builder()
            .child(&toolbar)
            .title("Similar Images")
            .tag("similar-results")
            .build()
    }

    fn build_similar_compare_page(&self) -> adw::NavigationPage {
        let imp = self.imp();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.set_tooltip_text(Some("Back to group"));
        back.set_label("Group");
        let win = self.clone();
        back.connect_clicked(move |_| {
            win.leave_similar_compare();
        });
        header.pack_start(&back);
        toolbar.add_top_bar(&header);

        let col = gtk::Box::new(gtk::Orientation::Vertical, 10);
        col.set_margin_top(8);
        col.set_margin_bottom(12);
        col.set_margin_start(12);
        col.set_margin_end(12);

        // Overlay wipe: kept + selected share one canvas; drag the bar (SPEC 5-compare).
        imp.compare_overlay.set_child(Some(&imp.compare_area));
        imp.compare_overlay.add_overlay(&imp.compare_handle);

        // Filename prominent; full path + size under it (tooltip keeps the full path).
        let labels = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let left_id = build_compare_identity(
            &imp.compare_left_name,
            &imp.compare_left_path,
            &imp.compare_left_dims,
            gtk::Align::Start,
        );
        let right_id = build_compare_identity(
            &imp.compare_right_name,
            &imp.compare_right_path,
            &imp.compare_right_dims,
            gtk::Align::End,
        );
        labels.append(&left_id);
        labels.append(&right_id);

        let win = self.clone();
        let left_click = gtk::GestureClick::new();
        left_click.set_button(1);
        left_click.connect_pressed(move |_, n_press, _, _| {
            if n_press == 1 {
                win.preview_compare_side(true);
            }
        });
        left_id.add_controller(left_click);
        let win = self.clone();
        let right_click = gtk::GestureClick::new();
        right_click.set_button(1);
        right_click.connect_pressed(move |_, n_press, _, _| {
            if n_press == 1 {
                win.preview_compare_side(false);
            }
        });
        right_id.add_controller(right_click);

        let trash_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        imp.compare_left_trash.set_halign(gtk::Align::Start);
        imp.compare_left_trash.set_hexpand(true);
        imp.compare_right_trash.set_halign(gtk::Align::End);
        imp.compare_right_trash.set_hexpand(true);
        trash_row.append(&imp.compare_left_trash);
        trash_row.append(&imp.compare_right_trash);

        let hint = gtk::Label::new(Some(
            "Scroll to zoom. At 100%, drag or press the arrow keys to pan across the photo. Drag the bar to wipe — at Fit, drag anywhere to wipe. Outline differences draws a line around changes. Press and hold the photo to hide that line. Click a filename to Preview.",
        ));
        hint.add_css_class("dim-label");
        hint.set_halign(gtk::Align::Start);
        hint.set_wrap(true);

        col.append(&imp.compare_overlay);
        col.append(&self.build_compare_zoom_row());
        col.append(&labels);
        col.append(&trash_row);
        col.append(&hint);
        toolbar.set_content(Some(&col));

        adw::NavigationPage::builder()
            .child(&toolbar)
            .title("Compare")
            .tag("similar-compare")
            .build()
    }

    fn refresh_saved_sessions(&self) {
        let imp = self.imp();
        while let Some(row) = imp.saved_list.row_at_index(0) {
            imp.saved_list.remove(&row);
        }
        let sessions = imp.session.borrow().sessions.list().unwrap_or_default();
        if sessions.is_empty() {
            let row = adw::ActionRow::new();
            row.set_title("No saved sessions yet");
            row.set_subtitle("On New Scan, use Save Session… to keep folders and excludes");
            imp.saved_list.append(&row);
            return;
        }
        for saved in sessions {
            let row = adw::ActionRow::new();
            row.set_title(&saved.name);
            row.set_subtitle(&saved.summary_line());
            let open = gtk::Button::with_label("Open");
            open.set_valign(gtk::Align::Center);
            open.add_css_class("suggested-action");
            open.add_css_class("pill");
            let win = self.clone();
            let id = saved.id.clone();
            open.connect_clicked(move |_| win.open_saved_session(&id));
            row.add_suffix(&open);
            let delete = gtk::Button::from_icon_name("user-trash-symbolic");
            delete.set_valign(gtk::Align::Center);
            delete.add_css_class("flat");
            delete.set_tooltip_text(Some("Delete saved session"));
            let win = self.clone();
            let id = saved.id.clone();
            delete.connect_clicked(move |_| win.delete_saved_session(&id));
            row.add_suffix(&delete);
            imp.saved_list.append(&row);
        }
    }

    fn open_saved_session(&self, id: &str) {
        let imp = self.imp();
        let Ok(saved) = imp.session.borrow().sessions.load(id) else {
            self.toast("Could not open that session");
            return;
        };
        {
            let mut session = imp.session.borrow_mut();
            session.apply_saved(&saved);
            for root in &mut session.roots {
                root.path = crate::paths::prefer_host_path(&root.path);
            }
        }
        *imp.exclude_patterns.borrow_mut() = saved.config.excludes.clone();
        imp.min_size_spin.set_value(saved.config.min_size as f64);
        imp.hidden_switch.set_active(saved.config.include_hidden);
        imp.cross_fs_switch
            .set_active(saved.config.cross_filesystems);
        self.apply_mode_to_setup_widgets(saved.mode, saved.similar_threshold);
        self.refresh_excludes_status();
        self.refresh_folder_list();
        self.show_setup_page();
        self.persist_last_session();
        // No toast — it covered Start Scan at the bottom of the page.
    }

    /// Setup stays in the page stack below Results, so pushing it again does nothing:
    /// go back to it when it is already there.
    fn show_setup_page(&self) {
        let nav = &self.imp().nav;
        // `find_page` only knows registered pages, so look at the real stack.
        let stack = nav.navigation_stack();
        let in_stack = (0..stack.n_items()).any(|i| {
            stack
                .item(i)
                .and_downcast::<adw::NavigationPage>()
                .is_some_and(|p| p.tag().as_deref() == Some("setup"))
        });
        if in_stack {
            if nav.visible_page_tag().as_deref() != Some("setup") {
                nav.pop_to_tag("setup");
            }
            return;
        }
        nav.push_by_tag("setup");
    }

    /// Setup keeps the folders and options already loaded (last run, or a saved session).
    fn open_setup(&self) {
        self.show_setup_page();
        self.refresh_folder_list();
        self.refresh_excludes_status();
    }

    fn restore_last_session(&self) {
        let imp = self.imp();
        let loaded = match imp.session.borrow().last.load() {
            Ok(session) => session,
            Err(err) => {
                tracing::warn!("could not read last session: {err}");
                None
            }
        };
        let Some(last) = loaded else {
            return;
        };
        imp.restoring_last.set(true);
        {
            let mut session = imp.session.borrow_mut();
            session.apply_last(&last);
            for root in &mut session.roots {
                root.path = crate::paths::prefer_host_path(&root.path);
            }
        }
        let (min_size, hidden, cross, mode, threshold, excludes) = {
            let session = imp.session.borrow();
            (
                session.min_size,
                session.include_hidden,
                session.cross_filesystems,
                session.mode,
                session.similar_threshold,
                session.excludes.clone(),
            )
        };
        *imp.exclude_patterns.borrow_mut() = excludes;
        imp.min_size_spin.set_value(min_size as f64);
        imp.hidden_switch.set_active(hidden);
        imp.cross_fs_switch.set_active(cross);
        self.apply_mode_to_setup_widgets(mode, threshold);
        imp.restoring_last.set(false);
    }

    fn sync_setup_into_session(&self) {
        let imp = self.imp();
        let mut session = imp.session.borrow_mut();
        session.min_size = imp.min_size_spin.value() as u64;
        session.include_hidden = imp.hidden_switch.is_active();
        session.cross_filesystems = imp.cross_fs_switch.is_active();
        session.similar_threshold =
            crate::similar_scan::tier_from_scale(imp.setup_similarity_scale.value()).radius();
        session.mode = if imp.similar_radio.is_active() {
            ScanMode::Similar
        } else {
            ScanMode::Identical
        };
        session.excludes = imp.exclude_patterns.borrow().clone();
    }

    fn persist_last_session(&self) {
        if self.imp().restoring_last.get() {
            return;
        }
        self.sync_setup_into_session();
        let snapshot = self.imp().session.borrow().last_snapshot();
        if let Err(err) = self.imp().session.borrow().last.save(&snapshot) {
            tracing::warn!("could not save last session: {err}");
        }
    }

    fn refresh_continue(&self) {
        let imp = self.imp();
        let (label, has_folders) = {
            let session = imp.session.borrow();
            if session.roots.is_empty() {
                (String::new(), false)
            } else {
                let mode = match session.mode {
                    ScanMode::Identical => "Identical files".to_string(),
                    ScanMode::Similar => SimilarityTier::from_radius(session.similar_threshold)
                        .label()
                        .to_string(),
                };
                (format!("{} · {mode}", session.roots_label()), true)
            }
        };
        imp.continue_btn.set_visible(has_folders);
        imp.continue_hint.set_visible(has_folders);
        imp.continue_hint.set_text(&label);
        if has_folders {
            imp.continue_btn.add_css_class("suggested-action");
            imp.add_folders_btn.remove_css_class("suggested-action");
        } else {
            imp.continue_btn.remove_css_class("suggested-action");
            imp.add_folders_btn.add_css_class("suggested-action");
        }
    }

    fn apply_mode_to_setup_widgets(&self, mode: ScanMode, similar_threshold: u32) {
        let imp = self.imp();
        let similar = mode == ScanMode::Similar;
        // Avoid fighting toggled handlers: set radios then sync labels/visibility.
        if similar {
            imp.similar_radio.set_active(true);
        } else {
            imp.identical_radio.set_active(true);
        }
        imp.setup_similarity_box.set_visible(similar);
        let tier = SimilarityTier::from_radius(similar_threshold);
        imp.setup_similarity_scale
            .set_value(crate::similar_scan::scale_from_tier(tier));
        imp.setup_similarity_label.set_text(tier.label());
        imp.similar_scale
            .set_value(crate::similar_scan::scale_from_tier(tier));
        imp.similar_tier_label.set_text(tier.label());
        imp.session.borrow_mut().mode = mode;
        imp.session.borrow_mut().similar_threshold = similar_threshold;
    }

    fn delete_saved_session(&self, id: &str) {
        let imp = self.imp();
        match imp.session.borrow().sessions.delete(id) {
            Ok(()) => {
                let mut session = imp.session.borrow_mut();
                if session.active_saved_id.as_deref() == Some(id) {
                    session.active_saved_id = None;
                    session.active_saved_name = None;
                }
                drop(session);
                self.refresh_saved_sessions();
                self.toast("Saved session deleted");
            }
            Err(e) => self.toast(&e.to_string()),
        }
    }

    fn prompt_save_session(&self) {
        let imp = self.imp();
        if imp.session.borrow().roots.is_empty() {
            self.toast("Add at least one folder before saving");
            return;
        }
        // Sync widgets into session before snapshotting.
        {
            let mut session = imp.session.borrow_mut();
            session.min_size = imp.min_size_spin.value() as u64;
            session.include_hidden = imp.hidden_switch.is_active();
            session.cross_filesystems = imp.cross_fs_switch.is_active();
            // Always persist the slider value so reopening Similar restores it.
            let tier = crate::similar_scan::tier_from_scale(imp.setup_similarity_scale.value());
            session.similar_threshold = tier.radius();
            if imp.similar_radio.is_active() {
                session.mode = ScanMode::Similar;
            } else {
                session.mode = ScanMode::Identical;
            }
        }
        // One borrow only — nested borrow() panics and aborts inside GObject signals.
        let default_name = {
            let session = imp.session.borrow();
            session
                .active_saved_name
                .clone()
                .unwrap_or_else(|| session.roots_label())
        };

        let entry = gtk::Entry::new();
        entry.set_text(&default_name);
        entry.set_placeholder_text(Some("Session name"));
        entry.set_hexpand(true);

        let dialog = adw::AlertDialog::new(
            Some("Save Session"),
            Some("Stores folders, roles, excludes, Find mode and similarity for this scan."),
        );
        dialog.set_extra_child(Some(&entry));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("save", "Save");
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let win = self.clone();
        dialog.connect_response(None, move |_, response| {
            if response != "save" {
                return;
            }
            let name = entry.text();
            win.save_session_named(name.as_str());
        });
        dialog.present(Some(self));
    }

    fn save_session_named(&self, name: &str) {
        let imp = self.imp();
        let draft = {
            let session = imp.session.borrow();
            session.build_saved_session(name)
        };
        let result = {
            let session = imp.session.borrow();
            session.sessions.save(draft)
        };
        match result {
            Ok(saved) => {
                {
                    let mut session = imp.session.borrow_mut();
                    session.active_saved_id = Some(saved.id.clone());
                    session.active_saved_name = Some(saved.name.clone());
                }
                self.refresh_saved_sessions();
                self.persist_last_session();
                self.toast(&format!("Saved “{}”", saved.name));
            }
            Err(e) => self.toast(&e.to_string()),
        }
    }

    /// One chip per suggestion (a toggle: click to add, click again to remove) and one
    /// per custom pattern (with a ✕ to remove it).
    fn rebuild_exclude_chips(&self) {
        const SUGGESTED: [&str; 6] = [
            ".cache",
            "Trash",
            "*.part",
            "__pycache__",
            "node_modules",
            ".git",
        ];
        let imp = self.imp();
        while let Some(child) = imp.exclude_chips.child_at_index(0) {
            imp.exclude_chips.remove(&child);
        }
        let active = imp.session.borrow().excludes.clone();
        let chip = |pattern: &str, custom: bool| {
            let on = active.iter().any(|p| p == pattern);
            let button = gtk::Button::new();
            button.add_css_class("pill");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&gtk::Label::new(Some(pattern)));
            if custom {
                row.append(&gtk::Image::from_icon_name("window-close-symbolic"));
                button.set_tooltip_text(Some("Stop excluding this pattern"));
            } else if on {
                row.append(&gtk::Image::from_icon_name("object-select-symbolic"));
                button.set_tooltip_text(Some("Excluded: click to stop excluding"));
            } else {
                button.set_tooltip_text(Some("Click to exclude"));
            }
            button.set_child(Some(&row));
            let win = self.clone();
            let pattern = pattern.to_string();
            button.connect_clicked(move |_| {
                if on {
                    win.remove_exclude(&pattern);
                } else {
                    win.add_exclude(&pattern);
                }
            });
            button
        };
        for pattern in SUGGESTED {
            imp.exclude_chips.append(&chip(pattern, false));
        }
        for pattern in active.iter().filter(|p| !SUGGESTED.contains(&p.as_str())) {
            imp.exclude_chips.append(&chip(pattern, true));
        }
    }

    fn remove_exclude(&self, pattern: &str) {
        let imp = self.imp();
        imp.exclude_patterns.borrow_mut().retain(|p| p != pattern);
        imp.session.borrow_mut().excludes.retain(|p| p != pattern);
        self.refresh_excludes_status();
        self.persist_last_session();
        self.toast(&format!("No longer excluding {pattern}"));
    }

    fn refresh_excludes_status(&self) {
        self.rebuild_exclude_chips();
        let excludes = self.imp().session.borrow().excludes.clone();
        let label = if excludes.is_empty() {
            "No exclude patterns yet".into()
        } else {
            format!("Active: {}", excludes.join(", "))
        };
        self.imp().excludes_status.set_text(&label);
    }

    fn refresh_recent(&self) {
        let imp = self.imp();
        while let Some(row) = imp.recent_list.row_at_index(0) {
            imp.recent_list.remove(&row);
        }
        let recent: Vec<_> = imp
            .session
            .borrow()
            .journal
            .list_recent(24)
            .unwrap_or_default()
            .into_iter()
            .filter(|b| {
                b.trashed_bytes() > 0
                    || !b.actions.is_empty()
                    || b.summary
                        .as_ref()
                        .is_some_and(|s| s.files_seen > 0 || s.groups > 0)
            })
            .take(8)
            .collect();
        if recent.is_empty() {
            let row = adw::ActionRow::new();
            row.set_title("No recent scans yet");
            row.set_subtitle("Finished scans with results show up here");
            imp.recent_list.append(&row);
            return;
        }
        for batch in recent {
            let row = adw::ActionRow::new();
            row.set_title(&batch.label);
            let mode = match batch.mode {
                ScanMode::Identical => "Identical files",
                ScanMode::Similar => "Similar images",
            };
            let trashed = batch.trashed_bytes();
            row.set_subtitle(&if trashed > 0 {
                format!("{mode} · {} moved to Trash", format_bytes(trashed))
            } else {
                mode.to_string()
            });
            let details = gtk::Button::with_label("Details");
            details.set_valign(gtk::Align::Center);
            details.add_css_class("flat");
            let win = self.clone();
            let id = batch.id.clone();
            details.connect_clicked(move |_| win.open_journal(&id));
            row.add_suffix(&details);
            if trashed > 0 {
                let restore = gtk::Button::with_label("Restore");
                restore.set_valign(gtk::Align::Center);
                restore.add_css_class("flat");
                let win = self.clone();
                let id = batch.id.clone();
                restore.connect_clicked(move |_| win.restore_journal(&id));
                row.add_suffix(&restore);
            }
            imp.recent_list.append(&row);
        }
    }

    fn open_journal(&self, id: &str) {
        let Ok(batch) = self.imp().session.borrow().journal.load(id) else {
            self.toast("Could not open that scan");
            return;
        };
        // DECISION: M2 shows journal summary only; reopening full groups needs cache (M4).
        self.toast(&format!(
            "Scan “{}” · {} actions recorded",
            batch.label,
            batch.actions.len()
        ));
    }

    fn restore_journal(&self, id: &str) {
        let Ok(batch) = self.imp().session.borrow().journal.load(id) else {
            self.toast("Could not open that scan");
            return;
        };
        let fake = TrashBatch {
            items: batch
                .actions
                .iter()
                .filter(|a| a.kind == ActionKind::Trash)
                .map(|a| trash::TrashedItem {
                    original: a.original_path.clone().unwrap_or_else(|| a.path.clone()),
                    size: a.size,
                    trash_file: None,
                })
                .collect(),
        };
        if fake.is_empty() {
            self.toast("Nothing to restore");
            return;
        }
        match trash::undo_trash(&fake) {
            Ok(n) => self.toast(&format!(
                "Restored {n} file{}",
                if n == 1 { "" } else { "s" }
            )),
            Err(e) => self.toast(&e.message),
        }
    }

    fn refresh_folder_list(&self) {
        let imp = self.imp();
        // Portal fuse paths → host paths (xattr) so the list and scan stay readable.
        {
            let mut session = imp.session.borrow_mut();
            for root in &mut session.roots {
                root.path = crate::paths::prefer_host_path(&root.path);
            }
        }
        while let Some(row) = imp.folder_list.row_at_index(0) {
            imp.folder_list.remove(&row);
        }
        let roots = imp.session.borrow().roots.clone();
        if roots.is_empty() {
            let row = adw::ActionRow::new();
            row.set_title("No folders yet");
            row.set_subtitle("Add folders to scan");
            imp.folder_list.append(&row);
            return;
        }
        for (idx, root) in roots.iter().enumerate() {
            let row = adw::ActionRow::new();
            let full = root.path.display().to_string();
            let title = root
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| full.clone());
            row.set_title(&title);
            if title != full {
                row.set_subtitle(&full);
            }
            let combo = gtk::DropDown::from_strings(&["Keep", "Normal", "Clean up"]);
            combo.set_selected(match root.role {
                FolderRole::Keep => 0,
                FolderRole::Normal => 1,
                FolderRole::CleanUp => 2,
            });
            combo.set_valign(gtk::Align::Center);
            let win = self.clone();
            combo.connect_selected_notify(move |dd| {
                let role = match dd.selected() {
                    0 => FolderRole::Keep,
                    2 => FolderRole::CleanUp,
                    _ => FolderRole::Normal,
                };
                if let Some(r) = win.imp().session.borrow_mut().roots.get_mut(idx) {
                    r.role = role;
                }
                win.persist_last_session();
            });
            row.add_suffix(&combo);
            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.set_valign(gtk::Align::Center);
            remove.add_css_class("flat");
            remove.set_tooltip_text(Some("Remove folder"));
            let win = self.clone();
            remove.connect_clicked(move |_| {
                let mut session = win.imp().session.borrow_mut();
                if idx < session.roots.len() {
                    session.roots.remove(idx);
                }
                drop(session);
                win.refresh_folder_list();
                win.persist_last_session();
            });
            row.add_suffix(&remove);
            imp.folder_list.append(&row);
        }
    }

    fn add_exclude(&self, pattern: &str) {
        let mut patterns = self.imp().exclude_patterns.borrow_mut();
        if !patterns.iter().any(|p| p == pattern) {
            patterns.push(pattern.to_string());
            self.imp()
                .session
                .borrow_mut()
                .excludes
                .push(pattern.to_string());
            drop(patterns);
            self.refresh_excludes_status();
            self.persist_last_session();
            self.toast(&format!("Excluding {pattern}"));
        }
    }

    fn pick_folders(&self) {
        let dialog = gtk::FileDialog::builder()
            .title("Add Folders")
            .modal(true)
            .build();
        // Prefer the home folder as the initial location when available.
        if let Some(home) = std::env::var_os("HOME") {
            dialog.set_initial_folder(Some(&gio::File::for_path(home)));
        }
        let win = self.clone();
        dialog.select_multiple_folders(Some(self), gio::Cancellable::NONE, move |result| {
            let list = match result {
                Ok(list) => list,
                Err(err) => {
                    if err.matches(gio::IOErrorEnum::Cancelled) {
                        return;
                    }
                    win.toast(&format!("Could not open folder picker: {err}"));
                    return;
                }
            };
            let mut added = 0usize;
            let mut skipped_dup = 0usize;
            let mut selected = 0usize;
            {
                let mut session = win.imp().session.borrow_mut();
                for i in 0..list.n_items() {
                    if let Some(obj) = list.item(i) {
                        if let Ok(file) = obj.downcast::<gio::File>() {
                            let path = file.path().or_else(|| {
                                file.uri().strip_prefix("file://").map(|u| {
                                    PathBuf::from(
                                        glib::Uri::unescape_string(u, None)
                                            .unwrap_or_else(|| u.into()),
                                    )
                                })
                            });
                            if let Some(path) = path {
                                selected += 1;
                                // Resolve Flatpak document-portal paths to host
                                // paths when Documents.Info is available. Do not
                                // guess by basename — that collapses every
                                // "Downloads" onto ~/Downloads.
                                let host = crate::paths::prefer_host_path(&path);
                                let before = session.roots.len();
                                session.add_root(host, FolderRole::Normal);
                                if session.roots.len() > before {
                                    added += 1;
                                } else {
                                    skipped_dup += 1;
                                }
                            }
                        }
                    }
                }
            }
            win.refresh_folder_list();
            if added > 0 {
                win.persist_last_session();
            }
            if added == 0 {
                if skipped_dup > 0 {
                    win.toast("Those folders are already in this scan");
                } else if selected == 0 {
                    win.toast("No folders were added");
                }
            } else if skipped_dup > 0 {
                win.toast(&format!(
                    "Added {added}; {skipped_dup} already in this scan"
                ));
            }
        });
    }

    fn start_scan(&self) {
        let imp = self.imp();
        let mut session = imp.session.borrow_mut();
        if session.roots.is_empty() {
            drop(session);
            self.toast("Add at least one folder");
            return;
        }
        session.min_size = imp.min_size_spin.value() as u64;
        session.include_hidden = imp.hidden_switch.is_active();
        session.cross_filesystems = imp.cross_fs_switch.is_active();
        let tier = crate::similar_scan::tier_from_scale(imp.setup_similarity_scale.value());
        session.similar_threshold = tier.radius();
        if imp.similar_radio.is_active() {
            session.mode = ScanMode::Similar;
        } else {
            session.mode = ScanMode::Identical;
        }
        let extra = imp.exclude_entry.text();
        if !extra.is_empty() {
            let pattern = extra.to_string();
            session.excludes.push(pattern.clone());
            imp.exclude_patterns.borrow_mut().push(pattern);
            imp.exclude_entry.set_text("");
        }
        session.groups.clear();
        session.similar_groups.clear();
        session.similar_images.clear();
        session.summary = None;
        session.selected_group = None;
        session.scanning = true;
        session.paused = false;
        session.stage = Some(Stage::FindingFiles);
        let label = session.roots_label();
        let mode = session.mode;
        session.active_journal = Some(JournalBatch::new(mode, session.roots.clone(), label));

        if mode == ScanMode::Similar {
            let roots: Vec<_> = session.roots.iter().map(|r| r.path.clone()).collect();
            let threshold = session.similar_threshold;
            drop(session);
            self.persist_last_session();
            self.begin_similar_scan(roots, threshold);
            return;
        }

        let config = ScanConfig {
            roots: session.roots.clone(),
            excludes: session.excludes.clone(),
            min_size: session.min_size,
            include_hidden: session.include_hidden,
            follow_symlinks: false,
            cross_filesystems: session.cross_filesystems,
        };
        let (handle, rx) = Scanner::start(config);
        session.handle = Some(handle);
        drop(session);
        self.persist_last_session();

        self.reset_scan_progress_ui(ScanMode::Identical);
        imp.pause_btn.set_sensitive(true);
        imp.pause_btn.set_label("Pause");
        imp.nav.push_by_tag("scanning");

        let win = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let done = matches!(ev, ScanEvent::Finished(_) | ScanEvent::Cancelled);
                win.handle_event(ev);
                if done {
                    break;
                }
            }
        });
    }

    fn begin_similar_scan(&self, roots: Vec<PathBuf>, threshold: u32) {
        let imp = self.imp();
        self.reset_scan_progress_ui(ScanMode::Similar);
        // DECISION: similar scan has no pause yet (M5 first slice).
        imp.pause_btn.set_sensitive(false);
        imp.nav.push_by_tag("scanning");

        let (tx, rx) = async_channel::unbounded();
        crate::similar_scan::start(roots, threshold, tx);
        let win = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let done = matches!(
                    ev,
                    crate::similar_scan::SimilarScanEvent::Finished { .. }
                        | crate::similar_scan::SimilarScanEvent::Failed(_)
                );
                win.handle_similar_event(ev);
                if done {
                    break;
                }
            }
        });
    }

    fn handle_similar_event(&self, event: crate::similar_scan::SimilarScanEvent) {
        let imp = self.imp();
        match event {
            crate::similar_scan::SimilarScanEvent::Progress { done, total, path } => {
                let frac = if total == 0 {
                    0.0
                } else {
                    (done as f64 / total as f64).clamp(0.0, 1.0)
                };
                // Similar: hashing is the middle third of the ring.
                self.set_scan_ring((1.0 + frac) / 3.0);
                imp.scan_status.set_text("Hashing images");
                imp.scan_subtitle.set_text(&format!(
                    "Step 2 of 3 · {} of {}",
                    crate::scan_progress::format_count(done),
                    crate::scan_progress::format_count(total)
                ));
                self.set_similar_step_state(1, done, total);
                let display = crate::paths::prefer_host_path(&path);
                self.set_scan_path(&display);
            }
            crate::similar_scan::SimilarScanEvent::Finished {
                groups,
                images,
                threshold,
            } => {
                let n = groups.len();
                let reclaim: u64 = groups.iter().map(|g| g.reclaimable_bytes).sum();
                {
                    let mut s = imp.session.borrow_mut();
                    s.similar_groups = groups;
                    s.similar_images = images;
                    s.similar_threshold = threshold;
                    s.scanning = false;
                    s.handle = None;
                    if let Some(mut batch) = s.active_journal.take() {
                        batch.summary = Some(winnow_core::ScanSummary {
                            files_seen: s.similar_images.len() as u64,
                            groups: n as u64,
                            duplicate_files: s
                                .similar_groups
                                .iter()
                                .map(|g| g.members.len() as u64)
                                .sum(),
                            reclaimable_bytes: reclaim,
                        });
                        if batch.summary.as_ref().is_some_and(|sum| sum.files_seen > 0) {
                            let _ = s.journal.save(&batch);
                        }
                        s.active_journal = Some(batch);
                    }
                }
                self.set_scan_ring(1.0);
                // Nothing left to review "so far": the scan is complete.
                imp.review_btn.set_sensitive(false);
                self.set_scan_path(std::path::Path::new(""));
                imp.scan_status.set_text("Done");
                imp.scan_subtitle.set_text("Step 3 of 3");
                self.set_similar_step_state(2, n as u64, n as u64);
                self.refresh_scan_stats();
                imp.pause_btn.set_sensitive(true);
                self.toast(&format!(
                    "{n} similar groups · {} reclaimable",
                    format_bytes(reclaim)
                ));
                self.show_results_page();
            }
            crate::similar_scan::SimilarScanEvent::Failed(msg) => {
                imp.session.borrow_mut().scanning = false;
                imp.pause_btn.set_sensitive(true);
                self.toast(&msg);
                imp.nav.pop_to_tag("setup");
            }
        }
    }

    fn handle_event(&self, event: ScanEvent) {
        let imp = self.imp();
        match event {
            ScanEvent::StageChanged {
                stage,
                index,
                total,
            } => {
                let prev = imp.session.borrow().stage;
                if matches!(prev, Some(Stage::FindingFiles)) {
                    imp.scan_files_found
                        .set(imp.session.borrow().progress_total);
                }
                if matches!(prev, Some(Stage::ComparingSizes)) {
                    imp.scan_candidates.set(imp.session.borrow().progress_total);
                }
                imp.session.borrow_mut().stage = Some(stage);
                imp.scan_file_bar.set_visible(false);
                imp.scan_status.set_text(stage.headline());
                imp.scan_subtitle
                    .set_text(&format!("Step {index} of {total}"));
                self.update_identical_steps(stage, None, None);
                let base = (stage.index().saturating_sub(1) as f64) / Stage::total() as f64;
                self.set_scan_ring(base);
            }
            ScanEvent::Progress {
                done,
                total,
                eta_secs,
                pass,
                passes,
                ..
            } => {
                {
                    let mut s = imp.session.borrow_mut();
                    s.progress_done = done;
                    s.progress_total = total;
                }
                let stage = imp.session.borrow().stage.unwrap_or(Stage::FindingFiles);
                let frac = if total == 0 {
                    0.0
                } else {
                    (done as f64 / total as f64).clamp(0.0, 1.0)
                };
                // A stage can run several passes (each counts from zero), so the ring
                // moves through them in turn instead of restarting.
                let passes = f64::from(passes.max(1));
                let within = (f64::from(pass.max(1) - 1) + frac) / passes;
                let base = (stage.index().saturating_sub(1) as f64) / Stage::total() as f64;
                self.set_scan_ring(base + within / Stage::total() as f64);
                let mut subtitle = format!("Step {} of {}", stage.index(), Stage::total());
                if let Some(eta) = crate::scan_progress::format_eta(eta_secs) {
                    subtitle.push_str(" · ");
                    subtitle.push_str(&eta);
                }
                imp.scan_subtitle.set_text(&subtitle);
                self.update_identical_steps(stage, Some(done), Some(total));
            }
            ScanEvent::CurrentFile { path } => {
                let display = crate::paths::prefer_host_path(&path);
                imp.scan_file_bar.set_visible(false);
                self.set_scan_path(&display);
                imp.session.borrow_mut().current_file = Some(display);
            }
            ScanEvent::Reading { path, done, total } => {
                // The whole-scan bar above counts files; this one is the big file
                // being read right now.
                let display = crate::paths::prefer_host_path(&path);
                self.set_scan_path(&display);
                imp.scan_file_bar
                    .set_fraction((done as f64 / total.max(1) as f64).clamp(0.0, 1.0));
                imp.scan_file_bar.set_text(Some(&format!(
                    "{} of {}",
                    crate::util::format_bytes(done),
                    crate::util::format_bytes(total)
                )));
                imp.scan_file_bar.set_visible(true);
            }
            ScanEvent::GroupsFound(mut batch) => {
                rewrite_group_paths(&mut batch);
                let mut s = imp.session.borrow_mut();
                s.groups.extend(batch);
                let n = s.groups.len();
                drop(s);
                self.refresh_scan_stats();
                if n > 0 {
                    imp.review_btn.set_sensitive(true);
                    imp.results_header_btn.set_sensitive(true);
                }
            }
            ScanEvent::Warning(warning) => {
                let (path, message) = match &warning {
                    winnow_core::ScanWarning::Unreadable { path, message } => {
                        (path.clone(), message.clone())
                    }
                    winnow_core::ScanWarning::Skipped { path, reason } => {
                        (path.clone(), reason.clone())
                    }
                };
                imp.scan_warnings
                    .borrow_mut()
                    .push((path.clone(), message.clone()));
                self.refresh_scan_warning_button();
                // Keep a light toast for the first few only — Details holds the full list.
                if imp.scan_warnings.borrow().len() <= 3 {
                    self.toast(&format!("{} — {message}", path.display()));
                }
            }
            ScanEvent::Finished(summary) => {
                {
                    let mut s = imp.session.borrow_mut();
                    rewrite_group_paths(&mut s.groups);
                    s.summary = Some(summary.clone());
                    s.scanning = false;
                    s.handle = None;
                    if let Some(mut batch) = s.active_journal.take() {
                        batch.summary = Some(summary.clone());
                        // DECISION: don't list scans that never read a file. Those were
                        // portal-path misses and crowded Recent Scans with empty rows.
                        if summary.files_seen > 0 || !batch.actions.is_empty() {
                            let _ = s.journal.save(&batch);
                        }
                        s.active_journal = Some(batch);
                    }
                }
                self.set_scan_ring(1.0);
                imp.scan_status.set_text("Done");
                imp.scan_subtitle.set_text(&format!(
                    "Step {} of {}",
                    Stage::total(),
                    Stage::total()
                ));
                self.update_identical_steps(Stage::GroupingResults, Some(1), Some(1));
                self.refresh_scan_stats();
                self.toast(&format!(
                    "{} groups · {} reclaimable · {} files",
                    summary.groups,
                    format_bytes(summary.reclaimable_bytes),
                    summary.files_seen
                ));
                self.show_results_page();
            }
            ScanEvent::Cancelled => {
                let mut s = imp.session.borrow_mut();
                s.scanning = false;
                s.handle = None;
                let has_groups = !s.groups.is_empty();
                drop(s);
                imp.scan_status.set_text("Cancelled");
                self.toast("Scan cancelled");
                if has_groups {
                    self.show_results_page();
                } else {
                    imp.nav.pop_to_tag("welcome");
                }
            }
        }
    }

    /// Shows the file being scanned in the fixed-size path slot: long paths keep
    /// their start (the disk) and end (the file name); the full path is the tooltip.
    fn set_scan_path(&self, path: &std::path::Path) {
        let label = &self.imp().scan_file;
        let full = path.display().to_string();
        label.set_text(&crate::util::shorten_middle(&full, 130));
        label.set_tooltip_text(if full.is_empty() { None } else { Some(&full) });
    }

    fn reset_scan_progress_ui(&self, mode: ScanMode) {
        let imp = self.imp();
        imp.scan_warnings.borrow_mut().clear();
        imp.scan_files_found.set(0);
        imp.scan_candidates.set(0);
        imp.scan_warning_btn.set_visible(false);
        imp.review_btn.set_sensitive(false);
        imp.results_header_btn.set_sensitive(false);
        self.set_scan_path(std::path::Path::new(""));
        imp.scan_stat_dupes.set_text("0");
        imp.scan_stat_groups.set_text("0");
        imp.scan_stat_reclaim.set_text("0 B");
        self.set_scan_ring(0.0);

        // Rebuild step rows for identical (4) or similar (3).
        while let Some(row) = imp.scan_steps_list.row_at_index(0) {
            imp.scan_steps_list.remove(&row);
        }
        let titles: &[&str] = match mode {
            ScanMode::Identical => &[
                Stage::FindingFiles.title(),
                Stage::ComparingSizes.title(),
                Stage::CheckingContents.title(),
                Stage::GroupingResults.title(),
            ],
            ScanMode::Similar => &["Finding images", "Hashing images", "Grouping results"],
        };
        let mut icons = Vec::with_capacity(titles.len());
        let mut details = Vec::with_capacity(titles.len());
        for title in titles {
            let (row, icon, detail) = crate::scan_progress::make_step_row(title);
            imp.scan_steps_list.append(&row);
            icons.push(icon);
            details.push(detail);
        }
        *imp.scan_step_icons.borrow_mut() = icons;
        *imp.scan_step_details.borrow_mut() = details;

        match mode {
            ScanMode::Identical => {
                imp.scan_status.set_text(Stage::FindingFiles.headline());
                imp.scan_subtitle.set_text("Step 1 of 4");
                self.update_identical_steps(Stage::FindingFiles, None, None);
            }
            ScanMode::Similar => {
                imp.scan_status.set_text("Finding images");
                imp.scan_subtitle.set_text("Step 1 of 3");
                self.set_similar_step_state(0, 0, 0);
            }
        }
    }

    fn set_scan_ring(&self, fraction: f64) {
        let imp = self.imp();
        let frac = fraction.clamp(0.0, 1.0);
        imp.scan_fraction.set(frac);
        imp.scan_percent
            .set_text(&format!("{:.0}%", (frac * 100.0).round()));
        imp.scan_ring.queue_draw();
    }

    fn update_identical_steps(&self, stage: Stage, done: Option<u64>, total: Option<u64>) {
        use crate::scan_progress::{set_step_kind, StepKind};
        let imp = self.imp();
        let icons = imp.scan_step_icons.borrow();
        let details = imp.scan_step_details.borrow();
        if icons.len() < 4 || details.len() < 4 {
            return;
        }
        let stages = [
            Stage::FindingFiles,
            Stage::ComparingSizes,
            Stage::CheckingContents,
            Stage::GroupingResults,
        ];
        for (i, s) in stages.iter().enumerate() {
            let kind = if s.index() < stage.index() {
                StepKind::Done
            } else if *s == stage {
                StepKind::Active
            } else {
                StepKind::Todo
            };
            set_step_kind(&icons[i], kind);
            let text = match (*s, kind, done, total) {
                (Stage::FindingFiles, StepKind::Done, _, _) => {
                    let n = imp.scan_files_found.get().max(total.unwrap_or(0));
                    crate::scan_progress::count_label(n, "file", "files")
                }
                (Stage::FindingFiles, StepKind::Active, Some(d), _) => {
                    crate::scan_progress::count_label(d, "file", "files")
                }
                (Stage::ComparingSizes, StepKind::Done, _, _) => {
                    let n = imp.scan_candidates.get().max(total.unwrap_or(0));
                    crate::scan_progress::count_label(n, "possible match", "possible matches")
                }
                (Stage::ComparingSizes, StepKind::Active, Some(d), Some(t)) => {
                    format!(
                        "{} of {}",
                        crate::scan_progress::format_count(d),
                        crate::scan_progress::format_count(t)
                    )
                }
                (Stage::CheckingContents, StepKind::Active, Some(d), Some(t)) => {
                    format!(
                        "{} of {}",
                        crate::scan_progress::format_count(d),
                        crate::scan_progress::format_count(t)
                    )
                }
                (Stage::CheckingContents, StepKind::Done, _, _) => "Matched".into(),
                (Stage::GroupingResults, StepKind::Active | StepKind::Done, _, _) => {
                    let n = imp.session.borrow().groups.len();
                    if n == 0 {
                        "Working…".into()
                    } else {
                        crate::scan_progress::count_label(n as u64, "group", "groups")
                    }
                }
                (_, StepKind::Todo, _, _) => "Waiting".into(),
                _ => String::new(),
            };
            details[i].set_text(&text);
            if kind == StepKind::Active {
                details[i].add_css_class("accent");
                details[i].remove_css_class("dim-label");
            } else {
                details[i].remove_css_class("accent");
                details[i].add_css_class("dim-label");
            }
        }
    }

    fn set_similar_step_state(&self, active: usize, done: u64, total: u64) {
        use crate::scan_progress::{set_step_kind, StepKind};
        let imp = self.imp();
        let icons = imp.scan_step_icons.borrow();
        let details = imp.scan_step_details.borrow();
        for i in 0..icons.len().min(details.len()) {
            let kind = if i < active {
                StepKind::Done
            } else if i == active {
                StepKind::Active
            } else {
                StepKind::Todo
            };
            set_step_kind(&icons[i], kind);
            let text = match (i, kind) {
                (0, StepKind::Done) => "Images found".into(),
                (0, StepKind::Active) => "Looking…".into(),
                (1, StepKind::Active) if total > 0 => format!(
                    "{} of {}",
                    crate::scan_progress::format_count(done),
                    crate::scan_progress::format_count(total)
                ),
                (1, StepKind::Done) => "Hashed".into(),
                (2, StepKind::Active | StepKind::Done) => {
                    let n = imp.session.borrow().similar_groups.len();
                    if n == 0 {
                        "Working…".into()
                    } else {
                        format!("{} groups", crate::scan_progress::format_count(n as u64))
                    }
                }
                (_, StepKind::Todo) => "Waiting".into(),
                _ => String::new(),
            };
            details[i].set_text(&text);
            if kind == StepKind::Active {
                details[i].add_css_class("accent");
                details[i].remove_css_class("dim-label");
            } else {
                details[i].remove_css_class("accent");
                details[i].add_css_class("dim-label");
            }
        }
    }

    fn refresh_scan_stats(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let (dupes, groups, reclaim) = match session.mode {
            ScanMode::Identical => {
                let groups = session.groups.len() as u64;
                let dupes: u64 = session
                    .groups
                    .iter()
                    .map(|g| g.files.len().saturating_sub(1) as u64)
                    .sum();
                let reclaim: u64 = session.groups.iter().map(|g| g.reclaimable_bytes).sum();
                (dupes, groups, reclaim)
            }
            ScanMode::Similar => {
                let groups = session.similar_groups.len() as u64;
                let dupes: u64 = session
                    .similar_groups
                    .iter()
                    .map(|g| g.members.len().saturating_sub(1) as u64)
                    .sum();
                let reclaim: u64 = session
                    .similar_groups
                    .iter()
                    .map(|g| g.reclaimable_bytes)
                    .sum();
                (dupes, groups, reclaim)
            }
        };
        drop(session);
        imp.scan_stat_dupes
            .set_text(&crate::scan_progress::format_count(dupes));
        imp.scan_stat_groups
            .set_text(&crate::scan_progress::format_count(groups));
        imp.scan_stat_reclaim.set_text(&format_bytes(reclaim));
    }

    fn refresh_scan_warning_button(&self) {
        let imp = self.imp();
        let n = imp.scan_warnings.borrow().len();
        if n == 0 {
            imp.scan_warning_btn.set_visible(false);
            return;
        }
        let label = if n == 1 {
            "1 file couldn’t be read · Details".to_string()
        } else {
            format!("{n} files couldn’t be read · Details")
        };
        imp.scan_warning_btn.set_label(&label);
        imp.scan_warning_btn.set_visible(true);
    }

    fn show_scan_warnings(&self) {
        let warnings = self.imp().scan_warnings.borrow().clone();
        if warnings.is_empty() {
            return;
        }
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        for (path, message) in &warnings {
            let row = adw::ActionRow::new();
            row.set_title(&shorten_path(path, 64));
            row.set_subtitle(message);
            list.append(&row);
        }
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_min_content_height(220);
        scroll.set_max_content_height(360);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&list));
        let dialog = adw::AlertDialog::new(
            Some("Left Out"),
            Some("These files could not be read and were left out of the results."),
        );
        dialog.set_extra_child(Some(&scroll));
        dialog.add_response("close", "Close");
        dialog.set_default_response(Some("close"));
        dialog.set_close_response("close");
        dialog.present(Some(self));
    }

    fn toggle_pause(&self) {
        let imp = self.imp();
        let mut s = imp.session.borrow_mut();
        let Some(handle) = s.handle.clone() else {
            return;
        };
        if s.paused {
            handle.resume();
            s.paused = false;
            imp.pause_btn.set_label("Pause");
        } else {
            handle.pause();
            s.paused = true;
            imp.pause_btn.set_label("Resume");
        }
    }

    fn cancel_scan(&self) {
        if let Some(handle) = self.imp().session.borrow().handle.clone() {
            handle.cancel();
        }
    }

    fn show_results_page(&self) {
        let mode = self.imp().session.borrow().mode;
        if mode == ScanMode::Similar {
            self.refresh_similar_results();
            self.imp().nav.push_by_tag("similar-results");
        } else {
            self.apply_group_sort();
            self.imp().nav.push_by_tag("results");
        }
    }

    fn current_group_sort(&self) -> GroupSort {
        GroupSort::from_index(self.imp().results_sort.selected())
    }

    fn apply_group_sort(&self) {
        let sort = self.current_group_sort();
        {
            let mut session = self.imp().session.borrow_mut();
            let selected_id = session
                .selected_group
                .and_then(|i| session.groups.get(i).map(|g| g.id));
            sort_groups(&mut session.groups, sort);
            session.selected_group =
                selected_id.and_then(|id| session.groups.iter().position(|g| g.id == id));
        }
        self.refresh_results();
    }

    fn refresh_results(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let n = session.groups.len();
        let reclaim = session
            .summary
            .as_ref()
            .map(|s| s.reclaimable_bytes)
            .unwrap_or_else(|| session.groups.iter().map(|g| g.reclaimable_bytes).sum());
        imp.results_status.set_text(&format!(
            "{n} groups · {} reclaimable",
            format_bytes(reclaim)
        ));

        // Build lightweight model items only — ListView creates widgets for visible rows.
        let items: Vec<GroupItem> = session
            .groups
            .iter()
            .enumerate()
            .map(|(i, group)| {
                let path = group.files.first().map(|m| m.file.path.as_path());
                let name = path
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Group {}", group.id.0));
                let nsel = group.files.iter().filter(|m| m.selected).count();
                let subtitle =
                    Self::group_sidebar_subtitle(group.files.len(), group.reclaimable_bytes, nsel);
                let icon_path = path.map(|p| p.display().to_string()).unwrap_or_default();
                GroupItem::new(i as u32, &name, &subtitle, &icon_path)
            })
            .collect();
        let select =
            session
                .selected_group
                .filter(|&i| i < n)
                .or(if n > 0 { Some(0) } else { None });
        drop(session);

        imp.suppress_group_selection.set(true);
        let n_old = imp.group_store.n_items();
        // One splice replaces the model; ListView only materialises visible rows.
        imp.group_store.splice(0, n_old, &items);
        imp.suppress_group_selection.set(false);

        if n == 0 {
            self.imp().session.borrow_mut().selected_group = None;
            imp.results_detail_stack.set_visible_child_name("empty");
            self.refresh_detail();
            return;
        }
        imp.results_detail_stack.set_visible_child_name("active");
        if let Some(i) = select {
            imp.suppress_group_selection.set(true);
            imp.group_selection.set_selected(i as u32);
            imp.suppress_group_selection.set(false);
            self.select_group_index(i);
        } else {
            self.imp().session.borrow_mut().selected_group = None;
            self.refresh_detail();
        }
    }

    fn group_sidebar_subtitle(copies: usize, reclaimable: u64, nsel: usize) -> String {
        let mut sub = format!("{copies} copies · {}", format_bytes(reclaimable));
        if nsel > 0 {
            sub.push_str(&format!(" · {nsel} selected"));
        }
        sub
    }

    /// Update one sidebar subtitle from session (checkbox toggles).
    fn sync_group_item_subtitle_at(&self, index: usize) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let Some(group) = session.groups.get(index) else {
            return;
        };
        let nsel = group.files.iter().filter(|m| m.selected).count();
        let subtitle =
            Self::group_sidebar_subtitle(group.files.len(), group.reclaimable_bytes, nsel);
        drop(session);
        if let Some(item) = imp
            .group_store
            .item(index as u32)
            .and_downcast::<GroupItem>()
        {
            item.set_subtitle(subtitle);
        }
    }

    /// Update all sidebar subtitles (Select across groups / Clear all).
    fn sync_group_item_subtitles(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let n = imp.group_store.n_items().min(session.groups.len() as u32);
        let subs: Vec<(u32, String)> = (0..n)
            .filter_map(|i| {
                let group = session.groups.get(i as usize)?;
                let nsel = group.files.iter().filter(|m| m.selected).count();
                Some((
                    i,
                    Self::group_sidebar_subtitle(group.files.len(), group.reclaimable_bytes, nsel),
                ))
            })
            .collect();
        drop(session);
        for (i, subtitle) in subs {
            if let Some(item) = imp.group_store.item(i).and_downcast::<GroupItem>() {
                item.set_subtitle(subtitle);
            }
        }
    }

    fn select_group_index(&self, index: usize) {
        self.imp().session.borrow_mut().selected_group = Some(index);
        self.refresh_detail();
    }

    fn refresh_detail(&self) {
        let imp = self.imp();
        imp.suppress_detail_toggles.set(true);
        while let Some(row) = imp.detail_list.row_at_index(0) {
            imp.detail_list.remove(&row);
        }
        let session = imp.session.borrow();
        let Some(idx) = session.selected_group else {
            imp.detail_title.set_text("Select a group");
            imp.action_summary.set_text("");
            imp.suppress_detail_toggles.set(false);
            return;
        };
        let Some(group) = session.groups.get(idx) else {
            imp.suppress_detail_toggles.set(false);
            return;
        };
        imp.detail_title
            .set_text(&format!("Group {} of {}", idx + 1, session.groups.len()));

        for member in &group.files {
            let row = adw::ActionRow::new();
            let display_path = crate::paths::prefer_host_path(&member.file.path);
            let name = display_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| display_path.display().to_string());
            row.set_title(&name);
            let role = match member.file.root_role {
                FolderRole::Keep => "Keep folder",
                FolderRole::Normal => "Normal",
                FolderRole::CleanUp => "Clean up",
            };
            let full_path = display_path.display().to_string();
            // The whole path, wrapped at its slashes when the row is narrow.
            row.set_subtitle_lines(0);
            row.set_subtitle(&format!(
                "{} · {} · {}",
                full_path,
                format_bytes(member.file.size),
                role
            ));
            // Per-row query-tooltip — set_tooltip_text on ActionRow can show the
            // wrong path when sibling rows share similar titles.
            row.set_has_tooltip(true);
            let tip_path = full_path.clone();
            row.connect_query_tooltip(move |_, _x, _y, _kbd, tooltip| {
                tooltip.set_text(Some(&tip_path));
                true
            });
            let check = gtk::CheckButton::new();
            check.set_active(member.selected);
            check.set_sensitive(member.file.root_role != FolderRole::Keep);
            check.set_valign(gtk::Align::Center);
            let win = self.clone();
            let path = member.file.path.clone();
            check.connect_toggled(move |btn| {
                win.toggle_member(&path, btn.is_active());
            });
            let image = gtk::Image::from_gicon(&icon_for_path(&display_path));
            image.set_icon_size(gtk::IconSize::Large);
            // Checkbox first, then type icon — matches HIG selection + content.
            row.add_prefix(&check);
            row.add_prefix(&image);

            let preview_btn = gtk::Button::from_icon_name("view-reveal-symbolic");
            preview_btn.set_valign(gtk::Align::Center);
            preview_btn.add_css_class("flat");
            preview_btn.set_tooltip_text(Some("Preview"));
            let win = self.clone();
            let preview_path = member.file.path.clone();
            preview_btn.connect_clicked(move |_| {
                crate::preview::show_preview(&win, &preview_path);
            });
            row.add_suffix(&preview_btn);

            let folder_btn = gtk::Button::from_icon_name("folder-symbolic");
            folder_btn.set_valign(gtk::Align::Center);
            folder_btn.add_css_class("flat");
            folder_btn.set_tooltip_text(Some("Open containing folder"));
            let win = self.clone();
            let folder_path = member.file.path.clone();
            folder_btn.connect_clicked(move |_| {
                crate::preview::open_containing_folder(&win, &folder_path);
            });
            row.add_suffix(&folder_btn);

            // Right-click: Preview / Open containing folder / Copy path.
            let menu = gio::Menu::new();
            menu.append(Some("Preview"), Some("row.preview"));
            menu.append(Some("Open containing folder"), Some("row.open-folder"));
            menu.append(Some("Copy path"), Some("row.copy-path"));
            let actions = gio::SimpleActionGroup::new();
            let win = self.clone();
            let p = member.file.path.clone();
            let act = gio::SimpleAction::new("preview", None);
            act.connect_activate(move |_, _| {
                crate::preview::show_preview(&win, &p);
            });
            actions.add_action(&act);
            let win = self.clone();
            let p = member.file.path.clone();
            let act = gio::SimpleAction::new("open-folder", None);
            act.connect_activate(move |_, _| {
                crate::preview::open_containing_folder(&win, &p);
            });
            actions.add_action(&act);
            let p = full_path.clone();
            let act = gio::SimpleAction::new("copy-path", None);
            act.connect_activate(move |_, _| {
                if let Some(display) = gtk::gdk::Display::default() {
                    display.clipboard().set_text(&p);
                }
            });
            actions.add_action(&act);
            row.insert_action_group("row", Some(&actions));

            let popover = gtk::PopoverMenu::from_model(Some(&menu));
            popover.set_parent(&row);
            let right = gtk::GestureClick::new();
            right.set_button(3);
            right.connect_pressed(move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                popover.set_pointing_to(Some(&rect));
                popover.popup();
            });
            row.add_controller(right);

            // DECISION: single-click activate fights checkboxes (easy mis-tap).
            // Preview via the button, Space, or double-click — like a file manager.
            row.set_activatable(false);
            let gesture = gtk::GestureClick::new();
            gesture.set_button(1);
            let win = self.clone();
            let preview_path = member.file.path.clone();
            gesture.connect_pressed(move |_, n_press, _, _| {
                if n_press == 2 {
                    crate::preview::show_preview(&win, &preview_path);
                }
            });
            row.add_controller(gesture);
            imp.detail_list.append(&row);
        }
        drop(session);
        imp.suppress_detail_toggles.set(false);
        self.refresh_hardlink_row();
        self.refresh_move_folder_row();
        self.update_selection_chrome();
    }

    fn update_selection_chrome(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let count = selected_count(&session.groups);
        let bytes = selected_reclaimable(&session.groups);
        let selected_group = session.selected_group;
        imp.action_summary.set_text(&format!(
            "{count} file{} selected · {} will be freed",
            if count == 1 { "" } else { "s" },
            format_bytes(bytes)
        ));
        imp.trash_btn.set_sensitive(count > 0);
        drop(session);
        if let Some(idx) = selected_group {
            self.sync_group_item_subtitle_at(idx);
        }
    }

    fn toggle_member(&self, path: &Path, selected: bool) {
        let imp = self.imp();
        if imp.suppress_detail_toggles.get() {
            return;
        }
        let mut session = imp.session.borrow_mut();
        // Find the group that owns this path — selections span groups.
        let Some(gidx) = session
            .groups
            .iter()
            .position(|g| g.files.iter().any(|m| m.file.path == path))
        else {
            return;
        };
        let Some(group) = session.groups.get_mut(gidx) else {
            return;
        };
        if let Err(e) = set_selected(group, path, selected) {
            drop(session);
            self.toast(&e.to_string());
            self.refresh_detail();
            return;
        }
        drop(session);
        // Do not rebuild the detail list — destroyed checkboxes used to fire
        // toggled(false) and wipe selections when changing groups.
        self.update_selection_chrome();
        self.refresh_hardlink_row();
        self.refresh_move_folder_row();
    }

    fn refresh_hardlink_row(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let Some(idx) = session.selected_group else {
            return;
        };
        let Some(group) = session.groups.get(idx) else {
            return;
        };
        let same_disk = same_disk_for_selection(group);
        let n_sel = group.files.iter().filter(|m| m.selected).count();
        if n_sel == 0 {
            imp.hardlink_row
                .set_subtitle("Select copies to replace with hard links");
            imp.hardlink_row.set_sensitive(false);
        } else if same_disk {
            imp.hardlink_row
                .set_subtitle("Keeps one file and links the rest on this disk");
            imp.hardlink_row.set_sensitive(true);
        } else {
            imp.hardlink_row
                .set_subtitle("Not available — selected copies are on different disks");
            imp.hardlink_row.set_sensitive(false);
        }
    }

    fn refresh_move_folder_row(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let n_sel: usize = session
            .groups
            .iter()
            .map(|g| g.files.iter().filter(|m| m.selected).count())
            .sum();
        if n_sel == 0 {
            imp.move_folder_row
                .set_subtitle("Select copies to relocate under another folder");
            imp.move_folder_row.set_sensitive(false);
        } else {
            imp.move_folder_row.set_subtitle(&format!(
                "Recreates each full path under the folder you choose ({n_sel} selected)"
            ));
            imp.move_folder_row.set_sensitive(true);
        }
    }

    fn select_all_groups(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            for group in &mut session.groups {
                select_all_but_survivor(group);
            }
        }
        self.sync_group_item_subtitles();
        self.refresh_detail();
    }

    fn clear_all_selections(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            for group in &mut session.groups {
                clear_selection(group);
            }
        }
        self.sync_group_item_subtitles();
        self.refresh_detail();
    }

    /// Keep one copy and select the rest in the **current** group only.
    fn select_current_group_others(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            let Some(idx) = session.selected_group else {
                return;
            };
            if let Some(group) = session.groups.get_mut(idx) {
                select_all_but_survivor(group);
            }
        }
        self.sync_group_item_subtitles();
        self.refresh_detail();
    }

    /// Clear selection in the **current** group only.
    fn clear_current_group_selection(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            let Some(idx) = session.selected_group else {
                return;
            };
            if let Some(group) = session.groups.get_mut(idx) {
                clear_selection(group);
            }
        }
        self.sync_group_item_subtitles();
        self.refresh_detail();
    }

    fn preview_focused(&self) {
        let session = self.imp().session.borrow();
        let Some(idx) = session.selected_group else {
            return;
        };
        let Some(group) = session.groups.get(idx) else {
            return;
        };
        let path = group
            .files
            .iter()
            .find(|m| m.selected)
            .or_else(|| group.files.first())
            .map(|m| m.file.path.clone());
        drop(session);
        if let Some(path) = path {
            crate::preview::show_preview(self, &path);
        }
    }

    fn trash_selected(&self) {
        let imp = self.imp();
        if !imp.trash_btn.is_sensitive() {
            return;
        }
        let session = imp.session.borrow();
        // (kept copy, copy to trash): cloned so the work can run off the main thread.
        let mut pairs: Vec<(winnow_core::FileEntry, winnow_core::FileEntry)> = Vec::new();
        for group in &session.groups {
            let Some(keep) = survivor(group) else {
                continue;
            };
            for member in group.files.iter().filter(|m| m.selected) {
                pairs.push((keep.file.clone(), member.file.clone()));
            }
        }
        drop(session);
        if pairs.is_empty() {
            self.toast("Nothing safe to trash (files may have changed)");
            return;
        }

        // Checking that each copy still matches reads both files in full, and the
        // trash itself can copy across disks: minutes for gigabytes. Do both off the
        // main thread and say what is going on on the button.
        enum Step {
            Checking(usize, usize),
            Moving(usize),
            Done(Vec<(PathBuf, u64)>, Result<TrashBatch, String>),
        }
        let (tx, rx) = async_channel::unbounded::<Step>();
        let total = pairs.len();
        gio::spawn_blocking(move || {
            let mut to_trash: Vec<(PathBuf, u64)> = Vec::new();
            for (i, (keep, member)) in pairs.iter().enumerate() {
                let _ = tx.send_blocking(Step::Checking(i + 1, total));
                if winnow_core::contents_still_match(keep, member) {
                    to_trash.push((member.path.clone(), member.size));
                }
            }
            let result = if to_trash.is_empty() {
                Err("Nothing safe to trash (files may have changed)".to_string())
            } else {
                let _ = tx.send_blocking(Step::Moving(to_trash.len()));
                trash::trash_paths(&to_trash).map_err(|e| e.message)
            };
            let _ = tx.send_blocking(Step::Done(to_trash, result));
        });
        imp.trash_btn.set_sensitive(false);
        let win = self.clone();
        glib::spawn_future_local(async move {
            let imp = win.imp();
            while let Ok(step) = rx.recv().await {
                match step {
                    Step::Checking(i, n) => {
                        imp.trash_btn.set_label(&format!("Checking {i} of {n}…"))
                    }
                    Step::Moving(n) => imp.trash_btn.set_label(&format!("Moving {n} to Trash…")),
                    Step::Done(to_trash, result) => {
                        imp.trash_btn.set_label("Move to Trash");
                        match result {
                            Ok(batch) => win.finish_trash(&to_trash, batch),
                            Err(msg) => {
                                win.toast(&msg);
                                win.refresh_results();
                            }
                        }
                        return;
                    }
                }
            }
            imp.trash_btn.set_label("Move to Trash");
        });
    }

    /// Update the results, journal and Undo after files were moved to the Trash.
    fn finish_trash(&self, to_trash: &[(PathBuf, u64)], batch: TrashBatch) {
        let imp = self.imp();
        let mut session = imp.session.borrow_mut();
        // Match both portal fuse paths and resolved host paths.
        let mut removed = std::collections::HashSet::new();
        for path in to_trash.iter().map(|(p, _)| p) {
            removed.insert(path.clone());
            removed.insert(crate::paths::prefer_host_path(path));
        }
        for item in &batch.items {
            removed.insert(item.original.clone());
        }
        let journal_actions: Vec<_> = batch
            .items
            .iter()
            .map(|item| JournalAction {
                kind: ActionKind::Trash,
                path: item.original.clone(),
                original_path: Some(item.original.clone()),
                keep_path: None,
                size: item.size,
            })
            .collect();
        let is_removed = |p: &std::path::Path| {
            removed.contains(p) || removed.contains(&crate::paths::prefer_host_path(p))
        };
        let touched: Vec<_> = session
            .groups
            .iter()
            .filter(|g| g.files.iter().any(|m| is_removed(&m.file.path)))
            .cloned()
            .collect();
        session.undo_groups = crate::session::UndoGroups {
            groups: touched,
            ..Default::default()
        };
        for group in &mut session.groups {
            group.files.retain(|m| !is_removed(&m.file.path));
        }
        session.groups.retain(|g| g.files.len() > 1);
        if let Some(mut j) = session.active_journal.take() {
            let _ = session.journal.append_actions(&mut j, journal_actions);
            session.active_journal = Some(j);
        }
        session.undo = Some(batch.clone());
        let n = batch.len();
        drop(session);

        self.toast_undo(&format!(
            "{n} file{} moved to Trash",
            if n == 1 { "" } else { "s" }
        ));
        self.refresh_results();
    }

    fn undo_last_trash(&self) {
        let (batch, snapshot) = {
            let mut session = self.imp().session.borrow_mut();
            (
                session.undo.take(),
                std::mem::take(&mut session.undo_groups),
            )
        };
        let Some(batch) = batch else {
            self.toast("Nothing to undo");
            return;
        };
        match trash::undo_trash(&batch) {
            Ok(n) => {
                self.restore_groups(snapshot);
                self.toast(&format!(
                    "Restored {n} file{}",
                    if n == 1 { "" } else { "s" }
                ));
            }
            Err(e) => self.toast(&e.message),
        }
    }

    /// Puts the groups a Trash batch emptied or shrank back into the results.
    fn restore_groups(&self, snapshot: crate::session::UndoGroups) {
        let imp = self.imp();
        let mut session = imp.session.borrow_mut();
        let similar_mode = !snapshot.similar.is_empty();
        for old in snapshot.groups {
            match session.groups.iter_mut().find(|g| g.id == old.id) {
                Some(group) => {
                    for member in old.files {
                        if !group.files.iter().any(|m| m.file.path == member.file.path) {
                            group.files.push(winnow_core::GroupMember {
                                selected: false,
                                ..member
                            });
                        }
                    }
                    group.files.sort_by(|a, b| a.file.path.cmp(&b.file.path));
                    let size = group.files.first().map(|m| m.file.size).unwrap_or(0);
                    group.reclaimable_bytes =
                        size.saturating_mul(group.files.len().saturating_sub(1) as u64);
                }
                None => {
                    let mut group = old;
                    for m in &mut group.files {
                        m.selected = false;
                    }
                    session.groups.push(group);
                }
            }
        }
        session.similar_images.extend(snapshot.similar_images);
        for old in snapshot.similar {
            match session.similar_groups.iter_mut().find(|g| g.id == old.id) {
                Some(group) => {
                    for member in old.members {
                        if !group
                            .members
                            .iter()
                            .any(|m| m.image.path == member.image.path)
                        {
                            group.members.push(winnow_core::SimilarMember {
                                selected: false,
                                ..member
                            });
                        }
                    }
                    group.reclaimable_bytes =
                        group.members.iter().skip(1).map(|m| m.image.size).sum();
                }
                None => {
                    let mut group = old;
                    for m in &mut group.members {
                        m.selected = false;
                    }
                    session.similar_groups.push(group);
                }
            }
        }
        drop(session);
        if similar_mode {
            self.refresh_similar_results();
        } else {
            // Back into the order the list is sorted by (keeps the open group open).
            self.apply_group_sort();
        }
        imp.results_detail_stack.set_visible_child_name("active");
    }

    fn confirm_hard_links(&self) {
        let session = self.imp().session.borrow();
        let Some(idx) = session.selected_group else {
            return;
        };
        let Some(group) = session.groups.get(idx) else {
            return;
        };
        if !same_disk_for_selection(group) {
            drop(session);
            self.toast("Hard links need every selected copy on the same disk");
            return;
        }
        let n = group.files.iter().filter(|m| m.selected).count();
        drop(session);

        let dialog = adw::AlertDialog::new(
            Some(&format!(
                "Replace {n} Cop{} with Hard Links?",
                if n == 1 { "y" } else { "ies" }
            )),
            Some(
                "The kept file stays. Selected copies become hard links to it, \
                 freeing space on this disk. This cannot be undone from Trash.\n\n\
                 Files on other disks can’t be hard-linked.",
            ),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("link", "Replace with Hard Links");
        dialog.set_response_appearance("link", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let win = self.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "link" {
                win.run_hard_links();
            }
        });
        dialog.present(Some(self));
    }

    fn selected_move_count(&self) -> usize {
        let session = self.imp().session.borrow();
        match session.mode {
            ScanMode::Identical => selected_count(&session.groups),
            ScanMode::Similar => session
                .similar_groups
                .iter()
                .flat_map(|g| g.members.iter())
                .filter(|m| m.selected)
                .count(),
        }
    }

    fn pick_move_folder(&self) {
        let n_sel = self.selected_move_count();
        if n_sel == 0 {
            self.toast(if self.imp().session.borrow().mode == ScanMode::Similar {
                "Select photos to move first"
            } else {
                "Select copies to move first"
            });
            return;
        }
        let similar = self.imp().session.borrow().mode == ScanMode::Similar;
        let dialog = gtk::FileDialog::builder()
            .title(if similar {
                "Move Selected Photos to Folder"
            } else {
                "Move Selected Copies to Folder"
            })
            .modal(true)
            .build();
        if let Some(home) = std::env::var_os("HOME") {
            dialog.set_initial_folder(Some(&gio::File::for_path(home)));
        }
        let win = self.clone();
        dialog.select_folder(Some(self), gio::Cancellable::NONE, move |result| {
            let file = match result {
                Ok(file) => file,
                Err(err) => {
                    if err.matches(gio::IOErrorEnum::Cancelled) {
                        return;
                    }
                    win.toast(&format!("Could not open folder picker: {err}"));
                    return;
                }
            };
            let Some(path) = file.path().or_else(|| {
                file.uri().strip_prefix("file://").map(|u| {
                    PathBuf::from(glib::Uri::unescape_string(u, None).unwrap_or_else(|| u.into()))
                })
            }) else {
                win.toast("Could not resolve the chosen folder");
                return;
            };
            let dest = crate::paths::prefer_host_path(&path);
            win.confirm_move_to_folder(dest);
        });
    }

    fn confirm_move_to_folder(&self, dest: PathBuf) {
        let n = self.selected_move_count();
        if n == 0 {
            return;
        }
        let session = self.imp().session.borrow();
        let similar = session.mode == ScanMode::Similar;
        let root_paths: Vec<_> = session.roots.iter().map(|r| r.path.clone()).collect();
        drop(session);
        let title = if similar {
            format!(
                "Move {n} Photo{} to This Folder?",
                if n == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "Move {n} Cop{} to This Folder?",
                if n == 1 { "y" } else { "ies" }
            )
        };
        let ext = if similar { "jpg" } else { "jar" };
        let example = match shared_scan_root(&root_paths) {
            Some(shared) if dest.starts_with(&shared) => {
                let sample = recreate_path_under(
                    &dest,
                    &shared.join(format!("Screenshots/a.{ext}")),
                    &root_paths,
                );
                format!(
                    "Under the shared scan folder, paths stay relative — e.g. Screenshots/a.{ext} becomes:\n{}",
                    sample.display()
                )
            }
            _ => format!(
                "Outside that tree (e.g. a USB drive), the full path is recreated — e.g. /home/…/a.{ext} becomes:\n{}/home/…/a.{ext}",
                dest.display()
            ),
        };
        let body = format!(
            "Selected {} leave their current locations and are placed under:\n\n{}\n\n\
             {example}\n\n\
             Kept {} stay put. This cannot be undone from Trash.",
            if similar { "photos" } else { "copies" },
            dest.display(),
            if similar { "photos" } else { "copies" },
        );
        let dialog = adw::AlertDialog::new(Some(&title), Some(&body));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("move", "Move Files");
        dialog.set_response_appearance("move", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let win = self.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "move" {
                win.run_move_to_folder(dest.clone());
            }
        });
        dialog.present(Some(self));
    }

    fn run_move_to_folder(&self, dest: PathBuf) {
        if self.imp().session.borrow().mode == ScanMode::Similar {
            self.run_move_similar_to_folder(dest);
        } else {
            self.run_move_identical_to_folder(dest);
        }
    }

    fn run_move_identical_to_folder(&self, dest: PathBuf) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let scan_roots: Vec<_> = session.roots.iter().map(|r| r.path.clone()).collect();
        let mut batches: Vec<(Option<winnow_core::FileEntry>, Vec<winnow_core::FileEntry>)> =
            Vec::new();
        for group in &session.groups {
            let selected: Vec<_> = group
                .files
                .iter()
                .filter(|m| m.selected)
                .map(|m| {
                    let mut file = m.file.clone();
                    file.path = crate::paths::prefer_host_path(&file.path);
                    refresh_entry_meta(&mut file);
                    file
                })
                .collect();
            if selected.is_empty() {
                continue;
            }
            let keep = survivor(group).map(|m| {
                let mut file = m.file.clone();
                file.path = crate::paths::prefer_host_path(&file.path);
                refresh_entry_meta(&mut file);
                file
            });
            batches.push((keep, selected));
        }
        drop(session);

        if batches.is_empty() {
            self.toast("Nothing selected to move");
            return;
        }

        let (moved_count, skipped_count, moved_paths, journal_actions) =
            match execute_move_batches(batches, &dest, &scan_roots) {
                Ok(result) => result,
                Err(err) => {
                    self.toast(&err);
                    return;
                }
            };
        if moved_count == 0 {
            self.toast(if skipped_count > 0 {
                "Nothing moved — files may have changed"
            } else {
                "Nothing moved"
            });
            return;
        }

        let mut session = imp.session.borrow_mut();
        for group in &mut session.groups {
            group.files.retain(|m| {
                !moved_paths.contains(&m.file.path)
                    && !moved_paths.contains(&crate::paths::prefer_host_path(&m.file.path))
            });
        }
        session.groups.retain(|g| g.files.len() > 1);
        if let Some(mut j) = session.active_journal.take() {
            let _ = session.journal.append_actions(&mut j, journal_actions);
            session.active_journal = Some(j);
        }
        drop(session);

        self.toast(&move_toast_message(moved_count, skipped_count));
        self.refresh_results();
    }

    fn run_move_similar_to_folder(&self, dest: PathBuf) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let scan_roots: Vec<_> = session.roots.iter().map(|r| r.path.clone()).collect();
        // Similar photos are not byte-identical — re-stat only, no content verify.
        let mut selected: Vec<winnow_core::FileEntry> = Vec::new();
        for group in &session.similar_groups {
            for member in group.members.iter().filter(|m| m.selected) {
                let path = trash::resolve_existing_path(&member.image.path)
                    .unwrap_or_else(|| crate::paths::prefer_host_path(&member.image.path));
                if let Some(file) = file_entry_from_path(path) {
                    selected.push(file);
                }
            }
        }
        drop(session);

        if selected.is_empty() {
            self.toast("Nothing selected to move");
            return;
        }

        let (moved_count, skipped_count, moved_paths, journal_actions) =
            match execute_move_batches(vec![(None, selected)], &dest, &scan_roots) {
                Ok(result) => result,
                Err(err) => {
                    self.toast(&err);
                    return;
                }
            };
        if moved_count == 0 {
            self.toast(if skipped_count > 0 {
                "Nothing moved — files may have changed"
            } else {
                "Nothing moved"
            });
            return;
        }

        let mut session = imp.session.borrow_mut();
        let removed_names: std::collections::HashSet<_> = moved_paths
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_os_string()))
            .collect();
        for group in &mut session.similar_groups {
            group.members.retain(|m| {
                if moved_paths.contains(&m.image.path)
                    || moved_paths.contains(&crate::paths::prefer_host_path(&m.image.path))
                {
                    return false;
                }
                if let Some(name) = m.image.path.file_name() {
                    if removed_names.contains(name) && !m.image.path.exists() {
                        return false;
                    }
                }
                true
            });
            if let Some(first) = group.members.first_mut() {
                first.selected = false;
                first.distance = 0;
                first.percent_alike = 100;
            }
            group.reclaimable_bytes = group.members.iter().skip(1).map(|m| m.image.size).sum();
        }
        session.similar_groups.retain(|g| g.members.len() > 1);
        session.similar_images.retain(|h| {
            !moved_paths.contains(&h.path)
                && !moved_paths.contains(&crate::paths::prefer_host_path(&h.path))
        });
        if let Some(mut j) = session.active_journal.take() {
            let _ = session.journal.append_actions(&mut j, journal_actions);
            session.active_journal = Some(j);
        }
        drop(session);

        self.toast(&move_toast_message(moved_count, skipped_count));
        self.refresh_similar_results();
    }

    fn run_hard_links(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let Some(idx) = session.selected_group else {
            return;
        };
        let Some(group) = session.groups.get(idx).cloned() else {
            return;
        };
        drop(session);
        let Some(keep) = survivor(&group).cloned() else {
            return;
        };
        let mut keep_file = keep.file.clone();
        keep_file.path = crate::paths::prefer_host_path(&keep_file.path);
        let copies: Vec<_> = group
            .files
            .iter()
            .filter(|m| m.selected)
            .map(|m| {
                let mut file = m.file.clone();
                file.path = crate::paths::prefer_host_path(&file.path);
                // Host path has a different inode than the portal fuse node.
                if let Ok(meta) = std::fs::metadata(&file.path) {
                    use std::os::unix::fs::MetadataExt;
                    file.dev = meta.dev();
                    file.ino = meta.ino();
                    file.size = meta.len();
                    file.mtime_ns = meta
                        .mtime()
                        .saturating_mul(1_000_000_000)
                        .saturating_add(meta.mtime_nsec());
                }
                file
            })
            .collect();
        if let Ok(meta) = std::fs::metadata(&keep_file.path) {
            use std::os::unix::fs::MetadataExt;
            keep_file.dev = meta.dev();
            keep_file.ino = meta.ino();
            keep_file.size = meta.len();
            keep_file.mtime_ns = meta
                .mtime()
                .saturating_mul(1_000_000_000)
                .saturating_add(meta.mtime_nsec());
        }

        match replace_with_hard_links(&keep_file, &copies) {
            Ok(paths) => {
                let mut session = imp.session.borrow_mut();
                let actions: Vec<_> = paths
                    .iter()
                    .map(|p| {
                        let size = copies
                            .iter()
                            .find(|c| &c.path == p)
                            .map(|c| c.size)
                            .unwrap_or(0);
                        JournalAction {
                            kind: ActionKind::HardLink,
                            path: p.clone(),
                            original_path: Some(p.clone()),
                            keep_path: Some(keep_file.path.clone()),
                            size,
                        }
                    })
                    .collect();
                if let Some(group) = session.groups.get_mut(idx) {
                    group.files.retain(|m| !m.selected);
                    for m in &mut group.files {
                        m.selected = false;
                    }
                }
                session.groups.retain(|g| g.files.len() > 1);
                if let Some(mut j) = session.active_journal.take() {
                    let _ = session.journal.append_actions(&mut j, actions);
                    session.active_journal = Some(j);
                }
                let n = paths.len();
                drop(session);
                self.toast(&format!(
                    "Replaced {n} cop{} with hard links",
                    if n == 1 { "y" } else { "ies" }
                ));
                self.refresh_results();
            }
            Err(e) => self.toast(&e.to_string()),
        }
    }

    fn refresh_similar_results(&self) {
        let imp = self.imp();
        while let Some(row) = imp.similar_group_list.row_at_index(0) {
            imp.similar_group_list.remove(&row);
        }
        let session = imp.session.borrow();
        let n = session.similar_groups.len();
        let reclaim: u64 = session
            .similar_groups
            .iter()
            .map(|g| g.reclaimable_bytes)
            .sum();
        let photos: usize = session.similar_groups.iter().map(|g| g.members.len()).sum();
        imp.similar_status.set_text(&format!(
            "{n} groups · {photos} photos · {} reclaimable",
            format_bytes(reclaim)
        ));
        let tier = SimilarityTier::from_radius(session.similar_threshold);
        imp.similar_scale
            .set_value(crate::similar_scan::scale_from_tier(tier));
        imp.similar_tier_label.set_text(tier.label());

        for group in &session.similar_groups {
            let row = adw::ActionRow::new();
            let name = group
                .reference()
                .and_then(|m| m.image.path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("Group {}", group.id.0));
            row.set_title(&name);
            let min_pct = group
                .members
                .iter()
                .map(|m| m.percent_alike)
                .min()
                .unwrap_or(0);
            let max_pct = group
                .members
                .iter()
                .map(|m| m.percent_alike)
                .max()
                .unwrap_or(0);
            let nsel = group.members.iter().filter(|m| m.selected).count();
            let mut sub = format!(
                "{} photos · {min_pct}–{max_pct}% alike · {}",
                group.members.len(),
                format_bytes(group.reclaimable_bytes)
            );
            if nsel > 0 {
                sub.push_str(&format!(" · {nsel} selected"));
            }
            row.set_subtitle(&sub);
            if let Some(m) = group.reference() {
                let image = gtk::Image::from_gicon(&icon_for_path(&m.image.path));
                image.set_icon_size(gtk::IconSize::Large);
                row.add_prefix(&image);
            }
            imp.similar_group_list.append(&row);
        }
        let select =
            session
                .selected_group
                .filter(|&i| i < n)
                .or(if n > 0 { Some(0) } else { None });
        drop(session);
        if n == 0 {
            self.imp().session.borrow_mut().selected_group = None;
            self.imp().compare_selection.borrow_mut().clear();
            imp.similar_detail_stack.set_visible_child_name("empty");
            self.refresh_similar_grid();
            return;
        }
        imp.similar_detail_stack.set_visible_child_name("active");
        if let Some(i) = select {
            if let Some(row) = imp.similar_group_list.row_at_index(i as i32) {
                imp.similar_group_list.select_row(Some(&row));
            }
            self.select_similar_group(i);
        } else {
            self.imp().session.borrow_mut().selected_group = None;
            self.imp().compare_selection.borrow_mut().clear();
            self.refresh_similar_grid();
        }
    }

    fn select_similar_group(&self, index: usize) {
        let imp = self.imp();
        imp.session.borrow_mut().selected_group = Some(index);
        imp.compare_selection.borrow_mut().clear();
        self.refresh_similar_grid();
    }

    /// Toggle a member index into the Compare pair. Hard limit: two (never a third).
    fn toggle_compare_selection(&self, member_index: usize) {
        let mut sel = self.imp().compare_selection.borrow_mut();
        if let Some(i) = sel.iter().position(|&idx| idx == member_index) {
            sel.remove(i);
        } else if sel.len() >= 2 {
            drop(sel);
            self.toast("Compare only uses two photos — click one to deselect it first");
            return;
        } else {
            sel.push(member_index);
        }
        debug_assert!(sel.len() <= 2);
        drop(sel);
        // In-place chrome update — never rebuild/reload thumbnails on click.
        self.sync_similar_tiles();
    }

    fn cancel_pending_compare(&self) {
        if let Some(id) = self.imp().pending_compare.borrow_mut().take() {
            id.remove();
        }
    }

    /// Update trash/compare badges and CSS on existing tiles (no thumb reloads).
    fn sync_similar_tiles(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let Some(gidx) = session.selected_group else {
            return;
        };
        let Some(group) = session.similar_groups.get(gidx) else {
            return;
        };
        let compare = imp.compare_selection.borrow().clone();
        let kept_is_best = group.kept_is_best_quality();
        let tiles = imp.similar_tiles.borrow();
        if tiles.len() != group.members.len() {
            drop(tiles);
            drop(session);
            // Structure drifted (Keep reorder etc.) — fall back to a full rebuild.
            self.refresh_similar_grid();
            return;
        }
        imp.suppress_similar_toggles.set(true);
        for (mi, (tile, member)) in tiles.iter().zip(group.members.iter()).enumerate() {
            let is_kept = mi == 0;
            let compare_slot = compare.iter().position(|&idx| idx == mi);
            if member.selected {
                tile.card.add_css_class("winnow-trash-selected");
            } else {
                tile.card.remove_css_class("winnow-trash-selected");
            }
            if compare_slot.is_some() {
                tile.card.add_css_class("winnow-compare-pick");
            } else {
                tile.card.remove_css_class("winnow-compare-pick");
            }
            apply_similar_badge(
                &tile.badge,
                is_kept,
                kept_is_best,
                compare_slot,
                member.selected,
                member.percent_alike,
            );
            if let Some(check) = &tile.check {
                if check.is_active() != member.selected {
                    check.set_active(member.selected);
                }
            }
        }
        imp.suppress_similar_toggles.set(false);
        drop(tiles);
        drop(session);
        self.update_similar_chrome();
    }

    /// Pin acts like a radio: exactly one Kept (member index 0 after move).
    fn keep_similar_member_at(&self, member_index: usize) {
        let mut session = self.imp().session.borrow_mut();
        let Some(gidx) = session.selected_group else {
            return;
        };
        let Some(group) = session.similar_groups.get_mut(gidx) else {
            return;
        };
        if member_index >= group.members.len() || member_index == 0 {
            return;
        }
        if let Err(e) = set_similar_kept_at(group, member_index) {
            drop(session);
            self.toast(&e.to_string());
            self.refresh_similar_grid();
            return;
        }
        drop(session);
        // Member order changed — Compare indexes are stale.
        self.imp().compare_selection.borrow_mut().clear();
        self.refresh_similar_grid();
        self.toast("Kept photo updated");
    }

    fn on_compare_trash_toggled(&self, left: bool, selected: bool) {
        let imp = self.imp();
        if imp.suppress_compare_trash.get() {
            return;
        }
        let Some((left_i, right_i)) = *imp.compare_indexes.borrow() else {
            return;
        };
        let member_index = if left { left_i } else { right_i };
        self.toggle_similar_member_at(member_index, selected);
        // Re-sync both checks independently (toggle may refuse one side).
        self.sync_compare_trash_checks();
    }

    fn sync_compare_trash_checks(&self) {
        let imp = self.imp();
        let Some((left_i, right_i)) = *imp.compare_indexes.borrow() else {
            return;
        };
        let session = imp.session.borrow();
        let Some(gidx) = session.selected_group else {
            return;
        };
        let Some(group) = session.similar_groups.get(gidx) else {
            return;
        };
        let left_kept = left_i == 0;
        let right_kept = right_i == 0;
        let left_selected = group.members.get(left_i).is_some_and(|m| m.selected);
        let right_selected = group.members.get(right_i).is_some_and(|m| m.selected);
        imp.suppress_compare_trash.set(true);
        // Label explains why a side is disabled when it is the Kept photo.
        imp.compare_left_trash.set_label(Some(if left_kept {
            "Kept — cannot trash"
        } else {
            "Select for Trash"
        }));
        imp.compare_left_trash
            .set_active(left_selected && !left_kept);
        imp.compare_left_trash.set_sensitive(!left_kept);
        imp.compare_left_trash.set_tooltip_text(Some(if left_kept {
            "This side is the Kept photo, so it stays and cannot be moved to Trash"
        } else {
            "Mark the left photo for Trash"
        }));
        imp.compare_right_trash.set_label(Some(if right_kept {
            "Kept — cannot trash"
        } else {
            "Select for Trash"
        }));
        imp.compare_right_trash
            .set_active(right_selected && !right_kept);
        imp.compare_right_trash.set_sensitive(!right_kept);
        imp.compare_right_trash
            .set_tooltip_text(Some(if right_kept {
                "This side is the Kept photo, so it stays and cannot be moved to Trash"
            } else {
                "Mark the right photo for Trash"
            }));
        imp.suppress_compare_trash.set(false);
    }

    fn toggle_similar_member_at(&self, member_index: usize, selected: bool) {
        let imp = self.imp();
        if imp.suppress_similar_toggles.get() {
            return;
        }
        let mut session = imp.session.borrow_mut();
        let Some(gidx) = session.selected_group else {
            return;
        };
        let Some(group) = session.similar_groups.get_mut(gidx) else {
            return;
        };
        if let Err(e) = set_similar_selected_at(group, member_index, selected) {
            drop(session);
            self.toast(&e.to_string());
            return;
        }
        drop(session);
        self.update_similar_chrome();
    }

    fn open_similar_compare(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let Some(idx) = session.selected_group else {
            self.toast("Select a group first");
            return;
        };
        let Some(group) = session.similar_groups.get(idx) else {
            return;
        };
        let selection = imp.compare_selection.borrow().clone();
        if selection.len() != 2 {
            self.toast("Click two photos to compare");
            return;
        }
        let left_i = selection[0];
        let right_i = selection[1];
        if left_i == right_i {
            self.toast("Pick two different photos to compare");
            return;
        }
        let (Some(left_member), Some(right_member)) =
            (group.members.get(left_i), group.members.get(right_i))
        else {
            self.toast("Compare picks must be in this group");
            return;
        };
        let left = left_member.image.path.clone();
        let right = right_member.image.path.clone();
        let left_w = left_member.image.width;
        let left_h = left_member.image.height;
        let left_size = left_member.image.size;
        let right_w = right_member.image.width;
        let right_h = right_member.image.height;
        let right_size = right_member.image.size;
        drop(session);

        *imp.compare_pixbuf_kept.borrow_mut() =
            crate::thumbnails::pixbuf_scaled(&left, crate::thumbnails::COMPARE_MAX);
        *imp.compare_pixbuf_other.borrow_mut() =
            crate::thumbnails::pixbuf_scaled(&right, crate::thumbnails::COMPARE_MAX);
        let left_ok = imp.compare_pixbuf_kept.borrow().is_some();
        let right_ok = imp.compare_pixbuf_other.borrow().is_some();
        if !left_ok || !right_ok {
            let which = match (left_ok, right_ok) {
                (false, false) => "either photo",
                (false, true) => "the first selected photo",
                (true, false) => "the second selected photo",
                (true, true) => unreachable!(),
            };
            self.toast(&format!("Could not load {which} for compare"));
            return;
        }
        set_compare_identity(
            &imp.compare_left_name,
            &imp.compare_left_path,
            &imp.compare_left_dims,
            &left,
            left_w,
            left_h,
            left_size,
        );
        set_compare_identity(
            &imp.compare_right_name,
            &imp.compare_right_path,
            &imp.compare_right_dims,
            &right,
            right_w,
            right_h,
            right_size,
        );
        *imp.compare_paths.borrow_mut() = Some((left, right));
        *imp.compare_indexes.borrow_mut() = Some((left_i, right_i));
        imp.compare_frac.set(0.5);
        imp.compare_zoom.set(1.0);
        imp.compare_pan_x.set(0.0);
        imp.compare_pan_y.set(0.0);
        self.refresh_compare_zoom_label();
        // EXPERIMENT: compare diff
        imp.compare_diff_held.set(false);
        imp.compare_diff_cache.borrow_mut().take();
        imp.nav.push_by_tag("similar-compare");
        imp.compare_area.queue_draw();
        self.layout_compare_handle();
        self.sync_compare_trash_checks();
    }

    fn preview_compare_side(&self, left: bool) {
        let paths = self.imp().compare_paths.borrow().clone();
        let Some((l, r)) = paths else {
            return;
        };
        let path = if left { l } else { r };
        crate::preview::show_preview(self, &path);
    }

    fn build_compare_zoom_row(&self) -> gtk::Box {
        let imp = self.imp();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_halign(gtk::Align::Start);

        let zoom_out = compare_icon_button("zoom-out-symbolic", "Zoom out");
        let win = self.clone();
        zoom_out.connect_clicked(move |_| win.zoom_compare_step(1.0 / 1.25));

        let zoom_in = compare_icon_button("zoom-in-symbolic", "Zoom in");
        let win = self.clone();
        zoom_in.connect_clicked(move |_| win.zoom_compare_step(1.25));

        let fit = gtk::Button::with_label("Fit");
        fit.set_tooltip_text(Some("Fit the photo in the view"));
        let win = self.clone();
        fit.connect_clicked(move |_| win.set_compare_zoom(1.0));

        let actual = gtk::Button::with_label("100%");
        actual.set_tooltip_text(Some(
            "Actual size. Drag or use arrow keys to pan across the photo",
        ));
        let win = self.clone();
        actual.connect_clicked(move |_| win.set_compare_actual_size());

        row.append(&zoom_out);
        row.append(&imp.compare_zoom_label);
        row.append(&zoom_in);
        row.append(&fit);
        row.append(&actual);
        // EXPERIMENT: compare diff — pill sits with the zoom controls.
        row.append(&imp.compare_diff_toggle);
        row
    }

    fn compare_view_size(&self) -> (f64, f64) {
        let area = &self.imp().compare_area;
        (
            f64::from(area.width().max(1)),
            f64::from(area.height().max(1)),
        )
    }

    /// Zoom multiplier for one source pixel per screen pixel, from the left photo.
    fn compare_actual_zoom(&self) -> f64 {
        let (width, height) = self.compare_view_size();
        let Some(pixbuf) = self.imp().compare_pixbuf_kept.borrow().clone() else {
            return 1.0;
        };
        let cover = crate::compare_view::cover_scale(
            f64::from(pixbuf.width()),
            f64::from(pixbuf.height()),
            width,
            height,
        );
        crate::compare_view::zoom_for_actual_pixels(cover)
    }

    fn set_compare_zoom(&self, zoom: f64) {
        let (width, height) = self.compare_view_size();
        let imp = self.imp();
        let old = imp.compare_zoom.get();
        let actual = self.compare_actual_zoom();
        let new = crate::compare_view::clamp_zoom(zoom, actual);
        let pan_x = crate::compare_view::pan_for_zoom(
            old,
            new,
            width / 2.0,
            width / 2.0,
            imp.compare_pan_x.get(),
        );
        let pan_y = crate::compare_view::pan_for_zoom(
            old,
            new,
            height / 2.0,
            height / 2.0,
            imp.compare_pan_y.get(),
        );
        self.apply_compare_view(new, pan_x, pan_y);
    }

    fn set_compare_actual_size(&self) {
        let actual = self.compare_actual_zoom();
        self.set_compare_zoom(actual);
    }

    fn zoom_compare_step(&self, factor: f64) {
        let old = self.imp().compare_zoom.get();
        self.set_compare_zoom(old * factor);
    }

    fn zoom_compare_by_scroll(&self, controller: &gtk::EventControllerScroll, dy: f64) {
        if dy.abs() < f64::EPSILON {
            return;
        }
        let (width, height) = self.compare_view_size();
        let (cursor_x, cursor_y) =
            compare_pointer(controller).unwrap_or((width / 2.0, height / 2.0));
        let imp = self.imp();
        let old = imp.compare_zoom.get();
        let actual = self.compare_actual_zoom();
        let factor = if dy > 0.0 { 1.0 / 1.1 } else { 1.1 };
        let new = crate::compare_view::clamp_zoom(old * factor, actual);
        let pan_x = crate::compare_view::pan_for_zoom(
            old,
            new,
            cursor_x,
            width / 2.0,
            imp.compare_pan_x.get(),
        );
        let pan_y = crate::compare_view::pan_for_zoom(
            old,
            new,
            cursor_y,
            height / 2.0,
            imp.compare_pan_y.get(),
        );
        self.apply_compare_view(new, pan_x, pan_y);
    }

    fn begin_compare_drag(&self, x: f64) {
        self.set_compare_diff_held(true);
        let imp = self.imp();
        let width = self.compare_view_size().0;
        let split = imp.compare_frac.get() * width;
        let on_bar = (x - split).abs() <= 18.0;
        let zoomed = imp.compare_zoom.get() > 1.02;
        if on_bar || !zoomed {
            imp.compare_drag_pan.set(false);
            self.set_compare_frac_from_x(x);
        } else {
            imp.compare_drag_pan.set(true);
            imp.compare_pan_at_drag
                .set((imp.compare_pan_x.get(), imp.compare_pan_y.get()));
        }
    }

    fn update_compare_drag(&self, gesture: &gtk::GestureDrag) {
        let Some((dx, dy)) = gesture.offset() else {
            return;
        };
        let imp = self.imp();
        if imp.compare_drag_pan.get() {
            let (ox, oy) = imp.compare_pan_at_drag.get();
            self.apply_compare_view(imp.compare_zoom.get(), ox + dx, oy + dy);
        } else if let Some((sx, _)) = gesture.start_point() {
            self.set_compare_frac_from_x(sx + dx);
        }
    }

    fn pan_compare_key(&self, key: gtk::gdk::Key) -> glib::Propagation {
        let step = 72.0;
        let (dx, dy) = match key {
            gtk::gdk::Key::Left => (step, 0.0),
            gtk::gdk::Key::Right => (-step, 0.0),
            gtk::gdk::Key::Up => (0.0, step),
            gtk::gdk::Key::Down => (0.0, -step),
            _ => return glib::Propagation::Proceed,
        };
        let imp = self.imp();
        if imp.compare_zoom.get() <= 1.02 {
            return glib::Propagation::Proceed;
        }
        self.apply_compare_view(
            imp.compare_zoom.get(),
            imp.compare_pan_x.get() + dx,
            imp.compare_pan_y.get() + dy,
        );
        glib::Propagation::Stop
    }

    fn clamp_compare_view(&self) {
        let imp = self.imp();
        self.apply_compare_view(
            imp.compare_zoom.get(),
            imp.compare_pan_x.get(),
            imp.compare_pan_y.get(),
        );
    }

    fn apply_compare_view(&self, zoom: f64, pan_x: f64, pan_y: f64) {
        let (width, height) = self.compare_view_size();
        let actual = self.compare_actual_zoom();
        let zoom = crate::compare_view::clamp_zoom(zoom, actual);
        let pan_x = crate::compare_view::clamp_pan(pan_x, width, zoom);
        let pan_y = crate::compare_view::clamp_pan(pan_y, height, zoom);
        let imp = self.imp();
        let changed = (imp.compare_zoom.get() - zoom).abs() > f64::EPSILON
            || (imp.compare_pan_x.get() - pan_x).abs() > 0.5
            || (imp.compare_pan_y.get() - pan_y).abs() > 0.5;
        imp.compare_zoom.set(zoom);
        imp.compare_pan_x.set(pan_x);
        imp.compare_pan_y.set(pan_y);
        self.refresh_compare_zoom_label();
        if changed {
            imp.compare_area.queue_draw();
        }
    }

    fn refresh_compare_zoom_label(&self) {
        let imp = self.imp();
        let actual = self.compare_actual_zoom();
        imp.compare_zoom_label
            .set_text(&crate::compare_view::zoom_label(
                imp.compare_zoom.get(),
                actual,
            ));
        let cursor = if imp.compare_zoom.get() > 1.02 {
            "grab"
        } else {
            "default"
        };
        imp.compare_area.set_cursor_from_name(Some(cursor));
    }

    fn set_compare_frac_from_x(&self, x: f64) {
        let imp = self.imp();
        let w = imp.compare_area.width().max(1) as f64;
        let frac = (x / w).clamp(0.05, 0.95);
        imp.compare_frac.set(frac);
        imp.compare_area.queue_draw();
        self.layout_compare_handle();
    }

    fn layout_compare_handle(&self) {
        let imp = self.imp();
        let w = imp.compare_overlay.width();
        if w <= 1 {
            let win = self.clone();
            glib::idle_add_local_once(move || win.layout_compare_handle());
            return;
        }
        let handle_w = imp.compare_handle.width().max(28);
        let x = (imp.compare_frac.get() * f64::from(w)).round() as i32 - handle_w / 2;
        imp.compare_handle
            .set_margin_start(x.clamp(0, w - handle_w));
    }

    fn paint_compare(&self, cr: &gtk::cairo::Context, width: i32, height: i32) {
        let imp = self.imp();
        let kept = imp.compare_pixbuf_kept.borrow().clone();
        let other = imp.compare_pixbuf_other.borrow().clone();
        let frac = imp.compare_frac.get();
        let zoom = imp.compare_zoom.get();
        let pan_x = imp.compare_pan_x.get();
        let pan_y = imp.compare_pan_y.get();
        let split = (f64::from(width) * frac).round();
        let w = f64::from(width);
        let h = f64::from(height);

        // Match Adwaita .card radius (12px) so painted pixels don't square off.
        const CORNER: f64 = 12.0;
        cr.save().ok();
        rounded_rect_path(cr, 0.0, 0.0, w, h, CORNER);
        cr.clip();

        // Full “other” under, then kept clipped to the left of the wipe.
        if let Some(pb) = other.as_ref() {
            paint_pixbuf_cover(cr, pb, width, height, zoom, pan_x, pan_y);
        }
        if let Some(pb) = kept.as_ref() {
            cr.save().ok();
            cr.rectangle(0.0, 0.0, split, h);
            cr.clip();
            paint_pixbuf_cover(cr, pb, width, height, zoom, pan_x, pan_y);
            cr.restore().ok();
        }

        // EXPERIMENT: compare diff — outline on top of the wipe. Hold hides it.
        if imp.compare_diff_toggle.is_active() && !imp.compare_diff_held.get() {
            if let Some(overlay) = self.difference_overlay(width, height) {
                paint_pixbuf_fill(cr, &overlay, width, height, zoom, pan_x, pan_y);
            }
        }

        // Inset edge shadows (same soft cast as the wipe — into the view).
        paint_cast_shadow_right(cr, 0.0, h);
        paint_cast_shadow_down(cr, w, 0.0);

        // Wipe: narrow cast to the right, then a single mid-gray divider.
        paint_cast_shadow_right(cr, split, h);
        cr.set_line_cap(gtk::cairo::LineCap::Butt);
        cr.set_source_rgba(0.72, 0.72, 0.74, 0.95);
        cr.set_line_width(2.0);
        cr.move_to(split, 0.0);
        cr.line_to(split, h);
        let _ = cr.stroke();
        cr.restore().ok();
    }

    /// EXPERIMENT: compare diff. Hide the outline while the pointer is held down.
    fn set_compare_diff_held(&self, held: bool) {
        let imp = self.imp();
        if imp.compare_diff_held.get() == held {
            return;
        }
        imp.compare_diff_held.set(held);
        imp.compare_area.queue_draw();
    }

    /// EXPERIMENT: compare diff. Cached per widget size; cleared when the photos change.
    fn difference_overlay(&self, width: i32, height: i32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
        let imp = self.imp();
        if let Some((cached_w, cached_h, pixbuf)) = imp.compare_diff_cache.borrow().as_ref() {
            if *cached_w == width && *cached_h == height {
                return Some(pixbuf.clone());
            }
        }
        let kept = imp.compare_pixbuf_kept.borrow().clone()?;
        let other = imp.compare_pixbuf_other.borrow().clone()?;
        let pixbuf = crate::compare_diff::difference_overlay(&kept, &other, width, height)?;
        *imp.compare_diff_cache.borrow_mut() = Some((width, height, pixbuf.clone()));
        Some(pixbuf)
    }

    fn refresh_similar_grid(&self) {
        let imp = self.imp();
        self.cancel_pending_compare();
        imp.suppress_similar_toggles.set(true);
        imp.similar_tiles.borrow_mut().clear();
        while let Some(child) = imp.similar_flow.child_at_index(0) {
            imp.similar_flow.remove(&child);
        }
        let session = imp.session.borrow();
        let Some(idx) = session.selected_group else {
            imp.similar_detail_title.set_text("Select a group");
            imp.similar_action_summary.set_text("");
            imp.suppress_similar_toggles.set(false);
            return;
        };
        let Some(group) = session.similar_groups.get(idx) else {
            imp.suppress_similar_toggles.set(false);
            return;
        };
        imp.similar_detail_title.set_text(&format!(
            "{} Similar Photos · Group {} of {}",
            group.members.len(),
            idx + 1,
            session.similar_groups.len()
        ));

        // Drop stale / out-of-range Compare indexes; never more than two.
        {
            let n = group.members.len();
            let mut sel = imp.compare_selection.borrow_mut();
            sel.retain(|&i| i < n);
            sel.truncate(2);
        }
        let compare_selection = imp.compare_selection.borrow().clone();
        let kept_is_best = group.kept_is_best_quality();
        // Pin radios share one group so exactly one Kept is active.
        let mut pin_leader: Option<gtk::CheckButton> = None;
        for (mi, member) in group.members.iter().enumerate() {
            let is_kept = mi == 0;
            let compare_slot = compare_selection.iter().position(|&idx| idx == mi);
            let is_compare_pick = compare_slot.is_some();

            let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
            card.add_css_class("card");
            card.set_can_focus(false);
            card.set_focusable(false);
            // Trash and Compare use different cues (fill vs accent outline).
            if member.selected {
                card.add_css_class("winnow-trash-selected");
            }
            if is_compare_pick {
                card.add_css_class("winnow-compare-pick");
            }
            card.set_size_request(crate::thumbnails::TILE_W + 16, -1);

            // Scaled thumb — never load full-resolution into the grid (SPEC §4).
            let picture = crate::thumbnails::picture_scaled(
                &member.image.path,
                crate::thumbnails::TILE_W * 2,
                crate::thumbnails::TILE_H * 2,
            );
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_size_request(crate::thumbnails::TILE_W, crate::thumbnails::TILE_H);
            picture.set_overflow(gtk::Overflow::Hidden);

            let name = member
                .image
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let title = gtk::Label::new(Some(&name));
            title.add_css_class("caption-heading");
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_halign(gtk::Align::Start);
            title.set_margin_start(8);
            title.set_margin_end(8);
            let full_image_path = crate::paths::prefer_host_path(&member.image.path)
                .display()
                .to_string();
            title.set_tooltip_text(Some(&full_image_path));
            card.set_tooltip_text(Some(&full_image_path));

            let meta = gtk::Label::new(Some(&format!(
                "{} × {} · {}",
                member.image.width,
                member.image.height,
                format_bytes(member.image.size)
            )));
            meta.add_css_class("dim-label");
            meta.add_css_class("caption");
            meta.set_halign(gtk::Align::Start);
            meta.set_margin_start(8);
            meta.set_margin_end(8);

            let badge = gtk::Label::new(None);
            badge.add_css_class("caption");
            badge.set_halign(gtk::Align::Start);
            badge.set_margin_start(8);
            badge.set_margin_end(8);
            apply_similar_badge(
                &badge,
                is_kept,
                kept_is_best,
                compare_slot,
                member.selected,
                member.percent_alike,
            );

            let check = gtk::CheckButton::new();
            check.add_css_class("winnow-tile-check");
            check.set_active(member.selected);
            check.set_sensitive(!is_kept);
            check.set_halign(gtk::Align::Start);
            check.set_valign(gtk::Align::Start);
            check.set_tooltip_text(Some(if is_kept {
                "Kept photo cannot be selected for Trash"
            } else {
                "Tick to select for Trash"
            }));
            let win = self.clone();
            let path = member.image.path.clone();
            check.connect_toggled(move |btn| {
                win.toggle_similar_member(&path, btn.is_active());
            });

            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&picture));
            if !is_kept {
                overlay.add_overlay(&check);
            }

            // Click → Compare (in-place chrome); double-click → Preview.
            // No grid rebuild — reloading every thumb was ~2s per click.
            let gesture = gtk::GestureClick::new();
            gesture.set_button(1);
            let win = self.clone();
            let preview_path = member.image.path.clone();
            gesture.connect_pressed(move |_, n_press, _, _| {
                if n_press >= 2 {
                    win.cancel_pending_compare();
                    crate::preview::show_preview(&win, &preview_path);
                    return;
                }
                if n_press == 1 {
                    win.cancel_pending_compare();
                    win.toggle_compare_selection(mi);
                }
            });
            picture.add_controller(gesture);

            // Pin radio below the thumb (not on the image) so clicks are reliable.
            let pin = gtk::CheckButton::with_label(if is_kept { "Kept" } else { "Keep" });
            pin.add_css_class("winnow-keep-btn");
            if is_kept {
                pin.add_css_class("winnow-keep-active");
            }
            pin.set_active(is_kept);
            pin.set_halign(gtk::Align::Start);
            pin.set_margin_start(8);
            pin.set_margin_end(8);
            pin.set_margin_bottom(8);
            pin.set_tooltip_text(Some(if is_kept {
                "This photo is Kept"
            } else {
                "Keep this photo instead of best quality"
            }));
            if let Some(ref leader) = pin_leader {
                pin.set_group(Some(leader));
            } else {
                pin_leader = Some(pin.clone());
            }
            let win = self.clone();
            pin.connect_toggled(move |btn| {
                // Ignore programmatic set_active while the grid is rebuilt.
                if win.imp().suppress_similar_toggles.get() || !btn.is_active() {
                    return;
                }
                win.keep_similar_member_at(mi);
            });

            card.append(&overlay);
            card.append(&title);
            card.append(&meta);
            card.append(&badge);
            card.append(&pin);

            imp.similar_flow.insert(&card, -1);
            if let Some(child) = imp.similar_flow.child_at_index(mi as i32) {
                child.set_can_focus(false);
                child.set_focusable(false);
                child.set_sensitive(true);
            }
            imp.similar_tiles
                .borrow_mut()
                .push(imp::SimilarTileWidgets {
                    card: card.clone(),
                    badge,
                    check: if is_kept { None } else { Some(check) },
                });
        }
        drop(session);
        imp.suppress_similar_toggles.set(false);
        self.update_similar_chrome();
    }

    fn update_similar_chrome(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let count = session
            .similar_groups
            .iter()
            .flat_map(|g| g.members.iter())
            .filter(|m| m.selected)
            .count();
        let bytes: u64 = session
            .similar_groups
            .iter()
            .flat_map(|g| g.members.iter())
            .filter(|m| m.selected)
            .map(|m| m.image.size)
            .sum();
        imp.similar_action_summary.set_text(&format!(
            "{count} photo{} selected · {} will be freed",
            if count == 1 { "" } else { "s" },
            format_bytes(bytes)
        ));
        imp.similar_trash_btn.set_sensitive(count > 0);
        if count == 0 {
            imp.similar_move_folder_row
                .set_subtitle("Select photos to relocate under another folder");
            imp.similar_move_folder_row.set_sensitive(false);
        } else {
            imp.similar_move_folder_row.set_subtitle(&format!(
                "Recreates each full path under the folder you choose ({count} selected)"
            ));
            imp.similar_move_folder_row.set_sensitive(true);
        }
        let can_compare = imp.compare_selection.borrow().len() == 2;
        imp.similar_compare_btn.set_sensitive(can_compare);
        let compare_n = imp.compare_selection.borrow().len();
        let compare_hint = match compare_n {
            0 => "Click two photos to Compare",
            1 => "Click one more photo to Compare",
            2 => "Compare ready",
            _ => "Compare only uses two photos",
        };
        imp.similar_compare_btn.set_tooltip_text(Some(compare_hint));

        for (i, group) in session.similar_groups.iter().enumerate() {
            let Some(row) = imp.similar_group_list.row_at_index(i as i32) else {
                continue;
            };
            let Some(row) = row.downcast_ref::<adw::ActionRow>() else {
                continue;
            };
            let nsel = group.members.iter().filter(|m| m.selected).count();
            let min_pct = group
                .members
                .iter()
                .map(|m| m.percent_alike)
                .min()
                .unwrap_or(0);
            let max_pct = group
                .members
                .iter()
                .map(|m| m.percent_alike)
                .max()
                .unwrap_or(0);
            let mut sub = format!(
                "{} photos · {min_pct}–{max_pct}% alike · {}",
                group.members.len(),
                format_bytes(group.reclaimable_bytes)
            );
            if nsel > 0 {
                sub.push_str(&format!(" · {nsel} selected"));
            }
            row.set_subtitle(&sub);
        }
    }

    fn toggle_similar_member(&self, path: &Path, selected: bool) {
        let imp = self.imp();
        if imp.suppress_similar_toggles.get() {
            return;
        }
        let mut session = imp.session.borrow_mut();
        for group in &mut session.similar_groups {
            if group.members.iter().any(|m| m.image.path == path) {
                if let Err(e) = set_similar_selected(group, path, selected) {
                    drop(session);
                    self.toast(&e.to_string());
                    self.refresh_similar_grid();
                    return;
                }
                break;
            }
        }
        drop(session);
        self.sync_similar_tiles();
    }

    /// Tick every non-kept photo in the **current** group only.
    fn select_similar_group_others(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            let Some(idx) = session.selected_group else {
                return;
            };
            if let Some(group) = session.similar_groups.get_mut(idx) {
                select_all_but_kept(group);
            }
        }
        self.sync_similar_tiles();
    }

    /// Clear Trash ticks in the **current** group only.
    fn clear_similar_group_selection(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            let Some(idx) = session.selected_group else {
                return;
            };
            if let Some(group) = session.similar_groups.get_mut(idx) {
                for m in &mut group.members {
                    m.selected = false;
                }
            }
        }
        self.sync_similar_tiles();
    }

    /// Header-menu action: tick others in every group.
    fn select_all_similar_groups(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            for group in &mut session.similar_groups {
                select_all_but_kept(group);
            }
        }
        self.sync_similar_tiles();
    }

    /// Header-menu action: clear Trash ticks in every group.
    fn clear_all_similar_selections(&self) {
        {
            let mut session = self.imp().session.borrow_mut();
            for group in &mut session.similar_groups {
                for m in &mut group.members {
                    m.selected = false;
                }
            }
        }
        self.sync_similar_tiles();
    }

    fn on_similar_threshold_changed(&self, threshold: u32) {
        let imp = self.imp();
        if imp.session.borrow().mode != ScanMode::Similar {
            return;
        }
        if imp.session.borrow().similar_images.is_empty() {
            return;
        }
        if imp.session.borrow().similar_threshold == threshold {
            return;
        }
        // Preserve Trash ticks and manual Kept (by path) across regroup.
        let selected_paths: std::collections::HashSet<_> = {
            let session = imp.session.borrow();
            session
                .similar_groups
                .iter()
                .flat_map(|g| g.members.iter())
                .filter(|m| m.selected)
                .map(|m| m.image.path.clone())
                .collect()
        };
        let kept_paths: std::collections::HashSet<_> = {
            let session = imp.session.borrow();
            session
                .similar_groups
                .iter()
                .filter_map(|g| g.members.first().map(|m| m.image.path.clone()))
                .collect()
        };
        {
            let mut session = imp.session.borrow_mut();
            session.similar_threshold = threshold;
            let images = session.similar_images.clone();
            let mut groups = crate::similar_scan::regroup(&images, threshold);
            for group in &mut groups {
                if let Some(path) = group
                    .members
                    .iter()
                    .map(|m| m.image.path.clone())
                    .find(|p| kept_paths.contains(p))
                {
                    let _ = set_similar_kept(group, &path);
                }
                let kept = group.members.first().map(|r| r.image.path.clone());
                for m in &mut group.members {
                    let is_kept = kept.as_ref() == Some(&m.image.path);
                    m.selected = !is_kept && selected_paths.contains(&m.image.path);
                }
                // Safety: never select every copy.
                if !group.members.is_empty() && group.members.iter().all(|m| m.selected) {
                    if let Some(first) = group.members.first_mut() {
                        first.selected = false;
                    }
                }
            }
            session.similar_groups = groups;
            session.selected_group = if session.similar_groups.is_empty() {
                None
            } else {
                Some(0)
            };
        }
        self.refresh_similar_results();
    }

    fn trash_similar_selected(&self) {
        let imp = self.imp();
        let session = imp.session.borrow();
        let mut to_trash: Vec<(PathBuf, u64)> = Vec::new();
        let mut missing: Vec<PathBuf> = Vec::new();
        for group in &session.similar_groups {
            for member in group.members.iter().filter(|m| m.selected) {
                // SPEC: re-stat before acting. Resolve moved files when possible.
                match trash::resolve_existing_path(&member.image.path) {
                    Some(path) => to_trash.push((path, member.image.size)),
                    None => missing.push(member.image.path.clone()),
                }
            }
        }
        drop(session);
        if to_trash.is_empty() && missing.is_empty() {
            self.toast("Nothing selected");
            return;
        }
        let (batch, errors) = trash::trash_paths_lenient(&to_trash);
        let mut session = imp.session.borrow_mut();
        let mut removed = std::collections::HashSet::new();
        for p in &missing {
            removed.insert(p.clone());
            removed.insert(crate::paths::prefer_host_path(p));
        }
        for (p, _) in &to_trash {
            removed.insert(p.clone());
            removed.insert(crate::paths::prefer_host_path(p));
        }
        for item in &batch.items {
            removed.insert(item.original.clone());
        }
        // Also drop members whose path basename matches a resolved trash target.
        let removed_names: std::collections::HashSet<_> = removed
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_os_string()))
            .collect();
        {
            let gone = |p: &std::path::Path| {
                removed.contains(p) || removed.contains(&crate::paths::prefer_host_path(p))
            };
            let similar: Vec<_> = session
                .similar_groups
                .iter()
                .filter(|g| g.members.iter().any(|m| gone(&m.image.path)))
                .cloned()
                .collect();
            let similar_images: Vec<_> = session
                .similar_images
                .iter()
                .filter(|h| gone(&h.path))
                .cloned()
                .collect();
            session.undo_groups = crate::session::UndoGroups {
                similar,
                similar_images,
                ..Default::default()
            };
        }
        for group in &mut session.similar_groups {
            group.members.retain(|m| {
                if removed.contains(&m.image.path)
                    || removed.contains(&crate::paths::prefer_host_path(&m.image.path))
                {
                    return false;
                }
                // Stale path pointing at a file we just trashed under another folder.
                if let Some(name) = m.image.path.file_name() {
                    if removed_names.contains(name) && !m.image.path.exists() {
                        return false;
                    }
                }
                true
            });
            if let Some(first) = group.members.first_mut() {
                first.selected = false;
                first.distance = 0;
                first.percent_alike = 100;
            }
            group.reclaimable_bytes = group.members.iter().skip(1).map(|m| m.image.size).sum();
        }
        session.similar_groups.retain(|g| g.members.len() > 1);
        session.similar_images.retain(|h| {
            !removed.contains(&h.path)
                && !removed.contains(&crate::paths::prefer_host_path(&h.path))
        });
        let journal_actions: Vec<_> = batch
            .items
            .iter()
            .map(|item| JournalAction {
                kind: ActionKind::Trash,
                path: item.original.clone(),
                original_path: Some(item.original.clone()),
                keep_path: None,
                size: item.size,
            })
            .collect();
        if let Some(mut j) = session.active_journal.take() {
            let _ = session.journal.append_actions(&mut j, journal_actions);
            session.active_journal = Some(j);
        }
        let n = batch.len();
        let skipped = missing.len() + errors.len();
        if n > 0 {
            session.undo = Some(batch.clone());
        }
        drop(session);
        if n > 0 {
            self.toast_undo(&format!(
                "{n} photo{} moved to Trash",
                if n == 1 { "" } else { "s" }
            ));
        }
        if skipped > 0 {
            let detail = if !errors.is_empty() {
                errors[0].clone()
            } else {
                format!(
                    "{skipped} selected photo{} no longer on disk",
                    if skipped == 1 { "" } else { "s" }
                )
            };
            self.toast(&detail);
        } else if n == 0 {
            self.toast("Nothing could be moved to Trash");
        }
        self.refresh_similar_results();
    }
}

/// Narrow cool-gray cast to the right of `x` (wipe + left viewport edge).
fn apply_similar_badge(
    badge: &gtk::Label,
    is_kept: bool,
    kept_is_best: bool,
    compare_slot: Option<usize>,
    selected: bool,
    percent_alike: u32,
) {
    for class in ["success", "accent", "error", "dim-label"] {
        badge.remove_css_class(class);
    }
    if is_kept {
        badge.set_text(if kept_is_best {
            "Kept: best quality"
        } else {
            "Kept: your choice"
        });
        badge.add_css_class("success");
    } else if let Some(slot) = compare_slot {
        badge.set_text(&if selected {
            format!("Compare {} · Trash", slot + 1)
        } else {
            format!("Compare {}", slot + 1)
        });
        badge.add_css_class("accent");
    } else if selected {
        badge.set_text("Selected for Trash");
        badge.add_css_class("error");
    } else {
        badge.set_text(&format!("{percent_alike}% alike"));
        badge.add_css_class("dim-label");
    }
}

fn paint_cast_shadow_right(cr: &gtk::cairo::Context, x: f64, h: f64) {
    // ~5px deep, Adwaita-ish charcoal rather than soft black bloom.
    const STEPS: i32 = 5;
    for i in 1..=STEPS {
        let t = f64::from(i) / f64::from(STEPS);
        let a = 0.28 * (1.0 - t).powi(2);
        cr.set_source_rgba(0.11, 0.11, 0.12, a);
        cr.set_line_width(1.25);
        let xi = x + f64::from(i) - 0.25;
        cr.move_to(xi, 0.0);
        cr.line_to(xi, h);
        let _ = cr.stroke();
    }
}

/// Narrow cool-gray cast downward from `y` (top viewport edge).
fn paint_cast_shadow_down(cr: &gtk::cairo::Context, w: f64, y: f64) {
    const STEPS: i32 = 5;
    for i in 1..=STEPS {
        let t = f64::from(i) / f64::from(STEPS);
        let a = 0.28 * (1.0 - t).powi(2);
        cr.set_source_rgba(0.11, 0.11, 0.12, a);
        cr.set_line_width(1.25);
        let yi = y + f64::from(i) - 0.25;
        cr.move_to(0.0, yi);
        cr.line_to(w, yi);
        let _ = cr.stroke();
    }
}

fn rounded_rect_path(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

fn build_compare_identity(
    name: &gtk::Label,
    path: &gtk::Label,
    dims: &gtk::Label,
    align: gtk::Align,
) -> gtk::Box {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    col.set_hexpand(true);
    col.set_halign(align);
    col.set_tooltip_text(Some("Click to Preview this photo"));

    name.add_css_class("heading");
    name.set_halign(align);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    name.set_selectable(true);
    name.set_wrap(false);

    path.add_css_class("caption");
    path.add_css_class("dim-label");
    path.set_halign(align);
    path.set_wrap(true);
    path.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    path.set_selectable(true);

    dims.add_css_class("caption");
    dims.add_css_class("dim-label");
    dims.set_halign(align);

    col.append(name);
    col.append(path);
    col.append(dims);
    col
}

fn set_compare_identity(
    name: &gtk::Label,
    path_label: &gtk::Label,
    dims: &gtk::Label,
    path: &Path,
    width: u32,
    height: u32,
    size: u64,
) {
    let host = crate::paths::prefer_host_path(path);
    let file_name = host
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Photo".into());
    let full = host.display().to_string();
    name.set_text(&file_name);
    name.set_tooltip_text(Some(&full));
    path_label.set_text(&full);
    path_label.set_tooltip_text(Some(&full));
    dims.set_text(&format!("{width} × {height} · {}", format_bytes(size)));
}

fn refresh_entry_meta(file: &mut winnow_core::FileEntry) {
    if let Ok(meta) = std::fs::metadata(&file.path) {
        use std::os::unix::fs::MetadataExt;
        file.dev = meta.dev();
        file.ino = meta.ino();
        file.size = meta.len();
        file.mtime_ns = meta
            .mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(meta.mtime_nsec());
    }
}

fn file_entry_from_path(path: PathBuf) -> Option<winnow_core::FileEntry> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(&path).ok()?;
    Some(winnow_core::FileEntry {
        path,
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.len(),
        mtime_ns: meta
            .mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(meta.mtime_nsec()),
        btime_ns: None,
        root: winnow_core::RootId(0),
        root_role: FolderRole::Normal,
    })
}

fn move_toast_message(moved_count: usize, skipped_count: usize) -> String {
    let mut msg = format!(
        "Moved {moved_count} file{}",
        if moved_count == 1 { "" } else { "s" }
    );
    if skipped_count > 0 {
        msg.push_str(&format!(
            " · skipped {skipped_count} changed file{}",
            if skipped_count == 1 { "" } else { "s" }
        ));
    }
    msg
}

fn execute_move_batches(
    batches: Vec<(Option<winnow_core::FileEntry>, Vec<winnow_core::FileEntry>)>,
    dest: &Path,
    scan_roots: &[PathBuf],
) -> Result<
    (
        usize,
        usize,
        std::collections::HashSet<PathBuf>,
        Vec<JournalAction>,
    ),
    String,
> {
    let mut moved_paths = std::collections::HashSet::new();
    let mut journal_actions = Vec::new();
    let mut moved_count = 0usize;
    let mut skipped_count = 0usize;

    for (keep, files) in batches {
        match move_selected_to_folder(keep.as_ref(), &files, dest, scan_roots) {
            Ok(outcome) => {
                skipped_count += outcome.skipped.len();
                for item in outcome.moved {
                    moved_paths.insert(item.from.clone());
                    moved_paths.insert(crate::paths::prefer_host_path(&item.from));
                    journal_actions.push(JournalAction {
                        kind: ActionKind::Move,
                        path: item.to.clone(),
                        original_path: Some(item.from.clone()),
                        keep_path: keep.as_ref().map(|k| k.path.clone()),
                        size: item.size,
                    });
                    moved_count += 1;
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }

    Ok((moved_count, skipped_count, moved_paths, journal_actions))
}

fn rewrite_group_paths(groups: &mut [winnow_core::DuplicateGroup]) {
    for group in groups {
        for member in &mut group.files {
            member.file.path = crate::paths::prefer_host_path(&member.file.path);
        }
    }
}

/// Paint `pixbuf` with cover fit, then the Compare zoom and pan.
fn paint_pixbuf_cover(
    cr: &gtk::cairo::Context,
    pixbuf: &gtk::gdk_pixbuf::Pixbuf,
    width: i32,
    height: i32,
    zoom: f64,
    pan_x: f64,
    pan_y: f64,
) {
    use gtk::gdk::prelude::GdkCairoContextExt;

    let pw = f64::from(pixbuf.width());
    let ph = f64::from(pixbuf.height());
    if pw <= 0.0 || ph <= 0.0 || width <= 0 || height <= 0 {
        return;
    }
    let scale = (f64::from(width) / pw).max(f64::from(height) / ph) * zoom;
    let dw = pw * scale;
    let dh = ph * scale;
    let x = (f64::from(width) - dw) / 2.0 + pan_x;
    let y = (f64::from(height) - dh) / 2.0 + pan_y;
    cr.save().ok();
    cr.translate(x, y);
    cr.scale(scale, scale);
    cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
    let _ = cr.paint();
    cr.restore().ok();
}

/// EXPERIMENT: compare diff — the overlay is the fit-view tint; zoom and pan match the photos.
fn paint_pixbuf_fill(
    cr: &gtk::cairo::Context,
    pixbuf: &gtk::gdk_pixbuf::Pixbuf,
    width: i32,
    height: i32,
    zoom: f64,
    pan_x: f64,
    pan_y: f64,
) {
    use gtk::gdk::prelude::GdkCairoContextExt;

    let pw = f64::from(pixbuf.width());
    let ph = f64::from(pixbuf.height());
    if pw <= 0.0 || ph <= 0.0 || width <= 0 || height <= 0 {
        return;
    }
    let sx = f64::from(width) / pw * zoom;
    let sy = f64::from(height) / ph * zoom;
    let x = (f64::from(width) - pw * sx) / 2.0 + pan_x;
    let y = (f64::from(height) - ph * sy) / 2.0 + pan_y;
    cr.save().ok();
    cr.translate(x, y);
    cr.scale(sx, sy);
    cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
    let _ = cr.paint();
    cr.restore().ok();
}

fn compare_icon_button(icon: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button.add_css_class("flat");
    button
}

fn compare_pointer(controller: &gtk::EventControllerScroll) -> Option<(f64, f64)> {
    let widget = controller.widget()?;
    let (x, y) = controller.current_event()?.position()?;
    let native = widget.native()?;
    let local = native
        .upcast_ref::<gtk::Widget>()
        .compute_point(&widget, &gtk::graphene::Point::new(x as f32, y as f32))?;
    Some((f64::from(local.x()), f64::from(local.y())))
}
