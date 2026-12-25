//! profold — a molecular viewer for proteins, molecules, crystals and
//! simulation trajectories, with structure prediction as a plugin.

// A release build on Windows is a window, not a console program.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod align;
mod analysis;
mod assembly;
#[cfg(test)]
mod bench;
mod bonds;
mod chat;
mod compare;
mod connect;
mod contacts;
mod dssp;
mod elements;
mod fetch;
mod formats;
#[cfg(target_os = "linux")]
mod frame;
mod gpu;
mod job;
mod link;
mod mcp;
mod measure;
mod movie;
mod pbc;
mod plugins;
mod protein;
mod render;
mod samples;
mod script;
mod search;
mod select;
mod settings;
mod surface;
mod theme;
mod tmalign;
mod trace;
mod ui;
mod update;
mod volume;

use gpui::{
    point, px, size, App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds,
    WindowOptions,
};

/// The part of the main screen the taskbar leaves free. GPUI gives the whole
/// screen, and centres a window behind the taskbar.
#[cfg(windows)]
fn beside_taskbar(cx: &App) -> Option<gpui::Size<gpui::Pixels>> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    let screen = cx.primary_display()?.bounds().size;
    // SAFETY: plain calls, and `info` says its own size as Windows asks.
    let info = unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let main = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(main, &mut info) == 0 {
            return None;
        }
        info
    };
    // Windows counts in the screen's own pixels and GPUI in scaled ones, so
    // what is free is taken as a share of the whole.
    let (whole, free) = (info.rcMonitor, info.rcWork);
    let share = |free: i32, whole: i32| free as f32 / whole.max(1) as f32;
    Some(size(
        screen.width * share(free.right - free.left, whole.right - whole.left),
        screen.height * share(free.bottom - free.top, whole.bottom - whole.top),
    ))
}

/// A window of this size, or as much of it as fits, in the middle of the room.
/// Windows places a new window from the corner of the free part of the screen,
/// so the place is within that.
#[cfg(any(windows, test))]
fn fitted(
    window: gpui::Size<gpui::Pixels>,
    room: gpui::Size<gpui::Pixels>,
) -> Bounds<gpui::Pixels> {
    // For the frame Windows adds around it, and a little air.
    const AIR: f32 = 24.;
    let window = size(
        window.width.min(room.width - px(AIR)),
        window.height.min(room.height - px(AIR)),
    );
    let corner = point(
        (room.width - window.width) / 2.,
        (room.height - window.height) / 2.,
    );
    Bounds::new(corner, window)
}

