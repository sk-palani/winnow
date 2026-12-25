mod application;
mod catalog_ui;
mod compare_diff;
mod compare_view;
#[cfg(feature = "elevated")]
mod elevated;
mod group_item;
mod keyring;
mod paths;
mod preferences_ui;
mod preview;
mod scan_progress;
mod session;
mod similar_scan;
mod thumbnails;
mod transfer_ui;
mod trash;
mod upgrade_ui;
mod util;
mod volumes;
mod window;
mod window_state;

use anyhow::Result;
use application::WinnowApplication;
use tracing_subscriber::EnvFilter;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let app = WinnowApplication::new();
    app.run();
    Ok(())
}
