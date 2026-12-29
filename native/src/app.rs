use std::time::Duration;

use quill_core::documents::{self, Document};
use rune::tok::type_;
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, Waker, col, el, row, text};

use crate::assistant::Assistant;
use crate::backend::{Backend, Ctx};
use crate::dialogs::{self, Dialog};
use crate::editor::{self, Editor};
use crate::library::{self, Library};
use crate::settings::SettingsView;
use crate::theme::Theme;
use crate::ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Library,
    Editor,
}

pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
    pub until: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Writing {
    pub autosave: bool,
    pub word_count: bool,
    pub reading: &'static str,
    /// Inline completions, and the quiet seconds before one is asked for.
    pub completions: bool,
    pub completion_delay: f64,
    pub reduce_motion: bool,
    /// The editor marks misspelled words (Settings, Writing), as the web sets `spellcheck` on it.
    pub spellcheck: bool,
    /// The stored writing profile as a turn receives it (`writingProfileFor`).
    pub writing_profile: String,
    /// The page's paper texture: a bundled id, a picked image's data URL, and how
    /// much of it the reader chose to show through the veil (`None`: the side's default).
    pub texture: String,
    pub texture_data: String,
    pub texture_wash: Option<f64>,
    /// The wallpaper behind the whole app, how opaque the panels stay over it and
    /// how much it is dimmed, both 0 to 100.
    pub wallpaper: String,
    pub surface_alpha: i64,
    pub scrim: i64,
}

impl Writing {
    /// How much of the texture shows through on a dark or a light page.
    pub fn wash(&self, dark: bool) -> f64 {
        crate::backgrounds::resolve_wash(self.texture_wash, dark)
    }
}

impl Default for Writing {
    fn default() -> Self {
        Writing {
            autosave: true,
            word_count: true,
            reading: crate::fonts::reading("Arial"),
            completions: true,
            completion_delay: 0.9,
            reduce_motion: false,
            spellcheck: true,
            writing_profile: String::new(),
            texture: String::new(),
            texture_data: String::new(),
            texture_wash: None,
            wallpaper: String::new(),
            surface_alpha: 100,
            scrim: 0,
        }
    }
}

/// `writingProfileFor`: the stored profile's `prompt`, or nothing when it is absent or unreadable.
pub fn writing_profile_for(stored: &str) -> String {
    serde_json::from_str::<serde_json::Value>(if stored.is_empty() { "null" } else { stored })
        .ok()
        .and_then(|v| v.get("prompt").and_then(|p| p.as_str()).map(str::to_string))
        .unwrap_or_default()
}

impl From<&quill_core::settings::Settings> for Writing {
    fn from(s: &quill_core::settings::Settings) -> Self {
        Writing {
            autosave: s.autosave,
            word_count: s.word_count,
            reading: crate::fonts::reading(&s.font),
            completions: s.completions,
            completion_delay: s.completion_delay.max(300) as f64 / 1000.0,
            reduce_motion: s.reduce_motion,
            spellcheck: s.spellcheck,
            writing_profile: writing_profile_for(&s.writing_profile),
            texture: s.editor_texture.clone(),
            texture_data: s.editor_texture_data.clone(),
            texture_wash: s.texture_wash,
            wallpaper: s.wallpaper.clone(),
            surface_alpha: s.surface_alpha,
            scrim: s.scrim,
        }
    }
}

