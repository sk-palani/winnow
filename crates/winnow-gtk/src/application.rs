use std::path::Path;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::gio;
use gtk::glib;
use gtk::prelude::ApplicationExtManual;

use crate::window::WinnowWindow;

const APP_ID: &str = "io.github.sk_palani.Winnow";

/// Dev builds are not installed, so point the icon theme at `data/icons`.
fn register_source_icons() {
    gtk::Window::set_default_icon_name(APP_ID);
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/icons");
    let Ok(icons) = icons.canonicalize() else {
        return;
    };
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    gtk::IconTheme::for_display(&display).add_search_path(icons);
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct WinnowApplication;

    #[glib::object_subclass]
    impl ObjectSubclass for WinnowApplication {
        const NAME: &'static str = "WinnowApplication";
        type Type = super::WinnowApplication;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for WinnowApplication {}

    impl ApplicationImpl for WinnowApplication {
        fn activate(&self) {
            register_source_icons();
            crate::volumes::watch();
            let app = self.obj();
            app.set_accels_for_action("win.preferences", &["<Control>comma"]);
            if let Some(window) = app.active_window() {
                window.present();
                return;
            }
            let handle = app.clone();
            crate::upgrade_ui::run_then(app.upcast_ref(), move || {
                WinnowWindow::new(handle.upcast_ref()).present();
            });
        }
    }

    impl GtkApplicationImpl for WinnowApplication {}
    impl AdwApplicationImpl for WinnowApplication {}
}

glib::wrapper! {
    pub struct WinnowApplication(ObjectSubclass<imp::WinnowApplication>)
        @extends gio::Application, gtk::Application, adw::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl WinnowApplication {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("application-id", APP_ID)
            .build()
    }

    pub fn run(&self) -> glib::ExitCode {
        ApplicationExtManual::run(self)
    }
}

impl Default for WinnowApplication {
    fn default() -> Self {
        Self::new()
    }
}
