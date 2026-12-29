use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use quill_core::{documents, ydoc};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde_json::{Value, json};

use crate::app::{self, App, Screen};
use crate::editor::Body;

pub(crate) struct Harness {
    pub(crate) rt: Runtime<App>,
    woken: Receiver<()>,
    clock: f64,
}

impl Harness {
    pub(crate) fn new(dir: &std::path::Path, seed: bool) -> Harness {
        quill_core::secrets::use_memory_store();
        Self::with(App::open(Ok(dir.to_path_buf()), seed, false))
    }

    pub(crate) fn first_launch(dir: &std::path::Path) -> Harness {
        let app = App::open(Ok(dir.to_path_buf()), false, false);
        let open = app.onboarding.open;
        let mut h = Self::with(app);
        h.rt.state.onboarding.open = open;
        h
    }

    /// The app as `main` builds its window, with panic recovery and the crash page, over
    /// `dir`'s data: the runtime from `App::headless_runtime`.
    pub(crate) fn recovering(dir: &std::path::Path) -> Harness {
        let dir = dir.to_path_buf();
        let spec = rune::AppSpec {
            setup: Some(app::setup),
            poll: Some(app::poll),
            on_key: Some(app::on_key),
            ..rune::AppSpec::new("kahku", (1280.0, 840.0), App::boot, app::view)
        };
        let mut rt = rune::App::new(spec)
            .init(move || {
                let mut app = App::open(Ok(dir), false, false);
                app.onboarding.open = false;
                app
            })
            .recover_panics_with(app::crash_view)
            .headless_runtime((1280.0, 840.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (_, woken) = mpsc::channel();
        Harness { rt, woken, clock: 0.0 }
    }

    pub(crate) fn with(mut app: App) -> Harness {
        app.onboarding.open = false;
        let (tx, woken) = mpsc::channel();
        app::setup(
            &mut app,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        );
        let mut rt = Runtime::new(app, app::view, (1280.0, 840.0), Env::new(true, 1.0));
        rt.on_key = Some(app::on_key);
        rt.frame(0.0);
        Harness { rt, woken, clock: 0.0 }
    }

    /// Opens document `id` from its tile: the preview first, then Open in editor.
    pub(crate) fn open_doc(&mut self, id: &str) {
        self.click(&format!("open-{id}"));
        self.click("preview-open");
    }

    /// Goes to All documents, the grid view, from Recent where the library opens.
    pub(crate) fn browse_all(&mut self) {
        self.click("nav-all");
    }

    pub(crate) fn step(&mut self, dt: f64) {
        self.clock += dt;
        let now = self.clock;
        self.rt.update(|s, tx| {
            app::poll(s, now, tx);
        });
        self.rt.frame(dt);
    }

    /// Steps frames until `done` holds, waking on the backend's signal
    /// rather than sleeping; fails after thirty seconds. It returns the moment `done` holds, so the
    /// bound only matters on a machine so loaded that a background save takes seconds.
    pub(crate) fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.step(1.0 / 60.0);
            if done(&self.rt.state) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}; editor: {}", describe(&self.rt.state));
            let _ = self.woken.recv_timeout(left.min(Duration::from_millis(50)));
        }
    }

    /// Presses the element's centre once it has stopped moving (entrances
    /// animate), so the press lands where the element rests; scrolled into view
    /// first, as a reader scrolls to a control below the fold.
    pub(crate) fn click(&mut self, key: &str) {
        let target = key.to_string();
        self.rt.update(|_, tx| tx.scroll_into_view(target.clone()));
        let mut at = self.rt.find(key);
        for _ in 0..240 {
            self.step(1.0 / 60.0);
            let now = self.rt.find(key);
            if now.is_some() && now == at {
                break;
            }
            at = now;
        }
        let (x, y) = at.unwrap_or_else(|| panic!("no element keyed {key}"));
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.step(1.0 / 60.0);
    }

    /// Moves the caret to the end of its line, extending the selection when `select`, with the
    /// platform's chord: Cmd+Right on macOS (where End goes to the end of the document), End
    /// elsewhere.
    pub(crate) fn move_to_line_end(&mut self, select: bool) {
        if MAC_KEYS {
            self.key(Key::Right, Mods { cmd: true, shift: select, ..Mods::default() });
        } else {
            self.key(Key::End, Mods { shift: select, ..Mods::default() });
        }
    }

    /// Opens the menu bar's `menu` and chooses `item` from it.
    pub(crate) fn menu(&mut self, menu: &str, item: &str) {
        self.click(&format!("{menu}-trigger"));
        self.click(item);
    }

    pub(crate) fn right_click(&mut self, key: &str) {
        self.step(1.0 / 60.0);
        let (x, y) = self.rt.find(key).unwrap_or_else(|| panic!("no element keyed {key}"));
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.step(1.0 / 60.0);
    }

    pub(crate) fn key(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.step(1.0 / 60.0);
    }

    pub(crate) fn type_text(&mut self, s: &str) {
        for c in s.chars() {
            self.key(Key::Text(c.to_string()), Mods::default());
        }
    }

    pub(crate) fn primary(&mut self, c: char) {
        self.key(Key::Command(c), Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    }

    pub(crate) fn body(&self) -> Value {
        match self.rt.state.editor.as_ref().map(|e| &e.body) {
            Some(Body::Editable { ydoc, .. }) => ydoc.to_prosemirror(),
            _ => Value::Null,
        }
    }
}

fn describe(app: &App) -> String {
    let s = &app.settings;
    let toasts: Vec<&str> = app.toasts.iter().map(|t| t.text.as_str()).collect();
    let settings = format!(
        "settings open {} loaded {} error {:?}; toasts {toasts:?}; docs {} trashed {}; ",
        s.open,
        s.settings.is_some(),
        s.error,
        app.library.docs.len(),
        app.library.trashed.len()
    );
    settings
        + &match app.editor.as_ref().map(|e| &e.body) {
            None => "none".into(),
            Some(Body::Loading) => "loading".into(),
            Some(Body::Failed(e)) => format!("failed: {e}"),
            Some(Body::ReadOnlyHtml(_)) => "read-only html".into(),
            Some(Body::Editable { .. }) => {
                format!("editable, busy {}", app.editor.as_ref().is_some_and(|e| e.is_busy()))
            }
        }
}

fn editable(app: &App) -> bool {
    matches!(app.editor.as_ref().map(|e| &e.body), Some(Body::Editable { .. }))
}

fn idle(app: &App) -> bool {
    app.editor.as_ref().is_some_and(|e| !e.is_busy())
}

#[test]
fn a_new_document_is_written_saved_and_reopened() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);

    h.click("new-doc");
    h.click("template-blank");
    h.until("the new document to open", editable);
    assert_eq!(h.rt.state.screen, Screen::Editor);

    h.click("seg-0");
    h.type_text("Hello ");
    h.primary('b');
    h.type_text("bold");
    h.primary('b');
    h.type_text(" end");
    h.key(Key::Enter, Mods::default());
    h.type_text("Second");

    let expected = json!({"type": "doc", "content": [
        {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "New section"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Hello "},
            {"type": "text", "text": "bold", "marks": [{"type": "bold"}]},
            {"type": "text", "text": " end"}
        ]},
        {"type": "paragraph", "content": [{"type": "text", "text": "Second"}, {"type": "hardBreak"}]}
    ]});
    assert_eq!(h.body(), expected);

    h.click("back-to-library");
    h.until("the save to finish", idle);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    drop(h);

    let mut again = Harness::new(&path, false);
    crate::editor::open(&mut again.rt.state, id.clone());
    again.until("the document to reopen", editable);
    assert_eq!(again.body(), expected, "the reopened body matches what was typed");

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let pool = rt.block_on(quill_core::db::init_pool_at(&path.join("quill.db"))).expect("pool");
    let doc = rt.block_on(documents::get(&pool, &id)).expect("document row");
    assert!(doc.content.contains("<strong>bold</strong>"), "the HTML mirror follows the body: {}", doc.content);
    let stored = rt.block_on(ydoc::load(&pool, &id)).expect("updates");
    assert!(!stored.updates.is_empty(), "the body is stored as Yjs updates");
    drop(dir);
}

#[test]
fn settings_choices_persist_and_apply_on_the_next_launch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    let night = crate::theme::Theme::night();

    h.click("open-settings");
    h.until("settings to load", |a| a.settings.open && a.settings.settings.is_some());

    h.click("settings-tab-appearance");
    h.until("the curated themes", |a| a.settings.themes.iter().any(|t| t.theme_id == "nord"));
    h.click("theme-nord");
    h.until("the theme to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.theme == "nord"));
    assert_ne!(h.rt.state.theme.main, night.main, "the chosen theme applies at once");
    h.click("font-Georgia");
    h.until("the reading font to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.font == "Georgia"));
    assert_eq!(h.rt.state.writing.reading, "Gelasio, Tinos", "Georgia is drawn with the face fonts.css bundles for it");

    h.click("settings-tab-writing");
    h.click("set-wordcount");
    h.until("word count to turn off", |a| a.settings.settings.as_ref().is_some_and(|s| !s.word_count));

    h.click("settings-tab-assistant");
    h.rt.update(|_, tx| tx.scroll_into_view("preset-custom"));
    h.step(1.0 / 60.0);
    h.click("preset-custom");
    h.click("provider-flow-name");
    h.type_text("Local test");
    h.click("provider-flow-url");
    h.type_text("http://127.0.0.1:9/v1");
    h.click("provider-flow-next");
    h.click("provider-flow-model");
    h.type_text("tiny");
    finish_setup(&mut h);
    h.until("the provider to become active", |a| {
        a.settings.providers.iter().any(|(p, _)| p.id == "local-test" && p.is_active)
    });
    assert_eq!(h.rt.state.assistant.provider.as_ref().map(|p| p.default_model.as_str()), Some("tiny"));
    drop(h);

    let again = Harness::new(&path, false);
    let app = &again.rt.state;
    assert_ne!(app.theme.main, night.main, "the saved theme is applied at launch");
    assert!(!app.writing.word_count);
    assert_eq!(app.writing.reading, crate::fonts::reading("Georgia"));
    assert_eq!(app.assistant.provider.as_ref().map(|p| p.label.as_str()), Some("Local test"));
    drop(dir);
}

#[test]
fn templates_details_and_trash_follow_the_web_app() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();

    h.click("new-doc");
    h.click("template-essay");
    h.until("the essay to open", editable);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    let row = h.rt.state.document(&id).cloned().expect("library row");
    assert_eq!((row.title.as_str(), row.kind.as_str(), row.status.as_str()), ("Untitled essay", "Essay", "Drafts"));
    assert_eq!(row.provenance.as_deref(), Some("template:essay"));
    let body = h.body();
    assert_eq!(body["content"][0]["type"], "heading", "the template seeded as an editable body");

    h.menu("menu-file", "doc-details");
    if let crate::dialogs::Dialog::Details { title, .. } = &mut h.rt.state.dialog {
        **title = rune::TextEdit::new("On restraint");
    }
    h.click("status-Revising");
    h.click("details-save");
    h.until("the details to save", |a| {
        a.document(&id).is_some_and(|d| d.title == "On restraint" && d.status == "Revising")
    });
    assert_eq!(h.rt.state.editor.as_ref().map(|e| e.title.as_str()), Some("On restraint"));

    h.click("back-to-library");
    h.until("the save to finish", idle);
    h.click(&format!("trash-{id}"));
    h.until("the document to reach Trash", |a| a.library.trashed.iter().any(|d| d.id == id));
    h.click("nav-trash");
    h.click(&format!("purge-{id}"));
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::ConfirmPurge { .. }), "delete forever asks first");
    h.click("purge-confirm");
    h.until("the document to be deleted", |a| a.library.trashed.is_empty() && a.document(&id).is_none());
    drop(dir);
}

#[test]
fn export_and_import_go_through_the_file_dialog() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files = tempfile::tempdir().expect("files dir");
    let mut h = Harness::new(dir.path(), false);

    let source = files.path().join("field_notes-draft.md");
    std::fs::write(&source, "# Field notes\n\nLight on **water**.\n\n- one\n- two\n").expect("write fixture");
    h.click("import");
    assert!(h.rt.file_dialog().is_some(), "Open a file shows a file dialog");
    h.rt.resolve_file_dialog(Some(source.clone())).expect("the open dialog takes the path");
    h.until("the imported document to open", editable);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    let row = h.rt.state.document(&id).cloned().expect("row");
    assert_eq!(row.title, "field notes draft");
    assert_eq!(row.collections, vec!["Imported".to_string()]);
    assert_eq!(
        h.body()["content"][0],
        json!({"type": "heading", "attrs": {"level": 1}, "content": [{"type": "text", "text": "Field notes"}]})
    );

    for (format, name) in [("md", "out.md"), ("html", "out.html")] {
        h.menu("menu-file", "doc-export");
        h.click(&format!("export-{format}"));
        assert!(h.rt.file_dialog().is_some(), "export asks where to save");
        let target = files.path().join(name);
        h.rt.resolve_file_dialog(Some(target.clone())).expect("the save dialog takes the path");
        h.until("the export to be written", |_| target.exists());
    }
    let md = std::fs::read_to_string(files.path().join("out.md")).unwrap_or_default();
    assert!(md.starts_with("# Field notes\n\nLight on **water**.\n\n- one\n- two"), "{md}");
    let html = std::fs::read_to_string(files.path().join("out.html")).unwrap_or_default();
    assert!(html.contains("<strong>water</strong>"), "{html}");

    let page = files.path().join("tide page.html");
    std::fs::write(&page, "<html><head><script>alert(1)</script></head><body><h2 onclick=\"x()\">Tides</h2><p>Low <b>water</b> and <a href=\"javascript:alert(1)\">a link</a>.</p></body></html>")
        .expect("write html");
    let path = page.to_string_lossy().into_owned();
    h.rt.update(|app, tx| crate::transfer::import_path(app, path.clone(), tx));
    h.until("the HTML import to open", |a| editable(a) && a.editor.as_ref().is_some_and(|e| e.id != id));
    let page_id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    let row = h.rt.state.document(&page_id).cloned().expect("html row");
    assert_eq!(
        row.content, "<h2>Tides</h2><p>Low <b>water</b> and <a>a link</a>.</p>",
        "stored as the web app cleans it"
    );
    assert_eq!(h.body()["content"][0]["content"][0]["text"], "Tides");

    let table = files.path().join("readings.html");
    std::fs::write(&table, "<table><tr><td style=\"width:9em\">North</td><td>41,200</td></tr></table>")
        .expect("write table");
    let path = table.to_string_lossy().into_owned();
    h.rt.update(|app, tx| crate::transfer::import_path(app, path.clone(), tx));
    h.until("the table import to open", |a| {
        a.editor
            .as_ref()
            .is_some_and(|e| e.id != page_id && e.id != id && !matches!(e.body, crate::editor::Body::Loading))
    });
    assert!(
        matches!(h.rt.state.editor.as_ref().map(|e| &e.body), Some(crate::editor::Body::ReadOnlyHtml(_))),
        "HTML the editor cannot map exactly opens read-only, not seeded with something missing"
    );
    drop(dir);
}

/// Whether the harness presses macOS chords (the platform the tests are built for).
const MAC_KEYS: bool = cfg!(target_os = "macos");

/// Tests that change the process environment (a mock server's address, a model folder) take
/// this first: the variables are process-wide.
static PROCESS_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

type Reply = (&'static str, &'static str, &'static str, &'static str);

/// In a stream's body, where the mock stops sending until the test calls
/// [`release_held_stream`].
const HOLD: &str = "<hold>";

static RELEASE: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> = std::sync::Mutex::new(None);

/// Lets the mock server send what a held stream has after its [`HOLD`].
fn release_held_stream() {
    if let Some(release) = RELEASE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = release.send(());
    }
}

/// A server answering each `(path, status, content type, body)` once, matched by
/// the request's path, each connection on its own thread so a held stream does not
/// block the next request; a stream is held open as the real one holds it. Matched
/// requests reach the channel; any other path is a 404 and does not.
fn mock_server(replies: &'static [Reply]) -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (sent, received) = std::sync::mpsc::channel();
    let used = std::sync::Arc::new(std::sync::Mutex::new(vec![false; replies.len()]));
    let (release, released) = std::sync::mpsc::channel();
    *RELEASE.lock().unwrap_or_else(|e| e.into_inner()) = Some(release);
    let released = std::sync::Arc::new(std::sync::Mutex::new(released));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (sent, used, released) = (sent.clone(), used.clone(), released.clone());
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 65536];
                let mut raw = Vec::new();
                // Headers, then exactly Content-Length bytes: a multipart upload arrives in
                // several reads, and a request cut short is not the request that was sent.
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&raw[..split]).to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                        .unwrap_or(0);
                    if raw.len() >= split + 4 + length {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&raw).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or_default().to_string();
                let reply = {
                    let mut used = used.lock().unwrap_or_else(|e| e.into_inner());
                    // A reply path ending in `*` takes any request path it begins (a lookup
                    // with a query string); any other must match exactly.
                    let matches = |want: &str| want.strip_suffix('*').map_or(want == path, |p| path.starts_with(p));
                    let at = replies.iter().enumerate().position(|(i, r)| !used[i] && matches(r.0));
                    at.map(|i| {
                        used[i] = true;
                        replies[i]
                    })
                };
                let Some((_, status, content_type, body)) = reply else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}"
                    );
                    return;
                };
                let _ = sent.send(request);
                let framing = if content_type == "text/event-stream" {
                    String::new()
                } else {
                    format!("content-length: {}\r\nconnection: close\r\n", body.len())
                };
                let (now, later) = body.split_once(HOLD).unwrap_or((body, ""));
                let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\n{framing}\r\n{now}");
                let _ = stream.flush();
                if body.contains(HOLD) {
                    let _ = released.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let _ = write!(stream, "{later}");
                    let _ = stream.flush();
                }
                // A stream stays open, as a real one does, until the client hangs up: a
                // turn ends on its `reply` event, and one sent none runs for as long as
                // the test holds it.
                if content_type == "text/event-stream" {
                    while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), received)
}

/// A library at `dir` whose active provider is a local CLI, and `QUILL_API_URL`
/// pointing at a mock server. Hold the guard for the test: the variable is process-wide.
fn fake_server(
    dir: &std::path::Path,
    replies: &'static [Reply],
) -> (std::sync::MutexGuard<'static, ()>, std::sync::mpsc::Receiver<String>) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let pool = quill_core::db::init_pool_at(&dir.join("quill.db")).await.expect("pool");
        let cli = quill_core::providers::NewProvider {
            id: "codex".into(),
            label: Some("Codex".into()),
            protocol: Some(quill_core::providers::Protocol::Cli),
            base_url: Some("codex exec".into()),
            default_model: Some("local".into()),
            ..Default::default()
        };
        quill_core::providers::create(&pool, cli).await.expect("provider");
        quill_core::providers::set_active(&pool, "codex").await.expect("active");
        pool.close().await;
    });
    let guard = PROCESS_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let (url, requests) = mock_server(replies);
    // SAFETY: the tests that read QUILL_API_URL hold PROCESS_ENV while it is set.
    unsafe { std::env::set_var("QUILL_API_URL", &url) };
    (guard, requests)
}

/// A library at `dir` whose active provider is an OpenAI-compatible server on loopback (no
/// key), with that server also at `QUILL_API_URL`: the assist calls quill-core makes itself
/// (`/chat/completions`, `/audio/transcriptions`) reach the same mock. Hold the guard.
fn fake_services(
    dir: &std::path::Path,
    replies: &'static [Reply],
) -> (std::sync::MutexGuard<'static, ()>, std::sync::mpsc::Receiver<String>) {
    let guard = PROCESS_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let _ = crate::backend::TEST_EMBED.set(&Bag);
    // Behind the test's own replies, a few classifier answers: every chat turn is classified in Rust.
    let classified = completion("{\"task\": \"WRITE\", \"confidence\": 0.9}");
    let mut all = replies.to_vec();
    all.extend(std::iter::repeat_n(("/chat/completions", "200 OK", "application/json", classified), 4));
    let (url, requests) = mock_server(Box::leak(all.into_boxed_slice()));
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let pool = quill_core::db::init_pool_at(&dir.join("quill.db")).await.expect("pool");
        let local = quill_core::providers::NewProvider {
            id: "local".into(),
            label: Some("Local".into()),
            protocol: Some(quill_core::providers::Protocol::OpenaiChat),
            base_url: Some(url.clone()),
            default_model: Some("local-model".into()),
            ..Default::default()
        };
        quill_core::providers::create(&pool, local).await.expect("provider");
        quill_core::providers::set_active(&pool, "local").await.expect("active");
        pool.close().await;
    });
    // SAFETY: the tests that read these variables hold PROCESS_ENV while they are set. A turn that
    // researches must never reach a public host, so its searches go to the mock too.
    unsafe {
        std::env::set_var("QUILL_API_URL", &url);
        std::env::set_var("QUILL_WEBSEARCH_BASE", &url);
    }
    (guard, requests)
}

/// A `/chat/completions` reply whose message is `text`, for [`fake_services`].
fn completion(text: &str) -> &'static str {
    Box::leak(serde_json::json!({ "choices": [{ "message": { "content": text } }] }).to_string().into_boxed_str())
}

/// Fixed bag-of-words vectors, the embedder every test turn runs with: no model is installed where
/// the tests run, and relevance only needs texts that share words to be close.
pub(crate) struct Bag;

impl quill_core::embed::Embed for Bag {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut v = vec![0.0f32; 64];
                for token in text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|t| t.len() > 2) {
                    let h = token.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
                    v[(h % 64) as usize] += 1.0;
                }
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
                v.iter().map(|x| x / norm).collect()
            })
            .collect())
    }
}

/// The pages a turn's research finds, behind the mock's search.
const TIDE_PAGES: [(&str, &str, &str); 3] = [
    (
        "/pages/bands",
        "Tidal bands of the north beach",
        "A tidal band is the strip of shore that the water reaches between low tide and high tide. On the north beach the band follows the water twice a day, and the survey counted 41 terns feeding along it. The band is widest in spring when the tides run highest, and narrowest at neaps. Observers mark each band with a line of weed and shell that the last high tide left behind.",
    ),
    (
        "/pages/terns",
        "Terns on the north beach",
        "The terns of the north beach feed along the tidal band as the water falls, and the survey counted 41 terns on the sand at low tide. The birds follow the water in and out, because the band holds the small fish that the tide leaves in the shallows. Nesting terns keep to the dunes above the band, where the highest tides never reach.",
    ),
    (
        "/pages/survey",
        "North beach survey notes",
        "The north beach survey walked the tidal band at every spring tide and neap tide for one year. Each walk marked the weed line that the last high tide left behind and counted the terns along it. The band moved by almost forty metres between the neap tides and the spring tides, and the weed line followed the water each time.",
    ),
];

/// What the stand-in provider says to each persona, by its system prompt; `tweak` answers first.
fn tide_reply(system: &str, user: &str) -> String {
    let starts = |prefix: &str| system.starts_with(prefix);
    if user.starts_with("REQUEST:\n") {
        return "{\"concept\": \"A field note on tidal bands\", \"confidence\": 0.82, \"terms\": [{\"term\": \"Band\", \"definition\": \"A strip of shore the water reaches\"}]}".into();
    }
    if starts("You are a reasoning agent responsible for routing") {
        json!({"task": "WRITE", "confidence": 0.9, "links": []}).to_string()
    } else if starts("You are a concept-understanding agent") || starts("You are a concept-merging agent") {
        json!({"concept": "tidal bands on the north beach", "confidence": 0.9}).to_string()
    } else if starts("You are an entity resolver") {
        json!({"entity": "North beach", "ambiguous": false}).to_string()
    } else if starts("You are a research planner") {
        json!({"strategies": [{"level": 1, "query": "north beach tidal band survey", "goal": "survey", "sub_queries": []}]})
            .to_string()
    } else if starts("You are a research agent") {
        json!({"status": "done", "summary": "The tidal band is well covered."}).to_string()
    } else if starts("You are a reasoning agent (Oracle)") {
        json!({"thoughts": "Covered.", "decision": "done", "next_queries": [], "confidence": 0.8}).to_string()
    } else if starts("You are a planning agent") {
        json!({"sections": [{"title": "Tides", "claim": "The tidal band follows the water on the north beach."}]})
            .to_string()
    } else if starts("You are a writing agent") {
        "The band follows the water along the north beach. Twice a day the sea climbs the shore and leaves a line of weed and shell, and the survey counted 41 terns feeding along that line. The band is widest in spring, when the tides run highest, and narrowest at neaps, so the birds follow the water in and out. Observers mark each band by the weed that the last high tide left behind.".into()
    } else {
        "Understood.".into()
    }
}

/// What a test's turns asked of the stand-in, and the process-wide guard it holds.
struct Pipeline {
    log: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Pipeline {
    /// The model calls made, as `(system prompt, user prompt)`, oldest first.
    fn calls(&self) -> Vec<(String, String)> {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        log.iter()
            .filter(|(path, _)| path == "/chat/completions")
            .map(|(_, body)| {
                let body: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let text = |role: &str| {
                    body["messages"]
                        .as_array()
                        .and_then(|m| m.iter().find(|m| m["role"] == role))
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                (text("system"), text("user"))
            })
            .collect()
    }

    /// Every path asked of the stand-in.
    fn paths(&self) -> Vec<String> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(path, _)| path.clone()).collect()
    }

    /// The body of the first model call whose system prompt starts with `system`.
    fn call(&self, system: &str) -> Value {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        log.iter()
            .filter(|(path, _)| path == "/chat/completions")
            .map(|(_, body)| serde_json::from_str::<Value>(body).unwrap_or(Value::Null))
            .find(|body| body["messages"][0]["content"].as_str().is_some_and(|s| s.starts_with(system)))
            .unwrap_or_else(|| panic!("no model call by {system:?}"))
    }
}

/// A library at `dir` whose active provider is a local OpenAI-compatible server that plays every
/// persona a turn speaks to (`tide_reply`, with `tweak` answering first), serves the search
/// providers and the pages behind them, and answers `statics` once each.
/// With `hold`, the planner's call waits for [`release_held_stream`], which keeps a turn running.
/// A chat turn runs in Rust: this mock is the only thing it reaches, standing in for the web.
fn fake_pipeline(
    dir: &std::path::Path,
    statics: &'static [Reply],
    hold: bool,
    tweak: impl Fn(&str, &str) -> Option<String> + Send + Sync + 'static,
) -> Pipeline {
    use std::io::{Read, Write};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let guard = PROCESS_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let _ = crate::backend::TEST_EMBED.set(&Bag);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
    let log: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let used = Arc::new(Mutex::new(vec![false; statics.len()]));
    let gate = hold.then(|| {
        let (release, released) = mpsc::channel();
        *RELEASE.lock().unwrap_or_else(|e| e.into_inner()) = Some(release);
        Arc::new(Mutex::new(released))
    });
    let held = Arc::new(AtomicBool::new(false));
    let tweak = Arc::new(tweak);
    let (served_base, served_log) = (base.clone(), log.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (base, log, used, gate, held, tweak) =
                (served_base.clone(), served_log.clone(), used.clone(), gate.clone(), held.clone(), tweak.clone());
            std::thread::spawn(move || {
                let mut raw = Vec::new();
                let mut buf = [0u8; 65536];
                let head_end = loop {
                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&raw[..head_end]).to_lowercase();
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                while raw.len() < head_end + length {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&raw).into_owned();
                let body = String::from_utf8_lossy(&raw[head_end..]).into_owned();
                let target = request.split_whitespace().nth(1).unwrap_or_default().to_string();
                let path = target.split('?').next().unwrap_or_default().to_string();
                log.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), body.clone()));
                let (status, kind, reply): (&str, &str, String) = {
                    let fixed = {
                        let mut used = used.lock().unwrap_or_else(|e| e.into_inner());
                        let at = statics.iter().enumerate().position(|(i, r)| !used[i] && r.0 == path);
                        at.map(|i| {
                            used[i] = true;
                            statics[i]
                        })
                    };
                    if let Some((_, status, kind, body)) = fixed {
                        (status, kind, body.to_string())
                    } else if path == "/chat/completions" {
                        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                        let text = |role: &str| {
                            request["messages"]
                                .as_array()
                                .and_then(|m| m.iter().find(|m| m["role"] == role))
                                .and_then(|m| m["content"].as_str())
                                .unwrap_or_default()
                                .to_string()
                        };
                        let (system, user) = (text("system"), text("user"));
                        if let Some(gate) = &gate
                            && system.starts_with("You are a planning agent")
                            && !held.swap(true, Ordering::SeqCst)
                        {
                            let _ = gate.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        }
                        let answer = tweak(&system, &user).unwrap_or_else(|| tide_reply(&system, &user));
                        (
                            "200 OK",
                            "application/json",
                            json!({"choices": [{"message": {"content": answer}}]}).to_string(),
                        )
                    } else if path.starts_with("/duckduckgo") {
                        let rows: String = TIDE_PAGES
                            .iter()
                            .map(|(page, title, snippet)| {
                                format!(
                                    "<div class=\"result\"><a class=\"result__a\" href=\"{base}{page}\">{title}</a><a class=\"result__snippet\">{}</a></div>",
                                    &snippet[..100]
                                )
                            })
                            .collect();
                        ("200 OK", "text/html", format!("<html><body>{rows}</body></html>"))
                    } else if let Some((_, _, text)) = TIDE_PAGES.iter().find(|(page, _, _)| *page == path) {
                        ("200 OK", "text/html", format!("<html><body><article><p>{text}</p></article></body></html>"))
                    } else {
                        ("404 Not Found", "application/json", "{}".to_string())
                    }
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            });
        }
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let pool = quill_core::db::init_pool_at(&dir.join("quill.db")).await.expect("pool");
        let local = quill_core::providers::NewProvider {
            id: "local".into(),
            label: Some("Local".into()),
            protocol: Some(quill_core::providers::Protocol::OpenaiChat),
            base_url: Some(base.clone()),
            default_model: Some("local-model".into()),
            ..Default::default()
        };
        quill_core::providers::create(&pool, local).await.expect("provider");
        quill_core::providers::set_active(&pool, "local").await.expect("active");
        pool.close().await;
    });
    // SAFETY: the tests that read these variables hold PROCESS_ENV while they are set.
    unsafe {
        std::env::set_var("QUILL_API_URL", &base);
        std::env::set_var("QUILL_WEBSEARCH_BASE", &base);
    }
    Pipeline { log, _guard: guard }
}

