//! Who draws a window's title bar on Linux.

use gpui::WindowDecorations;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

struct Asking;

impl Dispatch<WlRegistry, GlobalListContents> for Asking {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The desktop, or profold where the desktop has none to give, as GNOME has
/// not on Wayland. GPUI takes the desktop to draw one whenever it is asked to,
/// so what the desktop offers is looked up here.
pub fn decorations() -> WindowDecorations {
    // GPUI's own test for Wayland.
    if !std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()) {
        return WindowDecorations::Server;
    }
    match offers("zxdg_decoration_manager_v1") {
        Some(false) => WindowDecorations::Client,
        _ => WindowDecorations::Server,
    }
}

fn offers(interface: &str) -> Option<bool> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, _) = registry_queue_init::<Asking>(&connection).ok()?;
    Some(
        globals
            .contents()
            .with_list(|all| all.iter().any(|g| g.interface == interface)),
    )
}