pub struct App {
    /// The frame clock, in seconds, as `poll` last saw it.
    pub now: f64,
    pub connectors: crate::connectors::Connectors,
    pub tags: crate::tags::Editor,
    pub collect: crate::collect::Collect,
    /// The mind map open on the Mind maps page or in a document's Map view.
    pub map_editor: Option<crate::maps::Editor>,
    /// What the open document shows: its page, its board, its map or its notes.
    pub doc_view: crate::editor::DocView,
    pub board: Option<crate::board::State>,
    pub source: Option<crate::source::Source>,
    /// The Markdown file the open document is kept in step with.
    pub linked_file: Option<String>,
    pub linked_file_warned: bool,
    pub styles: crate::styles::Studio,
    pub collab: crate::collab::Collab,
    /// The card or idea open in its modal.
    pub card_form: Option<crate::cards::Form>,
    pub sidebar: crate::layout::Sidebar,
    pub mcp_server: Option<crate::agents::Server>,
    /// The comment being written in the comments dialog.
    pub comment_draft: TextEdit,
    pub voice: crate::voice::Voice,
    pub updates: crate::updates::Updates,
    /// Links a background task asked to open (a sign-in page); `poll` opens them.
    pub open_urls: Vec<String>,
    /// Pictures in the open document, decoded off the UI thread.
    pub images: crate::images::Images,
    pub backgrounds: crate::backgrounds::Backgrounds,
    pub backend: Option<Backend>,
    pub data_dir: Option<std::path::PathBuf>,
    /// The app itself rather than a test: it records token usage and keeps the writing
    /// profile current in the background.
    pub automatic: bool,
    /// CLIs and local servers found on this machine (`localTools`), for onboarding and
    /// Settings; `None` until the first scan.
    pub local_tools: Option<Vec<quill_core::cli_tools::DetectedTool>>,
    pub settings: SettingsView,
    pub dialog: Dialog,
    pub onboarding: crate::onboarding::Onboarding,
    pub writing: Writing,
    /// The colours the formatting toolbar remembers: the last of each kind and the recent rows.
    pub inks: crate::editor::Inks,
    pub boot_error: Option<String>,
    /// The crash screen's "Technical detail" is open.
    pub crash_detail: bool,
    pub theme: Theme,
    /// The reader's light and dark themes and which is painted; `theme` is the one now.
    pub looks: crate::theme::Looks,
    /// Whether the system is in dark mode, as the view last saw it (`Cx::system_dark`),
    /// for `poll` to resolve `theme` from when the reader follows the system.
    pub system_dark: std::cell::Cell<bool>,
    /// The window chrome last set to match `theme`, light or dark.
    chrome_dark: Option<bool>,
    pub screen: Screen,
    pub library: Library,
    pub editor: Option<Editor>,
    pub assistant: Assistant,
    pub show_sections: bool,
    pub show_assistant: bool,
    pub zen: Option<(bool, bool)>,
    pub width: f32,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    /// Where a field's handler lands when the document it belonged to has
    /// closed between the event and the handler.
    pub scratch: TextEdit,
}

/// `App::on_close` and `App::on_quit`: the window's place is saved.
pub fn exit(app: &mut App, tx: &mut rune::Tx) {
    crate::window_state::save(app, tx);
}

impl App {
    pub fn boot() -> App {
        let args: Vec<String> = std::env::args().collect();
        let mut app = App::open(crate::backend::data_dir(&args), args.iter().any(|a| a == "--seed-demo"), true);
        if let Some(id) = args.iter().position(|a| a == "--open").and_then(|i| args.get(i + 1)).cloned() {
            editor::open(&mut app, id);
        }
        app
    }

    pub fn open(dir: Result<std::path::PathBuf, String>, seed_demo: bool, live: bool) -> App {
        let mut app = App {
            now: 0.0,
            connectors: Default::default(),
            comment_draft: TextEdit::new(""),
            voice: Default::default(),
            updates: Default::default(),
            open_urls: Vec::new(),
            images: Default::default(),
            backgrounds: Default::default(),
            backend: None,
            data_dir: dir.as_ref().ok().cloned(),
            automatic: false,
            local_tools: None,
            settings: SettingsView::default(),
            tags: Default::default(),
            collect: Default::default(),
            map_editor: None,
            doc_view: Default::default(),
            board: None,
            source: None,
            linked_file: None,
            linked_file_warned: false,
            styles: Default::default(),
            collab: Default::default(),
            card_form: None,
            sidebar: crate::layout::load(dir.as_ref().ok().map(|d| d.as_path())),
            mcp_server: None,
            dialog: Dialog::None,
            onboarding: Default::default(),
            writing: Writing::default(),
            inks: crate::editor::Inks::default(),
            boot_error: None,
            crash_detail: false,
            theme: Theme::night(),
            looks: Default::default(),
            system_dark: std::cell::Cell::new(true),
            chrome_dark: None,
            screen: Screen::Library,
            library: Library::default(),
            editor: None,
            assistant: Assistant::default(),
            show_sections: true,
            show_assistant: true,
            zen: None,
            width: 1280.0,
            toasts: Vec::new(),
            next_toast: 0,
            scratch: TextEdit::new(""),
        };
        match dir.and_then(|dir| Ctx::open(&dir, live)) {
            Ok(ctx) => {
                if seed_demo && let Err(e) = crate::demo::seed(&ctx) {
                    app.toast(format!("Could not add the sample documents: {e}"), true);
                }
                app.looks = crate::theme::load(&ctx);
                app.theme = app.looks.resolve(app.system_dark.get());
                if let Ok(s) = ctx.block(quill_core::settings::load(&ctx.pool)) {
                    crate::i18n::apply(&s.language);
                    app.writing = Writing::from(&s);
                    app.library.compact = s.density == "compact";
                }
                library::load_now(&mut app, &ctx);
                crate::onboarding::load_now(&mut app, &ctx);
                app.collect.links =
                    ctx.block(quill_core::workspace::list_links(&ctx.pool, None, "")).unwrap_or_default();
                app.collect.knowledge = ctx
                    .block(quill_core::workspace::list_knowledge(&ctx.pool, quill_core::workspace::Scope::All, ""))
                    .unwrap_or_default();
                app.collect.maps = ctx.block(quill_core::workspace::list_maps(&ctx.pool, None)).unwrap_or_default();
                app.collect.loaded = true;
                app.styles.list = ctx.block(quill_core::workspace::list_styles(&ctx.pool)).unwrap_or_default();
                crate::assistant::load_now(&mut app, &ctx);
                app.backend = Some(Backend::start(ctx));
                crate::backgrounds::load_tiles(&app);
                crate::backgrounds::sample(&mut app);
                app.automatic = live;
                crate::profile::automatic(&mut app);
                if app.onboarding.open {
                    crate::settings::open_quietly(&mut app);
                }
            }
            Err(e) => app.boot_error = Some(e),
        }
        app
    }