#[test]
fn an_assistant_turn_streams_its_stages_and_writes_into_the_document() {
    let dir = tempfile::tempdir().expect("temp dir");
    let pipeline = fake_pipeline(dir.path(), &[], false, |_, _| None);

    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.state.assistant.composer = rune::TextEdit::new("Write a section on tides");
    h.click("assistant-send");
    h.until("the turn to finish", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    // Rust ran the whole turn: it classified it once and read the concept card once.
    let calls = pipeline.calls();
    assert_eq!(calls.iter().filter(|(s, _)| s.starts_with("You are a reasoning agent responsible")).count(), 1);
    assert_eq!(calls.iter().filter(|(_, u)| u.starts_with("REQUEST:\n")).count(), 1, "the card");
    assert!(pipeline.paths().iter().all(|p| p != "/chat/stream"), "{:?}", pipeline.paths());
    assert!(
        pipeline.call("You are a concept-understanding agent")["messages"][1]["content"]
            .as_str()
            .is_some_and(|u| u.contains("Write a section on tides"))
    );

    let reply = crate::assistant::messages(&h.rt.state.assistant).last().cloned().expect("reply");
    let labels: Vec<&str> = reply.steps.iter().map(|s| s.step.as_str()).collect();
    let mut from = 0;
    for want in [
        "Reading the question",
        "Reading the document",
        "Thinking it through",
        "Working out the subject",
        "Searching the web",
        "Reading a source",
        "Planning the document",
        "Drafting the document",
        "Checking for plagiarism",
    ] {
        let at = labels[from..].iter().position(|l| *l == want).unwrap_or_else(|| panic!("{want:?} in {labels:?}"));
        from += at + 1;
    }
    let gate = reply.steps.iter().find(|s| s.event == "write_gate").expect("the placeholder check is a row");
    assert_eq!(gate.step, "Checked the draft for placeholders");
    assert_eq!(crate::assistant::evidence_text(gate), "1 written · 0 placeholders");
    assert!(reply.steps.iter().any(|s| s.event == "section" && s.step.contains("Tides")), "{labels:?}");
    assert!(!reply.thoughts_open);
    h.click("thoughts-toggle-1");
    assert!(crate::assistant::messages(&h.rt.state.assistant)[1].thoughts_open, "the trace opens");
    let urls: Vec<&str> = reply.sources.iter().map(|(_, url)| url.as_str()).collect();
    assert_eq!(urls.len(), 3, "{urls:?}");
    assert!(urls.iter().all(|u| u.contains("/pages/")));
    assert!(reply.sources.iter().any(|(title, _)| title == "Tidal bands of the north beach"));
    assert!(reply.wrote_document && !reply.error);
    assert!(reply.text.starts_with("# Tides\n\nThe band follows the water"), "{}", reply.text);
    assert!(h.rt.find("source-stack-1").is_some(), "sources render as a SourceStack");
    h.click("source-toggle-1");
    assert!(h.rt.find("source-card-1").is_some(), "opening the stack shows the source card");
    assert!(crate::assistant::messages(&h.rt.state.assistant)[1].sources_open);
    h.click("source-toggle-1");
    assert!(!crate::assistant::messages(&h.rt.state.assistant)[1].sources_open);

    h.click("insert-1");
    let content = h.body()["content"].as_array().cloned().unwrap_or_default();
    assert!(
        content.iter().any(|n| n["type"] == "heading"
            && n["content"].as_array().is_some_and(|c| c.iter().any(|t| t["text"] == "Tides"))),
        "{content:?}"
    );
    let once = h.body();
    h.click("insert-1");
    assert_eq!(h.body(), once, "smart insert does not duplicate text already in the document");
    drop(dir);
}

#[test]
fn first_launch_walks_through_onboarding_once() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::first_launch(dir.path());
    assert!(h.rt.state.onboarding.open, "an empty library starts with the tour");

    h.click("onboarding-start");
    h.until("the looks to load", |a| a.settings.themes.iter().any(|t| t.theme_id == "nord"));
    h.click("look-nord");
    h.until("the look to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.theme == "nord"));

    h.rt.state.local_tools = Some(vec![quill_core::cli_tools::DetectedTool {
        id: "opencode".into(),
        label: "OpenCode".into(),
        command: "opencode".into(),
        version: "1.0".into(),
        base_url: String::new(),
        exec: "opencode run --format json".into(),
        models: vec!["google/gemini".into(), "opencode/big".into(), "opencode/small".into()],
    }]);
    h.click("onboarding-continue");
    h.click("tool-opencode");
    h.until("the tool to become the provider", |a| {
        a.settings.providers.iter().any(|(p, _)| p.id == "opencode" && p.is_active && p.default_model == "opencode/big")
    });
    h.click("onboarding-continue");
    h.click("thinking-opencode/small");
    h.click("onboarding-finish");
    h.until("the tour to be saved as finished", |a| !a.onboarding.open && a.onboarding.completed);
    drop(h);

    let again = Harness::first_launch(dir.path());
    assert!(!again.rt.state.onboarding.open, "a finished tour does not come back");
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let pool = rt.block_on(quill_core::db::init_pool_at(&dir.path().join("quill.db"))).expect("pool");
    let provider = rt.block_on(quill_core::providers::get(&pool, "opencode")).expect("provider");
    assert_eq!(provider.protocol, quill_core::providers::Protocol::Cli);
    assert_eq!(provider.base_url, "opencode run --format json");
    assert_eq!(provider.thinking_model, "opencode/small");
}

#[test]
fn undo_and_rich_paste_reach_the_document() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.move_to_line_end(false);
    h.type_text(" Draft");
    let typed = h.body();
    assert_eq!(typed["content"][0]["content"][0]["text"], "New section Draft");

    h.primary('z');
    assert_eq!(h.body()["content"][0]["content"][0]["text"], "New section", "undo is written to the document");
    h.key(Key::Command('z'), Mods { cmd: true, shift: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    assert_eq!(h.body(), typed, "redo restores it");

    h.rt.paste_content(rune::ClipboardContent::new(" with bold").with_html(" with <b>bold</b>"));
    h.step(1.0 / 60.0);
    let runs = h.body()["content"][0]["content"].as_array().cloned().unwrap_or_default();
    assert!(runs.iter().any(|r| r["text"] == "bold" && r["marks"][0]["type"] == "bold"), "{runs:?}");
    drop(dir);
}

#[test]
fn zen_hides_the_chrome_and_escape_restores_the_panels() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.state.show_sections = false;
    h.step(1.0 / 60.0);

    h.click("toggle-zen");
    let app = &h.rt.state;
    assert!(app.zen.is_some() && !app.show_sections && !app.show_assistant);
    assert!(h.rt.find("editor-topbar").is_none() && h.rt.find("format-toolbar").is_none(), "zen hides the chrome");

    h.key(Key::Escape, Mods::default());
    let app = &h.rt.state;
    assert!(app.zen.is_none() && !app.show_sections && app.show_assistant, "the panels come back as they were");
    assert!(h.rt.find("editor-topbar").is_some());
    assert_eq!(app.screen, crate::app::Screen::Editor, "Escape outside zen leaves the editor alone, as on the web");

    h.click("toggle-zen");
    h.click("seg-0");
    h.type_text("x");
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.state.zen.is_none(), "Escape leaves zen while typing in the page");
    let app = &h.rt.state;

    let id = app.editor.as_ref().map(|e| e.id.clone()).expect("open document");
    crate::dialogs::open_details(&mut h.rt.state, &id);
    h.step(1.0 / 60.0);
    h.primary('j');
    assert!(h.rt.state.show_assistant, "shortcuts wait while Details is open");
    drop(dir);
}

#[test]
fn tiles_select_from_the_menu_and_bulk_actions_confirm_first() {
    use crate::library::Nav;
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), true);
    h.until("the seeded library", |a| a.library.docs.len() >= 3);
    let ids: Vec<String> = crate::library::visible(&h.rt.state.library).iter().map(|d| d.id.clone()).collect();
    let (first, second) = (ids[0].clone(), ids[1].clone());
    let total = h.rt.state.library.docs.len();

    h.right_click(&format!("doc-{first}"));
    assert_eq!(h.rt.state.library.menu.as_ref().map(|m| m.id.as_str()), Some(first.as_str()));
    h.click("menu-select");
    assert!(h.rt.state.library.selecting && h.rt.state.library.menu.is_none());
    h.click(&format!("doc-{second}"));
    assert_eq!(h.rt.state.library.selected.len(), 2, "a tile press selects in selection mode");
    assert_eq!(h.rt.state.screen, crate::app::Screen::Library, "and does not open it");

    h.click("bulk-trash");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::ConfirmBulk { .. }), "Move to Trash asks first");
    h.click("bulk-confirm");
    h.until("both to reach the Trash", |a| a.library.trashed.len() == 2 && a.library.docs.len() == total - 2);
    assert!(!h.rt.state.library.selecting, "the selection ends with the action");

    h.click("nav-trash");
    h.right_click(&format!("doc-{first}"));
    assert!(h.rt.find("menu-restore").is_some(), "Trash tiles offer Restore");
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.state.library.menu.is_none(), "Escape closes the menu");

    h.right_click(&format!("doc-{second}"));
    h.click("menu-select");
    h.click("select-all");
    assert_eq!(h.rt.state.library.selected.len(), 2);
    h.click("bulk-purge");
    h.click("bulk-confirm");
    h.until("the Trash to empty", |a| a.library.trashed.is_empty());
    assert_eq!(h.rt.state.library.docs.len(), total - 2, "purged, not restored");

    h.click("nav-recent");
    h.right_click(&format!("doc-{}", ids[2]));
    assert!(h.rt.state.library.menu.is_some());
    h.rt.state.library.menu = None;
    h.right_click(&format!("doc-{}", ids[2]));
    h.click("menu-select");
    h.click("nav-all");
    assert!(h.rt.state.library.menu.is_none() && !h.rt.state.library.selecting, "a new view starts unselected");
    assert_eq!(h.rt.state.library.nav, Nav::All);
    drop(dir);
}

#[test]
fn the_menu_key_and_shift_f10_open_a_focused_tiles_menu() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), true);
    h.browse_all();
    h.until("the seeded library", |a| !a.library.docs.is_empty());
    let id = crate::library::visible(&h.rt.state.library)[0].id.clone();
    let target = format!("open-{id}");
    h.rt.update(|_, tx| tx.focus(target.clone(), true));
    h.step(1.0 / 60.0);

    h.key(Key::ContextMenu, Mods::default());
    assert_eq!(h.rt.state.library.menu.as_ref().map(|m| m.id.as_str()), Some(id.as_str()), "the Menu key");
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.state.library.menu.is_none());

    h.rt.update(|_, tx| tx.focus(target.clone(), true));
    h.step(1.0 / 60.0);
    h.key(Key::Function(10), Mods { shift: true, ..Mods::default() });
    assert!(h.rt.state.library.menu.is_some(), "Shift+F10");
    drop(dir);
}

#[test]
fn narrow_windows_turn_the_panels_into_drawers() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    assert_eq!(h.rt.state.panel_widths(), (210.0, 300.0), "a 1,280-point window takes the narrower pair");
    assert!(h.rt.state.show_assistant);

    h.rt.set_viewport((1100.0, 840.0), 1.0);
    h.step(1.0 / 60.0);
    h.step(1.0 / 60.0);
    let app = &h.rt.state;
    assert_eq!(app.width, 1100.0);
    assert!(!app.show_sections && !app.show_assistant, "entering the narrow width closes both");

    h.primary('\\');
    assert!(h.rt.state.show_sections);
    h.primary('j');
    assert!(h.rt.state.show_assistant && !h.rt.state.show_sections, "one drawer at a time");

    h.rt.set_viewport((1000.0, 840.0), 1.0);
    let mut at = None;
    for _ in 0..240 {
        h.step(1.0 / 60.0);
        let now = h.rt.find("page");
        if now.is_some() && now == at {
            break;
        }
        at = now;
    }
    let (x, _) = at.expect("the page");
    assert!((x - 500.0).abs() < 2.0, "the assistant covers the page edge instead of narrowing it: page centre {x}");
    drop(dir);
}

#[test]
fn the_model_picker_lists_chat_models_and_saves_the_choice() {
    let dir = tempfile::tempdir().expect("temp dir");
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let pool = quill_core::db::init_pool_at(&dir.path().join("quill.db")).await.expect("pool");
        let cli = quill_core::providers::NewProvider {
            id: "local-cli".into(),
            label: Some("Local CLI".into()),
            protocol: Some(quill_core::providers::Protocol::Cli),
            base_url: Some("local-cli exec".into()),
            default_model: Some("gpt-a".into()),
            ..Default::default()
        };
        quill_core::providers::create(&pool, cli).await.expect("provider");
        let models = vec!["gpt-a".to_string(), "whisper-1".to_string(), "gpt-b".to_string()];
        let patch =
            quill_core::providers::ProviderPatch { id: "local-cli".into(), models: Some(models), ..Default::default() };
        quill_core::providers::update(&pool, patch).await.expect("models");
        quill_core::providers::set_active(&pool, "local-cli").await.expect("active");
        pool.close().await;
    });

    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("model-trigger");
    h.until("the provider's models", |a| matches!(a.assistant.models, Some(Ok(_))));
    assert_eq!(
        crate::assistant::model_options(&h.rt.state.assistant),
        ["gpt-a", "gpt-b"],
        "whisper is not a chat model"
    );

    h.type_text("b");
    assert_eq!(crate::assistant::model_options(&h.rt.state.assistant), ["gpt-b"]);
    h.key(Key::Enter, Mods::default());
    h.until("the choice to be saved", |a| a.assistant.provider.as_ref().is_some_and(|p| p.default_model == "gpt-b"));
    assert!(h.rt.state.assistant.picker.is_none(), "choosing closes the picker");
    drop(h);

    let again = Harness::new(dir.path(), false);
    assert_eq!(again.rt.state.assistant.provider.as_ref().map(|p| p.default_model.as_str()), Some("gpt-b"));
    drop(dir);
}

#[test]
fn highlight_colours_set_the_tiptap_highlight_mark_and_no_colour_takes_it_off() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let select_line = |h: &mut Harness| {
        h.click("seg-0");
        h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
        h.key(Key::End, Mods { shift: true, ..Mods::default() });
    };
    let pick = |h: &mut Harness, swatch: &str| {
        h.click("fmt-highlight-menu");
        h.click(swatch);
    };
    let runs = |h: &Harness| h.body()["content"][0]["content"].as_array().cloned().unwrap_or_default();
    let idea = json!([{"type": "highlight", "attrs": {"color": "#fde68a"}}]);

    select_line(&mut h);
    pick(&mut h, "highlight-tag-0");
    assert_eq!(runs(&h), [json!({"type": "text", "text": "New section", "marks": idea})]);
    assert!(h.rt.find("highlight-tag-0").is_none(), "choosing a colour closes the palette");

    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    for _ in 0..3 {
        h.key(Key::Right, Mods { shift: true, ..Mods::default() });
    }
    pick(&mut h, "highlight-tag-2");
    let quote = json!([{"type": "highlight", "attrs": {"color": "#e9d5ff"}}]);
    assert_eq!(
        runs(&h),
        [
            json!({"type": "text", "text": "New", "marks": quote}),
            json!({"type": "text", "text": " section", "marks": idea})
        ],
        "a colour change touches only the selection"
    );

    select_line(&mut h);
    pick(&mut h, "highlight-tag-0");
    assert_eq!(runs(&h), [json!({"type": "text", "text": "New section", "marks": idea})], "mixed colours become one");

    select_line(&mut h);
    pick(&mut h, "highlight-swatch-2");
    let turquoise = json!([{"type": "highlight", "attrs": {"color": "#00ffff"}}]);
    assert_eq!(runs(&h), [json!({"type": "text", "text": "New section", "marks": turquoise})], "Word's turquoise");
    assert_eq!(h.rt.state.inks.highlight, "#00ffff", "the button remembers it");

    select_line(&mut h);
    pick(&mut h, "highlight-none");
    assert_eq!(runs(&h), [json!({"type": "text", "text": "New section"})], "No colour takes it off");

    select_line(&mut h);
    h.click("fmt-highlight");
    assert_eq!(
        runs(&h),
        [json!({"type": "text", "text": "New section", "marks": turquoise})],
        "one press of the button applies the last colour again"
    );
    h.click("fmt-highlight-menu");
    assert!(h.rt.find("highlight-recent-0").is_some(), "the recent row shows the colours used");
    h.key(Key::Escape, Mods::default());

    select_line(&mut h);
    h.click("fmt-bold");
    assert_eq!(
        runs(&h),
        [json!({"type": "text", "text": "New section", "marks": [{"type": "bold"}, turquoise[0].clone()]})],
        "toolbar presses keep the selection"
    );
    drop(dir);
}

#[test]
fn the_align_buttons_set_textalign_on_the_line_and_survive_typing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    let first = |h: &Harness| h.body()["content"][0].clone();
    h.click("fmt-align-center");
    assert_eq!(first(&h)["attrs"]["textAlign"], "center");
    h.click("fmt-align-right");
    let heading = first(&h);
    assert_eq!(heading["attrs"]["textAlign"], "right");
    assert_eq!(heading["type"], "heading");
    assert_eq!(heading["content"][0]["text"], "New section");

    h.click("seg-0");
    h.key(Key::End, Mods::default());
    h.type_text("s");
    assert_eq!(first(&h)["attrs"]["textAlign"], "right", "typing keeps the alignment");
    h.click("back-to-library");
    h.until("the save to finish", idle);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    drop(h);

    let mut again = Harness::new(dir.path(), false);
    crate::editor::open(&mut again.rt.state, id);
    again.until("the document to reopen", editable);
    assert_eq!(again.body()["content"][0]["attrs"]["textAlign"], "right");
    drop(dir);
}

#[test]
fn the_colour_picker_hex_field_sets_the_selection_text_colour() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.key(Key::End, Mods { shift: true, ..Mods::default() });

    h.click("fmt-colour-menu");
    h.click("fmt-colour-hex");
    h.primary('a');
    h.type_text("#B3261E");
    h.key(Key::Enter, Mods::default());
    assert_eq!(
        h.body()["content"][0]["content"],
        json!([{"type": "text", "text": "New section", "marks": [{"type": "textStyle", "attrs": {"color": "#b3261e"}}]}])
    );

    h.click("fmt-colour-menu");
    h.click("fmt-colour-hex");
    h.primary('a');
    h.type_text("red");
    h.key(Key::Enter, Mods::default());
    assert!(h.rt.state.toasts.iter().any(|t| t.error), "a colour that is not hex is refused");
    assert_eq!(h.body()["content"][0]["content"][0]["marks"][0]["attrs"]["color"], "#b3261e", "and changes nothing");
    drop(dir);
}

#[test]
fn the_format_toolbar_scrolls_sideways_in_a_narrow_window() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.set_viewport((900.0, 760.0), 1.0);
    h.step(1.0 / 60.0);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });

    h.rt.update(|_, tx| tx.scroll_into_view("fmt-codeblock"));
    let mut at = None;
    for _ in 0..240 {
        h.step(1.0 / 60.0);
        let now = h.rt.find("fmt-codeblock");
        if now.is_some() && now == at {
            break;
        }
        at = now;
    }
    let (x, _) = at.expect("the last toolbar control");
    assert!(x > 0.0 && x < 900.0, "scrolled into the window: {x}");
    h.click("fmt-codeblock");
    assert_eq!(h.body()["content"][0]["type"], "codeBlock", "and it still works");
    drop(dir);
}

#[test]
fn font_selects_set_family_and_size_and_keep_the_colour() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.key(Key::End, Mods { shift: true, ..Mods::default() });
    h.click("fmt-colour-menu");
    h.click("fmt-colour-hex");
    h.primary('a');
    h.type_text("#b3261e");
    h.key(Key::Enter, Mods::default());

    h.click("fmt-font-family-trigger");
    assert_eq!(h.rt.state.editor.as_ref().and_then(|e| e.font_menu), Some("family"));
    h.click("option3");
    h.click("fmt-font-size-trigger");
    h.click("option5");
    assert_eq!(
        h.body()["content"][0]["content"][0]["marks"],
        json!([{"type": "textStyle", "attrs": {"color": "#b3261e", "fontFamily": "Calibri", "fontSize": "14pt"}}])
    );
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.font_menu.is_none()), "choosing closes the select");
    drop(dir);
}

fn primary_mods() -> Mods {
    Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() }
}

fn shift() -> Mods {
    Mods { shift: true, ..Mods::default() }
}

/// Opens a blank document with its first line, "New section", selected.
fn open_and_select_line(h: &mut Harness) {
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    select_line(h);
}

fn select_line(h: &mut Harness) {
    h.click("seg-0");
    h.key(Key::Home, primary_mods());
    h.key(Key::End, shift());
}

/// Selects the first `n` characters of the first run, leaving focus in the text.
fn select_first(h: &mut Harness, n: usize) {
    h.click("seg-0");
    h.key(Key::Home, primary_mods());
    for _ in 0..n {
        h.key(Key::Right, shift());
    }
}

fn first_runs(h: &Harness) -> Vec<Value> {
    h.body()["content"][0]["content"].as_array().cloned().unwrap_or_default()
}

#[test]
fn the_font_colour_picker_applies_remembers_and_automatic_takes_the_colour_off() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    open_and_select_line(&mut h);
    let red = json!([{"type": "textStyle", "attrs": {"color": "#ff0000"}}]);
    let gray = json!([{"type": "textStyle", "attrs": {"color": "#7f7f7f"}}]);

    h.click("fmt-colour-menu");
    for key in ["colour-auto", "colour-theme-0-0", "colour-theme-5-9", "colour-standard-9", "fmt-colour-hex"] {
        assert!(h.rt.find(key).is_some(), "the palette has {key}");
    }
    h.click("colour-standard-1");
    assert_eq!(first_runs(&h), [json!({"type": "text", "text": "New section", "marks": red})]);
    assert!(h.rt.find("colour-auto").is_none(), "choosing a colour closes the palette");
    assert_eq!(h.rt.state.inks.text, "#ff0000");
    assert_eq!(h.rt.state.inks.recent_text, ["#ff0000"]);

    select_first(&mut h, 3);
    h.click("fmt-colour-menu");
    h.click("colour-theme-1-1");
    assert_eq!(
        first_runs(&h),
        [
            json!({"type": "text", "text": "New", "marks": gray}),
            json!({"type": "text", "text": " section", "marks": red})
        ],
        "the shade of black Word offers, on the selection only"
    );
    assert_eq!(h.rt.state.inks.recent_text, ["#7f7f7f", "#ff0000"], "the newest leads the recent row");

    select_line(&mut h);
    h.click("fmt-colour");
    assert_eq!(
        first_runs(&h),
        [json!({"type": "text", "text": "New section", "marks": gray})],
        "one press of the button applies the last colour again"
    );
    h.click("fmt-colour-menu");
    assert!(h.rt.find("colour-recent-1").is_some(), "the recent row shows both colours");
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.find("colour-auto").is_none(), "Escape closes the palette");

    select_line(&mut h);
    h.click("fmt-colour-menu");
    h.click("colour-auto");
    assert_eq!(first_runs(&h), [json!({"type": "text", "text": "New section"})], "Automatic takes it off");
    drop(dir);
}

#[test]
fn superscript_and_subscript_exclude_each_other_and_the_format_keys_work() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let marks = |h: &Harness| first_runs(h)[0]["marks"].clone();

    select_first(&mut h, 3);
    h.click("fmt-superscript");
    assert_eq!(marks(&h), json!([{"type": "superscript"}]));
    h.click("fmt-subscript");
    assert_eq!(marks(&h), json!([{"type": "subscript"}]), "one takes the other off");
    h.click("fmt-subscript");
    assert_eq!(first_runs(&h), [json!({"type": "text", "text": "New section"})], "and a second press toggles it off");

    select_first(&mut h, 3);
    h.primary('.');
    assert_eq!(marks(&h), json!([{"type": "superscript"}]), "Ctrl/Cmd+.");
    h.primary('=');
    assert_eq!(marks(&h), json!([{"type": "subscript"}]), "Ctrl/Cmd+=");
    h.key(Key::Command('x'), Mods { shift: true, ..primary_mods() });
    assert_eq!(marks(&h), json!([{"type": "strike"}, {"type": "subscript"}]), "Ctrl/Cmd+Shift+X is strikethrough");

    for (letter, align) in [('e', "center"), ('r', "right"), ('j', "justify"), ('l', "left")] {
        h.key(Key::Command(letter), Mods { shift: true, ..primary_mods() });
        assert_eq!(h.body()["content"][0]["attrs"]["textAlign"], align, "Ctrl/Cmd+Shift+{letter}");
    }
    drop(dir);
}

#[test]
fn the_align_buttons_reach_each_paragraph_and_heading_alignment() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    open_and_select_line(&mut h);
    for (key, value) in [
        ("fmt-align-center", "center"),
        ("fmt-align-right", "right"),
        ("fmt-align-justify", "justify"),
        ("fmt-align-left", "left"),
    ] {
        h.click(key);
        let first = h.body()["content"][0].clone();
        assert_eq!(first["type"], "heading", "{key} keeps the heading");
        assert_eq!(first["attrs"]["textAlign"], value, "{key}");
    }
    drop(dir);
}

#[test]
fn clear_formatting_keeps_links_and_change_case_keeps_marks() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let link = json!({"type": "link", "attrs": {"href": "https://example.org/", "target": "_blank", "rel": "noopener noreferrer nofollow", "class": null}});
    let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "plain "},
        {"type": "text", "text": "marked", "marks": [
            {"type": "textStyle", "attrs": {"color": "#c00000"}}, {"type": "bold"},
            {"type": "highlight", "attrs": {"color": "#ffff00"}}, {"type": "superscript"}
        ]},
        {"type": "text", "text": " link", "marks": [link.clone(), {"type": "bold"}]}
    ]}]});
    open_body_with_caret(&mut h, &body, 0);
    h.primary('a');
    h.click("fmt-clear");
    assert_eq!(
        crate::doc::as_stored(h.body()["content"][0]["content"].clone()),
        json!([
            {"type": "text", "text": "plain marked"},
            {"type": "text", "text": " link", "marks": [crate::doc::as_stored(link)]}
        ]),
        "every mark off but the link"
    );

    h.click("seg-0");
    h.primary('a');
    h.click("fmt-case");
    h.click("case-upper");
    let texts = |h: &Harness| {
        first_runs(h).iter().map(|r| r["text"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(texts(&h), ["PLAIN MARKED", " LINK"], "UPPERCASE, the link still on its text");
    assert!(first_runs(&h)[1]["marks"][0]["type"] == "link");
    h.click("fmt-case");
    h.click("case-title");
    assert_eq!(texts(&h), ["PLAIN MARKED", " LINK"], "Capitalize Each Word leaves capitals as they are");
    h.click("fmt-case");
    h.click("case-lower");
    h.click("fmt-case");
    h.click("case-title");
    assert_eq!(texts(&h), ["Plain Marked", " Link"]);
    h.click("fmt-case");
    h.click("case-toggle");
    assert_eq!(texts(&h), ["pLAIN mARKED", " lINK"]);
    drop(dir);
}

#[test]
fn change_case_with_a_caret_takes_the_word_it_is_in() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "alpha beta gamma"}
    ]}]});
    open_body_with_caret(&mut h, &body, 8);
    h.click("fmt-case");
    h.click("case-upper");
    assert_eq!(first_runs(&h), [json!({"type": "text", "text": "alpha BETA gamma"})]);
    drop(dir);
}

#[test]
fn the_format_painter_carries_the_marks_at_the_caret_to_the_next_selection() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let red_bold = json!([{"type": "textStyle", "attrs": {"color": "#c00000"}}, {"type": "bold"}]);
    let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "Bold red", "marks": red_bold},
        {"type": "text", "text": " then plain text"}
    ]}]});
    open_body_with_caret(&mut h, &body, 4);
    h.click("fmt-painter");
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.painter.is_some()), "the painter picked the marks up");
    h.click("seg-0");
    h.key(Key::End, Mods::default());
    for _ in 0..5 {
        h.key(Key::Left, shift());
    }
    h.click("fmt-painter");
    assert_eq!(
        first_runs(&h),
        [
            json!({"type": "text", "text": "Bold red", "marks": red_bold}),
            json!({"type": "text", "text": " then plain"}),
            json!({"type": "text", "text": " text", "marks": red_bold}),
        ]
    );
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.painter.is_none()), "and it is put down");
    drop(dir);
}

#[test]
fn line_spacing_is_stored_as_the_webs_lineheight_and_indent_nests_list_items() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    open_and_select_line(&mut h);
    h.click("fmt-spacing");
    h.click("spacing-1.5");
    assert_eq!(h.body()["content"][0]["attrs"]["lineHeight"], "1.5");
    h.click("fmt-spacing");
    h.click("spacing-default");
    assert!(h.body()["content"][0]["attrs"].get("lineHeight").is_none(), "the default stores nothing");

    let item = |t: &str| json!({"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": t}]}]});
    let after = json!({"type": "paragraph", "content": [{"type": "text", "text": "after"}]});
    let body =
        json!({"type": "doc", "content": [{"type": "bulletList", "content": [item("one"), item("two")]}, after]});
    drop(h);
    let list_dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(list_dir.path(), false);
    open_body_with_caret(&mut h, &body, 5);
    h.click("fmt-indent");
    let list = h.body()["content"][0].clone();
    assert_eq!(list["content"].as_array().map(Vec::len), Some(1), "the second item went under the first: {list}");
    assert_eq!(list["content"][0]["content"][1]["type"], "bulletList");
    h.click("fmt-outdent");
    assert_eq!(h.body()["content"][0]["content"].as_array().map(Vec::len), Some(2), "and back out");
    drop(list_dir);
    drop(dir);
}

