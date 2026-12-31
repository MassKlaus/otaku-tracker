//! Otaku Tracker: finds manga, manhwa and comics on many sites, keeps a library of them,
//! downloads them, and reads them.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anilist;
mod anime;
mod app;
mod audio;
mod auto_scroll;
mod bridge;
mod browse;
#[cfg(feature = "bundle")]
mod bundle;
mod backup;
mod cache;
mod categories;
mod debug;
mod download;
mod episodes;
mod fetch;
mod genres;
#[cfg(windows)]
mod icon;
mod images;
mod import;
mod library;
mod marks;
mod media_controls;
mod migrate;
mod miruro;
mod model;
mod music;
mod picture;
mod reader;
mod reader_loader;
mod scenes;
mod settings;
mod stats;
mod store;
mod suggest;
#[cfg(test)]
mod testing;
mod ui;
mod updater;
mod video;

use rune::AppSpec;

pub use app::State;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let headless = ["--snap", "--html", "--tree"].iter().any(|flag| has(flag));
    if has("--debug") {
        debug::enable();
        debug::install_panic_hook();
    }
    let app = rune::App::new(AppSpec::<State> {
        scenes: scenes::ALL,
        on_key: Some(ui::shell::on_key),
        poll: Some(auto_scroll::poll),
        min_size: Some((900.0, 600.0)),
        ..AppSpec::new("Otaku Tracker", (1240.0, 820.0), State::empty, ui::shell::view)
    });
    if headless {
        app.run();
        return;
    }
    let handle = app.handle();
    if has("--debug") {
        let port = args.iter().position(|arg| arg == "--debug-port").and_then(|at| args.get(at + 1));
        debug::start_server(handle.clone(), port.and_then(|port| port.parse().ok()).unwrap_or(8765));
    }
    #[cfg(windows)]
    let ready_handle = handle.clone();
    #[cfg(windows)]
    let app = app.on_ready(move |_| {
        icon::set();
        media_controls::init(ready_handle.clone());
    });
    app.init(move || State::open(handle.clone())).on_quit(|s: &mut State, _| s.close()).run();
}