    pub fn run(&self, job: impl FnOnce(&Ctx) -> crate::backend::Apply + Send + 'static) {
        if let Some(backend) = &self.backend {
            backend.run(job);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.next_toast += 1;
        self.toasts.push(Toast { id: self.next_toast, text: text.into(), error, until: None });
    }

    pub fn document(&self, id: &str) -> Option<&Document> {
        self.library.docs.iter().find(|d| d.id == id)
    }

    /// `NARROW_QUERY` in main.jsx: below it the panels are drawers.
    pub fn narrow(&self) -> bool {
        self.width <= 1200.0
    }

    /// The window was laid out at `width`; entering the narrow width closes both panels.
    pub fn set_width(&mut self, width: f32) {
        if width <= 1200.0 && !self.narrow() {
            self.show_sections = false;
            self.show_assistant = false;
        }
        self.width = width;
    }

    /// `setPanel` in main.jsx: when narrow, opening one panel closes the other.
    pub fn set_panel(&mut self, sections: bool, open: bool) {
        if sections {
            self.show_sections = open;
        } else {
            self.show_assistant = open;
        }
        if open && self.narrow() {
            if sections {
                self.show_assistant = false;
            } else {
                self.show_sections = false;
            }
        }
    }

    /// `--panel-left` and `--panel-right` at this width (tokens.css, styles.css).
    pub fn panel_widths(&self) -> (f32, f32) {
        match self.width {
            w if w <= 1280.0 => (210.0, 300.0),
            w if w <= 1600.0 => (220.0, 340.0),
            _ => (282.0, 430.0),
        }
    }

    /// `toggleZen` in main.jsx: entering closes both panels and remembers them.
    pub fn toggle_zen(&mut self) {
        match self.zen.take() {
            None => {
                self.zen = Some((self.show_sections, self.show_assistant));
                self.show_sections = false;
                self.show_assistant = false;
            }
            Some((sections, assistant)) => {
                self.show_sections = sections;
                self.show_assistant = assistant;
            }
        }
    }

    pub fn go_library(&mut self, tx: &mut Tx) {
        tx.instant();
        editor::flush(self);
        self.screen = Screen::Library;
        tx.set_title("kahku");
        library::refresh(self);
    }

    pub fn create(&mut self, input: documents::NewDocument) {
        self.create_with_file(input, None);
    }

    /// Creates a document and opens it, kept in step with `file` when one is given.
    pub fn create_with_file(&mut self, input: documents::NewDocument, file: Option<String>) {
        self.run(move |ctx| {
            let created = ctx.block(documents::create(&ctx.pool, input));
            Box::new(move |app: &mut App| match created {
                Ok(doc) => {
                    let id = doc.id.clone();
                    app.library.docs.insert(0, doc);
                    editor::open(app, id.clone());
                    if let Some(path) = file {
                        crate::source::link(app, id, path);
                    }
                }
                Err(e) => app.toast(format!("Could not create the document: {e}"), true),
            })
        });
    }
}

pub fn setup(app: &mut App, waker: Waker) {
    app.images.start(waker.clone());
    crate::updates::start(app, waker.clone());
    if let Some(backend) = &app.backend {
        backend.set_waker(waker);
    }
}

pub fn poll(app: &mut App, now: f64, tx: &mut Tx) -> bool {
    let finished = app.backend.as_ref().map(Backend::finished).unwrap_or_default();
    let mut changed = !finished.is_empty() | crate::dialogs::follow_filename(app);
    for apply in finished {
        apply(app);
    }
    app.now = now;
    for url in std::mem::take(&mut app.open_urls) {
        if let Err(e) = tx.open_url(&url) {
            app.toast(format!("Could not open the sign-in page: {e}"), true);
        }
    }
    changed |= editor::tick(app, now, tx);
    changed |= crate::collab::tick(app, tx);
    changed |= crate::assistant::tick(app, now, tx);
    changed |= library::tick(app, now, tx);
    changed |= crate::updates::poll(app, tx);
    changed |= follow_looks(app, tx);
    if now < SPLASH + 0.1 {
        tx.wake_at(now + 1.0 / 60.0);
        changed = true;
    }
    for toast in &mut app.toasts {
        if toast.until.is_none() {
            toast.until = Some(now + if toast.error { 6.0 } else { 3.5 });
            tx.wake_at(now + 6.1);
        }
    }
    let before = app.toasts.len();
    app.toasts.retain(|t| t.until.is_none_or(|u| u > now));
    changed | (before != app.toasts.len())
}

pub fn on_key(app: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if app.boot_error.is_some() || app.settings.open || matches!(app.dialog, dialogs::Dialog::Details { .. }) {
        return false;
    }
    let cmd = ev.mods.cmd;
    match &ev.key {
        Key::Command('\\') if cmd && app.screen != Screen::Editor => crate::layout::toggle(app),
        Key::Command('\\') if cmd => app.set_panel(true, !app.show_sections),
        Key::Command('j') if cmd => app.set_panel(false, !app.show_assistant),
        Key::Command('n') if cmd => dialogs::create_blank(app, tx),
        Key::Command('s') if cmd => editor::flush(app),
        Key::Command(',') if cmd => crate::settings::open(app, tx),
        Key::Escape if app.zen.is_some() => app.toggle_zen(),
        _ => return false,
    }
    true
}

/// The pace of layout and colour changes across the app: 140 ms, quicker than the web's
/// `--dur-short` (200 ms), so panels, hovers and resizes keep up with the hand. Content
/// that swaps (a Settings page, a library view) does not animate at all.
const MOTION: rune::Spring = rune::Spring::new(0.14, 0.0);

/// Paints the theme the reader's appearance asks for now, and gives the window's own
/// chrome (title bar, scroll bars, native menus) the same light or dark.
fn follow_looks(app: &mut App, tx: &mut Tx) -> bool {
    let want = app.looks.resolve(app.system_dark.get());
    let changed = want != app.theme;
    app.theme = want;
    if app.chrome_dark != Some(want.dark) {
        app.chrome_dark = Some(want.dark);
        tx.set_color_scheme(if want.dark { rune::ColorScheme::Dark } else { rune::ColorScheme::Light });
    }
    changed
}

/// How long the splash shows at launch, the last quarter of it fading out.
const SPLASH: f64 = 0.75;

/// The wordmark on the backdrop while the library opens. It takes no input, so the app
/// under it is usable from the first frame.
fn splash(app: &App) -> Option<El> {
    let left = SPLASH - app.now;
    if left <= 0.0 {
        return None;
    }
    let t = &app.theme;
    Some(
        col()
            .key("splash")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .fill(t.backdrop)
            .opacity((left / 0.25).min(1.0) as f32)
            .inert()
            .a11y_hidden()
            .child(rune::text("kahku").font(rune::TextStyle { size: 64.0, ..ui::DISPLAY }).color(t.text1)),
    )
}

pub fn view(app: &App, cx: &mut Cx<App>) -> El {
    app.system_dark.set(cx.system_dark());
    let t = app.theme;
    let mut layer = Vec::new();
    let body = if let Some(error) = &app.boot_error {
        boot_failure(&t, error)
    } else {
        match app.screen {
            Screen::Library => library::view(app, cx),
            Screen::Editor => editor::view(app, cx, &mut layer),
        }
    };
    // The band the platform reports, or the one traffic lights drawn over the content need.
    let lights = if cx.titlebar_inset() > 0.0 { ui::WINDOW_BAND } else { 0.0 };
    let band = cx.chrome_insets().height.max(lights);
    let mut root = col()
        .key("root")
        .dir(if crate::i18n::rtl() { rune::Direction::Rtl } else { rune::Direction::Ltr })
        .token_motion(MOTION)
        .w_full()
        .h_full()
        .fill(t.backdrop)
        .on_layout(|app: &mut App, r| app.set_width(r[2]));
    if band > 0.0 {
        root = root.child(el().key("window-band").w_full().h(band).fill(t.sidebar).window_drag().a11y_hidden());
    }
    root = root
        .child(col().key("app-body").w_full().grow(1.0).min_h(0.0).child(crate::backgrounds::behind_app(app, body)));
    if let Some(dialog) = dialogs::view(app) {
        root = root.child(dialog);
    }
    if app.onboarding.open {
        root = root.child(crate::onboarding::view(app));
    }
    if app.settings.open {
        root = root.child(crate::settings::view(app, cx, &mut layer));
    }
    if !app.toasts.is_empty() {
        let mut stack = col()
            .key("toasts")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .justify_end()
            .items_center()
            .pb(24.0)
            .gap(8.0)
            .inert();
        for toast in &app.toasts {
            stack = stack.child(ui::toast(&t, toast));
        }
        root = root.child(stack);
    }
    if let Some(splash) = splash(app) {
        root = root.child(splash);
    }
    rune_kit::root(root, layer)
}

/// ErrorBoundary.jsx's crash page, as the window's panic fallback: the message, the
/// detail on request, and Reload Quill, which goes back to the library as a reload
/// does. Rune keeps this up if the same failure comes straight back after a reload.
pub fn crash_view(app: &App, report: &rune::PanicReport, _: &mut Cx<App>) -> El {
    let t = app.theme;
    let mut page = col()
        .key("crash")
        .w_full()
        .h_full()
        .center()
        .gap(12.0)
        .fill(t.backdrop)
        .role("alert")
        .child(text("Something went wrong").font(ui::HEADING).color(t.text1))
        .child(
            text(report.message().to_string())
                .key("crash-message")
                .font(type_::BODY)
                .color(t.text3)
                .wrap()
                .max_w(520.0),
        );
    if report.is_repeat() {
        page = page.child(
            text("The error came back after reloading. Quit kahku and open it again.")
                .font(type_::BODY)
                .color(t.text2)
                .wrap()
                .max_w(520.0),
        );
    }
    page = page.child(ui::toggle(
        &t,
        "crash-detail",
        "Technical details",
        "Technical details",
        app.crash_detail,
        |app, _| app.crash_detail = !app.crash_detail,
    ));
    if app.crash_detail {
        page = page.child(
            text(report.details())
                .key("crash-stack")
                .font(ui::MONO)
                .color(t.text2)
                .wrap()
                .max_w(640.0)
                .selectable(true),
        );
    }
    page.child(ui::button(&t, "crash-reload", "Reload", |app, tx| {
        app.crash_detail = false;
        if app.editor.is_some() {
            app.go_library(tx);
        }
        tx.recover_panic();
    }))
}

fn boot_failure(t: &Theme, error: &str) -> El {
    col()
        .key("boot")
        .w_full()
        .h_full()
        .center()
        .gap(12.0)
        .fill(t.backdrop)
        .role("alert")
        .child(text("Could not open your library").font(ui::HEADING).color(t.text1))
        .child(text(error.to_string()).font(type_::BODY).color(t.text3).wrap().max_w(520.0))
        .child(el().h(4.0))
        .child(row().child(text("Check the data folder, then open kahku again.").font(type_::BODY).color(t.text2)))
}

pub fn debounce() -> Duration {
    Duration::from_millis(450)
}

#[cfg(test)]
mod writing_tests {
    use super::writing_profile_for;

    #[test]
    fn writing_profile_reads_as_the_web_reduces_it() {
        assert_eq!(writing_profile_for(r#"{"name": "Plain", "prompt": "Short sentences."}"#), "Short sentences.");
        assert_eq!(writing_profile_for(""), "");
        assert_eq!(writing_profile_for("not json"), "");
        assert_eq!(writing_profile_for(r#"{"name": "No prompt"}"#), "");
    }
}