#[test]
fn suggesting_marks_typing_and_viewing_changes_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let heading = |h: &Harness| h.body()["content"][0]["content"].clone();
    let to_end = |h: &mut Harness| {
        h.click("seg-0");
        h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
        h.move_to_line_end(false);
    };

    h.click("mode-suggesting");
    to_end(&mut h);
    h.type_text(" draft");
    assert_eq!(
        heading(&h),
        json!([{"type": "text", "text": "New section"}, {"type": "text", "text": " draft", "marks": [{"type": "suggestion"}]}])
    );
    h.click("reject-suggestions");
    assert_eq!(heading(&h), json!([{"type": "text", "text": "New section"}]), "rejecting removes the suggested text");

    to_end(&mut h);
    h.type_text(" kept");
    h.click("accept-suggestions");
    assert_eq!(heading(&h), json!([{"type": "text", "text": "New section kept"}]), "accepting keeps it, unmarked");

    h.click("mode-viewing");
    let before = h.body();
    to_end(&mut h);
    h.type_text("zzz");
    h.rt.paste("pasted");
    h.step(1.0 / 60.0);
    h.primary('b');
    assert_eq!(h.body(), before, "viewing is read-only");
    drop(dir);
}

#[test]
fn ghost_text_waits_for_a_pause_and_tab_takes_it_into_the_document() {
    let dir = tempfile::tempdir().expect("temp dir");
    let replies: &'static [Reply] =
        Box::leak(Box::new([("/chat/completions", "200 OK", "application/json", completion("follows the water."))]));
    let (_services, request) = fake_services(dir.path(), replies);

    let mut h = Harness::new(dir.path(), false);
    h.rt.state.writing.completion_delay = 0.3;
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.move_to_line_end(false);
    h.type_text(": the band ");
    let typed = h.body();
    h.until("a suggestion after the pause", |a| a.editor.as_ref().is_some_and(|e| e.ghost.is_some()));
    let asked = request.recv_timeout(std::time::Duration::from_secs(5)).expect("the provider was asked");
    assert!(asked.starts_with("POST /chat/completions") && asked.contains("New section: the band "), "{asked}");
    assert_eq!(
        h.rt.state.editor.as_ref().and_then(|e| e.ghost.as_ref()).map(|g| g.text.as_str()),
        Some("follows the water.")
    );
    assert!(h.rt.find("ghost-text").is_some(), "shown at the caret's line");
    assert_eq!(h.body(), typed, "a suggestion is not in the document");

    let shown = h.rt.state.editor.as_ref().and_then(|e| e.ghost.clone());
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.ghost.is_none()), "Escape dismisses it");
    assert_eq!(h.body(), typed);
    if let Some(ed) = h.rt.state.editor.as_mut() {
        ed.ghost = shown;
    }
    h.step(1.0 / 60.0);
    h.key(Key::Tab, Mods::default());
    assert_eq!(h.body()["content"][0]["content"][0]["text"], "New section: the band follows the water.");
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.ghost.is_none()));
    drop(dir);
}

#[test]
fn at_opens_the_mention_picker_and_enter_inserts_a_mention_node() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::End, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.key(Key::Enter, Mods::default());
    h.type_text("See @zz");
    assert!(h.rt.find("mention-menu").is_none(), "no match, no menu");
    h.key(Key::Backspace, Mods::default());
    h.key(Key::Backspace, Mods::default());
    h.type_text("new");
    let picker = h.rt.state.editor.as_ref().and_then(|e| e.mention.clone()).expect("the picker is open");
    assert_eq!(picker.items[0].label, "New section");
    assert_eq!(picker.items[0].hint, "H2", "the blank template opens with an H2");
    assert!(h.rt.find("mention-menu-row-0").is_some());
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.find("mention-menu").is_none(), "Escape closes it");
    h.type_text(" @New");
    assert!(h.rt.find("mention-menu").is_some(), "typing opens it again");

    h.key(Key::Enter, Mods::default());
    h.type_text("today");
    let body = h.body();
    let para = body["content"].as_array().and_then(|c| c.last()).cloned().unwrap_or_default();
    assert_eq!(
        para["content"],
        serde_json::json!([
            {"type": "text", "text": "See @new "},
            {"type": "mention", "attrs": {"id": "section-0", "label": "New section", "kind": "section"}},
            {"type": "text", "text": " today"}
        ]),
        "{body}"
    );
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.mention.is_none()));

    for _ in 0.." today".len() + 1 {
        h.key(Key::Backspace, Mods::default());
    }
    let body = h.body();
    let para = body["content"].as_array().and_then(|c| c.last()).cloned().unwrap_or_default();
    assert_eq!(
        para["content"],
        serde_json::json!([{"type": "text", "text": "See @new "}]),
        "one Backspace takes the mention whole: {body}"
    );
    drop(dir);
}

#[test]
fn at_in_the_composer_offers_sections_and_inserts_the_label() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("assistant-input");
    h.type_text("Expand @new sec");
    let (_, items, _) = h.rt.state.assistant.mention.clone().expect("the picker is open, spaces allowed");
    assert_eq!(items[0].label, "New section");
    assert!(h.rt.find("composer-mention-row-0").is_some());
    h.key(Key::Enter, Mods::default());
    assert_eq!(h.rt.state.assistant.composer.text, "Expand @New section ");
    assert!(crate::assistant::messages(&h.rt.state.assistant).is_empty(), "Enter picked, it did not send");
    h.type_text("please");
    assert_eq!(h.rt.state.assistant.composer.text, "Expand @New section please");
    assert!(h.rt.find("composer-mention").is_none());
    drop(dir);
}

#[test]
fn attached_files_reach_the_provider_while_the_transcript_shows_their_names() {
    let dir = tempfile::tempdir().expect("temp dir");
    let pipeline = fake_pipeline(dir.path(), &[], false, |_, _| None);
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);

    h.click("assistant-attach");
    let (kind, options) = h.rt.file_dialog().expect("Attach asks for files");
    assert_eq!(kind, rune::FileDialogKind::Open);
    let filters: Vec<&str> = options.filters.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(filters, ["Documents", "All files"], "as pickDocumentPaths offers them");
    let (file, broken) = (dir.path().join("survey.md"), dir.path().join("broken.xls"));
    std::fs::write(&file, "# Survey\n\nNorth beach, 41 terns.").expect("survey");
    h.rt.resolve_file_dialog_files(Some(vec![file, broken])).expect("the dialog takes both");
    h.until("both files to be read", |a| a.assistant.attachments.len() == 2 && !a.assistant.attaching);
    assert!(pipeline.paths().is_empty(), "no file reaches a pipeline: {:?}", pipeline.paths());
    let failed = &h.rt.state.assistant.attachments[1];
    assert!(
        failed.error.as_deref().is_some_and(|e| e.contains("broken.xls") && e.contains("can't read")),
        "a format Rust does not read says so: {failed:?}"
    );
    assert!(h.rt.find("attachment-1").is_some() && h.rt.find("attachment-remove-0").is_some());

    h.click("assistant-send");
    let user = crate::assistant::messages(&h.rt.state.assistant)
        .first()
        .cloned()
        .expect("an empty message with a file still sends");
    assert_eq!(user.text, "Attached: survey.md, broken.xls");
    assert!(h.rt.state.assistant.attachments.is_empty(), "the chips clear on send");
    h.until("the turn to finish", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    let expected = "Attached file: survey.md\n\n# Survey\n\nNorth beach, 41 terns.\n\n--- end of survey.md ---\n\nAttached file: broken.xls (could not be read: broken.xls is a format this app can't read yet. Save it as PDF, DOCX, HTML, CSV or text first.)";
    assert!(
        pipeline.calls().iter().any(|(_, user)| user.contains(expected)),
        "the provider saw the attachments: {:?}",
        pipeline.calls().iter().map(|(_, u)| u.chars().take(80).collect::<String>()).collect::<Vec<_>>()
    );
    drop(dir);
}

const QUESTIONS: &str = concat!(
    "{\"questions\": [",
    "{\"header\": \"Audience\", \"question\": \"Who reads it?\", \"options\": [{\"label\": \"General readers\"}, {\"label\": \"Specialists\", \"description\": \"Assumes the field\"}]},",
    "{\"header\": \"Sources\", \"question\": \"Which sources?\", \"multiSelect\": true, \"options\": [{\"label\": \"Survey\"}, {\"label\": \"Logbook\"}]}",
    "]}"
);

#[test]
fn clarifying_questions_come_first_and_their_answers_amend_the_request() {
    let dir = tempfile::tempdir().expect("temp dir");
    let pipeline = fake_pipeline(dir.path(), &[], false, |system, _| {
        system.starts_with("You design concise clarifying questionnaires").then(|| QUESTIONS.to_string())
    });
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("assistant-interview");
    assert!(h.rt.state.assistant.interview);
    h.rt.state.assistant.composer = rune::TextEdit::new("Write a section on tides");
    h.click("assistant-send");
    h.until("the questionnaire", |a| crate::assistant::messages(&a.assistant).iter().any(|m| m.card.is_some()));
    let body = pipeline.call("You design concise clarifying questionnaires");
    let user = body["messages"][1]["content"].as_str().unwrap_or_default();
    assert!(user.contains("user: Write a section on tides\n\nDRAFT (may be empty):"), "{user}");
    assert!(body.get("max_tokens").is_none(), "token saving is off");

    assert!(h.rt.find("interview-next").is_none(), "a single answer moves on by itself");
    h.click("interview-option-1");
    assert!(h.rt.find("interview-next").is_some(), "the multi-select question waits for Finish");
    h.click("interview-option-0");
    h.click("interview-other");
    h.type_text("Diary");
    h.key(Key::Enter, Mods::default());

    h.until("the turn to finish", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    let amended = "Write a section on tides\n\nInterview answers:\n- Audience: Specialists\n- Sources: Survey; Diary";
    assert!(
        pipeline.calls().iter().any(
            |(system, user)| system.starts_with("You are a reasoning agent responsible") && user.ends_with(amended)
        ),
        "the classifier read the amended request"
    );
    assert!(!h.rt.state.assistant.interview, "answering turns the interview off");
    let card =
        crate::assistant::messages(&h.rt.state.assistant).iter().find_map(|m| m.card.clone()).expect("card kept");
    assert!(card.answers.is_some());
    assert!(h.rt.find("interview-option-0").is_none(), "an answered card shows its answers instead");
    drop(dir);
}

#[test]
fn a_write_request_shows_what_was_understood_while_it_runs_and_keeps_it_on_the_reply() {
    let dir = tempfile::tempdir().expect("temp dir");
    // The planner's call is held, which keeps the turn running while the card is read.
    let pipeline = fake_pipeline(dir.path(), &[], true, |_, _| None);
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.state.assistant.composer = rune::TextEdit::new("Draft a section on tides");
    h.click("assistant-send");
    h.until("the readout while the turn runs", |a| {
        crate::assistant::messages(&a.assistant)
            .last()
            .is_some_and(|m| m.concept.is_some() && m.live != crate::assistant::Live::Done)
    });
    assert!(h.rt.find("concept-pending").is_some(), "open above the composer");
    assert!(
        h.rt.find("assistant-orb").is_some() && h.rt.find("assistant-timer").is_some(),
        "the orb and the clock run"
    );
    assert!(crate::assistant::messages(&h.rt.state.assistant).last().is_some_and(|m| m.duration.is_none()));
    let card = pipeline
        .calls()
        .into_iter()
        .find(|(_, user)| user.starts_with("REQUEST:\n"))
        .expect("the concept card was asked");
    assert!(card.1.starts_with("REQUEST:\nDraft a section on tides\n"), "{}", card.1);
    let read =
        crate::assistant::messages(&h.rt.state.assistant).last().and_then(|m| m.concept.clone()).expect("readout");
    assert_eq!(read.terms, vec![("Band".to_string(), "A strip of shore the water reaches".to_string())]);

    release_held_stream();
    h.until("the turn to end", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    assert!(h.rt.find("concept-pending").is_none());
    assert!(h.rt.find("assistant-orb").is_none(), "the orb goes with the wait");
    let i = crate::assistant::messages(&h.rt.state.assistant).len() - 1;
    let reply = &crate::assistant::messages(&h.rt.state.assistant)[i];
    assert!(reply.duration.is_some_and(|d| d > 0.0), "the whole turn's span is kept: {:?}", reply.duration);
    assert!(h.rt.find(&format!("thoughts-duration-{i}")).is_some(), "shown beside the trace");
    assert!(h.rt.find(&format!("concept-{i}")).is_some(), "kept on the reply");
    assert!(!crate::assistant::messages(&h.rt.state.assistant)[i].concept_open, "collapsed there");
    h.click(&format!("concept-{i}-summary"));
    assert!(crate::assistant::messages(&h.rt.state.assistant)[i].concept_open);
    drop(dir);
}

#[test]
fn verification_reports_citations_claims_and_passages_without_touching_the_draft() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _ = crate::backend::TEST_EMBED.set(&Bag);
    let (_server, requests) = fake_server(
        dir.path(),
        &[(
            "/crossref/works/10.1000/tides*",
            "200 OK",
            "application/json",
            "{\"message\": {\"DOI\": \"10.1000/tides\", \"title\": [\"Tidal bands\"], \"issued\": {\"date-parts\": [[2021]]}}}",
        )],
    );
    // The citation check runs in Rust against open indexes: point every one at the mock,
    // which answers the first DOI and refuses the rest, so nothing reaches a public host.
    let base = std::env::var("QUILL_API_URL").expect("the mock's address");
    // SAFETY: held under the PROCESS_ENV guard like QUILL_API_URL, and removed below.
    unsafe { std::env::set_var("QUILL_VERIFY_BASE", &base) };
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);

    h.menu("menu-tools", "doc-verify");
    h.until("the short draft to be refused", |a| {
        matches!(&a.dialog, crate::dialogs::Dialog::Verify(c) if matches!(c.verify, crate::verify::Load::Failed(_)))
    });
    assert!(h.rt.find("verify-error").is_some());
    assert!(requests.try_recv().is_err(), "a short draft is refused before any request");
    h.rt.state.dialog = crate::dialogs::Dialog::None;

    let draft = "The band follows the water along the north beach, where the survey counted 41 terns (doi:10.1000/tides; doi:10.1000/ghost).";
    h.rt.update(|app, tx| crate::editor::insert_markdown(app, draft, tx));
    // The document's last write kept a passage the claim is about.
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).expect("the open document");
    h.rt.state.run(move |ctx| {
        let passage = serde_json::json!({"id": "p1", "source_id": "s1", "title": "Survey", "url": "https://example.org/survey",
            "text": "The band follows the water along the north beach, where the survey counted 41 terns."});
        ctx.block(quill_core::workspace::save_research(&ctx.pool, &id, &serde_json::json!({"passages": [passage]})))
            .expect("research kept");
        Box::new(|_: &mut App| {})
    });
    let before = h.body();
    h.menu("menu-tools", "doc-verify");
    h.until("both checks to land", |a| {
        matches!(&a.dialog, crate::dialogs::Dialog::Verify(c)
            if matches!(c.verify, crate::verify::Load::Ready(_)) && matches!(c.audit, crate::verify::Load::Ready(_)))
    });
    let asked: Vec<String> = requests.try_iter().collect();
    assert!(
        asked.iter().any(|r| r.starts_with("GET /crossref/works/10.1000/tides")),
        "the DOI was looked up: {asked:?}"
    );
    assert!(asked.iter().all(|r| !r.contains("/audit")), "the claim audit runs in Rust: {asked:?}");
    let crate::dialogs::Dialog::Verify(check) = &h.rt.state.dialog else { panic!("the report closed") };
    let crate::verify::Load::Ready(audit) = &check.audit else { panic!("no audit") };
    assert!(audit["claims"].as_array().is_some_and(|c| !c.is_empty()), "the draft's claim was audited: {audit}");
    let crate::verify::Load::Ready(report) = &check.verify else { panic!("no report") };
    let statuses: Vec<&str> =
        report["citations"].as_array().into_iter().flatten().filter_map(|c| c["status"].as_str()).collect();
    assert_eq!(statuses.first(), Some(&"verified"), "the DOI the index knows: {report}");
    assert!(statuses.len() >= 2 && statuses[1] != "verified", "the one it refused: {report}");
    for key in ["verify-summary", "verify-claim-0", "verify-citation-0", "verify-citation-1", "verify-footnote"] {
        assert!(h.rt.find(key).is_some(), "{key}");
    }
    assert_eq!(h.body(), before, "verification never edits the document");
    // SAFETY: still under the PROCESS_ENV guard.
    unsafe { std::env::remove_var("QUILL_VERIFY_BASE") };
    drop(dir);
}

#[test]
fn the_prompt_inspector_reads_the_request_and_turns_carry_the_writing_profile() {
    let dir = tempfile::tempdir().expect("temp dir");
    let pipeline = fake_pipeline(dir.path(), &[], false, |_, _| None);
    // A thesis checks its citations against open indexes: point them at the mock, which
    // knows none, so nothing reaches a public host.
    let base = std::env::var("QUILL_API_URL").expect("the mock's address");
    // SAFETY: held under the PROCESS_ENV guard like QUILL_API_URL, and removed below.
    unsafe { std::env::set_var("QUILL_VERIFY_BASE", &base) };
    let mut h = Harness::new(dir.path(), false);
    h.rt.state.writing.writing_profile = "Short sentences.".into();
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.state.assistant.composer = rune::TextEdit::new("  Draft a thesis chapter  ");
    h.click("assistant-inspect");
    h.until(
        "the configuration",
        |a| matches!(&a.dialog, crate::dialogs::Dialog::Prompt(p) if matches!(p.state, Ok(Some(_)))),
    );
    let crate::dialogs::Dialog::Prompt(open) = &h.rt.state.dialog else { panic!("the inspector closed") };
    let resolved = open.state.clone().ok().flatten().expect("resolved");
    assert_eq!(resolved["document_type"], "thesis", "read from the request, in Rust");
    assert_eq!(
        (resolved["writing_profile"].as_str(), resolved["profile_source"].as_str()),
        (Some("Short sentences."), Some("custom"))
    );
    assert!(resolved["type_rule"].as_str().is_some_and(|r| r.starts_with("DOCUMENT TYPE — THESIS")));
    assert!(pipeline.paths().is_empty(), "the inspector asks no service: {:?}", pipeline.paths());
    for key in ["prompt-type", "prompt-rule", "prompt-profile"] {
        assert!(h.rt.find(key).is_some(), "{key}");
    }
    h.click("prompt-inspector-close");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::None));
    assert_eq!(h.rt.state.assistant.composer.text, "  Draft a thesis chapter  ", "opening it sent nothing");

    h.click("assistant-send");
    h.until("the turn to finish", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    assert!(
        pipeline
            .calls()
            .iter()
            .any(|(system, user)| system.starts_with("You are a writing agent") && user.contains("Short sentences.")),
        "the writer was given the writing profile, as dispatch sends writingProfileFor(settings)"
    );
    // SAFETY: still under the PROCESS_ENV guard.
    unsafe { std::env::remove_var("QUILL_VERIFY_BASE") };
    drop(dir);
}

#[test]
fn connectors_load_their_status_and_refuse_what_cannot_start_without_reaching_a_service() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _env = PROCESS_ENV.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: tests that change the process environment hold PROCESS_ENV while they do.
    unsafe {
        for name in ["QUILL_DROPBOX_APP_KEY", "QUILL_ORCID_CLIENT_ID", "QUILL_ORCID_CLIENT_SECRET"] {
            std::env::remove_var(name);
        }
    }
    let mut h = Harness::new(dir.path(), false);
    h.click("open-settings");
    h.click("settings-tab-connectors");
    h.until("each card's status", |a| {
        let c = &a.connectors;
        c.dropbox.status.is_some() && c.orcid.status.is_some() && c.zotero.status.is_some()
    });
    for key in [
        "connector-summary",
        "connector-add-openrouter",
        "connector-add-puter",
        "connector-add-dropbox",
        "connector-add-zotero",
        "connector-add-orcid",
        "connector-add-drive",
    ] {
        assert!(h.rt.find(key).is_some(), "{key}");
    }
    assert!(h.rt.find("connector-dropbox").is_none(), "nothing connected, so no status cards");

    h.click("connector-add-dropbox");
    assert_eq!(h.rt.state.connectors.flow.map(|f| f.1), Some(0), "the setup starts with what it is for");
    h.click("connector-flow-next");
    h.click("dropbox-connect");
    h.until("Dropbox to refuse", |a| a.connectors.dropbox.error.is_some() && a.connectors.dropbox.busy.is_none());
    assert!(h.rt.find("dropbox-error").is_some());
    let dropbox = h.rt.state.connectors.dropbox.error.clone().unwrap_or_default();
    assert!(dropbox.contains("QUILL_DROPBOX_APP_KEY"), "the configuration it needs: {dropbox}");
    h.click("connector-flow-next");
    assert_eq!(h.rt.state.connectors.flow.map(|f| f.1), Some(1), "it cannot finish before it is connected");
    h.click("connector-flow-cancel");

    h.click("connector-add-orcid");
    h.click("connector-flow-next");
    h.click("orcid-connect");
    h.until("ORCID to refuse", |a| a.connectors.orcid.error.is_some() && a.connectors.orcid.busy.is_none());
    assert!(h.rt.find("orcid-error").is_some());
    assert!(h.rt.take_url_requests().is_empty(), "no browser opened for a sign-in that cannot finish");
    h.click("connector-flow-cancel");

    h.click("connector-add-zotero");
    h.click("connector-flow-next");
    h.click("zotero-connect");
    assert_eq!(h.rt.state.connectors.zotero.error.as_deref(), Some("Enter your Zotero API key."));
    h.click("zotero-group");
    h.click("zotero-key");
    h.type_text("abc");
    h.click("zotero-connect");
    assert_eq!(h.rt.state.connectors.zotero.error.as_deref(), Some(t!("connectors.a_zotero_group_library_needs")));
    assert!(h.rt.find("zotero-group-id").is_some());
    h.click("connector-flow-cancel");
    drop(dir);
}

#[test]
fn versions_are_kept_on_save_restored_whole_and_read_back_after_reopening() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    h.click("seg-0");
    h.key(Key::End, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.type_text(" kept");
    h.until("the first save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));
    let kept = h.body();
    assert_eq!(h.rt.state.editor.as_ref().map(|e| e.versions.len()), Some(1), "a save records a version");

    h.menu("menu-edit", "doc-history");
    assert!(h.rt.find("version-0").is_some());
    h.click("version-save");
    assert_eq!(h.rt.state.editor.as_ref().map(|e| e.versions.len()), Some(2), "Save a version now always records");
    h.rt.state.dialog = crate::dialogs::Dialog::None;

    h.click("seg-0");
    h.key(Key::End, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.type_text(" and changed");
    h.until("the second save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));
    assert_ne!(h.body(), kept);
    assert_eq!(h.rt.state.editor.as_ref().map(|e| e.versions.len()), Some(2), "not again within a minute");

    h.menu("menu-edit", "doc-history");
    h.click("version-1");
    h.click("version-restore");
    assert_eq!(h.body(), kept, "the version comes back whole");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::None));
    h.until("the restore to save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));

    h.click("back-to-library");
    h.until("the library", |a| a.editor.is_none() || matches!(a.screen, crate::app::Screen::Library));
    h.open_doc(&id);
    h.until("the document to reopen", editable);
    assert_eq!(h.body(), kept, "the restore was saved like any edit");
    assert_eq!(h.rt.state.editor.as_ref().map(|e| e.versions.len()), Some(2), "history read back from its file");
    drop(dir);
}

#[test]
fn a_comment_marks_its_selection_keeps_its_thread_and_reads_back_after_reopening() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let doc = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();

    h.click("seg-0");
    h.key(Key::End, Mods::default());
    h.menu("menu-edit", "doc-comments");
    assert!(h.rt.find("comment-hint").is_some(), "no selection, no anchor");
    h.click("comment-text");
    h.type_text("lost");
    h.click("comment-add");
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.comments.is_empty()));
    h.rt.state.dialog = crate::dialogs::Dialog::None;

    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.move_to_line_end(true);
    h.menu("menu-edit", "doc-comments");
    assert!(matches!(&h.rt.state.dialog, crate::dialogs::Dialog::Comments { quote, .. } if quote == "New section"));
    h.click("comment-text");
    h.type_text("Name the beach");
    h.click("comment-add");
    let thread = h.rt.state.editor.as_ref().and_then(|e| e.comments.first().cloned()).expect("thread kept");
    assert_eq!((thread.quote.as_str(), thread.text.as_str()), ("New section", "Name the beach"));
    assert!(h.rt.find("comment-0").is_some() && h.rt.state.comment_draft.text.is_empty());
    let first = h.body()["content"][0]["content"][0].clone();
    assert_eq!(first["text"], "New section");
    assert_eq!(
        first["marks"],
        serde_json::json!([{"type": "comment", "attrs": {"id": thread.id}}]),
        "the anchor as the web marks it"
    );
    h.until("the mark to save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));
    h.rt.state.dialog = crate::dialogs::Dialog::None;

    h.click("back-to-library");
    h.until("the library", |a| matches!(a.screen, crate::app::Screen::Library));
    h.open_doc(&doc);
    h.until("the document to reopen", editable);
    assert_eq!(
        h.rt.state.editor.as_ref().map(|e| e.comments.clone()),
        Some(vec![thread.clone()]),
        "read back from its file"
    );
    h.menu("menu-edit", "doc-comments");
    h.click("comment-delete-0");
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.comments.is_empty()));
    assert!(h.rt.find("comment-none").is_some());
    assert_eq!(
        h.body()["content"][0]["content"][0]["marks"][0]["type"],
        "comment",
        "deleting the thread leaves the mark, as the web does"
    );
    drop(dir);
}

/// A 16 kHz mono WAV of `samples` silent samples.
fn wav(samples: usize) -> Vec<u8> {
    let data = (samples * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.resize(44 + data as usize, 0);
    out
}

fn recorder(script: &str, src: &std::path::Path) -> Vec<Vec<String>> {
    vec![["sh", "-c", script, &src.to_string_lossy(), "{out}"].iter().map(|s| s.to_string()).collect()]
}

#[test]
fn a_voice_note_is_recorded_transcribed_and_joins_the_composer() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (_services, requests) = fake_services(
        dir.path(),
        &[("/audio/transcriptions", "200 OK", "application/json", "{\"text\": \" tides at dawn \"}")],
    );
    let clip = wav(1600);
    let src = dir.path().join("clip.wav");
    std::fs::write(&src, &clip).expect("clip");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.state.voice.recorders = recorder("cp \"$0\" \"$1\" && exec sleep 30", &src);
    h.rt.state.assistant.composer = rune::TextEdit::new("Note: ");

    h.click("assistant-voice");
    assert!(h.rt.state.voice.recording() && h.rt.find("voice-status").is_some(), "Listening…");
    let expected = clip.len() as u64;
    h.until("the clip to be written", |a| match &a.voice.state {
        crate::voice::State::Recording { path, .. } => std::fs::metadata(path).is_ok_and(|m| m.len() == expected),
        _ => false,
    });
    h.click("assistant-voice");
    h.until("the transcript", |a| matches!(a.voice.state, crate::voice::State::Idle));
    assert_eq!(h.rt.state.assistant.composer.text, "Note: tides at dawn");
    let asked = requests.recv_timeout(std::time::Duration::from_secs(5)).expect("the provider was asked");
    assert!(asked.starts_with("POST /audio/transcriptions"), "straight to the provider's speech endpoint");
    assert!(asked.contains("name=\"model\"\r\n\r\nwhisper-1\r\n"), "a speech model, not the chat model");
    assert!(asked.contains("filename=\"quill-voice.wav\"\r\nContent-Type: audio/wav\r\n\r\n"));
    // The part's bytes sit between ASCII boundaries, so a lossy decode of the whole request
    // keeps them exactly as a lossy decode of the clip alone.
    assert!(asked.contains(&*String::from_utf8_lossy(&clip)), "the recording as the recorder wrote it");

    h.rt.state.voice.recorders = recorder("exec sleep 30", &src);
    h.click("assistant-voice");
    h.click("assistant-voice");
    h.until(
        "the empty clip to be refused",
        |a| matches!(&a.voice.state, crate::voice::State::Error(e) if e == "No audio was captured."),
    );
    assert!(h.rt.find("voice-error").is_some());
    assert!(requests.try_recv().is_err(), "nothing to transcribe, nothing sent");

    h.rt.state.voice.recorders = vec![vec!["quill-no-such-recorder".into(), "{out}".into()]];
    h.click("assistant-voice");
    assert!(
        matches!(&h.rt.state.voice.state, crate::voice::State::Error(e) if e.starts_with("No audio recorder was found"))
    );
    drop(dir);
}

#[test]
fn undo_covers_the_whole_document_and_never_the_seeded_template() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let seeded = h.body();
    h.click("seg-0");
    h.primary('z');
    assert_eq!(h.body(), seeded, "the template is where history starts");

    h.rt.update(|app, tx| crate::editor::insert_markdown(app, "Written by the assistant.", tx));
    let written = h.body();
    assert_ne!(written, seeded);
    h.click("seg-0");
    h.key(Key::Home, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.move_to_line_end(false);
    h.type_text(" here");
    assert_eq!(h.body()["content"][0]["content"][0]["text"], "New section here");

    h.primary('z');
    assert_eq!(h.body(), written, "typing undoes first");
    h.primary('z');
    assert_eq!(h.body(), seeded, "then the insertion the assistant made, its own step, from the same field");
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.is_busy()), "an undo is saved like any edit");
    if !cfg!(target_os = "macos") {
        h.key(Key::Command('y'), Mods { cmd: true, ctrl: true, ..Mods::default() });
    } else {
        h.key(Key::Command('z'), Mods { cmd: true, shift: true, ..Mods::default() });
    }
    assert_eq!(h.body(), written, "redo brings it back");
    drop(dir);
}