fn main() {
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a == "--version" || a == "-V")
    {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Console::AttachConsole(
                windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
        println!("profold {}", update::VERSION);
        return;
    }
    // `profold mcp` is the other end of the line to a window, not a window.
    if std::env::args().nth(1).is_some_and(|a| a == "mcp") {
        std::process::exit(mcp::main(&std::env::args().skip(2).collect::<Vec<_>>()));
    }
    update::tidy();
    // Setting up the graphics card takes a moment; do it while the window
    // opens rather than on the first frame.
    std::thread::spawn(|| gpu::get());
    Application::new()
        .with_assets(theme::Icons)
        .run(|cx: &mut App| {
            #[cfg(target_os = "macos")]
            set_dock_icon();
            theme::add_fonts(cx);
            ui::input::bind_keys(cx);
            ui::code::bind_keys(cx);
            ui::workspace::bind_keys(cx);
            // Closing the window quits, except on a Mac, where the app stays in
            // the Dock as Mac apps do.
            #[cfg(not(target_os = "macos"))]
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.set_menus(ui::workspace::menus());

            // With the panel under the view, the window opens phone-shaped.
            let window_size = if settings::Settings::load().vertical {
                let screen = cx
                    .primary_display()
                    .map(|d| f32::from(d.bounds().size.height))
                    .unwrap_or(900.);
                let height = (screen - 120.).clamp(600., 900.);
                size(px(ui::workspace::phone_width(height)), px(height))
            } else {
                size(px(1180.), px(760.))
            };
            let bounds = Bounds::centered(None, window_size, cx);
            #[cfg(windows)]
            let bounds = beside_taskbar(cx).map_or(bounds, |room| fitted(window_size, room));
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("profold".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(16.), px(15.))),
                    }),
                    // Linux asks the compositor for its own title bar; where it
                    // has none to give (GNOME on Wayland), the tab bar draws the
                    // window's buttons itself.
                    #[cfg(target_os = "linux")]
                    window_decorations: Some(frame::decorations()),
                    app_id: Some("dev.profold".into()),
                    focus: true,
                    ..Default::default()
                },
                |window, cx| {
                    let view = cx.new(|cx| ui::workspace::Workspace::new(window, cx));
                    // `profold 1CRN` or `profold traj.xyz` opens with that
                    // loaded, and each further argument in a tab of its own. With
                    // the SimpleFold plugin, `--fold` predicts an entry in a fold
                    // tab instead of fetching it, and `--compare` does both and
                    // lays one over the other.
                    let mut args: Vec<String> = std::env::args().skip(1).collect();
                    // `--run script.txt` runs a script of console commands in the
                    // first tab, once what it opens has opened.
                    let script = args.iter().position(|a| a == "--run").map(|i| {
                        let file = args.get(i + 1).cloned().unwrap_or_default();
                        args.drain(i..(i + 2).min(args.len()));
                        std::fs::read_to_string(&file)
                            .map(|t| t.lines().map(str::to_string).collect::<Vec<_>>())
                            .unwrap_or_else(|e| vec![format!("# could not read {file}: {e}")])
                    });
                    let verb = args.first().filter(|a| a.starts_with("--")).cloned();
                    let targets = &args[usize::from(verb.is_some())..];
                    view.update(cx, |this, cx| {
                        // `--fold` alone opens an empty fold tab.
                        #[cfg(feature = "simplefold")]
                        if verb.as_deref() == Some("--fold") && targets.is_empty() {
                            this.add(ui::app::Mode::Fold, window, cx);
                        }
                        // With nothing named, the tabs of last time come back.
                        if targets.is_empty() && verb.is_none() {
                            this.restore(window, cx);
                        }
                        for (n, target) in targets.iter().enumerate() {
                            let path = std::path::PathBuf::from(target);
                            match verb.as_deref() {
                                #[cfg(feature = "simplefold")]
                                Some("--compare") | Some("--fold") => {
                                    let tab = this.add(ui::app::Mode::Fold, window, cx);
                                    let compare = verb.as_deref() == Some("--compare");
                                    tab.update(cx, |tab, cx| {
                                        if compare {
                                            tab.open_comparison(target, cx)
                                        } else {
                                            tab.open_fold(target, cx)
                                        }
                                    });
                                }
                                _ => {
                                    let tab = if n == 0 {
                                        this.active()
                                    } else {
                                        this.add(ui::app::Mode::View, window, cx)
                                    };
                                    tab.update(cx, |tab, cx| {
                                        if path.is_file() {
                                            tab.open_path(path, cx)
                                        } else {
                                            tab.open(target, cx)
                                        }
                                    });
                                }
                            }
                        }
                        if let Some(lines) = script {
                            this.active()
                                .update(cx, |tab, cx| tab.queue_script(lines, cx));
                        }
                        // `PROFOLD_TYPE=caffeine` types into the field without
                        // pressing Return, for looking at the search results.
                        if let Ok(text) = std::env::var("PROFOLD_TYPE") {
                            this.active().update(cx, |tab, cx| tab.type_text(&text, cx));
                        }
                    });
                    view
                },
            )
            .unwrap();
            if let Some(window) = cx.windows().first().and_then(|w| w.downcast()) {
                ui::app::remote::listen(window, cx);
            }
            cx.activate(true);
        });
}

/// Puts the logo in the Dock. A bundled build gets it from Info.plist; this
/// covers `cargo run` and a bare binary.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(include_bytes!("../assets/icon.png"));
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_opens_clear_of_the_taskbar() {
        // A 1280 by 780 screen with a taskbar 48 high.
        let room = size(px(1280.), px(732.));
        let small = fitted(size(px(1180.), px(760.)), room);
        assert_eq!(small.size, size(px(1180.), px(708.)));
        assert_eq!(small.origin, point(px(50.), px(12.)));
        // Where there is room it keeps its size.
        let large = fitted(size(px(1180.), px(760.)), size(px(1920.), px(1032.)));
        assert_eq!(large.size, size(px(1180.), px(760.)));
        assert_eq!(large.origin, point(px(370.), px(136.)));
    }
}
