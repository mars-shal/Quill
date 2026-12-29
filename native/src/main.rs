#[macro_use]
mod i18n;
mod agents;
mod app;
#[cfg(test)]
mod app_tests;
mod assistant;
mod attachments;
mod backend;
mod backgrounds;
mod backup;
mod board;
mod brands;
mod cards;
mod chats;
mod collab;
mod collect;
mod comments;
mod concept;
mod connectors;
mod contrast;
mod demo;
mod dialogs;
mod diff;
mod doc;
mod editor;
mod embed;
mod fonts;
mod forms;
mod ghost;
mod guided;
mod icons;
mod images;
mod import;
mod interview;
mod layout;
mod library;
mod local;
mod maps;
mod math;
mod mcp;
mod mention;
mod ocr;
mod onboarding;
mod orb;
#[cfg(test)]
mod overflow_tests;
mod preview;
mod profile;
mod provider_setup;
mod readonly;
mod reveal;
mod settings;
mod source;
mod styles;
mod system;
mod tags;
mod theme;
mod theme_editor;
mod transfer;
mod ui;
mod updates;
mod usage;
mod verify;
mod versions;
mod voice;
mod window_state;

use rune::AppSpec;

fn main() {
    quill_core::sidecar::set_build_info(env!("CARGO_PKG_VERSION"), "native");
    let args: Vec<String> = std::env::args().collect();
    updates::handle_cli(&args);
    mcp::handle_cli(&args);
    let saved = backend::data_dir(&args).ok().and_then(|dir| window_state::load(&dir));
    let spec = AppSpec {
        min_size: Some((600.0, 520.0)),
        fonts: fonts::FONTS,
        families: (fonts::SANS, fonts::MONO),
        setup: Some(app::setup),
        poll: Some(app::poll),
        on_key: Some(app::on_key),
        ..AppSpec::new("kahku", (1280.0, 840.0), app::App::boot, app::view)
    };
    window_state::apply(rune::App::new(spec), saved)
        .titlebar(rune::Titlebar::new(ui::WINDOW_BAND).own_frame(true))
        .recover_panics_with(app::crash_view)
        .capture_panic_location(true)
        .on_window(window_state::remember)
        .on_ready(window_state::keep_on_screen)
        .on_close(app::exit)
        .on_quit(app::exit)
        .run();
}