#[test]
fn conversations_are_kept_per_document_and_come_back_after_a_restart() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _pipeline = fake_pipeline(dir.path(), &[], false, |_, _| None);
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let doc = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    h.rt.state.assistant.composer = rune::TextEdit::new("Write a section on tides");
    h.click("assistant-send");
    h.until("the reply", |a| {
        crate::assistant::messages(&a.assistant)
            .last()
            .is_some_and(|m| m.live == crate::assistant::Live::Done && !m.text.is_empty())
    });

    h.click("assistant-new-chat");
    assert!(crate::assistant::messages(&h.rt.state.assistant).is_empty(), "a new conversation starts empty");
    h.click("assistant-sessions");
    assert!(h.rt.find("session-1").is_some() && h.rt.find("session-new").is_some());
    let file = dir.path().join("chats").join(format!("{doc}.json"));
    h.until("both conversations on disk", |_| {
        std::fs::read_to_string(&file).is_ok_and(|raw| raw.matches("\"createdAt\"").count() == 2)
    });
    drop(h);

    let mut h = Harness::new(dir.path(), false);

    h.browse_all();
    h.open_doc(&doc);
    h.until("the document to reopen", editable);
    assert!(crate::assistant::messages(&h.rt.state.assistant).is_empty(), "the active conversation is the new one");
    h.click("assistant-sessions");
    h.click("session-pick-1");
    let back = crate::assistant::messages(&h.rt.state.assistant).to_vec();
    assert_eq!(back.len(), 2, "the question and its answer came back");
    assert_eq!(back[0].text, "Write a section on tides");
    assert!(back[1].text.starts_with("# Tides\n\nThe band follows the water"), "{}", back[1].text);
    h.click("assistant-sessions");
    h.click("session-delete-0");
    h.click("assistant-sessions");
    assert!(h.rt.find("session-1").is_none(), "one conversation left");
    drop(dir);
}

#[test]
fn table_cells_are_edited_in_place_undone_and_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    let page = dir.path().join("survey.html");
    std::fs::write(&page, "<h1>Survey</h1><table><thead><tr><th>Beach</th><th>Terns</th></tr></thead><tbody><tr><td>North</td><td>41</td></tr></tbody></table>").expect("page");
    let path = page.to_string_lossy().into_owned();
    h.rt.update(|app, tx| crate::transfer::import_path(app, path.clone(), tx));
    h.until("the table to open", |a| {
        a.editor.as_ref().is_some_and(|e| {
            matches!(&e.body, crate::editor::Body::Editable { pieces, .. }
            if pieces.iter().any(|p| matches!(p, crate::editor::PieceView::Table { .. })))
        })
    });
    let (i, doc) = {
        let ed = h.rt.state.editor.as_ref().expect("editor");
        let crate::editor::Body::Editable { pieces, .. } = &ed.body else { unreachable!() };
        (pieces.iter().position(|p| matches!(p, crate::editor::PieceView::Table { .. })).unwrap_or(0), ed.id.clone())
    };
    let table = |h: &Harness| {
        h.body()["content"].as_array().and_then(|c| c.iter().find(|n| n["type"] == "table").cloned()).expect("table")
    };
    let before = table(&h);
    let cell = format!("cell-{i}-1-1");
    assert!(h.rt.find(&cell).is_some(), "every cell is a field");
    h.click(&cell);
    h.key(Key::End, Mods::default());
    h.type_text(" pairs");
    let mut expected = before.clone();
    expected["content"][1]["content"][1]["content"][0]["content"][0]["text"] = Value::from("41 pairs");
    assert_eq!(table(&h), expected, "only that cell changed");

    h.primary('z');
    assert_eq!(table(&h), before, "undone with the document's history");
    h.key(Key::Command('z'), Mods { cmd: true, shift: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    assert_eq!(table(&h), expected);
    h.until("the edit to save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));

    h.click("back-to-library");
    h.until("the library", |a| matches!(a.screen, crate::app::Screen::Library));
    h.open_doc(&doc);
    h.until("the document to reopen", editable);
    assert_eq!(table(&h), expected, "kept across a reopen");
    drop(dir);
}

#[test]
fn a_word_table_imports_as_editable_cells() {
    use docx_rs::{Docx, Paragraph, Run, Table, TableCell, TableRow};
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let cell = |text: &str| TableCell::new().add_paragraph(Paragraph::new().add_run(Run::new().add_text(text)));
    let docx = Docx::new()
        .add_paragraph(Paragraph::new().style("Heading1").add_run(Run::new().add_text("Tern counts")))
        .add_table(Table::new(vec![
            TableRow::new(vec![cell("Beach"), cell("Pairs")]),
            TableRow::new(vec![cell("North"), cell("41")]),
        ]));
    let path = dir.path().join("counts.docx");
    let mut bytes = Vec::new();
    docx.pack(std::io::Cursor::new(&mut bytes)).expect("pack docx");
    std::fs::write(&path, bytes).expect("write docx");
    let path = path.to_string_lossy().into_owned();
    h.rt.update(|app, tx| crate::transfer::import_path(app, path.clone(), tx));
    h.until("the Word file to open", editable);
    let ed = h.rt.state.editor.as_ref().expect("editor");
    let crate::editor::Body::Editable { pieces, .. } = &ed.body else { unreachable!() };
    assert!(
        pieces.iter().any(|p| matches!(p, crate::editor::PieceView::Table { .. })),
        "the table is editable, not read-only"
    );
    let cell = |kind: &str, text: &str| json!({"type": kind, "attrs": {"colspan": 1, "rowspan": 1}, "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]});
    let table =
        h.body()["content"].as_array().and_then(|c| c.iter().find(|n| n["type"] == "table").cloned()).expect("table");
    assert_eq!(
        table,
        json!({"type": "table", "content": [
            {"type": "tableRow", "content": [cell("tableHeader", "Beach"), cell("tableHeader", "Pairs")]},
            {"type": "tableRow", "content": [cell("tableCell", "North"), cell("tableCell", "41")]}
        ]}),
        "the first row is the header, as the Word extractor writes it and TipTap reads it"
    );
    drop(dir);
}

/// Opens a blank document holding `body`, through a version restore, with the caret at `caret`.
fn open_body_with_caret(h: &mut Harness, body: &Value, caret: usize) {
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    if let Some(ed) = h.rt.state.editor.as_mut() {
        crate::versions::record(&mut ed.versions, "<p></p>", Some(body), 1, true);
    }
    h.rt.update(|app, tx| crate::editor::restore_version(app, 0, tx));
    let ed = h.rt.state.editor.as_mut().expect("editor");
    let crate::editor::Body::Editable { pieces, .. } = &mut ed.body else { panic!("editable") };
    let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.first_mut() else { panic!("a run first") };
    edit.set_caret(caret);
    edit.focused = true;
}

#[test]
fn insert_table_lands_where_tiptap_puts_it_and_the_table_tools_reshape_it() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("doc/table_cases.json")).expect("qa/table-cases.mjs");
    let caret_for = |name: &str| match name {
        "insert_in_empty_paragraph" | "insert_at_start_of_paragraph" | "insert_in_quote_start" => 6,
        "insert_in_quote_mid" => 11,
        "insert_in_quote_end" => 28,
        "insert_in_quote_empty" => 13,
        "insert_in_quote_before_paragraph" => 3,
        "insert_in_list_mid" => 13,
        "insert_in_list_end" => 19,
        "insert_in_list_start" => 10,
        "insert_in_last_item_end" => 7,
        _ => 5,
    };
    for case in cases.iter().filter(|c| c["command"] == "insertTable") {
        let name = case["name"].as_str().unwrap_or_default();
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &case["body"], caret_for(name));
        h.click("fmt-table");
        assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(case["after"].clone()), "{name}");
        if name == "insert_mid_paragraph" {
            h.primary('z');
            assert_eq!(
                crate::doc::as_stored(h.body()),
                crate::doc::as_stored(case["body"].clone()),
                "one undo step, split included"
            );
            h.key(
                Key::Command('z'),
                Mods { cmd: true, shift: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() },
            );
        }
        if name == "insert_at_end_of_paragraph" {
            h.type_text("Site");
            let table = |h: &Harness| h.body()["content"][1].clone();
            assert_eq!(
                table(&h)["content"][0]["content"][0]["content"][0]["content"][0]["text"],
                "Site",
                "the caret is in the first cell"
            );
            h.click("table-row-after");
            assert_eq!(table(&h)["content"].as_array().map(Vec::len), Some(4));
            assert_eq!(
                table(&h)["content"][1]["content"][0]["type"],
                "tableCell",
                "a row under the header row is plain"
            );
            h.click("table-col-del");
            let rows = table(&h)["content"].as_array().cloned().unwrap_or_default();
            assert!(rows.iter().all(|r| r["content"].as_array().map(Vec::len) == Some(2)), "a column went");
            assert!(
                rows.iter().all(|r| r["content"][0]["content"][0].get("content").is_none()),
                "the caret's column (the one holding \"Site\") went, as deleteColumn takes it"
            );
            h.click("table-del");
            assert_eq!(h.body()["content"].as_array().map(|c| c.iter().any(|n| n["type"] == "table")), Some(false));
        }
        drop(dir);
    }
}

#[test]
fn the_formatting_toolbar_acts_on_the_table_cell_with_the_caret() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let page = dir.path().join("survey.html");
    std::fs::write(
        &page,
        "<p>Intro</p><table><tr><th>Beach</th><th>Terns</th></tr><tr><td>North</td><td>41</td></tr></table>",
    )
    .expect("page");
    let path = page.to_string_lossy().into_owned();
    h.rt.update(|app, tx| crate::transfer::import_path(app, path.clone(), tx));
    h.until("the table to open", editable);
    let i = {
        let ed = h.rt.state.editor.as_ref().expect("editor");
        let crate::editor::Body::Editable { pieces, .. } = &ed.body else { unreachable!() };
        pieces.iter().position(|p| matches!(p, crate::editor::PieceView::Table { .. })).expect("an editable table")
    };
    let cell = |h: &Harness| h.body()["content"][1]["content"][1]["content"][0]["content"][0].clone();
    h.click(&format!("cell-{i}-1-0"));
    h.key(Key::Home, Mods::default());
    h.key(Key::End, Mods { shift: true, ..Mods::default() });

    h.click("fmt-bold");
    assert_eq!(cell(&h)["content"][0]["marks"], json!([{"type": "bold"}]), "bold on the cell's text");
    h.click("fmt-highlight-menu");
    h.click("highlight-tag-0");
    let marks = cell(&h)["content"][0]["marks"].clone();
    assert!(
        marks.as_array().is_some_and(|m| m.contains(&json!({"type": "highlight", "attrs": {"color": "#fde68a"}}))),
        "{marks}"
    );
    h.click("fmt-align-center");
    assert_eq!(cell(&h)["attrs"]["textAlign"], "center");
    h.click("fmt-colour-menu");
    h.click("fmt-colour-hex");
    h.primary('a');
    h.type_text("#aa3300");
    h.key(Key::Enter, Mods::default());
    let marks = cell(&h)["content"][0]["marks"].clone();
    assert!(
        marks
            .as_array()
            .is_some_and(|m| m.iter().any(|m| m["type"] == "textStyle" && m["attrs"]["color"] == "#aa3300")),
        "the colour typed in its field lands on the cell, not the field: {marks}"
    );
    h.click("fmt-h2");
    assert_eq!(cell(&h)["type"], "heading");
    assert_eq!(cell(&h)["attrs"]["level"], 2);
    assert_eq!(cell(&h)["content"][0]["text"], "North", "the text stayed");
    assert_eq!(h.body()["content"][0]["content"][0]["text"], "Intro", "the paragraph above is untouched");

    let blocks = |h: &Harness| h.body()["content"][1]["content"][1]["content"][0]["content"].clone();
    h.click("fmt-normal");
    h.click(&format!("cell-{i}-1-0"));
    h.click("fmt-bullets");
    let list = blocks(&h);
    assert_eq!(list[0]["type"], "bulletList", "the cell's line is a list item now: {list}");
    assert_eq!(list[0]["content"][0]["content"][0]["content"][0]["text"], "North");
    h.click(&format!("cell-{i}-1-0"));
    h.key(Key::End, Mods::default());
    h.key(Key::Enter, Mods::default());
    h.type_text("South");
    let list = blocks(&h);
    assert_eq!(list.as_array().map(Vec::len), Some(1), "one list: {list}");
    assert_eq!(list[0]["content"].as_array().map(Vec::len), Some(2), "Enter makes a second item: {list}");
    assert_eq!(list[0]["content"][1]["content"][0]["content"][0]["text"], "South");
    h.click("fmt-bullets");
    assert_eq!(blocks(&h)[0]["type"], "bulletList", "only the caret's item leaves the list");
    assert_eq!(blocks(&h)[1]["type"], "paragraph");
    assert_eq!(blocks(&h)[1]["content"][0]["text"], "South");
    let ed = h.rt.state.editor.as_ref().expect("editor");
    let crate::editor::Body::Editable { pieces, .. } = &ed.body else { unreachable!() };
    assert!(matches!(pieces.get(i), Some(crate::editor::PieceView::Table { .. })), "the table is still editable");
    drop(dir);
}

#[test]
fn the_rows_and_columns_pickers_resize_the_table_one_undo_step_each() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    open_body_with_caret(&mut h, &json!({"type": "doc", "content": [{"type": "paragraph"}]}), 0);
    h.click("fmt-table");
    let shape = |h: &Harness| {
        let table = h.body()["content"]
            .as_array()
            .and_then(|c| c.iter().find(|n| n["type"] == "table").cloned())
            .expect("table");
        let rows = table["content"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<Vec<String>> = rows
            .iter()
            .map(|r| {
                r["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| c["type"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .collect();
        kinds
    };
    assert_eq!(shape(&h).len(), 3);

    h.click("table-rows-trigger");
    assert_eq!(h.rt.state.editor.as_ref().and_then(|e| e.font_menu), Some("rows"));
    h.click("option4");
    assert_eq!(shape(&h).len(), 5, "five rows");
    assert!(shape(&h).iter().all(|r| r.len() == 3));
    h.click("table-cols-trigger");
    h.click("option1");
    let after = shape(&h);
    assert_eq!((after.len(), after[0].len()), (5, 2), "five rows of two");
    assert_eq!(after[0], ["tableHeader", "tableHeader"], "the header row stays a header row");
    assert!(after[1..].iter().all(|r| r == &["tableCell", "tableCell"]));
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.font_menu.is_none()), "choosing closes the picker");

    h.primary('z');
    assert_eq!((shape(&h).len(), shape(&h)[0].len()), (5, 3), "one undo takes back the column change");
    h.primary('z');
    assert_eq!((shape(&h).len(), shape(&h)[0].len()), (3, 3), "and the next the rows");
    drop(dir);
}

#[test]
fn insert_image_rule_and_formula_land_where_tiptap_puts_them() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("doc/insert_cases.json")).expect("qa/insert-cases.mjs");
    // The recorded ProseMirror positions as bytes of native's run (lines joined by "\n").
    let selection = |place: &str| match place {
        "empty_paragraph" | "start_of_paragraph" => (6, 6),
        "selection" => (2, 5),
        _ => (5, 5),
    };
    let mut ran = 0;
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let place = name.split_once('_').map(|(_, p)| p).unwrap_or_default();
        let place = place.strip_prefix("Rule_").or(place.strip_prefix("Math_")).unwrap_or(place);
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &case["body"], 0);
        {
            let ed = h.rt.state.editor.as_mut().expect("editor");
            let crate::editor::Body::Editable { pieces, .. } = &mut ed.body else { panic!() };
            let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.first_mut() else { panic!() };
            let (a, b) = selection(place);
            edit.set_selection(a, b);
        }
        match case["command"].as_str().unwrap_or_default() {
            "setHorizontalRule" => h.click("fmt-rule"),
            "insertInlineMath" => {
                h.click("fmt-formula");
                assert!(h.rt.find("formula-latex").is_some(), "the formula sheet asks for LaTeX");
                h.click("formula-insert");
            }
            "setImage" => {
                let picture = dir.path().join("figure.png");
                std::fs::write(&picture, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).expect("picture");
                h.click("fmt-image");
                assert!(h.rt.file_dialog().is_some(), "Image… asks for a file");
                h.rt.resolve_file_dialog(Some(picture)).expect("the dialog takes the path");
                h.until("the picture to be inserted", |a| {
                    a.editor.as_ref().is_some_and(|e| matches!(&e.body, crate::editor::Body::Editable { pieces, .. }
                        if pieces.iter().any(|p| matches!(p, crate::editor::PieceView::ReadOnly(n, _, _) if n["type"] == "image"))))
                });
            }
            other => panic!("{name}: {other}"),
        }
        assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(case["after"].clone()), "{name}");
        h.primary('z');
        assert_eq!(
            crate::doc::as_stored(h.body()),
            crate::doc::as_stored(case["body"].clone()),
            "{name}: one undo step"
        );
        ran += 1;
        drop(dir);
    }
    assert_eq!(ran, 18);
}

#[test]
fn backspace_and_delete_beside_a_picture_rule_or_formula_do_what_tiptap_does() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("doc/block_key_cases.json")).expect("qa/block-key-cases.mjs");
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let backspace = case["key"] == "Backspace";
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &case["body"], 0);
        {
            let ed = h.rt.state.editor.as_mut().expect("editor");
            let crate::editor::Body::Editable { pieces, .. } = &mut ed.body else { panic!() };
            for piece in pieces.iter_mut() {
                if let crate::editor::PieceView::Flow { edit, .. } = piece {
                    edit.focused = false;
                }
            }
            // "Before" is the first run, "After" the last.
            let run = if backspace { pieces.len() - 1 } else { 0 };
            let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.get_mut(run) else {
                panic!("{name}: a run")
            };
            let caret = if backspace { 0 } else { edit.text.len() };
            edit.set_caret(caret);
            edit.focused = true;
        }
        let key = if backspace { Key::Backspace } else { Key::Delete };
        h.key(key.clone(), Mods::default());
        let first = &case["presses"][0]["doc"];
        assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(first.clone()), "{name}: first press");
        h.key(key, Mods::default());
        let second = &case["presses"][1]["doc"];
        assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(second.clone()), "{name}: second press");
        if case["kind"] != "table" {
            h.primary('z');
            assert_eq!(
                crate::doc::as_stored(h.body()),
                crate::doc::as_stored(first.clone()),
                "{name}: undo takes back the join"
            );
            h.primary('z');
            assert_eq!(
                crate::doc::as_stored(h.body()),
                crate::doc::as_stored(case["body"].clone()),
                "{name}: and then the block"
            );
        }
        drop(dir);
    }
}

#[test]
fn a_picture_takes_focus_and_backspace_removes_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Before"}]},
        {"type": "image", "attrs": {"src": "data:image/png;base64,iVBORw0KGgo=", "alt": "a"}},
        {"type": "paragraph", "content": [{"type": "text", "text": "After"}]}
    ]});
    open_body_with_caret(&mut h, &body, 0);
    h.click("ro-1");
    h.key(Key::Backspace, Mods::default());
    let types: Vec<Value> = h.body()["content"].as_array().into_iter().flatten().map(|n| n["type"].clone()).collect();
    assert_eq!(types, ["paragraph", "paragraph"], "the picture went and both paragraphs stayed");
    drop(dir);
}

/// The keyboard audit of one screen: every focusable control has a name, no two share
/// an app key (rune-kit names a text field's own part `input` inside its keyed field),
/// and Tab walks a cycle back to where it started without sticking. Returns the stops.
fn keyboard_audit(h: &mut Harness, screen: &str) -> Vec<String> {
    let els = h.rt.elements();
    let focusable: Vec<_> = els.iter().filter(|e| e.focusable && !e.inert && !e.exiting).collect();
    let unnamed: Vec<_> = focusable
        .iter()
        .filter(|e| [&e.label, &e.text].iter().all(|s| s.as_deref().is_none_or(|s| s.trim().is_empty())))
        .map(|e| e.key.clone().unwrap_or_else(|| e.path.clone()))
        .collect();
    assert!(unnamed.is_empty(), "{screen}: controls without a name: {unnamed:?}");
    let mut keys: Vec<&str> = focusable.iter().filter_map(|e| e.key.as_deref()).filter(|k| *k != "input").collect();
    keys.sort_unstable();
    let shared: Vec<_> = keys.windows(2).filter(|w| w[0] == w[1]).map(|w| w[0]).collect();
    assert!(shared.is_empty(), "{screen}: keys shared by several controls: {shared:?}");
    let mut stops: Vec<String> = Vec::new();
    for _ in 0..focusable.len() + 2 {
        h.key(Key::Tab, Mods::default());
        // A text field's part is keyed `input` in every field, so it goes by its path.
        let now = h.rt.elements().into_iter().find(|e| e.focused).map(|e| match e.key {
            Some(k) if k != "input" => k,
            _ => e.path,
        });
        let now = now.unwrap_or_else(|| panic!("{screen}: Tab left nothing focused after {stops:?}"));
        if stops.first() == Some(&now) && stops.len() > 1 {
            return stops;
        }
        if stops.last() == Some(&now) {
            panic!("{screen}: Tab stuck on {now} after {stops:?}");
        }
        stops.push(now);
    }
    panic!("{screen}: Tab never came back to {:?}: {stops:?}", stops.first());
}

#[test]
fn every_screen_is_named_and_walkable_with_tab() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), true);
    h.browse_all();
    h.until("the seeded library", |a| a.library.docs.len() >= 3);
    let library = keyboard_audit(&mut h, "library");
    for key in ["nav-recent", "nav-trash", "open-settings", "new-doc", "new-doc-tile"] {
        assert!(library.iter().any(|s| s == key), "library: Tab reaches {key}: {library:?}");
    }
    assert!(library.iter().any(|s| s.starts_with("details-")), "every tile's own Details button");

    let id = h.rt.state.library.docs.iter().find(|d| d.title.contains("Tidal")).map(|d| d.id.clone()).expect("demo");
    h.open_doc(&id);
    h.until("the demo document", editable);
    let editor = keyboard_audit(&mut h, "editor");
    for key in ["back-to-library", "fmt-bold", "fmt-table", "toggle-assistant", "menu-file-button"] {
        assert!(editor.iter().any(|s| s == key), "editor: Tab reaches {key}");
    }
    assert!(editor.iter().any(|s| s.starts_with("seg-")), "editor: Tab reaches the text");
    assert!(editor.iter().any(|s| s.starts_with("cell-")), "editor: Tab reaches table cells");
    assert!(editor.iter().any(|s| s.starts_with("ro-")), "editor: Tab reaches the picture and formula blocks");

    h.menu("menu-file", "doc-export");
    let export = keyboard_audit(&mut h, "export dialog");
    assert!(export.iter().all(|s| s.starts_with("export-")), "Tab stays inside the dialog: {export:?}");
    assert!(export.iter().any(|s| s == "export-close"), "the dialog's Close button is a stop: {export:?}");
    h.click("export-close");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::None), "Close closes it");
    h.menu("menu-file", "doc-export");
    h.key(Key::Escape, Mods::default());
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::None), "and so does Escape");

    h.primary(',');
    let settings = keyboard_audit(&mut h, "settings");
    assert!(settings.iter().any(|s| s == "close-settings"), "settings: Tab reaches Close: {settings:?}");
    drop(dir);
}

#[test]
fn provider_presets_create_or_reuse_a_row_and_make_it_active() {
    use quill_core::providers::{Protocol, Vendor};
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    let rows = |h: &Harness| h.rt.state.settings.providers.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>();
    let before = rows(&h).len();

    h.click("preset-groq");
    assert_eq!(
        h.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("provider-flow-title"))
            .and_then(|e| e.text)
            .as_deref(),
        Some("Groq"),
        "the setup is titled with the provider"
    );
    finish_setup(&mut h);
    h.until("the Groq row", |a| a.settings.providers.iter().any(|(p, _)| p.id == "groq" && p.is_active));
    let groq = rows(&h).into_iter().find(|p| p.id == "groq").expect("groq");
    assert_eq!((groq.label.as_str(), groq.vendor, groq.protocol), ("Groq", Vendor::Compatible, Protocol::OpenaiChat));
    assert_eq!(
        (groq.base_url.as_str(), groq.default_model.as_str()),
        ("https://api.groq.com/openai/v1", "openai/gpt-oss-120b")
    );
    h.click("preset-groq");
    finish_setup(&mut h);
    h.until("the second choice to settle", |a| a.settings.providers.len() == before + 1);
    assert_eq!(rows(&h).iter().filter(|p| p.base_url.contains("groq")).count(), 1, "chosen twice, created once");

    h.rt.update(|_, tx| tx.scroll_into_view("preset-custom"));
    h.step(1.0 / 60.0);
    h.click("preset-custom");
    h.click("provider-flow-name");
    h.type_text("My OpenAI");
    h.click("provider-flow-url");
    h.type_text("https://api.openai.com/v1/");
    h.click("provider-flow-next");
    h.click("provider-flow-model");
    h.type_text("gpt-4o");
    finish_setup(&mut h);
    h.until("my OpenAI row", |a| a.settings.providers.iter().any(|(p, _)| p.id == "my-openai"));
    assert!(
        h.rt.state.settings.providers.iter().any(|(p, _)| p.id == "groq" && p.is_active),
        "a server saved without a key does not take over"
    );
    h.click("preset-openai");
    finish_setup(&mut h);
    h.until("my OpenAI to be active", |a| a.settings.providers.iter().any(|(p, _)| p.id == "my-openai" && p.is_active));
    assert!(!rows(&h).iter().any(|p| p.id == "openai"), "the saved row with that endpoint is reused, not copied");

    h.click("preset-puter");
    finish_setup(&mut h);
    h.until("the Puter row", |a| a.settings.providers.iter().any(|(p, _)| p.id == "puter" && p.is_active));
    let puter = rows(&h).into_iter().find(|p| p.id == "puter").expect("puter");
    assert_eq!(puter.models.first().map(String::as_str), Some("gpt-5.4-nano"));
    assert_eq!(puter.models.len(), 7, "Puter has no model list endpoint, so the web's starters come with it");
    drop(dir);
}

#[test]
fn the_active_providers_model_roles_and_endpoint_are_edited_in_settings() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("preset-groq");
    finish_setup(&mut h);
    h.until("Groq to be active", |a| a.settings.providers.iter().any(|(p, _)| p.id == "groq" && p.is_active));
    let groq = |h: &Harness| {
        h.rt.state.settings.providers.iter().find(|(p, _)| p.id == "groq").map(|(p, _)| p.clone()).expect("groq")
    };

    h.click("custom-model");
    h.type_text("llama-3.3-70b-versatile");
    h.key(Key::Enter, Mods::default());
    h.until("the typed model", |a| {
        a.settings.providers.iter().any(|(p, _)| p.default_model == "llama-3.3-70b-versatile")
    });
    assert_eq!(
        h.rt.state.assistant.provider.as_ref().map(|p| p.default_model.as_str()),
        Some("llama-3.3-70b-versatile")
    );
    assert!(h.rt.state.settings.custom_model.text.is_empty(), "the field clears once used");

    h.click("settings-thinking-model-trigger");
    h.click("option1");
    h.until("a thinking model", |a| {
        a.settings.providers.iter().any(|(p, _)| p.thinking_model == "llama-3.3-70b-versatile")
    });
    h.click("settings-thinking-model-trigger");
    h.click("option0");
    h.until("thinking back to the chat model", |a| {
        a.settings.providers.iter().any(|(p, _)| p.id == "groq" && p.thinking_model.is_empty())
    });
    assert!(groq(&h).writing_model.is_empty());

    h.click("endpoint");
    h.primary('a');
    h.type_text("https://api.groq.com/openai/v2");
    h.key(Key::Enter, Mods::default());
    h.until("the new endpoint", |a| {
        a.settings.providers.iter().any(|(p, _)| p.base_url == "https://api.groq.com/openai/v2")
    });
    h.click("endpoint");
    h.primary('a');
    h.key(Key::Backspace, Mods::default());
    h.click("endpoint-save");
    assert_eq!(groq(&h).base_url, "https://api.groq.com/openai/v2", "an empty endpoint is not written");
    drop(dir);
}

#[test]
fn a_focused_button_takes_enter_as_well_as_space() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    for (preset, key) in [("groq", Key::Enter), ("mistral", Key::Text(" ".into()))] {
        let target = format!("preset-{preset}");
        h.rt.update(|_, tx| tx.focus(target.clone(), true));
        h.step(1.0 / 60.0);
        h.key(key, Mods::default());
        assert!(h.rt.state.settings.flow.is_some(), "the key opens the guided setup");
        finish_setup(&mut h);
        h.until("the preset to be set up", |a| a.settings.providers.iter().any(|(p, _)| p.id == preset));
    }
    drop(dir);
}

#[test]
fn enter_activates_tiles_template_cards_list_options_and_tabs() {
    fn enter_on(h: &mut Harness, key: &str) {
        let key = key.to_string();
        h.rt.update(|_, tx| tx.focus(key.clone(), true));
        h.step(1.0 / 60.0);
        assert_eq!(h.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key).as_deref(), Some(key.as_str()));
        h.key(Key::Enter, Mods::default());
    }
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), true);
    h.browse_all();
    h.until("the seeded library", |a| a.library.docs.len() >= 3);
    let id = crate::library::visible(&h.rt.state.library)[0].id.clone();
    enter_on(&mut h, &format!("open-{id}"));
    assert!(
        matches!(&h.rt.state.dialog, crate::dialogs::Dialog::Preview { id: shown, .. } if *shown == id),
        "Enter on a tile previews it"
    );
    enter_on(&mut h, "preview-open");
    h.until("the tile's document to open", |a| a.editor.as_ref().is_some_and(|e| e.id == id));

    enter_on(&mut h, "menu-file-button");
    enter_on(&mut h, "doc-export");
    enter_on(&mut h, "export-md");
    assert!(h.rt.file_dialog().is_some(), "Enter on a format asks where to save");
    h.rt.resolve_file_dialog(None).expect("cancel");
    h.rt.state.dialog = crate::dialogs::Dialog::None;

    h.click("back-to-library");
    let before = h.rt.state.library.docs.len();
    enter_on(&mut h, "new-doc");
    enter_on(&mut h, "template-blank");
    h.until("a new document from the card", |a| a.library.docs.len() == before + 1);

    h.primary(',');
    h.until("settings", |a| a.settings.open);
    enter_on(&mut h, "settings-tab-appearance");
    assert_eq!(h.rt.state.settings.tab, crate::settings::Tab::Appearance);
    drop(dir);
}

#[test]
fn openrouter_sign_in_opens_the_browser_and_a_cancelled_sign_in_can_be_retried() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("preset-openrouter");
    assert!(h.rt.state.settings.flow.is_some(), "OpenRouter opens its guided setup");
    let label = |h: &Harness| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("openrouter-connect")).and_then(|e| e.label)
    };
    assert_eq!(label(&h).as_deref(), Some(t!("assistant.openrouter.connect")));

    h.click("openrouter-connect");
    assert_eq!(h.rt.state.settings.openrouter, crate::settings::SignIn::Waiting);
    let mut opened = Vec::new();
    for _ in 0..200 {
        opened.extend(h.rt.take_url_requests());
        if !opened.is_empty() {
            break;
        }
        let _ = h.woken.recv_timeout(std::time::Duration::from_millis(50));
        h.step(1.0 / 60.0);
    }
    let url = opened.first().cloned().expect("the browser was asked to open the sign-in page");
    assert!(url.starts_with("https://openrouter.ai/auth?"), "{url}");
    assert_eq!(label(&h).as_deref(), Some("Waiting for OpenRouter…"));

    // The reader declines in the browser: OpenRouter sends them back with an error.
    let encoded =
        url.split('&').find_map(|kv| kv.split_once("callback_url=").map(|(_, v)| v.to_string())).expect("callback");
    let callback = encoded.replace("%3A", ":").replace("%2F", "/");
    let (host, path) = callback.strip_prefix("http://").and_then(|r| r.split_once('/')).expect("loopback address");
    assert!(host.starts_with("127.0.0.1:"), "a loopback callback: {callback}");
    let (host, path) = (host.to_string(), format!("/{path}?error=access_denied"));
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(&host).expect("the callback listener");
        // One write, as a browser sends its request: the listener reads a single chunk.
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).expect("send");
        let mut page = String::new();
        let _ = stream.read_to_string(&mut page);
    });
    h.until("the sign-in to end", |a| a.settings.openrouter == crate::settings::SignIn::Failed);
    assert!(h.rt.state.toasts.iter().any(|t| t.text.contains("cancelled")), "the reason is shown");
    assert_eq!(label(&h).as_deref(), Some("Try OpenRouter again"));
    drop(dir);
}

#[test]
fn the_model_account_cards_set_up_puter_test_and_disconnect_openrouter() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-connectors");
    let pill = |h: &Harness, key: &str| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.text)
    };
    let label = |h: &Harness, key: &str| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label)
    };
    assert_eq!(label(&h, "connector-add-openrouter").as_deref(), Some("Connect OpenRouter"));
    assert_eq!(label(&h, "connector-add-puter").as_deref(), Some("Connect Puter"));

    h.click("connector-add-puter");
    assert!(h.rt.state.settings.flow.is_some(), "Set up Puter opens its guided setup");
    finish_setup(&mut h);
    h.until("Puter to be set up", |a| a.settings.providers.iter().any(|(p, _)| p.id == "puter" && p.is_active));
    assert_eq!(h.rt.state.settings.tab, crate::settings::Tab::Assistant, "Set up Puter opens Assistant");
    h.click("settings-tab-connectors");
    assert_eq!(label(&h, "puter-setup").as_deref(), Some("Manage in Assistant"));

    h.click("settings-tab-assistant");
    h.click("preset-openrouter");
    finish_setup(&mut h);
    h.until("an OpenRouter row", |a| a.settings.providers.iter().any(|(p, _)| p.id == "openrouter"));
    h.click("settings-tab-connectors");
    // A stored key, as the page last read it (tests cannot write the system keyring).
    for (p, key) in h.rt.state.settings.providers.iter_mut() {
        if p.id == "openrouter" {
            *key = true;
        }
    }
    h.step(1.0 / 60.0);
    assert_eq!(pill(&h, "connector-openrouter-pill").as_deref(), Some("Connected"));
    h.click("openrouter-test");
    h.until("the test", |a| a.connectors.openrouter_result.is_some());
    assert_eq!(
        h.rt.state.connectors.openrouter_result.clone().map(|r| r.1).as_deref(),
        Some("No key is stored. Connect OpenRouter again."),
        "the test reads the vault, not the page"
    );

    h.click("openrouter-disconnect");
    assert!(h.rt.find("openrouter-confirm").is_some(), "disconnecting asks first");
    h.click("openrouter-keep");
    assert!(h.rt.find("openrouter-confirm").is_none());
    h.click("openrouter-disconnect");
    h.click("openrouter-disconnect-confirm");
    h.until("OpenRouter to read as disconnected", |a| {
        a.settings.providers.iter().any(|(p, key)| p.id == "openrouter" && !key)
    });
    h.step(1.0 / 60.0);
    assert!(h.rt.find("connector-add-openrouter").is_some(), "back to a tile to connect again");
    assert!(h.rt.state.settings.providers.iter().any(|(p, _)| p.id == "openrouter"), "the row stays for a reconnect");
    drop(dir);
}

#[test]
fn pasted_tables_pictures_and_rules_land_as_prosemirror_pastes_them() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("doc/paste_cases.json")).expect("qa/paste-cases.mjs");
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        // The recorded ProseMirror positions as bytes of native's run (lines joined by "\n").
        let caret = match name {
            "table_in_empty_paragraph"
            | "text_then_table"
            | "linked_image"
            | "data_image"
            | "rule"
            | "mixed_start_of_line"
            | "styled_cells" => 6,
            "hard_break_mixed_before" => 2,
            _ => 5,
        };
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &case["body"], caret);
        let html = case["html"].as_str().unwrap_or_default();
        h.rt.paste_content(rune::ClipboardContent::new(crate::ui::strip_html(html)).with_html(html));
        h.step(1.0 / 60.0);
        assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(case["after"].clone()), "{name}");
        if name.contains("mixed") {
            h.primary('z');
            assert_eq!(
                crate::doc::as_stored(h.body()),
                crate::doc::as_stored(case["body"].clone()),
                "{name}: one undo step"
            );
        }
        drop(dir);
    }
}

#[test]
fn onboarding_sets_up_a_hosted_account_with_a_key_or_openrouter() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::first_launch(dir.path());
    h.click("onboarding-start");
    h.until("the looks to load", |a| !a.settings.themes.is_empty());
    h.rt.state.local_tools = Some(Vec::new());
    h.click("onboarding-continue");
    assert!(h.rt.find("onboarding-openrouter-connect").is_some() && h.rt.find("onboarding-puter-use").is_some());
    assert!(h.rt.find("onboarding-continue").is_none(), "nothing to continue with yet");
    let label_of = |h: &Harness, key: &str| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label)
    };
    keyboard_audit(&mut h, "onboarding's Connect your tools");
    h.click("onboarding-key-toggle");
    assert_eq!(h.rt.state.onboarding.key_provider, format!("preset:{}", crate::settings::PRESETS[0].0));
    assert_eq!(label_of(&h, "onboarding-key-toggle").as_deref(), Some("Hide API key"));
    h.click("onboarding-key-toggle");
    assert!(h.rt.find("onboarding-keyform").is_none(), "Hide API key closes the form");

    h.click("onboarding-puter-use");
    assert!(
        h.rt.elements().iter().any(|e| e.text.as_deref() == Some("then paste the token")),
        "the form reads as Puter's token form"
    );
    assert_eq!(h.rt.state.onboarding.key_provider, "preset:puter");
    assert!(h.rt.find("onboarding-keyform").is_some());
    h.click("onboarding-key");
    h.type_text("puter-token");
    h.click("onboarding-key-save");
    h.until("the key to be filed", |a| a.onboarding.key_saved || a.onboarding.key_error.is_some());
    h.until("Puter to be the provider", |a| a.settings.providers.iter().any(|(p, _)| p.id == "puter" && p.is_active));
    let ob = &h.rt.state.onboarding;
    assert!(
        ob.key_saved || ob.key_error.as_deref() == Some("That key was not accepted. Check it and try again."),
        "saved, or refused as the web words it where no keyring answers: {:?}",
        ob.key_error
    );
    assert!(h.rt.find("onboarding-continue").is_some(), "a provider to continue with");

    h.click("onboarding-openrouter-key");
    assert_eq!(h.rt.state.onboarding.key_provider, "preset:openrouter");
    let label =
        h.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("onboarding-openrouter-signin"))
            .and_then(|e| e.label);
    assert_eq!(label.as_deref(), Some(t!("connectors.connect_with_openrouter")));
    drop(dir);
}

#[test]
fn a_pictures_title_is_its_tooltip_and_its_alt_text_its_label() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let src = crate::images::data_url("image/png", include_bytes!("demo-figure.png"));
    let body = serde_json::json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Above"}]},
        {"type": "image", "attrs": {"src": src, "alt": "Brightness", "title": "Figure 1, synthetic"}},
        {"type": "image", "attrs": {"src": src, "alt": "Untitled"}},
        {"type": "paragraph"}
    ]});
    open_body_with_caret(&mut h, &body, 0);
    h.until("the picture to decode", |a| matches!(a.images.get(&src), crate::images::Picture::Shown(..)));
    h.step(1.0 / 60.0);
    let pictures: Vec<_> = h.rt.elements().into_iter().filter(|e| e.role == "img").collect();
    let shown: Vec<_> = pictures.iter().map(|e| (e.label.as_deref(), e.help.as_deref())).collect();
    assert_eq!(shown, [(Some("Brightness"), Some("Figure 1, synthetic")), (Some("Untitled"), None)]);
    drop(dir);
}

#[test]
fn formatting_after_a_hard_break_lands_on_the_selected_line() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let broken = serde_json::json!({"type": "paragraph", "content": [
        {"type": "text", "text": "One"}, {"type": "hardBreak"}, {"type": "text", "text": "Two"}
    ]});
    let body = serde_json::json!({"type": "doc", "content": [broken, {"type": "paragraph", "content": [{"type": "text", "text": "Three"}]}]});
    open_body_with_caret(&mut h, &body, 0);
    let select = |h: &mut Harness| {
        let ed = h.rt.state.editor.as_mut().expect("editor");
        let crate::editor::Body::Editable { pieces, .. } = &mut ed.body else { panic!() };
        let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.first_mut() else { panic!() };
        assert_eq!(edit.text, "One\nTwo\nThree");
        edit.set_selection(8, 13);
        edit.focused = true;
    };
    select(&mut h);
    h.rt.update(|app, tx| crate::editor::toggle_highlight(app, tx, "#fde68a"));
    h.step(1.0 / 60.0);
    select(&mut h);
    h.click("fmt-h2");
    h.step(1.0 / 60.0);
    let doc = h.body();
    assert_eq!(doc["content"][0], broken, "the line with the hard break is untouched: {doc}");
    assert_eq!(doc["content"][1]["type"], "heading", "{doc}");
    assert_eq!(doc["content"][1]["attrs"]["level"], 2, "{doc}");
    assert_eq!(doc["content"][1]["content"][0]["text"], "Three", "{doc}");
    assert_eq!(doc["content"][1]["content"][0]["marks"][0]["type"], "highlight", "{doc}");
    drop(dir);
}

#[test]
fn an_inline_formula_is_a_typeset_pill_kept_whole_and_saved_as_its_node() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let math = serde_json::json!({"type": "inlineMath", "attrs": {"latex": "x^2"}});
    let body = serde_json::json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "So "}, math.clone(), {"type": "text", "text": " grows"}
    ]}]});
    open_body_with_caret(&mut h, &body, 0);
    let pills = |h: &Harness| {
        let ed = h.rt.state.editor.as_ref().expect("editor");
        let crate::editor::Body::Editable { pieces, .. } = &ed.body else { panic!() };
        let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.first() else { panic!() };
        edit.pills().map(|(r, id)| (r, id.to_string())).collect::<Vec<_>>()
    };
    assert_eq!(pills(&h), [(3..6, "math:x^2".to_string())], "the formula's LaTeX is one pill");
    h.until("the formula to be typeset", |a| {
        a.images.formula("x^2", false, 16.0 * crate::math::KATEX_SCALE, &crate::math::hex(a.theme.prose)).is_ok()
    });
    let (_, width, height, depth) =
        h.rt.state
            .images
            .formula("x^2", false, 16.0 * crate::math::KATEX_SCALE, &crate::math::hex(h.rt.state.theme.prose))
            .expect("typeset");
    assert!(width > 0.0 && height > depth && depth >= 0.0, "{width} {height} {depth}");

    {
        let ed = h.rt.state.editor.as_mut().expect("editor");
        let crate::editor::Body::Editable { pieces, .. } = &mut ed.body else { panic!() };
        let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.first_mut() else { panic!() };
        edit.set_caret(6);
        edit.focused = true;
    }
    h.type_text(",");
    let para = h.body()["content"][0].clone();
    assert_eq!(para["content"][1], math, "typing beside it keeps the node: {para}");
    assert_eq!(para["content"][2]["text"], ", grows", "{para}");
    h.key(Key::Backspace, Mods::default());
    h.key(Key::Backspace, Mods::default());
    let para = h.body()["content"][0].clone();
    assert_eq!(
        para["content"],
        serde_json::json!([{"type": "text", "text": "So  grows"}]),
        "one Backspace takes the formula whole: {para}"
    );
    drop(dir);
}

/// What DuckDuckGo's HTML page answers a query with: one result the search keeps.
const SEARCH_PAGE: &str = "<div class=\"result\"><a class=\"result__a\" href=\"https://example.org/tides\">Tides explained</a><a class=\"result__snippet\">How the water moves.</a></div>";

#[test]
fn the_system_panel_reports_what_the_app_depends_on_from_rust() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _guard = PROCESS_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let (answering, asked) = mock_server(&[("/duckduckgo/html/*", "200 OK", "text/html; charset=utf-8", SEARCH_PAGE)]);
    let (nothing, _) = mock_server(&[]);
    // The embedding and OCR models are looked for in empty folders, so neither is found
    // however the machine running the test is set up.
    let (embed_dir, ocr_dir) = (dir.path().join("embed-models"), dir.path().join("ocr-models"));
    for models in [&embed_dir, &ocr_dir] {
        std::fs::create_dir_all(models).expect("an empty model folder");
    }
    // SAFETY: the tests that read these variables hold PROCESS_ENV while they are set.
    unsafe {
        std::env::set_var("QUILL_WEBSEARCH_BASE", &answering);
        std::env::set_var(crate::embed::MODEL_DIR_ENV, &embed_dir);
        std::env::set_var(crate::ocr::MODEL_DIR_ENV, &ocr_dir);
    }
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open);
    h.click("settings-tab-system");
    h.until("the checks to come back", |a| !a.settings.system.checking && a.settings.system.report.is_some());
    let request = asked.recv_timeout(std::time::Duration::from_secs(5)).expect("the test search was sent");
    assert!(request.starts_with("GET /duckduckgo/html/?q=quill+health"), "{request}");
    h.step(1.0 / 60.0);
    let text_of = |h: &Harness, key: &str| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.text.or(e.label))
    };
    assert_eq!(text_of(&h, "system-search").as_deref(), Some("Ready"));
    assert_eq!(text_of(&h, "system-embedding").as_deref(), Some("Unavailable"), "no model in the folder");
    assert_eq!(text_of(&h, "system-ocr").as_deref(), Some("Unavailable"), "no model in the folder");
    assert_eq!(text_of(&h, "system-ledger").as_deref(), Some("Local only"));
    assert_eq!(text_of(&h, "system-machine").as_deref(), Some("Reported"));
    assert!(h.rt.find("system-service").is_none() && h.rt.find("system-restart").is_none(), "no pipeline service");
    let texts: Vec<String> = h.rt.elements().into_iter().filter_map(|e| e.text).collect();
    let data = dir.path().display().to_string();
    let machine = format!("{} · app {}", std::env::consts::OS, env!("CARGO_PKG_VERSION"));
    let ledger = dir.path().join("quill.db").display().to_string();
    for line in ["1 result for the test query", machine.as_str(), data.as_str(), ledger.as_str()] {
        assert!(texts.iter().any(|t| t == line), "{line} in {texts:?}");
    }
    assert!(
        texts.iter().any(|t| t.contains("embed-models") || t.contains(crate::embed::MODEL_DIR_ENV)),
        "the reason the embedding model is unavailable is shown: {texts:?}"
    );
    keyboard_audit(&mut h, "Settings, System");

    // Check again against a search that answers nothing.
    // SAFETY: still under the PROCESS_ENV guard.
    unsafe { std::env::set_var("QUILL_WEBSEARCH_BASE", &nothing) };
    h.click("system-check");
    h.until("the second check to come back", |a| !a.settings.system.checking);
    h.step(1.0 / 60.0);
    assert_eq!(text_of(&h, "system-search").as_deref(), Some("Unavailable"));
    let texts: Vec<String> = h.rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "No provider returned a result for the test query."), "{texts:?}");
    // SAFETY: still under the PROCESS_ENV guard.
    unsafe {
        std::env::remove_var("QUILL_WEBSEARCH_BASE");
        std::env::remove_var(crate::embed::MODEL_DIR_ENV);
        std::env::remove_var(crate::ocr::MODEL_DIR_ENV);
    }
    drop(dir);
}

/// Adds one call's tokens to today's row, the way a provider call does.
fn record_usage(h: &mut Harness, model: &'static str, counts: quill_core::usage::Counts) {
    h.rt.state.run(move |ctx| {
        let day: String = ctx.block(sqlx::query_scalar("SELECT date('now')").fetch_one(&ctx.pool)).expect("the date");
        ctx.block(quill_core::usage::record_on(&ctx.pool, &day, model, counts)).expect("recorded");
        Box::new(|_: &mut App| {})
    });
}

#[test]
fn the_usage_panel_shows_what_the_app_recorded() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open);
    h.click("settings-tab-usage");
    h.until("the report", |a| a.settings.usage.is_some());
    assert!(h.rt.find("usage-empty").is_some(), "no calls yet");
    assert_eq!(h.rt.state.settings.usage.as_ref().map(|u| u["history"].as_array().map(Vec::len)), Some(Some(14)));

    use quill_core::usage::Counts;
    record_usage(&mut h, "gpt-4o", Counts { prompt: 1000, completion: 200, total: 1200, estimated: false });
    record_usage(&mut h, "local-llama", Counts { prompt: 90, completion: 10, total: 100, estimated: true });
    h.click("usage-refresh");
    h.until("the new report", |a| a.settings.usage.as_ref().is_some_and(|u| u["totals"]["total"] == 1300));
    h.step(1.0 / 60.0);
    assert!(h.rt.find("usage-empty").is_none() && h.rt.find("usage-list").is_some());
    let texts: Vec<String> = h.rt.elements().into_iter().filter_map(|e| e.text).collect();
    for line in ["1,300", "1,090 / 210", "gpt-4o", "local-llama", "1*", "$0.0045"] {
        assert!(texts.iter().any(|t| t == line), "{line} in {texts:?}");
    }
    h.click("usage-14-days");
    h.step(1.0 / 60.0);
    assert!(h.rt.find("usage-chart").is_some());
    keyboard_audit(&mut h, "Settings, Usage");
    drop(dir);
}

#[test]
fn the_writing_profile_is_built_from_the_library_shown_and_forgotten() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (_services, requests) = fake_services(dir.path(), &[]);
    let mut h = Harness::new(dir.path(), true);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-writing");
    assert!(h.rt.find("profile-empty").is_some(), "no profile yet");
    h.click("profile-refresh");
    h.until("the profile to be stored", |a| {
        a.settings.settings.as_ref().is_some_and(|s| !s.writing_profile.is_empty())
    });
    assert!(requests.try_recv().is_err(), "built here, with no service asked");
    let texts: Vec<String> =
        h.rt.state.library.docs.iter().map(|d| d.content.clone()).filter(|t| !t.trim().is_empty()).collect();
    assert!(!texts.is_empty());
    let expected = quill_core::style::profile_response(&texts).expect("a profile");
    assert_eq!(h.rt.state.writing.writing_profile, expected["prompt"].as_str().unwrap(), "turns carry the new profile");
    h.step(1.0 / 60.0);
    let shown: Vec<String> = h.rt.elements().into_iter().filter_map(|e| e.text).collect();
    let words = crate::usage::grouped(expected["profile"]["words"].as_f64().unwrap_or_default());
    let score = expected["profile"]["natural_voice_score"].to_string();
    for (value, label) in [(words.as_str(), "words"), (score.as_str(), "voice score")] {
        assert!(shown.iter().any(|t| t == value) && shown.iter().any(|t| t == label), "{value} {label} in {shown:?}");
    }
    h.click("profile-forget");
    h.until("the profile to be forgotten", |a| {
        a.settings.settings.as_ref().is_some_and(|s| s.writing_profile.is_empty())
    });
    h.step(1.0 / 60.0);
    assert!(h.rt.find("profile-empty").is_some());
    drop(dir);
}

#[test]
fn the_provider_page_lists_local_tools_and_shows_the_session_key_masked() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let tool = |id: &str, exec: &str, models: &[&str]| quill_core::cli_tools::DetectedTool {
        id: id.into(),
        label: id.to_uppercase(),
        command: id.into(),
        version: "1.0".into(),
        base_url: String::new(),
        exec: exec.into(),
        models: models.iter().map(|m| m.to_string()).collect(),
    };
    h.rt.state.local_tools =
        Some(vec![tool("opencode", "opencode run --format json", &["opencode/big"]), tool("notes", "", &[])]);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.step(1.0 / 60.0);
    let text_of = |h: &Harness, key: &str| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.text.or(e.label))
    };
    let press = |h: &mut Harness, key: &str| {
        let target = key.to_string();
        h.rt.update(|_, tx| tx.focus(target.clone(), true));
        h.step(1.0 / 60.0);
        h.key(Key::Enter, Mods::default());
        h.step(1.0 / 60.0);
    };
    let shown = |h: &Harness| h.rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>();
    assert!(shown(&h).iter().any(|t| t == "Local models need no key"));
    assert_eq!(text_of(&h, "local-tools-found").as_deref(), Some("2 found"));
    assert_eq!(text_of(&h, "local-tool-notes").as_deref(), Some("Not routable"), "a CLI with nothing to route to");
    assert!(shown(&h).iter().any(|t| t == "1 model · v1.0 · opencode"), "{:?}", shown(&h));
    assert_eq!(text_of(&h, "local-tool-opencode").as_deref(), Some("Use"));
    press(&mut h, "local-tool-opencode");
    h.until("the tool to be the provider", |a| {
        a.settings.providers.iter().any(|(p, _)| p.id == "opencode" && p.is_active)
    });
    h.step(1.0 / 60.0);
    assert_eq!(text_of(&h, "local-tool-opencode").as_deref(), Some("Refresh models"));
    assert_eq!(text_of(&h, "provider-auth").as_deref(), Some("Login required"), "a CLI's own login is its credential");
    assert!(!shown(&h).iter().any(|t| t == t!("assistant.note.vault")), "no key card for a CLI");

    press(&mut h, "preset-groq");
    finish_setup(&mut h);
    h.until("Groq to be active", |a| a.settings.providers.iter().any(|(p, _)| p.id == "groq" && p.is_active));
    h.step(1.0 / 60.0);
    assert!(shown(&h).iter().any(|t| t == t!("assistant.note.vault")));
    let mask = "sk-".to_string() + &"\u{2022}".repeat(12);
    assert_eq!(text_of(&h, "stored-key"), Some(mask), "nothing saved this session");
    assert!(h.rt.find("stored-key-copy").is_none());
    h.rt.state.settings.session_key = Some("sk-synthetic-123".into());
    h.step(1.0 / 60.0);
    assert_eq!(text_of(&h, "stored-key"), Some("\u{2022}".repeat(12)));
    press(&mut h, "stored-key-show");
    assert_eq!(text_of(&h, "stored-key").as_deref(), Some("sk-synthetic-123"));
    press(&mut h, "stored-key-show");
    assert_eq!(text_of(&h, "stored-key"), Some("\u{2022}".repeat(12)));
    let board = rune::clipboard::memory();
    h.rt.use_clipboard(&board);
    press(&mut h, "stored-key-copy");
    h.step(1.0 / 60.0);
    assert_eq!(board.text().as_deref().map(|s| s.as_str()), Some("sk-synthetic-123"));
    keyboard_audit(&mut h, "Settings, Assistant");
    drop(dir);
}

#[test]
fn a_theme_is_made_refused_while_unreadable_saved_chosen_and_deleted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-appearance");
    h.click("theme-make");
    let draft =
        |h: &Harness| h.rt.state.settings.theme_editor.draft.as_ref().map(|d| (d.name.text.clone(), d.tokens.clone()));
    let (name, tokens) = draft(&h).expect("an editor");
    assert_eq!(name, "Dark copy", "Dark is copied, never edited in place");
    assert_eq!(tokens["--text-3"], "#9ca3af");
    assert!(h.rt.find("theme-base-night").is_some(), "the first step picks where to start");
    h.click("theme-flow-next");
    let shown = |h: &Harness| h.rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>();
    assert!(shown(&h).iter().any(|t| t == t!("theme.contrast.ok")));

    h.click("knob-0");
    assert!(h.rt.find("knob-picker-0").is_some(), "the swatch opens a colour picker");
    h.click("knob-0");

    h.click("knob-hex-5");
    h.primary('a');
    h.type_text("#444444");
    assert_eq!(draft(&h).expect("draft").1["--text-3"], "#444444");
    let lines = shown(&h);
    assert!(lines.iter().any(|t| t == "Not readable yet"), "{lines:?}");
    assert!(lines.iter().any(|t| t == "--text-3 on --main is 1.79:1, needs 4.5:1"), "the web's sentence: {lines:?}");
    h.click("theme-flow-next");
    h.step(1.0 / 60.0);
    assert!(
        h.rt.state.settings.theme_editor.draft.as_ref().is_some_and(|d| d.step == 1),
        "an unreadable theme cannot go on to be named and saved"
    );

    h.click("knob-hex-5");
    h.primary('a');
    h.type_text("#bfbfbf");
    h.click("theme-flow-next");
    h.click("theme-name");
    h.primary('a');
    h.type_text("Quiet ink");
    h.click("theme-flow-next");
    h.until("the theme to be saved and chosen", |a| {
        a.settings.settings.as_ref().is_some_and(|s| s.theme == "quiet-ink") && a.settings.theme_editor.draft.is_none()
    });
    let saved = h.rt.state.settings.themes.iter().find(|t| t.theme_id == "quiet-ink").expect("saved");
    assert_eq!(saved.tokens["--text-3"], "#bfbfbf");
    assert_eq!(h.rt.state.theme.text3, crate::theme::css("#bfbfbf").expect("colour"), "applied at once");
    h.step(1.0 / 60.0);
    assert!(shown(&h).iter().any(|t| *t == t!("theme.yours", name = "Quiet ink")));
    h.click("theme-delete");
    h.until("the theme to be deleted", |a| a.settings.themes.iter().all(|t| t.theme_id != "quiet-ink"));
    h.until("Dark to come back", |a| a.settings.settings.as_ref().is_some_and(|s| s.theme == "night"));
    keyboard_audit(&mut h, "Settings, Appearance");
    drop(dir);
}

#[test]
fn density_is_saved_from_settings_and_the_toolbar_only_changes_this_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    h.browse_all();
    let width = |h: &Harness| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("new-doc-tile")).expect("the new tile").target[2]
    };
    let comfortable = width(&h);

    h.click("density-compact");
    h.step(1.0 / 60.0);
    assert!(width(&h) < comfortable, "the toolbar's Compact narrows the tiles");
    h.click("density-comfortable");
    h.step(1.0 / 60.0);
    assert_eq!(width(&h), comfortable);

    h.click("open-settings");
    h.until("settings to load", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-appearance");
    assert_eq!(
        h.rt.state.settings.settings.as_ref().map(|s| s.density.as_str()),
        Some("comfortable"),
        "the toggle saved nothing"
    );
    h.click("density-compact-card");
    h.until("the density to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.density == "compact"));
    assert!(h.rt.state.library.compact, "applied at once");
    keyboard_audit(&mut h, "Settings, Appearance with density");
    drop(h);

    let mut again = Harness::new(&path, false);

    again.browse_all();
    assert!(again.rt.state.library.compact, "the saved density is applied at launch");
    again.step(1.0 / 60.0);
    assert!(width(&again) < comfortable);
    drop(dir);
}

#[test]
fn a_paper_texture_is_chosen_drawn_behind_the_page_and_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    h.until("the bundled textures to be drawn", |a| a.backgrounds.tiles.len() == crate::backgrounds::bundled().len());
    let shown = |h: &Harness, key: &str| h.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key));
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    assert!(!shown(&h, "page-texture"), "no texture until one is chosen");

    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-appearance");
    h.click("texture-linen");
    h.until("the texture to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.editor_texture == "linen"));
    assert!(shown(&h, "page-texture"), "drawn behind the page at once");
    assert!(!shown(&h, "texture-wash"), "a bundled texture has nothing to tune");

    let picture = path.join("speckle.svg");
    std::fs::write(&picture, r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12" fill="#808080"/></svg>"##)
        .expect("picture");
    crate::backgrounds::use_file(&mut h.rt.state, crate::backgrounds::Pick::Texture, picture);
    h.until("the picked image to be saved", |a| {
        a.settings.settings.as_ref().is_some_and(|s| {
            s.editor_texture.is_empty() && s.editor_texture_data.starts_with("data:image/svg+xml;base64,")
        })
    });
    h.step(1.0 / 60.0);
    assert!(
        shown(&h, "texture-wash") && shown(&h, "texture-remove"),
        "your own image gets the strength slider and Remove"
    );
    assert!(
        h.rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("texture-custom") && e.label.as_deref() == Some("Your image"))
    );

    crate::backgrounds::use_file(&mut h.rt.state, crate::backgrounds::Pick::Texture, path.join("notes.txt"));
    h.until("the refusal", |a| a.backgrounds.busy.is_none() && !a.backgrounds.error.is_empty());
    assert!(h.rt.state.backgrounds.error.contains("notes.txt"), "{}", h.rt.state.backgrounds.error);
    assert!(h.rt.state.writing.texture_data.starts_with("data:image/"), "a refused file leaves the texture alone");

    h.click("texture-remove");
    h.until("the image to be removed", |a| {
        a.settings.settings.as_ref().is_some_and(|s| s.editor_texture_data.is_empty())
    });
    h.step(1.0 / 60.0);
    assert!(!shown(&h, "page-texture"));
    h.click("texture-grain");
    h.until("grain to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.editor_texture == "grain"));
    keyboard_audit(&mut h, "Settings, Appearance with textures");
    drop(h);

    let again = Harness::new(&path, false);
    assert_eq!(again.rt.state.writing.texture, "grain", "the texture is kept for the next launch");
    drop(dir);
}

#[test]
fn a_wallpaper_opens_the_panels_and_its_legibility_controls_are_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    let shown = |h: &Harness, key: &str| h.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key));
    let panel_alpha = |h: &Harness| {
        h.rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("library-main"))
            .expect("library")
            .fill
            .a
    };
    assert!((panel_alpha(&h) - 1.0).abs() < 1e-3, "opaque without a wallpaper");

    h.click("open-settings");
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-appearance");
    assert!(!shown(&h, "legibility"), "no sliders before there is a wallpaper");
    let picture = path.join("dunes.svg");
    std::fs::write(&picture, r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="40"><rect width="64" height="40" fill="#c9a56b"/></svg>"##)
        .expect("picture");
    crate::backgrounds::use_file(&mut h.rt.state, crate::backgrounds::Pick::Wallpaper, picture);
    h.until("the wallpaper to be saved", |a| {
        a.settings.settings.as_ref().is_some_and(|s| s.wallpaper.starts_with("data:image/svg+xml;base64,"))
    });
    assert_eq!(
        h.rt.state.settings.settings.as_ref().map(|s| s.surface_alpha),
        Some(82),
        "untouched panels open to 82%"
    );
    h.step(1.0 / 60.0);
    assert!(shown(&h, "wallpaper") && shown(&h, "legibility") && shown(&h, "wallpaper-remove"));
    assert!((panel_alpha(&h) - 0.82).abs() < 1e-3, "the library panel lets the wallpaper through");
    assert!(!shown(&h, "wallpaper-scrim"), "Dim waits under Fine-tuning");
    h.click("fine-tuning");
    assert!(shown(&h, "wallpaper-scrim"));

    h.click("surface-alpha");
    h.key(Key::End, Mods::default());
    h.until("full opacity to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.surface_alpha == 100));
    h.step(1.0 / 60.0);
    assert!(!shown(&h, "wallpaper"), "at 100% the wallpaper is not drawn at all");
    h.key(Key::Home, Mods::default());
    h.until("the floor to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.surface_alpha == 60));
    keyboard_audit(&mut h, "Settings, Appearance with a wallpaper");
    drop(h);

    let mut again = Harness::new(&path, false);
    again.step(1.0 / 60.0);
    assert!(shown(&again, "wallpaper"), "the wallpaper is kept for the next launch");
    assert!((panel_alpha(&again) - 0.6).abs() < 1e-3);
    again.click("open-settings");
    again.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    again.click("settings-tab-appearance");
    again.click("wallpaper-remove");
    again
        .until("the wallpaper to be removed", |a| a.settings.settings.as_ref().is_some_and(|s| s.wallpaper.is_empty()));
    again.step(1.0 / 60.0);
    assert!(!shown(&again, "wallpaper") && !shown(&again, "legibility"));
    drop(dir);
}

#[test]
fn a_bright_wallpaper_is_reported_unreadable_until_it_is_dimmed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    let shown = |h: &Harness, key: &str| h.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key));
    let text_of = |h: &Harness, key: &str| {
        h.rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_default()
    };
    h.click("open-settings");
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.click("settings-tab-appearance");
    let picture = path.join("snow.svg");
    std::fs::write(&picture, r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#ffffff"/></svg>"##)
        .expect("picture");
    crate::backgrounds::use_file(&mut h.rt.state, crate::backgrounds::Pick::Wallpaper, picture);
    h.until("the wallpaper to be sampled", |a| !a.backgrounds.sampled.is_empty() && a.backgrounds.sampling.is_empty());
    assert_eq!(
        h.rt.state.backgrounds.sampled.values().next().cloned().flatten(),
        Some(vec![[255.0; 3]]),
        "a white image has one end"
    );
    h.click("surface-alpha");
    h.key(Key::Home, Mods::default());
    h.until("the floor to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.surface_alpha == 60));
    h.step(1.0 / 60.0);
    assert!(shown(&h, "readability-bad"), "white behind 60% panels is not readable");
    assert!(text_of(&h, "readability-bad").ends_with("cannot be read over your image."));
    assert!(
        text_of(&h, "readability-0").contains("over the light of your image"),
        "the failure names the end of the image: {}",
        text_of(&h, "readability-0")
    );

    h.click("fine-tuning");
    h.click("wallpaper-scrim");
    h.key(Key::End, Mods::default());
    h.until("the full dim to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.scrim == 80));
    h.step(1.0 / 60.0);
    assert!(shown(&h, "readability-ok") && !shown(&h, "readability-bad"), "dimmed, it clears");
    drop(h);

    let mut again = Harness::new(&path, false);
    again.until("the saved wallpaper to be sampled at launch", |a| {
        a.backgrounds.sampling.is_empty() && !a.backgrounds.sampled.is_empty()
    });
    drop(dir);
}

#[test]
fn document_settings_keep_the_file_name_with_the_name_until_it_is_typed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-essay");
    h.until("the essay to open", editable);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    assert_eq!(h.rt.state.document(&id).map(|d| d.filename.clone()), Some("untitled-essay.md".into()));
    let filename = |h: &Harness| match &h.rt.state.dialog {
        crate::dialogs::Dialog::Details { filename, .. } => filename.text.clone(),
        _ => String::new(),
    };

    h.menu("menu-file", "doc-details");
    keyboard_audit(&mut h, "Document settings");
    h.click("details-title");
    h.primary('a');
    h.type_text("Tides & Light");
    h.step(1.0 / 60.0);
    assert_eq!(filename(&h), "tides-light.md", "the file name follows the name");
    h.click("kind-Chapter");
    h.click("details-new-label");
    h.type_text("Coast");
    h.key(Key::Enter, Mods::default());
    h.click("details-save");
    h.until("the details to save", |a| a.document(&id).is_some_and(|d| d.title == "Tides & Light"));
    let saved = h.rt.state.document(&id).cloned().expect("row");
    assert_eq!((saved.filename.as_str(), saved.kind.as_str()), ("tides-light.md", "Chapter"));
    assert!(saved.collections.contains(&"Coast".to_string()), "{:?}", saved.collections);

    h.menu("menu-file", "doc-details");
    h.click("details-filename");
    h.primary('a');
    h.type_text("field-notes.md");
    h.step(1.0 / 60.0);
    h.click("details-title");
    h.primary('a');
    h.type_text("Renamed again");
    h.step(1.0 / 60.0);
    assert_eq!(filename(&h), "field-notes.md", "a typed file name stays put");
    h.primary('a');
    h.key(Key::Backspace, Mods::default());
    for label in saved.collections.clone() {
        h.click(&format!("label-{label}"));
    }
    h.click("details-save");
    h.until("the defaults to save", |a| a.document(&id).is_some_and(|d| d.title == "Untitled document"));
    let saved = h.rt.state.document(&id).cloned().expect("row");
    assert_eq!(saved.filename, "field-notes.md");
    assert_eq!(saved.collections, vec!["Notes".to_string()], "no label left means Notes");
    drop(dir);
}

#[test]
fn a_font_chosen_with_nothing_selected_goes_to_what_is_typed_next() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("seg-0");
    h.key(Key::End, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.key(Key::Enter, Mods::default());
    let before = h.body();

    h.click("fmt-font-family-trigger");
    h.click("option3");
    h.click("fmt-font-size-trigger");
    h.click("option5");
    assert_eq!(h.body(), before, "an empty selection changes nothing in the document");
    h.step(1.0 / 60.0);
    assert!(
        h.rt.elements().iter().any(|e| !e.exiting && e.text.as_deref() == Some("Calibri")),
        "the toolbar shows the stored font"
    );

    h.click("seg-0");
    h.key(Key::End, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.type_text("Hello");
    let body = h.body();
    let last = body["content"].as_array().and_then(|c| c.last()).cloned().expect("a paragraph");
    assert_eq!(last["content"][0]["text"], "Hello");
    assert_eq!(
        last["content"][0]["marks"],
        json!([{"type": "textStyle", "attrs": {"fontFamily": "Calibri", "fontSize": "14pt"}}]),
        "both choices, as TipTap's stored mark"
    );

    h.key(Key::Home, Mods::default());
    h.click("fmt-font-family-trigger");
    h.click("option12");
    h.click("seg-0");
    h.key(Key::End, Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    h.type_text("!");
    let body = h.body();
    let last = body["content"].as_array().and_then(|c| c.last()).cloned().expect("a paragraph");
    assert_eq!(last["content"][0]["text"], "Hello!", "{last}");
    assert!(
        !body.to_string().contains("Anton") && !body.to_string().contains("Impact"),
        "typed elsewhere, the stored font lapses: {last}"
    );
    drop(dir);
}

#[test]
fn a_font_chosen_in_an_empty_cell_selection_goes_to_the_next_typing_there() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let cell =
        json!({"type": "tableCell", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "A"}]}]});
    let doc = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Above"}]},
        {"type": "table", "content": [{"type": "tableRow", "content": [cell]}]}
    ]});
    open_body_with_caret(&mut h, &doc, 0);
    let i = match &h.rt.state.editor.as_ref().expect("editor").body {
        crate::editor::Body::Editable { pieces, .. } => {
            pieces.iter().position(|p| matches!(p, crate::editor::PieceView::Table { .. })).expect("an editable table")
        }
        _ => panic!("editable"),
    };
    let key = format!("cell-{i}-0-0");
    h.click(&key);
    h.key(Key::End, Mods::default());
    let before = h.body();
    h.click("fmt-font-family-trigger");
    h.click("option3");
    assert_eq!(h.body(), before, "nothing selected, nothing changed yet");

    h.click(&key);
    h.key(Key::End, Mods::default());
    h.type_text("B");
    let runs = h.body()["content"][1]["content"][0]["content"][0]["content"][0]["content"].clone();
    assert_eq!(runs[0], json!({"type": "text", "text": "A"}), "{runs}");
    assert_eq!(
        runs[1],
        json!({"type": "text", "text": "B", "marks": [{"type": "textStyle", "attrs": {"fontFamily": "Calibri"}}]}),
        "{runs}"
    );
    drop(dir);
}

#[test]
fn a_running_turn_draws_its_clock_and_orb_at_the_frame_time() {
    let dir = tempfile::tempdir().expect("temp dir");
    // The planner's call is held, so the turn stays in the middle of its work.
    let _pipeline = fake_pipeline(dir.path(), &[], true, |_, _| None);
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.state.assistant.composer = rune::TextEdit::new("Find sources on tides");
    h.click("assistant-send");
    let text_of = |h: &Harness, key: &str| {
        h.rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_default()
    };
    h.until("the stage to arrive", |a| {
        crate::assistant::messages(&a.assistant)
            .last()
            .is_some_and(|m| m.steps.iter().any(|s| s.step == "Searching the web"))
    });
    h.step(1.0 / 60.0);
    let before = text_of(&h, "assistant-timer");
    let dots = |h: &Harness| {
        let elements = h.rt.elements();
        let Some(orb) = elements.iter().find(|e| e.key.as_deref() == Some("assistant-orb")) else { return 0 };
        let path = format!("{}/", orb.path);
        elements.iter().filter(|e| e.path.starts_with(&path)).count()
    };
    assert!(dots(&h) > 100, "the searching globe is drawn as the package's dots: {}", dots(&h));
    assert!(h.rt.find("assistant-stop").is_some(), "Send morphs to Stop while the turn runs");
    assert!(h.rt.find("assistant-send").is_none());
    assert!(h.rt.find("assistant-pause").is_none(), "Pause is gone from the thought line");
    for _ in 0..90 {
        h.step(1.0 / 30.0);
    }
    let after = text_of(&h, "assistant-timer");
    assert_ne!(before, after, "the clock follows the frame time with no event arriving");
    assert!(
        crate::assistant::messages(&h.rt.state.assistant)
            .last()
            .is_some_and(|m| m.live == crate::assistant::Live::Running)
    );
    release_held_stream();
    drop(dir);
}

/// The run and byte `chars` characters into the first textblock of the node `path`
/// leads to: the run holding the shortest leading part of the path as its parent and
/// one of its nodes, so a top-level node is found in its run and a quote's own child in
/// the run inside that quote.
fn run_point(app: &App, path: &[u32], chars: usize) -> (usize, usize) {
    let Some(Body::Editable { pieces, .. }) = app.editor.as_ref().map(|e| &e.body) else { panic!("editable") };
    (0..path.len())
        .find_map(|k| {
            pieces.iter().enumerate().find_map(|(i, p)| match p {
                crate::editor::PieceView::Flow { seg, edit, .. } if seg.parent == path[..k] => {
                    seg.first_line_of(path[k]).map(|line| {
                        let start = crate::doc::flow::line_spans(&seg.lines)[line].start;
                        (i, edit.text[start..].char_indices().nth(chars).map_or(edit.text.len(), |(b, _)| start + b))
                    })
                }
                _ => None,
            })
        })
        .unwrap_or_else(|| panic!("no run holds the node at {path:?}"))
}

/// A case's end: `[node, chars, depth]` at the top level, or `[{path, offset}]` inside a quote.
fn case_point(app: &App, end: &Value) -> (usize, usize) {
    let number = |v: &Value| v.as_u64().unwrap_or_default();
    match &end[0] {
        Value::Object(inner) => {
            let path: Vec<u32> = inner["path"].as_array().into_iter().flatten().map(|v| number(v) as u32).collect();
            run_point(app, &path, number(&inner["offset"]) as usize)
        }
        node => run_point(app, &[number(node) as u32], number(&end[1]) as usize),
    }
}

/// Puts the caret where the case's selection starts and extends it with Shift+Right,
/// across the blocks between, to where it ends; select-all is Ctrl/Cmd+A.
fn select_case(h: &mut Harness, case: &Value) {
    if case["all"] == true {
        h.click("seg-0");
        h.primary('a');
        return;
    }
    // A list item's paragraph sits at the start of its node's only line.
    let start = case_point(&h.rt.state, &case["from"]);
    let end = case_point(&h.rt.state, &case["to"]);
    {
        let ed = h.rt.state.editor.as_mut().expect("editor");
        let Body::Editable { pieces, .. } = &mut ed.body else { panic!() };
        for (i, piece) in pieces.iter_mut().enumerate() {
            if let crate::editor::PieceView::Flow { edit, .. } = piece {
                edit.focused = i == start.0;
                if i == start.0 {
                    edit.set_caret(start.1);
                }
            }
        }
    }
    let shift = Mods { shift: true, ..Mods::default() };
    for _ in 0..400 {
        let head = h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).map(|s| s.head);
        if head == Some(end) {
            return;
        }
        h.key(Key::Right, shift);
    }
    panic!("{}: Shift+Right never reached {end:?}", case["name"]);
}

#[test]
fn a_selection_across_blocks_copies_deletes_and_types_as_tiptap_does() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("doc/cross_select_cases.json")).expect("qa/cross-select-cases.mjs");
    let stored = |v: &Value| crate::doc::as_stored(v.clone());
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &case["body"], 0);
        let original = h.body();
        assert_eq!(stored(&original), stored(&case["body"]), "{name}: opened as the web holds it");

        select_case(&mut h, case);
        let (slice, html, text) =
            crate::editor::selection_copied(&h.rt.state).unwrap_or_else(|| panic!("{name}: a selection"));
        assert_eq!(
            stored(&json!({"type": "doc", "content": slice})),
            stored(&json!({"type": "doc", "content": case["copied"]["slice"]})),
            "{name}: the slice"
        );
        assert_eq!(text, case["copied"]["text"].as_str().unwrap_or_default(), "{name}: the text");
        assert!(html.contains("<p") || html.contains("<h"), "{name}: HTML for rich pastes: {html}");
        let between = h.rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("selected-")));
        assert_eq!(
            between,
            !case["copied"]["slice"].as_array().is_some_and(|s| s
                .iter()
                .all(|n| matches!(n["type"].as_str(), Some("paragraph" | "heading" | "bulletList")))),
            "{name}: the blocks inside are drawn selected"
        );

        h.key(Key::Backspace, Mods::default());
        assert_eq!(stored(&h.body()), stored(&case["deleted"]), "{name}: Backspace");
        let mut path: Vec<u32> = case["caret"]["path"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| v.as_u64().unwrap_or_default() as u32)
            .collect();
        if path.is_empty() {
            path.push(case["caret"]["node"].as_u64().unwrap_or_default() as u32);
        }
        let caret = run_point(&h.rt.state, &path, case["caret"]["offset"].as_u64().unwrap_or_default() as usize);
        let Some(Body::Editable { pieces, .. }) = h.rt.state.editor.as_ref().map(|e| &e.body) else { panic!() };
        let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.get(caret.0) else { panic!("{name}: a run") };
        assert!(edit.focused && edit.range() == (caret.1, caret.1), "{name}: the caret where TipTap leaves it");
        h.primary('z');
        assert_eq!(stored(&h.body()), stored(&original), "{name}: one undo takes it back");

        select_case(&mut h, case);
        h.type_text("X");
        assert_eq!(stored(&h.body()), stored(&case["typed"]), "{name}: typing over it");
        h.primary('z');
        assert_eq!(stored(&h.body()), stored(&original), "{name}: typing over it is one undo step");

        h.click("mode-suggesting");
        select_case(&mut h, case);
        h.type_text("X");
        // The web leaves text typed over select-all unmarked: its mark lands on the
        // position before the text. Native marks it, as the web's suggestion mode means to.
        let suggested = if case["all"] == true {
            json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "X", "marks": [{"type": "suggestion"}]}]}]})
        } else {
            case["suggested"].clone()
        };
        assert_eq!(stored(&h.body()), stored(&suggested), "{name}: typing over it while Suggesting");
        drop(dir);
    }
}

#[test]
fn a_cross_block_selection_ends_with_a_click_or_an_arrow() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Before"}]},
        {"type": "horizontalRule"},
        {"type": "paragraph", "content": [{"type": "text", "text": "After"}]},
    ]});
    open_body_with_caret(&mut h, &body, 6);
    let shift = Mods { shift: true, ..Mods::default() };
    h.key(Key::Right, shift);
    h.key(Key::Right, shift);
    let sel = h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).expect("a selection across the rule");
    assert_eq!((sel.anchor, sel.head), ((0, 6), (2, 1)));
    assert!(h.rt.find("selected-1").is_some(), "the rule is drawn selected");
    h.key(Key::Left, shift);
    h.key(Key::Left, shift);
    assert!(
        h.rt.state.editor.as_ref().is_some_and(|e| e.doc_selection.is_none()),
        "back in its first run, the run's own selection"
    );
    h.key(Key::Right, shift);
    h.key(Key::Right, Mods::default());
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.doc_selection.is_none()), "an arrow collapses it");
    assert!(h.rt.find("selected-1").is_none());
    h.primary('a');
    assert!(h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).is_some_and(|s| s.all));
    h.click("seg-2");
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.doc_selection.is_none()), "a click ends select-all");
    assert_eq!(h.body()["content"].as_array().map(Vec::len), Some(3), "and nothing was changed");
    drop(dir);
}

#[test]
fn shift_click_in_another_run_selects_across_the_blocks_between() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Before text"}]},
        {"type": "horizontalRule"},
        {"type": "paragraph", "content": [{"type": "text", "text": "After text"}]},
    ]});
    open_body_with_caret(&mut h, &body, 0);
    h.click("seg-0");
    h.key(Key::Home, Mods::default());
    h.key(Key::Right, Mods::default());
    h.key(Key::Right, Mods::default());
    h.key(Key::Right, Mods::default());
    let shift = Mods { shift: true, ..Mods::default() };
    let rect = h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("seg-2")).expect("the second run").rect;
    let (x, y) = (rect[0] + 30.0, rect[1] + rect[3] / 2.0);
    h.rt.physical_input(rune::PhysicalInput::Modifiers(shift));
    h.rt.pointer_down(x, y);
    h.rt.pointer_up(x, y);
    h.step(1.0 / 60.0);
    h.rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
    let sel =
        h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).expect("a selection from the caret to the click");
    assert_eq!(sel.anchor, (0, 3), "anchored at the caret placed before");
    assert_eq!(sel.head.0, 2, "ending in the run clicked");
    assert!(h.rt.find("selected-1").is_some(), "the rule between is drawn selected");
    let head = sel.head.1;
    h.key(Key::Backspace, Mods::default());
    let after = "After text";
    let kept = format!("Bef{}", &after[head..]);
    assert_eq!(
        h.body()["content"][0]["content"][0]["text"],
        Value::from(kept),
        "deleted from the caret to the click, joined"
    );
    assert_eq!(h.body()["content"].as_array().map(Vec::len), Some(1));

    // Past the end of a run's text, where its caret already is: the click moves nothing.
    let mut h = Harness::new(dir.path(), false);
    open_body_with_caret(&mut h, &body, 3);
    h.key(Key::Right, Mods::default());
    h.rt.physical_input(rune::PhysicalInput::Modifiers(shift));
    h.click("seg-2");
    h.rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
    let sel = h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).expect("a selection to the end of the run");
    assert_eq!((sel.anchor, sel.head), ((0, 4), (2, 10)));
    drop(dir);
}

#[test]
fn select_all_in_a_table_cell_takes_the_whole_document() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("doc/cross_select_cases.json")).expect("qa/cross-select-cases.mjs");
    let case = cases.iter().find(|c| c["name"] == "select_all").expect("the select-all case");
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    open_body_with_caret(&mut h, &case["body"], 0);
    h.click("cell-1-1-0");
    h.primary('a');
    let sel = h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).expect("select-all from the cell");
    assert!(sel.all);
    let (_, _, text) = crate::editor::selection_copied(&h.rt.state).expect("a selection");
    assert_eq!(text, case["copied"]["text"].as_str().unwrap_or_default());
    h.key(Key::Backspace, Mods::default());
    assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(case["deleted"].clone()));
    drop(dir);
}

/// Drags the primary button from `from` to `to` (window points) in ten moves.
fn drag(h: &mut Harness, from: (f32, f32), to: (f32, f32)) {
    h.rt.pointer_down(from.0, from.1);
    h.step(1.0 / 60.0);
    for k in 1..=10 {
        let f = k as f32 / 10.0;
        h.rt.pointer_move(from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
        h.step(1.0 / 60.0);
    }
    h.rt.pointer_up(to.0, to.1);
    h.step(1.0 / 60.0);
    h.step(1.0 / 60.0);
}

#[test]
fn a_drag_runs_the_selection_across_the_blocks_between() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Before text"}]},
        {"type": "horizontalRule"},
        {"type": "paragraph", "content": [{"type": "text", "text": "After text"}]},
    ]});
    open_body_with_caret(&mut h, &body, 0);
    h.step(1.0 / 60.0);
    let rect =
        |h: &Harness, key: &str| h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).expect(key).rect;
    let (first, last) = (rect(&h, "piece-0"), rect(&h, "piece-2"));
    drag(&mut h, (first[0] + 20.0, first[1] + 10.0), (last[0] + 40.0, last[1] + 10.0));
    let sel = h.rt.state.editor.as_ref().and_then(|e| e.doc_selection).expect("a selection across the rule");
    assert_eq!(sel.anchor.0, 0);
    assert_eq!(sel.head.0, 2);
    assert!(
        sel.anchor.1 > 0 && sel.anchor.1 < 11 && sel.head.1 > 0 && sel.head.1 < 10,
        "both ends inside the text: {sel:?}"
    );
    assert!(h.rt.find("selected-1").is_some(), "the rule between is drawn selected");
    let Some(Body::Editable { pieces, .. }) = h.rt.state.editor.as_ref().map(|e| &e.body) else { panic!() };
    let Some(crate::editor::PieceView::Flow { edit, .. }) = pieces.get(2) else { panic!() };
    assert!(edit.focused && (edit.anchor, edit.focus) == (0, sel.head.1), "the run the drag ended in holds the keys");
    h.key(Key::Backspace, Mods::default());
    let joined = format!("{}{}", &"Before text"[..sel.anchor.1], &"After text"[sel.head.1..]);
    assert_eq!(h.body()["content"][0]["content"][0]["text"], Value::from(joined));
    assert_eq!(h.body()["content"].as_array().map(Vec::len), Some(1));

    // Out of the first run and back: only its own selection is left.
    let mut h = Harness::new(dir.path(), false);
    open_body_with_caret(&mut h, &body, 0);
    h.step(1.0 / 60.0);
    let (first, last) = (rect(&h, "piece-0"), rect(&h, "piece-2"));
    h.rt.pointer_down(first[0] + 20.0, first[1] + 10.0);
    h.step(1.0 / 60.0);
    for y in [first[1] + 30.0, last[1] + 10.0, first[1] + 12.0] {
        h.rt.pointer_move(first[0] + 60.0, y);
        h.step(1.0 / 60.0);
        h.step(1.0 / 60.0);
    }
    h.rt.pointer_up(first[0] + 60.0, first[1] + 12.0);
    h.step(1.0 / 60.0);
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.doc_selection.is_none()), "back in its first run");
    drop(dir);
}

#[test]
fn an_input_method_composes_in_the_field_and_only_its_commit_reaches_the_document() {
    use rune::Ime;
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body =
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Tide "}]}]});
    open_body_with_caret(&mut h, &body, 5);
    let text = |h: &Harness| h.body()["content"][0]["content"].clone();

    h.rt.ime(Ime::Preedit("nihon".into(), Some((5, 5)), Vec::new()));
    h.step(1.0 / 60.0);
    assert_eq!(text(&h), json!([{"type": "text", "text": "Tide "}]), "the composition is not the document's yet");
    assert_eq!(h.rt.focused_preedit().map(|(s, _)| s.to_string()), Some("nihon".into()), "it shows in the field");
    h.rt.ime(Ime::Commit("日本".into()));
    h.step(1.0 / 60.0);
    assert_eq!(text(&h), json!([{"type": "text", "text": "Tide 日本"}]), "the commit is");

    h.rt.ime(Ime::Preedit("ka".into(), Some((2, 2)), Vec::new()));
    h.step(1.0 / 60.0);
    h.rt.ime(Ime::Preedit(String::new(), None, Vec::new()));
    h.step(1.0 / 60.0);
    assert_eq!(text(&h), json!([{"type": "text", "text": "Tide 日本"}]), "a cancelled composition leaves nothing");

    h.click("mode-suggesting");
    h.click("seg-0");
    h.key(Key::End, Mods::default());
    h.rt.ime(Ime::Preedit("go".into(), Some((2, 2)), Vec::new()));
    h.step(1.0 / 60.0);
    h.rt.ime(Ime::Commit("語".into()));
    h.step(1.0 / 60.0);
    assert_eq!(
        text(&h),
        json!([{"type": "text", "text": "Tide 日本"}, {"type": "text", "text": "語", "marks": [{"type": "suggestion"}]}]),
        "while Suggesting, the committed text is a suggestion"
    );
    h.primary('z');
    // Commits close together share an undo step, as ProseMirror groups typing within
    // 500 ms, so only what holds either way is checked.
    assert!(!text(&h).to_string().contains('語'), "undo takes the commit back: {}", text(&h));

    // Composing over a selection that runs across a rule replaces all of it, as typing does.
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("doc/cross_select_cases.json")).expect("qa/cross-select-cases.mjs");
    let case = cases.iter().find(|c| c["name"] == "across_a_rule").expect("the rule case");
    let mut h = Harness::new(dir.path(), false);
    open_body_with_caret(&mut h, &case["body"], 0);
    select_case(&mut h, case);
    h.rt.ime(Ime::Preedit("nihon".into(), Some((5, 5)), Vec::new()));
    h.step(1.0 / 60.0);
    h.rt.ime(Ime::Commit("日本".into()));
    h.step(1.0 / 60.0);
    let wanted = serde_json::to_string(&case["typed"]).expect("json").replace("BefX", "Bef日本");
    let wanted: Value = serde_json::from_str(&wanted).expect("json");
    assert_eq!(
        crate::doc::as_stored(h.body()),
        crate::doc::as_stored(wanted),
        "the commit replaced the whole selection"
    );
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.doc_selection.is_none()));
    drop(dir);
}

#[test]
fn the_arrow_keys_carry_the_caret_through_rules_tables_and_runs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let cell = |kind: &str, text: &str| json!({"type": kind, "attrs": {"colspan": 1, "rowspan": 1}, "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]});
    let body = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "One"}]},
        {"type": "horizontalRule"},
        {"type": "paragraph", "content": [{"type": "text", "text": "Two"}]},
        {"type": "table", "content": [
            {"type": "tableRow", "content": [cell("tableHeader", "A"), cell("tableHeader", "B")]},
            {"type": "tableRow", "content": [cell("tableCell", "C"), cell("tableCell", "D")]}
        ]},
        {"type": "paragraph", "content": [{"type": "text", "text": "Three"}]},
    ]});
    open_body_with_caret(&mut h, &body, 3);
    // Where the caret is: the focused run or cell and its caret, or the focused block's key.
    let at = |h: &Harness| -> String {
        let Some(Body::Editable { pieces, .. }) = h.rt.state.editor.as_ref().map(|e| &e.body) else { panic!() };
        for (i, piece) in pieces.iter().enumerate() {
            match piece {
                crate::editor::PieceView::Flow { edit, .. } if edit.focused => {
                    return format!("run {i} at {}", edit.range().0);
                }
                crate::editor::PieceView::Table { rows, .. } => {
                    for (r, row) in rows.iter().enumerate() {
                        for (c, cell) in row.iter().enumerate() {
                            if cell.edit.focused {
                                return format!("cell {r},{c} at {}", cell.edit.range().0);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        h.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key).unwrap_or_default()
    };
    let mut walk = |key: Key, want: &[&str]| {
        for w in want {
            h.key(key.clone(), Mods::default());
            assert_eq!(at(&h), *w, "after {key:?}");
        }
    };
    walk(
        Key::Right,
        &[
            "ro-1",
            "run 2 at 0",
            "run 2 at 1",
            "run 2 at 2",
            "run 2 at 3",
            "cell 0,0 at 0",
            "cell 0,0 at 1",
            "cell 0,1 at 0",
        ],
    );
    walk(
        Key::Down,
        &["cell 0,1 at 1", "cell 1,0 at 0", "cell 1,0 at 1", "cell 1,1 at 0", "cell 1,1 at 1", "run 4 at 0"],
    );
    walk(Key::Up, &["cell 1,1 at 1", "cell 1,1 at 0", "cell 1,0 at 1"]);
    walk(
        Key::Left,
        &["cell 1,0 at 0", "cell 0,1 at 1", "cell 0,1 at 0", "cell 0,0 at 1", "cell 0,0 at 0", "run 2 at 3"],
    );
    walk(Key::Home, &["run 2 at 0"]);
    walk(Key::Up, &["ro-1", "run 0 at 3"]);
    drop(dir);
}

#[test]
fn the_menu_bar_aligns_clears_shares_and_trashes_as_the_web_does() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "Some "},
        {"type": "text", "text": "bold", "marks": [{"type": "bold"}, {"type": "highlight", "attrs": {"color": "#fde68a"}}]},
        {"type": "text", "text": " text"}
    ]}]});
    open_body_with_caret(&mut h, &body, 0);
    h.primary('a');
    h.menu("menu-format", "menu-align-center");
    assert_eq!(
        h.body()["content"][0]["attrs"]["textAlign"],
        "center",
        "Align centre sets it, not the next in the cycle"
    );
    h.click("seg-0");
    h.primary('a');
    h.menu("menu-format", "menu-clear");
    assert_eq!(
        crate::doc::as_stored(h.body()["content"][0]["content"].clone()),
        json!([{"type": "text", "text": "Some bold text"}]),
        "Clear formatting takes the marks the field shows and those it keeps aside"
    );
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| e.menu.is_none()), "choosing an item closes the menu");

    h.menu("menu-file", "doc-share");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::Share { .. }));
    let state = |h: &Harness| {
        h.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("share-text-state"))
            .and_then(|e| e.text)
            .unwrap_or_default()
    };
    assert_eq!(state(&h), "Copy");
    h.click("share-text");
    assert_eq!(state(&h), "Copied");
    assert_eq!(crate::editor::plain_text(&h.rt.state), "Some bold text", "what Copy plain text copies");
    for _ in 0..120 {
        h.step(1.0 / 60.0);
    }
    assert_eq!(state(&h), "Copy", "and the label goes back after 1.6 s");
    h.click("share-export");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::Export { .. }), "Export a file… opens Export");
    h.rt.state.dialog = crate::dialogs::Dialog::None;

    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).expect("editor");
    h.menu("menu-file", "menu-trash");
    assert_eq!(h.rt.state.screen, Screen::Library, "Move to Trash leaves the editor");
    h.until("the document in the trash", |a| a.library.trashed.iter().any(|d| d.id == id));
    drop(dir);
}

#[test]
fn format_with_the_assistant_asks_for_a_format_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let replies: &'static [Reply] = Box::leak(Box::new([(
        "/chat/completions",
        "200 OK",
        "application/json",
        completion("## Tides\n\nThe band follows the water along the north beach."),
    )]));
    let (_services, request) = fake_services(dir.path(), replies);
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.update(|app, tx| {
        crate::editor::insert_markdown(app, "tides   the band follows the water along the north beach", tx)
    });
    h.menu("menu-tools", "menu-ai-format");
    h.until("the format turn to finish", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    let asked = request.recv_timeout(std::time::Duration::from_secs(5)).expect("the provider was asked");
    assert!(asked.starts_with("POST /chat/completions"), "formatted in Rust, not by the pipeline: {asked}");
    assert!(asked.contains("north beach"), "with the draft: {asked}");
    assert!(request.try_recv().is_err(), "one call, and nothing to /chat/stream");
    let user = crate::assistant::messages(&h.rt.state.assistant).first().cloned().expect("the request");
    assert!(user.text.starts_with("Format this document: tidy the Markdown"), "in the web's words: {}", user.text);
    drop(dir);
}

#[test]
fn a_panic_shows_the_crash_page_and_reload_brings_quill_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::recovering(dir.path());
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.update(|_, _| panic!("the outline lost its place"));
    h.step(1.0 / 60.0);
    assert!(h.rt.panic_report().is_some(), "the panic was caught");
    let text_of = |h: &Harness, key: &str| {
        h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.text)
    };
    assert_eq!(text_of(&h, "crash-message").as_deref(), Some("the outline lost its place"));
    assert!(text_of(&h, "crash-stack").is_none(), "the detail is folded away");
    h.click("crash-detail");
    assert!(text_of(&h, "crash-stack").is_some_and(|s| s.contains("the outline lost its place")), "and opens");
    h.click("crash-reload");
    h.step(1.0 / 60.0);
    assert!(h.rt.panic_report().is_none(), "Reload kahku brings the app back");
    assert_eq!(h.rt.state.screen, Screen::Library, "at the library, as a reload opens it");
    assert!(h.rt.find("new-doc").is_some());
    drop(dir);
}

#[test]
fn the_toolbar_labels_its_buttons_above_them_as_the_web_does() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    let hover = |h: &mut Harness, key: &str| {
        let (x, y) = h.rt.find(key).unwrap_or_else(|| panic!("{key}"));
        h.rt.pointer_move(x, y);
        h.step(1.0 / 60.0);
        h.step(1.0 / 60.0);
        h.rt.help_tooltip().map(|(text, rect)| (text.to_string(), rect))
    };
    let (text, tip) = hover(&mut h, "fmt-bold").expect("a tooltip at once on the first hover");
    assert!(text.starts_with("Bold"), "the label, then its keys: {text}");
    let button = h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("fmt-bold")).expect("bold").rect;
    assert!(tip[1] + tip[3] <= button[1] + 0.5, "above the button: {tip:?} {button:?}");
    assert!(hover(&mut h, "fmt-strike").is_some_and(|t| t.0.starts_with("Strikethrough")), "and on to the next");
    assert_eq!(hover(&mut h, "fmt-quote").map(|t| t.0).as_deref(), Some("Blockquote"));
    assert!(hover(&mut h, "fmt-align-left").is_some_and(|t| t.0.starts_with("Align left")));
    drop(dir);
}

#[test]
fn the_library_decodes_in_on_launch_and_shows_a_new_view_at_once() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), true);
    let title = h.rt.state.library.docs.first().expect("the seeded library").title.clone();
    let shades = |h: &Harness| {
        h.rt.elements().iter().filter_map(|e| e.text.as_deref()).filter(|s| s.contains(['░', '▒', '▓', '█'])).count()
    };
    let readable = |h: &Harness| h.rt.elements().iter().any(|e| e.text.as_deref() == Some(title.as_str()));
    let run = |h: &mut Harness, secs: f64| {
        for _ in 0..(secs * 60.0) as usize {
            h.step(1.0 / 60.0);
        }
    };
    run(&mut h, 0.2);
    assert!(shades(&h) > 0, "the tiles' text is decoding");
    assert!(readable(&h), "while a screen reader reads the real title");
    run(&mut h, crate::reveal::LENGTH);
    assert_eq!(shades(&h), 0, "every character has landed");
    assert!(readable(&h));

    for view in ["nav-all", "layout-list", "layout-grid", "density-compact"] {
        h.click(view);
        assert_eq!(shades(&h), 0, "{view}: a new view is shown at once, not decoded again");
        assert!(readable(&h), "{view}: its titles are there on the next frame");
    }
    drop(dir);
}

#[test]
fn a_quote_holding_a_table_is_edited_around_and_inside_the_table() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    let p = |s: &str| serde_json::json!({ "type": "paragraph", "content": [{ "type": "text", "text": s }] });
    let cell = |kind: &str, s: &str| serde_json::json!({ "type": kind, "attrs": { "colspan": 1, "rowspan": 1, "colwidth": null }, "content": [p(s)] });
    let row = |cells: Vec<Value>| serde_json::json!({ "type": "tableRow", "content": cells });
    let table = serde_json::json!({ "type": "table", "content": [
        row(vec![cell("tableHeader", "Site"), cell("tableHeader", "Lux")]),
        row(vec![cell("tableCell", "North"), cell("tableCell", "41")]),
    ] });
    let quote = serde_json::json!({ "type": "blockquote", "content": [p("Above"), table, p("Below")] });
    open_body_with_caret(&mut h, &serde_json::json!({ "type": "doc", "content": [p("Intro"), quote, p("Outro")] }), 0);
    let shape = |h: &Harness| -> Vec<String> {
        let Some(crate::editor::Body::Editable { pieces, .. }) = h.rt.state.editor.as_ref().map(|e| &e.body) else {
            return vec![];
        };
        pieces
            .iter()
            .map(|piece| match piece {
                crate::editor::PieceView::Flow { seg, .. } => format!("run {:?}", seg.parent),
                crate::editor::PieceView::Table { path, .. } => format!("table {path:?}"),
                crate::editor::PieceView::ReadOnly(_, path, _) => format!("block {path:?}"),
            })
            .collect()
    };
    assert_eq!(
        shape(&h),
        ["run []", "run [1]", "table [1, 1]", "run [1]", "run []"],
        "the quote is opened, not read-only"
    );

    h.click("seg-1");
    h.key(Key::End, Mods::default());
    h.type_text(", quoted");
    h.click("seg-3");
    h.key(Key::Home, Mods::default());
    h.type_text("Just ");
    h.click("cell-2-1-1");
    h.key(Key::End, Mods::default());
    h.type_text(" pairs");
    let text = |v: &Value| v["content"][0]["text"].as_str().unwrap_or_default().to_string();
    let quoted = |h: &Harness| h.body()["content"][1].clone();
    let lux = |h: &Harness| text(&quoted(h)["content"][1]["content"][1]["content"][1]["content"][0]);
    let after = quoted(&h);
    assert_eq!(h.body()["content"].as_array().map(Vec::len), Some(3), "nothing left the quote");
    assert_eq!(text(&after["content"][0]), "Above, quoted");
    assert_eq!(text(&after["content"][2]), "Just Below");
    assert_eq!(lux(&h), "41 pairs");

    h.primary('z');
    assert_eq!(lux(&h), "41", "undone with the document's history");
    h.key(Key::Command('z'), Mods { cmd: true, shift: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() });
    assert_eq!(quoted(&h), after);
    h.until("the edit to save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));
    let doc = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    h.click("back-to-library");
    h.until("the library", |a| matches!(a.screen, crate::app::Screen::Library));
    h.open_doc(&doc);
    h.until("the document to reopen", editable);
    assert_eq!(quoted(&h), after, "kept across a reopen");
    assert_eq!(shape(&h)[1..4], ["run [1]", "table [1, 1]", "run [1]"]);

    h.click("seg-1");
    h.click("fmt-quote");
    let lifted = h.body();
    assert_eq!(lifted["content"][1]["type"], "paragraph", "Quote on a quoted line lifts it out, as toggleBlockquote");
    assert_eq!(text(&lifted["content"][1]), "Above, quoted");
    let rest: Vec<_> =
        lifted["content"][2]["content"].as_array().into_iter().flatten().map(|n| n["type"].clone()).collect();
    assert_eq!(rest, ["table", "paragraph"], "the table and the line after it stay quoted");
    drop(dir);
}

fn point_in(app: &App, path: &[u32], chars: usize) -> Option<(usize, usize)> {
    let Some(Body::Editable { pieces, ydoc }) = app.editor.as_ref().map(|e| &e.body) else { return None };
    crate::editor::run_point(pieces, &ydoc.to_prosemirror(), path, chars)
}

#[test]
fn keys_at_the_edges_of_quotes_lists_and_code_act_as_tiptaps_do() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("doc/edge_key_cases.json")).expect("qa/edge-key-cases.mjs");
    let stored = |v: &Value| crate::doc::as_stored(v.clone());
    let numbers = |v: &Value| -> Vec<u32> {
        v.as_array().into_iter().flatten().filter_map(Value::as_u64).map(|n| n as u32).collect()
    };
    let mut wrong = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &case["body"], 0);
        let Some((piece, byte)) =
            point_in(&h.rt.state, &numbers(&case["at"]["path"]), case["at"]["offset"].as_u64().unwrap_or(0) as usize)
        else {
            wrong.push(format!("{name}: no run for the start"));
            continue;
        };
        h.click(&format!("seg-{piece}"));
        if let Some(Body::Editable { pieces, .. }) = h.rt.state.editor.as_mut().map(|e| &mut e.body) {
            for (i, p) in pieces.iter_mut().enumerate() {
                if let crate::editor::PieceView::Flow { edit, .. } = p {
                    edit.focused = i == piece;
                    if i == piece {
                        edit.set_caret(byte);
                    }
                }
            }
        }
        match case["action"].as_str().unwrap_or_default() {
            "Backspace" => h.key(Key::Backspace, Mods::default()),
            "Delete" => h.key(Key::Delete, Mods::default()),
            "Enter" => h.key(Key::Enter, Mods::default()),
            "Tab" => h.key(Key::Tab, Mods::default()),
            "Shift-Tab" => h.key(Key::Tab, Mods { shift: true, ..Mods::default() }),
            _ => h.click("fmt-quote"),
        }
        if stored(&h.body()) != stored(&case["after"]) {
            wrong.push(format!("{name}: {}", serde_json::to_string(&stored(&h.body())).unwrap_or_default()));
            continue;
        }
        let caret = point_in(
            &h.rt.state,
            &numbers(&case["caret"]["path"]),
            case["caret"]["offset"].as_u64().unwrap_or(0) as usize,
        );
        let focused = match h.rt.state.editor.as_ref().map(|e| &e.body) {
            Some(Body::Editable { pieces, .. }) => pieces.iter().enumerate().find_map(|(i, p)| match p {
                crate::editor::PieceView::Flow { edit, .. } if edit.focused => Some((i, edit.range().0)),
                _ => None,
            }),
            _ => None,
        };
        if caret.is_none() || caret != focused {
            wrong.push(format!("{name}: caret {focused:?}, TipTap's at {caret:?}"));
        }
        drop(dir);
    }
    assert!(wrong.is_empty(), "{} of {} cases differ:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn typing_markdown_shortcuts_makes_what_tiptaps_input_rules_make() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("doc/input_rule_cases.json")).expect("qa/input-rule-cases.mjs");
    let mut wrong = Vec::new();
    for case in &cases {
        let typed = case["typed"].as_str().unwrap_or_default();
        let dir = tempfile::tempdir().expect("temp dir");
        let mut h = Harness::new(dir.path(), false);
        open_body_with_caret(&mut h, &json!({ "type": "doc", "content": [{ "type": "paragraph" }] }), 0);
        h.click("seg-0");
        h.type_text(typed);
        if crate::doc::as_stored(h.body()) != crate::doc::as_stored(case["after"].clone()) {
            wrong.push(format!(
                "{typed:?}: {}",
                serde_json::to_string(&crate::doc::as_stored(h.body())).unwrap_or_default()
            ));
        }
        drop(dir);
    }
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn a_list_item_holding_a_table_is_edited_around_and_inside_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    let p = |s: &str| json!({ "type": "paragraph", "content": [{ "type": "text", "text": s }] });
    let cell = |kind: &str, s: &str| json!({ "type": kind, "attrs": { "colspan": 1, "rowspan": 1, "colwidth": null }, "content": [p(s)] });
    let table = json!({ "type": "table", "content": [
        { "type": "tableRow", "content": [cell("tableHeader", "Site"), cell("tableHeader", "Lux")] },
        { "type": "tableRow", "content": [cell("tableCell", "North"), cell("tableCell", "41")] },
    ] });
    let li = |content: Vec<Value>| json!({ "type": "listItem", "content": content });
    let list = json!({ "type": "bulletList", "content": [li(vec![p("one")]), li(vec![p("two"), table, p("after")]), li(vec![p("three")])] });
    open_body_with_caret(&mut h, &json!({ "type": "doc", "content": [p("Intro"), list, p("Outro")] }), 0);
    let shape = |h: &Harness| -> Vec<String> {
        let Some(Body::Editable { pieces, .. }) = h.rt.state.editor.as_ref().map(|e| &e.body) else { return vec![] };
        pieces
            .iter()
            .map(|piece| match piece {
                crate::editor::PieceView::Flow { seg, .. } => format!("run {:?}@{}", seg.parent, seg.start),
                crate::editor::PieceView::Table { path, .. } => format!("table {path:?}"),
                crate::editor::PieceView::ReadOnly(_, path, _) => format!("block {path:?}"),
            })
            .collect()
    };
    assert_eq!(
        shape(&h),
        ["run []@0", "run [1]@0", "run [1, 1]@0", "table [1, 1, 1]", "run [1, 1]@2", "run [1]@2", "run []@2"],
        "the list is opened around its item that holds a table"
    );
    let item_text = |h: &Harness, item: usize, child: usize| {
        h.body()["content"][1]["content"][item]["content"][child]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    for (seg, text) in [("seg-1", " a"), ("seg-2", " b"), ("seg-4", " c"), ("seg-5", " d")] {
        h.click(seg);
        h.key(Key::End, Mods::default());
        h.type_text(text);
    }
    h.click("cell-3-1-1");
    h.key(Key::End, Mods::default());
    h.type_text(" pairs");
    assert_eq!(item_text(&h, 0, 0), "one a");
    assert_eq!(item_text(&h, 1, 0), "two b");
    assert_eq!(item_text(&h, 1, 2), "after c");
    assert_eq!(item_text(&h, 2, 0), "three d");
    assert_eq!(
        h.body()["content"][1]["content"][1]["content"][1]["content"][1]["content"][1]["content"][0]["content"][0]["text"],
        "41 pairs"
    );
    let edited = h.body();

    h.until("the edit to save", |a| a.editor.as_ref().is_some_and(|e| !e.is_busy()));
    let doc = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    h.click("back-to-library");
    h.until("the library", |a| matches!(a.screen, crate::app::Screen::Library));
    h.open_doc(&doc);
    h.until("the document to reopen", editable);
    assert_eq!(crate::doc::as_stored(h.body()), crate::doc::as_stored(edited), "kept across a reopen");

    h.click("seg-5");
    h.key(Key::Home, Mods::default());
    h.key(Key::Backspace, Mods::default());
    let body = h.body();
    let items: Vec<_> = body["content"][1]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| i["content"].as_array().map_or(0, Vec::len))
        .collect();
    assert_eq!(items, [1, 3], "the last item left the list, the item holding the table stayed");
    assert_eq!(body["content"][2]["type"], "paragraph");
    assert_eq!(
        body["content"][2]["content"][0]["text"], "three d",
        "lifted to a paragraph after the list, as liftListItem"
    );
    drop(dir);
}

#[test]
fn typing_shortcuts_work_in_table_cells() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    let cell = |kind: &str| json!({ "type": kind, "attrs": { "colspan": 1, "rowspan": 1, "colwidth": null }, "content": [{ "type": "paragraph" }] });
    let row = |kind: &str| json!({ "type": "tableRow", "content": [cell(kind), cell(kind), cell(kind)] });
    let table = json!({ "type": "table", "content": [row("tableHeader"), row("tableCell")] });
    open_body_with_caret(
        &mut h,
        &json!({ "type": "doc", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Intro" }] }, table, { "type": "paragraph" }] }),
        0,
    );
    for (key, typed) in [("cell-1-1-0", "a **b** c"), ("cell-1-1-1", "- x"), ("cell-1-1-2", "---")] {
        h.click(key);
        h.type_text(typed);
    }
    let cells = h.body()["content"][1]["content"][1]["content"].clone();
    let bold: Vec<_> = cells[0]["content"][0]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| (t["text"].clone(), t["marks"].clone()))
        .collect();
    assert_eq!(bold[1].0, "b");
    assert_eq!(bold[1].1[0]["type"], "bold", "closed by ** in a cell");
    assert!(bold[2].1.is_null(), "what follows is plain");
    assert_eq!(cells[1]["content"][0]["type"], "bulletList", "- makes a list in the cell");
    assert_eq!(cells[1]["content"][0]["content"][0]["content"][0]["content"][0]["text"], "x");
    assert_eq!(cells[2]["content"][0]["content"][0]["text"], "---", "no rule is placed in a cell");
    drop(dir);
}

#[test]
fn choosing_a_language_in_settings_switches_the_interface_and_its_direction() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("open-settings");
    h.click("settings-tab-language");
    h.click("language-ar");
    h.until("the choice to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.language == "ar"));
    assert_eq!(crate::i18n::I18N.info().id(), "ar");
    assert!(crate::i18n::rtl(), "Arabic lays the interface out right to left");
    h.click("language-system");
    h.until("the choice to be cleared", |a| a.settings.settings.as_ref().is_some_and(|s| s.language.is_empty()));
    assert!(!crate::i18n::rtl());
}

#[test]
fn light_mode_paints_the_light_theme_and_follows_the_system_when_asked() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    assert!(h.rt.state.theme.dark, "a library that never chose is dark, as the Tauri app paints it");
    h.click("open-settings");
    h.click("settings-tab-appearance");

    h.click("appearance-light");
    h.until("light mode to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.appearance == "light"));
    assert_eq!(h.rt.state.theme, crate::theme::Theme::light());

    h.click("theme-paper");
    h.until("Paper to be saved", |a| a.settings.settings.as_ref().is_some_and(|s| s.light_theme == "paper"));
    assert_eq!(h.rt.state.theme, crate::theme::Theme::paper());
    assert_eq!(
        h.rt.state.settings.settings.as_ref().map(|s| s.theme.as_str()),
        Some("night"),
        "the dark theme is kept"
    );

    h.click("theme-night");
    h.until("choosing a dark theme to switch to dark", |a| {
        a.settings.settings.as_ref().is_some_and(|s| s.appearance == "dark")
    });
    assert!(h.rt.state.theme.dark);

    h.click("appearance-system");
    h.until("following the system to be saved", |a| {
        a.settings.settings.as_ref().is_some_and(|s| s.appearance == "system")
    });
    h.rt.set_system_dark(false);
    h.step(1.0 / 60.0);
    h.step(1.0 / 60.0);
    assert_eq!(h.rt.state.theme, crate::theme::Theme::paper(), "a light system gets the light theme");
    h.rt.set_system_dark(true);
    h.step(1.0 / 60.0);
    h.step(1.0 / 60.0);
    assert_eq!(h.rt.state.theme, crate::theme::Theme::night(), "a dark system gets the dark one");

    let reopened = Harness::new(dir.path(), false);
    assert_eq!(reopened.rt.state.looks.appearance, crate::theme::Appearance::System);
    assert_eq!(reopened.rt.state.looks.light, crate::theme::Theme::paper(), "the light theme is kept");
}

#[test]
fn a_tile_previews_its_document_changes_its_status_and_copies_it_as_markdown() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, true);
    h.browse_all();
    h.until("the seeded library", |a| a.library.docs.len() >= 3);
    let id = h.rt.state.library.docs.iter().find(|d| d.title.contains("Tidal")).map(|d| d.id.clone()).expect("demo");

    h.click(&format!("open-{id}"));
    assert!(h.rt.state.editor.is_none(), "a tile opens a preview, not the editor");
    h.until("the preview to load the body", |a| {
        matches!(&a.dialog, crate::dialogs::Dialog::Preview { body: Some(_), .. })
    });
    let crate::dialogs::Dialog::Preview { body: Some(body), .. } = &h.rt.state.dialog else { unreachable!() };
    let kinds: Vec<&str> =
        body["content"].as_array().into_iter().flatten().filter_map(|n| n["type"].as_str()).collect();
    assert!(kinds.contains(&"table") && kinds.contains(&"bulletList"), "the body the editor would open: {kinds:?}");

    let board = rune::clipboard::memory();
    h.rt.use_clipboard(&board);
    h.click("preview-copy");
    h.step(1.0 / 60.0);
    let copied = board.text().map(|s| s.to_string()).unwrap_or_default();
    assert!(copied.starts_with("# Field Notes on Tidal Light"), "Markdown, heading first: {copied}");

    h.click("preview-status-Published");
    h.until("the saved status to come back", |a| a.library.docs.iter().any(|d| d.id == id && d.status == "Published"));
    drop(h);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let pool = rt.block_on(quill_core::db::init_pool_at(&path.join("quill.db"))).expect("pool");
    assert_eq!(rt.block_on(documents::get(&pool, &id)).expect("row").status, "Published");
    drop(dir);
}

#[test]
fn the_tag_manager_renames_recolours_and_removes_a_tag_on_every_document() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), true);
    h.until("the seeded library", |a| a.library.docs.len() >= 3);
    let carrying =
        |a: &App, tag: &str| a.library.docs.iter().filter(|d| d.collections.iter().any(|c| c == tag)).count();
    let essays = carrying(&h.rt.state, "Essays");
    assert!(essays >= 2, "the demo has essays to rename");

    h.click("manage-tags");
    h.click("tag-name-Essays");
    h.primary('a');
    h.type_text("Long reads");
    h.key(Key::Enter, Mods::default());
    h.until("the rename to reach every document", |a| {
        carrying(a, "Long reads") == essays && carrying(a, "Essays") == 0
    });

    h.click("tag-color-Long reads");
    h.click("tag-palette-Long reads-#3d6fd1");
    h.until("the colour to be saved", |a| crate::tags::color_of(a, "Long reads").is_some());

    h.click("tag-remove-Long reads");
    assert_eq!(carrying(&h.rt.state, "Long reads"), essays, "the first press only asks");
    h.click("tag-remove-Long reads");
    h.until("the tag to leave every document", |a| carrying(a, "Long reads") == 0);
    drop(dir);
}

#[test]
fn a_document_keeps_a_board_notes_links_and_a_map_of_its_own() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, true);
    h.browse_all();
    h.until("the seeded library", |a| a.library.docs.len() >= 3);
    let id = h.rt.state.library.docs.iter().find(|d| d.title.contains("Tidal")).map(|d| d.id.clone()).expect("demo");
    h.open_doc(&id);
    h.until("the editor", |a| a.editor.is_some());

    h.click("doc-view-board");
    h.until("the board", |a| a.board.is_some());
    h.click("board-new-0");
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::Card), "Add card opens the card modal");
    h.click("card-title");
    h.type_text("Draft the ending");
    h.click("card-color-2e8a55");
    h.click("card-dialog-next");
    h.click("card-note");
    h.type_text("Close on the tide turning.");
    let png = dir.path().join("tide.png");
    std::fs::write(&png, PIXEL_PNG).expect("picture");
    h.click("card-picture-empty");
    h.rt.resolve_file_dialog(Some(png)).expect("the picture is chosen");
    h.until("the picture in the form", |a| {
        a.card_form.as_ref().and_then(|f| f.image.as_deref()).is_some_and(|s| s.starts_with("data:image/png;base64,"))
    });
    h.click("card-dialog-next");
    let card = |a: &App| {
        a.board
            .as_ref()
            .and_then(|b| b.board.columns.iter().flat_map(|c| &c.cards).find(|k| k.title == "Draft the ending"))
            .cloned()
    };
    h.until("the new card", |a| card(a).is_some());
    let made = card(&h.rt.state).expect("card");
    assert_eq!((made.note.as_str(), made.color.as_deref()), ("Close on the tide turning.", Some("#2e8a55")));
    h.click(&format!("card-{}", made.id));
    h.click("card-title");
    h.primary('a');
    h.type_text("Draft the last scene");
    h.click("card-dialog-next");
    h.click("card-dialog-next");
    h.until("the card renamed in place", |a| {
        a.board.as_ref().is_some_and(|b| {
            b.board.columns[0].cards.iter().any(|k| k.id == made.id && k.title == "Draft the last scene")
        })
    });
    let card_id = made.id.clone();
    h.click(&format!("card-right-{card_id}"));
    h.until("the card in Research", |a| {
        a.board.as_ref().is_some_and(|b| b.board.columns[1].cards.iter().any(|k| k.id == card_id))
    });

    h.click("doc-view-notes");
    h.click("note-add");
    h.click("form-kind-quote");
    h.click("form-title");
    h.type_text("Moonlit flats");
    h.click("note-form-next");
    h.click("note-form-next");
    h.until("the entry", |a| a.collect.knowledge.iter().any(|k| k.title == "Moonlit flats" && k.kind == "quote"));
    h.click("link-add");
    h.click("form-url");
    h.type_text("example.org/tides");
    h.click("link-form-next");
    h.click("form-body");
    h.type_text("March numbers");
    h.click("link-form-next");
    h.click("link-form-next");
    h.until("the link", |a| a.collect.links.iter().any(|l| l.url == "https://example.org/tides"));

    h.click("doc-view-map");
    h.click("map-create-doc");
    h.click("new-map-next");
    h.click("new-map-next");
    h.until("the map", |a| a.map_editor.as_ref().is_some_and(|m| !m.map.id.is_empty()));
    h.click("map-add");
    h.click("card-title");
    h.type_text("Low water");
    h.click("card-dialog-next");
    h.click("card-dialog-next");
    h.until("a second idea", |a| a.collect.maps.iter().any(|m| m.nodes.len() == 2 && m.nodes[1].text == "Low water"));
    drop(h);

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let pool = rt.block_on(quill_core::db::init_pool_at(&path.join("quill.db"))).expect("pool");
    use quill_core::workspace;
    let board = rt.block_on(workspace::get_board(&pool, &id)).expect("board");
    let stored = board.columns[1].cards.iter().find(|k| k.title == "Draft the last scene").expect("the move was saved");
    assert!(
        stored.image.as_deref().is_some_and(|s| s.starts_with("data:image/png")),
        "the picture travels with the card"
    );
    let notes = rt.block_on(workspace::list_knowledge(&pool, workspace::Scope::All, "Moonlit")).expect("knowledge");
    assert_eq!(notes.len(), 1);
    assert_eq!((notes[0].document_id.as_deref(), notes[0].global), (Some(id.as_str()), false), "kept to its document");
    assert_eq!(rt.block_on(workspace::list_links(&pool, Some(&id), "tides")).expect("links").len(), 1);
    let maps = rt.block_on(workspace::list_maps(&pool, Some(&id))).expect("maps");
    assert_eq!(maps.len(), 1);
    assert_eq!(maps[0].nodes.len(), 2);
    drop(dir);
}

#[test]
fn the_agent_server_starts_from_settings_answers_only_with_its_token_and_stops() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open);
    h.click("settings-tab-system");
    h.click("mcp-http");
    h.until("the agent server", |a| a.mcp_server.is_some());
    let (port, token) = {
        let s = h.rt.state.mcp_server.as_ref().expect("server");
        (s.handle.port(), s.token.clone())
    };
    assert_eq!(token.len(), 48, "24 random bytes as hex");
    let status = |auth: &str| {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#;
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("write");
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).expect("status line");
        String::from_utf8_lossy(&head[9..12]).to_string()
    };
    assert_eq!(status(""), "401");
    assert_eq!(status("Authorization: Bearer wrong\r\n"), "401");
    assert_eq!(status(&format!("Authorization: Bearer {token}\r\n")), "200");
    h.click("mcp-http");
    h.until("the server stopped", |a| a.mcp_server.is_none());
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
            || status(&format!("Authorization: Bearer {token}\r\n")) != "200",
        "nothing answers once it is switched off"
    );
}

#[test]
fn the_markdown_view_edits_the_body_and_the_change_is_saved() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the new document to open", editable);
    h.click("seg-0");
    h.type_text("Hello");

    h.click("doc-view-markdown");
    assert!(h.rt.state.source.as_ref().is_some_and(|s| s.lossless), "a plain draft round-trips");
    h.click("source-text");
    h.primary('a');
    h.type_text("# Tides");
    h.key(Key::Enter, Mods::default());
    h.key(Key::Enter, Mods::default());
    h.type_text("Two a **day**.");
    h.click("source-apply");
    let expected = json!({"type": "doc", "content": [
        {"type": "heading", "attrs": {"level": 1}, "content": [{"type": "text", "text": "Tides"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Two a "},
            {"type": "text", "text": "day", "marks": [{"type": "bold"}]},
            {"type": "text", "text": "."}
        ]}
    ]});
    assert_eq!(h.body(), expected);
    assert!(h.rt.state.editor.as_ref().is_some_and(|e| !e.versions.is_empty()), "the draft before was kept");

    h.click("back-to-library");
    h.until("the save to finish", idle);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    drop(h);
    let mut again = Harness::new(&path, false);
    crate::editor::open(&mut again.rt.state, id);
    again.until("the document to reopen", editable);
    assert_eq!(again.body(), expected, "the applied Markdown was stored");
    drop(dir);
}

#[test]
fn markdown_is_read_only_for_a_body_it_cannot_hold() {
    let plain =
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Plain"}]}]});
    assert!(crate::source::round_trips(&plain));
    let odd = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Before"}]},
        {"type": "quillWidget", "attrs": {"kind": "chart"}}
    ]});
    assert!(!crate::source::round_trips(&odd), "an unknown node keeps the view read-only");
}

#[test]
fn an_opened_markdown_file_is_kept_in_step_with_its_document() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files = tempfile::tempdir().expect("files dir");
    let mut h = Harness::new(dir.path(), false);
    let source = files.path().join("tides.md");
    std::fs::write(&source, "# Tides\n\nTwo a day.\n").expect("write fixture");
    h.click("import");
    h.rt.resolve_file_dialog(Some(source.clone())).expect("the open dialog takes the path");
    h.until("the imported document to open", editable);
    let wanted = source.to_string_lossy().into_owned();
    h.until("the file to be linked", |a| a.linked_file.as_deref() == Some(wanted.as_str()));

    h.click("doc-view-markdown");
    assert!(text_of_key(&h, "source-file").is_some());
    h.click("source-text");
    h.primary('a');
    h.type_text("# Tides");
    h.key(Key::Enter, Mods::default());
    h.key(Key::Enter, Mods::default());
    h.type_text("Two a day, and **springs** at the full moon.");
    h.click("source-apply");
    h.click("back-to-library");
    h.until("the file to follow the save", |_| {
        std::fs::read_to_string(&source).is_ok_and(|t| t.contains("**springs** at the full moon"))
    });
    assert_eq!(
        std::fs::read_to_string(&source).expect("file"),
        "# Tides\n\nTwo a day, and **springs** at the full moon.\n"
    );
    drop(dir);
}

fn text_of_key(h: &Harness, key: &str) -> Option<String> {
    h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.text.or(e.label).unwrap_or_default())
}

#[test]
fn a_writing_style_is_found_from_samples_tuned_and_put_to_use() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    h.primary(',');
    h.until("settings", |a| a.settings.open);
    h.click("settings-tab-writing");
    h.click("style-new");
    h.click("style-sample");
    h.type_text("I keep it short. You get the point fast. We don't pad sentences, and we cut what drags.");
    h.click("style-add-sample");
    assert!(
        h.rt.state.styles.draft.as_ref().is_some_and(|d| d.samples.len() == 1 && d.traits["formality"].is_number()),
        "the sample was measured"
    );
    h.click("style-flow-next");
    assert!(h.rt.find("style-voice").is_some(), "the voice step shows what was measured");
    h.click("style-flow-next");
    h.click("style-rule");
    h.type_text("Open with the finding");
    h.key(Key::Enter, Mods::default());
    h.click("style-flow-next");
    h.click("style-name");
    h.type_text("Plain field notes");
    h.click("style-flow-next");
    h.until("the style in the list", |a| a.styles.list.iter().any(|s| s.name == "Plain field notes" && s.active));
    drop(h);

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let pool = rt.block_on(quill_core::db::init_pool_at(&path.join("quill.db"))).expect("pool");
    let active = rt.block_on(quill_core::workspace::active_style(&pool)).expect("read").expect("an active style");
    assert_eq!(active.samples.len(), 1);
    assert!(active.profile["rules"].as_array().is_some_and(|r| r.iter().any(|x| x == "Open with the finding")));
    let guidance = rt.block_on(quill_core::workspace::guidance(&pool, None, "", ""));
    assert!(guidance.contains("Open with the finding"), "the assistant is told: {guidance}");
    drop(dir);
}

#[test]
fn an_agents_edits_stream_into_the_open_document_and_can_be_reviewed_and_reverted() {
    use quill_core::collab;
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let mut h = Harness::new(&path, false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the new document to open", editable);
    h.click("seg-0");
    h.primary('a');
    h.type_text("The flats hold the light.");
    h.until("the save to finish", idle);
    let id = h.rt.state.editor.as_ref().map(|e| e.id.clone()).expect("open");

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let pool = rt.block_on(quill_core::db::init_pool_at(&path.join("quill.db"))).expect("pool");
    let stored = rt.block_on(quill_core::ydoc::load(&pool, &id)).expect("state");
    let theirs = crate::doc::QuillDoc::from_state(&stored).expect("their copy");
    assert!(crate::mcp::edit::replace_once(&theirs, "the light", "the morning light").is_ok(), "their targeted edit");
    let update = theirs.take_update().expect("their change");
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(update);
    rt.block_on(quill_core::ydoc::append_update(&pool, &id, &encoded, &collab::agent_client_id("Claude")))
        .expect("stored");
    rt.block_on(collab::set_presence(&pool, &id, "Claude", "Tightening the opening", "morning light"))
        .expect("presence");

    h.until("their change in the window", |a| a.collab.session.is_some() && a.collab.presence.len() == 1);
    let text = crate::editor::joined_text(&h.rt.state).expect("text").0;
    assert!(text.contains("The flats hold the morning light."), "{text}");
    let marked: Vec<String> =
        h.rt.state.collab.session.as_ref().unwrap().tracker.added.iter().map(|r| text[r.clone()].to_string()).collect();
    assert_eq!(marked, vec!["morning".to_string()], "only their words are marked");
    assert_eq!(crate::collab::marks(&h.rt.state, 0, text.len()).len(), 1, "their cursor is drawn");
    assert_eq!(crate::collab::agent_name(&h.rt.state).as_deref(), Some("Claude"));
    let chip =
        h.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("collab-review"))
            .and_then(|e| e.label)
            .unwrap_or_default();
    assert!(chip.contains("Claude") && chip.contains("Tightening the opening"), "{chip}");

    h.click("seg-0");
    h.key(Key::End, Mods::default());
    h.type_text(" Mine.");
    let text = crate::editor::joined_text(&h.rt.state).expect("text").0;
    let s = h.rt.state.collab.session.as_ref().unwrap();
    assert_eq!(&text[s.tracker.added[0].clone()], "morning", "the mark stays on their words while I type");

    h.click("collab-review");
    assert_eq!(h.rt.state.doc_view, crate::editor::DocView::Review);
    assert_eq!(h.rt.state.collab.hunks.len(), 1);
    h.click("review-revert-all");
    let text = crate::editor::joined_text(&h.rt.state).expect("text").0;
    assert!(!text.contains("morning"), "reverted: {text}");
    assert!(h.rt.state.collab.session.is_none(), "nothing left to review");
    assert!(text.contains("Mine."), "my own words stay: {text}");
    h.until("the revert to be saved", idle);
    drop(h);
    let mut again = Harness::new(&path, false);
    crate::editor::open(&mut again.rt.state, id);
    again.until("the document to reopen", editable);
    let text = crate::editor::joined_text(&again.rt.state).expect("text").0;
    assert!(!text.contains("morning") && text.contains("Mine."), "the revert was stored: {text}");
    drop(dir);
}

/// A 1 by 1 PNG.
const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d,
    0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn the_sidebar_folds_to_icons_remembers_it_and_folds_itself_when_narrow() {
    let dir = tempfile::tempdir().expect("temp dir");
    let width = |h: &Harness| {
        h.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("sidebar"))
            .map(|e| e.target[2])
            .unwrap_or_default()
    };
    let mut h = Harness::new(dir.path(), false);
    h.rt.set_viewport((1280.0, 840.0), 1.0);
    h.step(1.0 / 60.0);
    assert!(width(&h) > 200.0, "expanded at full width");
    h.click("sidebar-toggle");
    h.step(1.0 / 60.0);
    assert!(width(&h) < 80.0, "folded to its rail");
    let rail_item = h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("nav-all")).expect("All documents");
    assert_eq!(rail_item.label.as_deref(), Some("All documents"), "the rail keeps each item's name");
    drop(h);

    let mut again = Harness::new(dir.path(), false);
    again.rt.set_viewport((1280.0, 840.0), 1.0);
    again.step(1.0 / 60.0);
    assert!(width(&again) < 80.0, "the fold is remembered");
    again.click("sidebar-toggle");
    again.step(1.0 / 60.0);
    assert!(width(&again) > 200.0);
    drop(again);

    std::fs::remove_file(dir.path().join("layout.json")).expect("layout file");
    let mut narrow = Harness::new(dir.path(), false);
    narrow.rt.set_viewport((720.0, 560.0), 1.0);
    narrow.step(1.0 / 60.0);
    narrow.step(1.0 / 60.0);
    assert!(width(&narrow) < 80.0, "a narrow window shows the rail by itself");
    drop(dir);
}

/// Presses Continue until the guided provider setup finishes and closes.
fn finish_setup(h: &mut Harness) {
    let needs_key =
        h.rt.state
            .settings
            .flow
            .as_ref()
            .is_some_and(|f| f.key.text.is_empty() && !crate::settings::local(&f.url.text) && !f.url.text.is_empty());
    if needs_key && h.rt.find("provider-flow-key").is_some() {
        h.click("provider-flow-key");
        h.type_text("sk-synthetic-test");
    }
    for _ in 0..3 {
        if h.rt.state.settings.flow.as_ref().is_some_and(|f| !f.busy) {
            h.click("provider-flow-next");
        }
    }
    h.until("the setup to finish", |a| a.settings.flow.is_none());
}

#[test]
fn a_provider_is_removed_with_a_confirmation_and_the_next_one_takes_over() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    for preset in ["mistral", "groq"] {
        h.rt.update(move |_, tx| tx.scroll_into_view(format!("preset-{preset}")));
        h.step(1.0 / 60.0);
        h.click(&format!("preset-{preset}"));
        finish_setup(&mut h);
    }
    h.until("Groq active", |a| a.settings.providers.iter().any(|(p, _)| p.id == "groq" && p.is_active));
    h.rt.update(|_, tx| tx.scroll_into_view("provider-groq"));
    h.step(1.0 / 60.0);
    h.click("remove-provider-groq");
    assert!(h.rt.find("remove-provider-confirm").is_some(), "removing asks first");
    h.click("remove-provider-cancel");
    assert!(h.rt.find("remove-provider-confirm").is_none());
    assert!(h.rt.state.settings.providers.iter().any(|(p, _)| p.id == "groq"), "cancel keeps it");

    h.click("remove-provider-groq");
    h.click("remove-provider-confirm");
    h.until("Groq gone and Mistral active", |a| {
        !a.settings.providers.iter().any(|(p, _)| p.id == "groq")
            && a.settings.providers.iter().any(|(p, _)| p.id == "mistral" && p.is_active)
    });
    assert_eq!(h.rt.state.assistant.provider.as_ref().map(|p| p.id.as_str()), Some("mistral"));
    drop(dir);
}

#[test]
fn the_guided_setup_asks_for_what_it_needs_and_steps_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.rt.update(|_, tx| tx.scroll_into_view("preset-custom"));
    h.step(1.0 / 60.0);
    h.click("preset-custom");
    let step = |h: &Harness| h.rt.state.settings.flow.as_ref().map(|f| f.step);
    h.click("provider-flow-next");
    assert_eq!(step(&h), Some(crate::provider_setup::Step::Connect), "a server needs a name and an address");
    h.click("provider-flow-name");
    h.type_text("Studio box");
    h.click("provider-flow-url");
    h.type_text("http://127.0.0.1:9/v1");
    h.click("provider-flow-next");
    assert_eq!(step(&h), Some(crate::provider_setup::Step::Model));
    h.click("provider-flow-next");
    assert_eq!(step(&h), Some(crate::provider_setup::Step::Model), "a model is needed");
    h.click("provider-flow-model");
    h.type_text("tiny");
    h.click("provider-flow-next");
    assert_eq!(step(&h), Some(crate::provider_setup::Step::Review));
    h.click("provider-flow-back");
    assert_eq!(step(&h), Some(crate::provider_setup::Step::Model));
    h.click("provider-flow-next");
    h.click("provider-flow-use");
    h.click("provider-flow-next");
    h.until("the server saved", |a| a.settings.providers.iter().any(|(p, _)| p.id == "studio-box"));
    assert!(
        h.rt.state
            .settings
            .providers
            .iter()
            .any(|(p, _)| p.id == "studio-box" && !p.is_active && p.default_model == "tiny"),
        "saved with its model, not made active"
    );
    assert!(h.rt.state.settings.flow.is_none(), "finishing closes the setup");
    drop(dir);
}

#[test]
fn a_provider_without_a_key_is_saved_but_cannot_be_made_active() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.primary(',');
    h.until("settings", |a| a.settings.open && a.settings.settings.is_some());
    h.rt.update(|_, tx| tx.scroll_into_view("preset-mistral"));
    h.step(1.0 / 60.0);
    h.click("preset-mistral");
    for _ in 0..3 {
        h.click("provider-flow-next");
    }
    h.until("the setup to close", |a| a.settings.flow.is_none());
    h.until("Mistral saved", |a| a.settings.providers.iter().any(|(p, _)| p.id == "mistral"));
    assert!(
        h.rt.state.settings.providers.iter().any(|(p, _)| p.id == "mistral" && !p.is_active),
        "no key, so not active"
    );
    h.rt.update(|_, tx| tx.scroll_into_view("provider-mistral"));
    h.step(1.0 / 60.0);
    assert!(h.rt.find("activate-mistral").is_none(), "no Use this before it is set up");
    h.click("finish-mistral");
    assert!(h.rt.state.settings.flow.is_some(), "Finish setup reopens the setup");
    h.click("provider-flow-key");
    h.type_text("sk-synthetic-test");
    for _ in 0..3 {
        if h.rt.state.settings.flow.is_some() {
            h.click("provider-flow-next");
        }
    }
    h.until("Mistral active with its key", |a| {
        a.settings.providers.iter().any(|(p, k)| p.id == "mistral" && *k && p.is_active)
    });
    drop(dir);
}

#[test]
fn a_library_is_exported_from_settings_and_restored_from_the_zip_it_made() {
    use quill_core::workspace;
    let dir = tempfile::tempdir().expect("temp dir");
    let files = tempfile::tempdir().expect("files dir");
    let mut h = Harness::new(dir.path(), true);
    h.until("the library", |a| a.library.loaded && !a.library.docs.is_empty());
    h.rt.update(|app, _| {
        app.run(|ctx| {
            ctx.block(workspace::save_tag(&ctx.pool, "kept", Some("#336699"))).expect("tag");
            Box::new(|app: &mut App| crate::library::refresh(app))
        })
    });
    h.until("the tag", |a| a.library.tags.iter().any(|t| t.name == "kept"));
    crate::local::store(dir.path(), "versions", "d1", &["kept version"]).expect("versions file");
    let ids = |a: &App| {
        let mut ids: Vec<String> = a.library.docs.iter().map(|d| d.id.clone()).collect();
        ids.sort();
        ids
    };
    let (docs, tags) = (ids(&h.rt.state), h.rt.state.library.tags.clone());
    assert!(docs.len() > 1, "the demo library has several documents");

    h.primary(',');
    h.until("settings", |a| a.settings.open);
    h.click("settings-tab-system");
    let zip = files.path().join("kahku-backup-test.zip");
    h.click("backup-export");
    assert!(h.rt.file_dialog().is_some(), "Export a backup asks where to save");
    h.rt.resolve_file_dialog(Some(zip.clone())).expect("the save dialog takes the path");
    h.until("the backup to be written", |a| zip.exists() && !a.settings.backup.busy);
    let made = quill_core::backup::inspect(&zip).expect("the app's own backup reads back");
    assert_eq!(made.counts.documents, docs.len() as u64);
    assert!(
        h.rt.state.toasts.iter().any(|t| !t.error && t.text.contains("kahku-backup-test.zip")),
        "the toast names the file"
    );

    // Change the library: trash a document, add a tag, lose a file.
    let doomed = docs[0].clone();
    h.rt.update(|app, _| crate::library::trash(app, doomed.clone()));
    h.rt.update(|app, _| {
        app.run(|ctx| {
            ctx.block(workspace::save_tag(&ctx.pool, "extra", None)).expect("tag");
            Box::new(|app: &mut App| crate::library::refresh(app))
        })
    });
    h.until("the changes", |a| a.library.trashed.len() == 1 && a.library.tags.iter().any(|t| t.name == "extra"));
    std::fs::remove_file(dir.path().join("versions").join("d1.json")).expect("remove");

    h.click("backup-restore");
    assert!(h.rt.file_dialog().is_some(), "Restore asks for a backup");
    h.rt.resolve_file_dialog(Some(zip.clone())).expect("the open dialog takes the path");
    h.until("the backup to be read", |a| a.settings.backup.pending.is_some());
    assert!(h.rt.find("backup-restore-confirm").is_some(), "restoring asks first");
    assert_eq!(ids(&h.rt.state).len(), docs.len() - 1, "reading a backup changes nothing");
    h.click("backup-restore-confirm");
    h.until("the library to come back", |a| {
        !a.settings.backup.busy && ids(a) == docs && a.library.trashed.is_empty() && a.library.tags == tags
    });
    assert!(
        h.rt.state.toasts.iter().any(|t| !t.error && t.text.starts_with("Restored ")),
        "{:?}",
        describe(&h.rt.state)
    );
    assert!(dir.path().join("versions").join("d1.json").exists(), "the files come back too");
    let saved: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
        .expect("backups folder")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    let before = quill_core::backup::inspect(&saved[0]).expect("the safety backup reads back");
    assert_eq!(before.counts.documents, docs.len() as u64 - 1, "it holds the library as it was before the restore");
    drop(dir);
}

#[test]
fn a_map_is_made_step_by_step_previewed_and_deleted_after_asking() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("nav-maps");
    h.click("map-new");
    h.click("new-map-next");
    assert_eq!(h.rt.state.collect.new_map.as_ref().map(|n| n.step), Some(0), "a map needs a name");
    h.click("new-map-name");
    h.type_text("Tidal light");
    h.click("new-map-next");
    h.click("new-map-branches");
    h.type_text("Timing");
    h.key(Key::Enter, Mods::default());
    h.type_text("Birds");
    h.click("new-map-next");
    h.until("the map saved with its ideas", |a| {
        a.collect.maps.iter().any(|m| m.title == "Tidal light" && m.nodes.len() == 3)
    });
    h.click("map-back");
    let id = h.rt.state.collect.maps[0].id.clone();
    h.click(&format!("map-{id}"));
    assert!(
        matches!(&h.rt.state.dialog, crate::dialogs::Dialog::MapPreview { id: shown, .. } if *shown == id),
        "a click previews"
    );
    assert!(h.rt.find("map-preview-ideas").is_some());
    h.click("map-delete");
    assert!(h.rt.find("map-delete-confirm").is_some(), "deleting asks first");
    h.click("map-delete-cancel");
    assert!(h.rt.state.collect.maps.iter().any(|m| m.id == id));
    h.click("map-delete");
    h.click("map-delete-yes");
    h.until("the map gone", |a| a.collect.loaded && a.collect.maps.is_empty());
    assert!(matches!(h.rt.state.dialog, crate::dialogs::Dialog::None));
    drop(dir);
}

#[test]
fn a_link_needs_an_address_and_gains_a_scheme() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("nav-links");
    h.click("link-add");
    h.click("link-form-next");
    assert_eq!(h.rt.state.collect.form.as_ref().map(|f| f.step), Some(0), "no address, no next step");
    h.click("form-url");
    h.type_text("example.org/tides");
    h.click("link-form-next");
    h.click("link-form-next");
    assert!(h.rt.find("form-review").is_some(), "a review before saving");
    h.click("link-form-next");
    h.until("the link saved", |a| a.collect.links.iter().any(|l| l.url == "https://example.org/tides"));
    let id = h.rt.state.collect.links[0].id.clone();
    h.click(&format!("link-edit-{id}"));
    assert_eq!(h.rt.state.collect.form.as_ref().and_then(|f| f.editing.clone()), Some(id), "edit opens the same modal");
    drop(dir);
}

#[test]
fn document_actions_show_only_on_document_pages_and_empty_pages_offer_one_way_forward() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.browse_all();
    assert!(h.rt.find("new-doc").is_some() && h.rt.find("import").is_some(), "on a document list");
    for (nav, empty, add) in [
        ("nav-links", "links-empty", "link-add"),
        ("nav-knowledge", "knowledge-empty", "note-add"),
        ("nav-maps", "maps-empty", "map-new"),
    ] {
        h.click(nav);
        assert!(h.rt.find("new-doc").is_none() && h.rt.find("import").is_none(), "{nav}: no document actions");
        assert!(h.rt.find(empty).is_some(), "{nav}: an empty state");
        let adds = h.rt.elements().into_iter().filter(|e| e.key.as_deref() == Some(add)).count();
        assert_eq!(adds, 1, "{nav}: one add button");
    }
    h.click("nav-trash");
    assert!(h.rt.find("new-doc").is_none(), "Trash has no document actions");
    drop(dir);
}

#[test]
fn a_write_reply_renders_markdown_and_review_applies_the_edits_as_one_version() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _pipeline = fake_pipeline(dir.path(), &[], false, |_, _| None);
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.update(|app, tx| crate::editor::insert_markdown(app, "The band follows the old route.", tx));
    let before_versions = h.rt.state.editor.as_ref().map(|e| e.versions.len()).unwrap_or_default();
    h.rt.state.assistant.composer = rune::TextEdit::new("Rewrite this section");
    h.click("assistant-send");
    h.until("the turn to finish", |a| {
        crate::assistant::messages(&a.assistant).last().is_some_and(|m| m.live == crate::assistant::Live::Done)
    });
    assert!(h.rt.find("reply-markdown-1").is_some(), "the reply is rendered as Markdown, not raw asterisks");
    assert!(h.rt.find("reply-copy-1").is_some(), "the copy action row");
    assert!(h.rt.find("rewrite-diff-1").is_some(), "the suggested edits card");
    let (count, original) = {
        let reply = crate::assistant::messages(&h.rt.state.assistant).last().cloned().expect("reply");
        let original = reply.original.clone().expect("the draft before the write is kept");
        (crate::diff::compare(&original, &reply.text).count, original)
    };
    assert!(original.contains("The band follows the old route."), "{original}");
    assert!(count >= 1);
    assert!(serde_json::to_string(&h.body()).is_ok_and(|body| body.contains("old route")), "nothing applied yet");
    for _ in 0..count {
        h.click("rewrite-accept-1");
    }
    assert!(h.rt.find("rewrite-undo-1").is_some(), "the completed card offers Undo");
    let reply = crate::assistant::messages(&h.rt.state.assistant).last().cloned().expect("reply");
    assert_eq!(reply.review.as_ref().map(|r| r.applied), Some(true));
    let body = serde_json::to_string(&h.body()).expect("body json");
    assert!(
        body.contains("north beach") && !body.contains("old route"),
        "the written draft replaced the old one: {body}"
    );
    let after_versions = h.rt.state.editor.as_ref().map(|e| e.versions.len()).unwrap_or_default();
    assert!(after_versions > before_versions, "replacing the reviewed draft records a version");
    h.click("rewrite-undo-1");
    assert_eq!(
        crate::assistant::messages(&h.rt.state.assistant).last().and_then(|m| m.review.as_ref()).map(|r| r.applied),
        Some(true),
        "undoing a decision keeps the document in step with the review"
    );
    drop(dir);
}

#[test]
fn smart_insert_adds_only_blocks_missing_from_the_document() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut h = Harness::new(dir.path(), false);
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.rt.update(|app, tx| crate::editor::insert_markdown(app, "## Intro\n\nExisting paragraph.", tx));
    h.rt.update(|app, tx| {
        crate::editor::smart_insert_markdown(app, "## Intro\n\nExisting paragraph.\n\n## Results\n\nFresh result.", tx);
    });
    let body = serde_json::to_string(&h.body()).expect("body");
    assert!(body.contains("Results") && body.contains("Fresh result."), "{body}");
    assert_eq!(body.matches("Existing paragraph.").count(), 1, "existing text is not duplicated");
    let once = h.body();
    h.rt.update(|app, tx| {
        let changed = crate::editor::smart_insert_markdown(app, "## Intro\n\nExisting paragraph.", tx);
        assert!(!changed, "nothing new means no edit");
    });
    assert_eq!(h.body(), once);
    drop(dir);
}

#[test]
fn composer_ghost_complete_suggests_accepts_word_by_word_and_undoes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let replies: &'static [Reply] =
        Box::leak(Box::new([("/chat/completions", "200 OK", "application/json", completion("Hello world again"))]));
    let (_services, request) = fake_services(dir.path(), replies);
    let mut h = Harness::new(dir.path(), false);
    h.rt.state.writing.completion_delay = 0.2;
    h.click("new-doc");
    h.click("template-blank");
    h.until("the document to open", editable);
    h.click("assistant-input");
    h.type_text("Hello wo");
    h.until("a composer suggestion after the pause", |a| a.assistant.ghost.is_some());
    let asked = request.recv_timeout(std::time::Duration::from_secs(5)).expect("the provider was asked");
    assert!(asked.starts_with("POST /chat/completions") && asked.contains("Hello wo"), "{asked}");
    assert!(h.rt.find("assistant-ghost").is_some());
    assert_eq!(h.rt.state.assistant.ghost.as_ref().map(|g| g.suffix.as_str()), Some("rld again"));
    h.key(Key::Right, Mods::default());
    assert_eq!(h.rt.state.assistant.composer.text, "Hello world", "Right Arrow takes one word");
    assert_eq!(h.rt.state.assistant.ghost.as_ref().map(|g| g.suffix.as_str()), Some(" again"));
    h.key(Key::Tab, Mods::default());
    assert_eq!(h.rt.state.assistant.composer.text, "Hello world again", "Tab takes the rest");
    assert!(h.rt.state.assistant.ghost.is_none());
    assert!(h.rt.find("assistant-ghost-undo").is_some());
    h.primary('z');
    assert_eq!(h.rt.state.assistant.composer.text, "Hello wo", "Ctrl/Cmd+Z reverts the completion");
    assert_eq!(
        h.rt.state.assistant.ghost.as_ref().map(|g| g.suffix.as_str()),
        Some("rld again"),
        "the suggestion comes back after undo"
    );
    h.key(Key::Escape, Mods::default());
    assert!(h.rt.state.assistant.ghost.is_none(), "Escape dismisses it");
    drop(dir);
}
