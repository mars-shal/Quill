use crate::ui::Pressable;
use quill_core::account::{self, CustomTheme};
use quill_core::providers::{self, Protocol, Provider, ProviderPatch};
use quill_core::secrets;
use quill_core::settings::{self, Settings, SettingsPatch};
use rune::{Cx, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::App;
use crate::icons;
use crate::theme::{Appearance, Theme};
use crate::ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Assistant,
    Connectors,
    Usage,
    Appearance,
    Writing,
    Language,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Workspace,
    Preferences,
    System,
}

/// Each tab: its key (`settings-tab-<id>`), its icon and the group it is listed under.
const TABS: [(Tab, &str, &rune::Icon, Group); 7] = [
    (Tab::Assistant, "assistant", &icons::SPARKLE, Group::Workspace),
    (Tab::Connectors, "connectors", &icons::SHARE_NETWORK, Group::Workspace),
    (Tab::Usage, "usage", &icons::CHART, Group::Workspace),
    (Tab::Appearance, "appearance", &icons::IMAGE_SQUARE, Group::Preferences),
    (Tab::Writing, "writing", &icons::PEN, Group::Preferences),
    (Tab::Language, "language", &icons::GLOBE, Group::Preferences),
    (Tab::System, "system", &icons::GEAR, Group::System),
];

fn tab_name(tab: Tab) -> &'static str {
    match tab {
        Tab::Assistant => t!("settings.tab.assistant"),
        Tab::Connectors => t!("settings.tab.connectors"),
        Tab::Usage => t!("settings.tab.usage"),
        Tab::Appearance => t!("settings.tab.appearance"),
        Tab::Writing => t!("settings.tab.writing"),
        Tab::Language => t!("settings.tab.language"),
        Tab::System => t!("settings.tab.system"),
    }
}

/// The line under a tab's title: what the page is for.
fn tab_blurb(tab: Tab) -> &'static str {
    match tab {
        Tab::Assistant => t!("settings.blurb.assistant"),
        Tab::Connectors => t!("settings.blurb.connectors"),
        Tab::Usage => t!("settings.blurb.usage"),
        Tab::Appearance => t!("settings.blurb.appearance"),
        Tab::Writing => t!("settings.blurb.writing"),
        Tab::Language => t!("settings.blurb.language"),
        Tab::System => t!("settings.blurb.system"),
    }
}

fn group_name(group: Group) -> &'static str {
    match group {
        Group::Workspace => t!("settings.group.workspace"),
        Group::Preferences => t!("settings.group.preferences"),
        Group::System => t!("settings.group.system"),
    }
}

/// The OpenRouter sign-in, as the web's `openRouterState` tracks it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignIn {
    #[default]
    Idle,
    Waiting,
    Failed,
}

#[derive(Default)]
pub struct SettingsView {
    pub open: bool,
    pub tab: Tab,
    pub settings: Option<Settings>,
    pub providers: Vec<(Provider, bool)>,
    pub themes: Vec<CustomTheme>,
    pub error: Option<String>,
    /// "Use another model".
    pub custom_model: TextEdit,
    /// The active provider's endpoint (or a CLI's command) being edited, and whose it is.
    pub endpoint: TextEdit,
    pub endpoint_for: Option<String>,
    /// The Model, Thinking model or Writing model select that is open.
    pub select_open: Option<&'static str>,
    pub openrouter: SignIn,
    pub usage: Option<serde_json::Value>,
    pub usage_history: bool,
    pub system: SystemCheck,
    pub backup: crate::backup::Backup,
    pub study: crate::profile::Study,
    pub study_running: bool,
    /// The key saved in this session (`sessionApiKey`): never read back from the vault.
    pub session_key: Option<String>,
    pub key_visible: bool,
    /// "Scan this machine" turned off. Not in the shared settings, so it resets each launch,
    /// as the Tauri app's `localTools` does.
    pub scan_off: bool,
    pub theme_editor: crate::theme_editor::Editor,
    /// The guided provider setup, while it is open.
    pub flow: Option<crate::provider_setup::Flow>,
    /// The provider whose removal is being confirmed.
    pub removing: Option<String>,
}

/// `SystemPanel`: the report `system::report` builds, once the checks have run.
#[derive(Default)]
pub struct SystemCheck {
    pub checking: bool,
    pub report: Option<serde_json::Value>,
}

/// `refresh`: runs the checks (a test search, the bundled models) off the UI thread.
pub fn load_system(app: &mut App) {
    app.settings.system.checking = true;
    app.run(|ctx| {
        let report = crate::system::report(ctx);
        Box::new(move |app: &mut App| {
            let check = &mut app.settings.system;
            (check.checking, check.report) = (false, Some(report));
        })
    });
}

pub fn open_quietly(app: &mut App) {
    app.settings.error = None;
    reload(app);
}

pub fn open(app: &mut App, tx: &mut Tx) {
    app.settings.open = true;
    app.settings.error = None;
    reload(app);
    // main.jsx looks for local tools whenever Settings opens.
    if !app.settings.scan_off {
        crate::onboarding::detect(app);
    }
    tx.focus("settings-tab-assistant", false);
}

pub(crate) fn reload(app: &App) {
    app.run(|ctx| {
        let loaded = (|| -> Result<_, String> {
            let s = ctx.block(settings::load(&ctx.pool)).map_err(|e| e.to_string())?;
            let list = ctx.block(providers::list(&ctx.pool)).map_err(|e| e.to_string())?;
            let mut with_keys = Vec::new();
            for p in list {
                let has = p.protocol != Protocol::Cli
                    && ctx
                        .block(secrets::status(&ctx.pool, &p.id))
                        .map(|s| s.has_credential || s.updated_at.is_some())
                        .unwrap_or(false);
                with_keys.push((p, has));
            }
            let themes = ctx.block(account::list_themes(&ctx.pool)).map_err(|e| e.to_string())?;
            Ok((s, with_keys, themes))
        })();
        Box::new(move |app: &mut App| match loaded {
            Ok((s, p, t)) => {
                if let Some((active, _)) = p.iter().find(|(p, _)| p.is_active)
                    && app.settings.endpoint_for.as_deref() != Some(active.id.as_str())
                {
                    app.settings.endpoint = TextEdit::new(&active.base_url);
                    app.settings.endpoint_for = Some(active.id.clone());
                }
                app.settings.settings = Some(s);
                app.settings.providers = p;
                app.settings.themes = t;
            }
            Err(e) => app.settings.error = Some(e),
        })
    });
}

pub(crate) fn patch(app: &mut App, change: SettingsPatch) {
    app.run(move |ctx| {
        let saved = ctx.block(settings::apply_patch(&ctx.pool, &change)).map_err(|e| e.to_string());
        Box::new(move |app: &mut App| match saved {
            Ok(s) => {
                crate::i18n::apply(&s.language);
                app.writing = crate::app::Writing::from(&s);
                app.library.compact = s.density == "compact";
                app.settings.settings = Some(s);
            }
            Err(e) => app.toast(t!("error.setting", error = e), true),
        })
    });
}

/// Picks the dark (`dark`) or light theme `id`. Unless the reader follows the system, the
/// app switches to that side, so the theme they picked is the one they see.
pub fn choose_theme(app: &mut App, id: String, dark: bool) {
    let Some(theme) = crate::theme::by_id(&id, dark, &app.settings.themes) else { return };
    let mut change = SettingsPatch::default();
    if dark {
        app.looks.dark = theme;
        change.theme = Some(id);
    } else {
        app.looks.light = theme;
        change.light_theme = Some(id);
    }
    if app.looks.appearance != Appearance::System {
        app.looks.appearance = if dark { Appearance::Dark } else { Appearance::Light };
        change.appearance = Some(app.looks.appearance.id().to_string());
    }
    app.theme = app.looks.resolve(app.system_dark.get());
    patch(app, change);
}

/// Light, dark or the system's choice.
pub fn set_appearance(app: &mut App, appearance: Appearance) {
    app.looks.appearance = appearance;
    app.theme = app.looks.resolve(app.system_dark.get());
    patch(app, SettingsPatch { appearance: Some(appearance.id().to_string()), ..Default::default() });
}

/// Whether the provider can answer: a command-line tool, a stored key, or a server on
/// this machine, which needs none.
pub(crate) fn ready(p: &Provider, has_key: bool) -> bool {
    p.protocol == Protocol::Cli || has_key || local(&p.base_url)
}

pub(crate) fn local(url: &str) -> bool {
    let host = url.split_once("://").map_or(url, |(_, r)| r).split(['/', ':']).next().unwrap_or_default();
    matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "[" | "::1") || url.contains("://[::1]")
}

pub(crate) fn activate(app: &mut App, id: String) {
    if let Some((p, has)) = app.settings.providers.iter().find(|(p, _)| p.id == id)
        && !ready(p, *has)
    {
        app.toast(format!("Finish setting up {} first: it needs a key.", p.label), true);
        crate::provider_setup::edit(app, &id);
        return;
    }
    app.run(move |ctx| {
        let done = ctx.block(providers::set_active(&ctx.pool, &id)).map_err(|e| e.to_string());
        Box::new(move |app: &mut App| match done {
            Ok(p) => {
                app.assistant.provider = Some(p.clone());
                reload(app);
            }
            Err(e) => app.toast(t!("error.switch", error = e), true),
        })
    });
}

pub(crate) fn remove_key(app: &mut App, id: String) {
    app.run(move |ctx| {
        let done = ctx
            .block(secrets::delete(&ctx.pool, &id))
            .and_then(|_| ctx.block(providers::clear_key_source(&ctx.pool, &id)))
            .map_err(|e| e.to_string());
        Box::new(move |app: &mut App| {
            match done {
                Ok(()) => app.settings.session_key = None,
                Err(e) => app.toast(t!("error.key_remove", error = e), true),
            }
            reload(app);
        })
    });
}

/// `PROVIDER_PRESETS` in SettingsPage.jsx: key, label, endpoint, default model, models.
pub(crate) const PRESETS: [(&str, &str, &str, &str, &[&str]); 6] = [
    ("groq", "Groq", "https://api.groq.com/openai/v1", "openai/gpt-oss-120b", &[]),
    ("openai", "OpenAI", "https://api.openai.com/v1", "gpt-4o-mini", &[]),
    ("openrouter", "OpenRouter", "https://openrouter.ai/api/v1", "openai/gpt-4o-mini", &[]),
    ("puter", "Puter", PUTER_BASE_URL, "gpt-5.4-nano", &PUTER_MODELS),
    ("deepseek", "DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat", &[]),
    ("mistral", "Mistral", "https://api.mistral.ai/v1", "mistral-small-latest", &[]),
];
const PUTER_BASE_URL: &str = "https://api.puter.com/puterai/openai/v1";
/// Puter has no `GET /models`, so the web lists these starter ids.
const PUTER_MODELS: [&str; 7] = [
    "gpt-5.4-nano",
    "gpt-5.5",
    "claude-sonnet-5-5",
    "gemini-3-flash-preview",
    "deepseek-chat",
    "grok-4",
    "moonshotai/kimi-k3",
];

/// `onSaveProvider` / `onSelectModel` on the active provider: the patch written
/// through `providers::update`, the page and the assistant's provider refreshed.
fn patch_active(app: &mut App, patch: impl FnOnce(String) -> ProviderPatch + Send + 'static) {
    app.settings.select_open = None;
    let Some(id) = app.settings.providers.iter().find(|(p, _)| p.is_active).map(|(p, _)| p.id.clone()) else { return };
    app.run(move |ctx| {
        let saved = ctx.block(providers::update(&ctx.pool, patch(id))).map_err(|e| e.to_string());
        Box::new(move |app: &mut App| match saved {
            Ok(p) => {
                app.settings.endpoint = TextEdit::new(&p.base_url);
                app.assistant.provider = Some(p);
                reload(app);
            }
            Err(e) => app.toast(t!("error.provider_save", error = e), true),
        })
    });
}

fn use_custom_model(app: &mut App) {
    let model = app.settings.custom_model.text.trim().to_string();
    if model.is_empty() {
        return;
    }
    app.settings.custom_model.clear();
    patch_active(app, move |id| ProviderPatch { id, default_model: Some(model), ..Default::default() });
}

/// `saveEndpoint`: a changed, non-empty address is written; anything else is left.
fn save_endpoint(app: &mut App) {
    let next = app.settings.endpoint.text.trim().to_string();
    let current = app.settings.providers.iter().find(|(p, _)| p.is_active).map(|(p, _)| p.base_url.clone());
    if next.is_empty() || current.as_deref() == Some(next.as_str()) {
        return;
    }
    patch_active(app, move |id| ProviderPatch { id, base_url: Some(next), ..Default::default() });
}

fn same_as_chat() -> &'static str {
    t!("assistant.same_as_chat")
}

fn model_select(
    s: &SettingsView,
    dark: bool,
    which: &'static str,
    label: &str,
    options: &[String],
    current: &str,
    layer: &mut Vec<El>,
) -> El {
    rune_kit::Select::new(format!("settings-{which}"), options)
        .current(Some(current))
        .label(label)
        .width(280.0)
        .open(s.select_open == Some(which))
        .on_toggle(move |app: &mut App| {
            app.settings.select_open = if app.settings.select_open == Some(which) { None } else { Some(which) };
        })
        .on_close(|app: &mut App| app.settings.select_open = None)
        .on_choose(move |app: &mut App, v: &str, _| {
            let v = v.to_string();
            match which {
                "model" => {
                    patch_active(app, move |id| ProviderPatch { id, default_model: Some(v), ..Default::default() })
                }
                _ => {
                    let v = if v == same_as_chat() { String::new() } else { v };
                    patch_active(app, move |id| match which {
                        "thinking-model" => ProviderPatch { id, thinking_model: Some(v), ..Default::default() },
                        _ => ProviderPatch { id, writing_model: Some(v), ..Default::default() },
                    })
                }
            }
        })
        .build(&rune_kit::Kit::neutral(dark), layer)
}

pub(crate) fn settings_row(t: &Theme, label: &str, description: &str, control: El) -> El {
    row()
        .w_full()
        .gap(16.0)
        .px(16.0)
        .py(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(label.to_string()).font(ui::LABEL).color(t.text1))
                .child(text(description.to_string()).font(ui::SMALL).color(t.text3).wrap()),
        )
        .child(control)
}

/// Rows in one bordered card, a hairline between each two, as the web's `SettingsGroup`.
pub(crate) fn card(t: &Theme, key: &str, rows: impl IntoIterator<Item = El>) -> El {
    let mut card = col().key(key).w_full().radius(8.0).border(1.0, t.border).clip_rounded(8.0);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            card = card.child(el().h(1.0).w_full().fill(t.border).a11y_hidden());
        }
        card = card.child(r);
    }
    card
}

/// The web Assistant panel's rows for the active provider: Model, Use another model,
/// Thinking model, Writing model, Endpoint (or Command for a CLI).
fn active_provider(app: &App, k: &Kit, p: &Provider, layer: &mut Vec<El>) -> El {
    let t = &app.theme;
    let s = &app.settings;
    let models = crate::assistant::chat_models(p, &app.assistant);
    let mut roles: Vec<String> = vec![same_as_chat().to_string()];
    for m in [&p.thinking_model, &p.writing_model].into_iter().cloned().chain(models.iter().cloned()) {
        if !m.is_empty() && !roles.contains(&m) {
            roles.push(m);
        }
    }
    let role = |m: &str| if m.is_empty() { same_as_chat().to_string() } else { m.to_string() };
    let puter = p.base_url.contains("api.puter.com/puterai/openai/v1");
    let cli = p.protocol == Protocol::Cli;
    let rows = col()
        .w_full()
        .child(settings_row(
            t,
            t!("assistant.model"),
            t!("assistant.model.note"),
            model_select(s, app.theme.dark, "model", t!("assistant.model"), &models, &p.default_model, layer),
        ))
        .child(settings_row(
            t,
            t!("assistant.other_model"),
            if puter { t!("assistant.other_model.puter") } else { t!("assistant.other_model.note") },
            row()
                .gap(8.0)
                .child(
                    TextInput::new(&s.custom_model)
                        .placeholder(if puter { t!("assistant.other_model.puter_example") } else { "provider/model" })
                        .label(t!("assistant.other_model"))
                        .width(Some(220.0))
                        .on_edit(|app: &mut App| &mut app.settings.custom_model)
                        .on_submit(|app: &mut App, _| use_custom_model(app))
                        .build(k)
                        .key("custom-model"),
                )
                .child(ui::primary(t, "custom-model-use", t!("common.use"), |app, _| use_custom_model(app))),
        ))
        .child(settings_row(
            t,
            t!("assistant.thinking"),
            t!("assistant.thinking.note"),
            model_select(
                s,
                app.theme.dark,
                "thinking-model",
                t!("assistant.thinking"),
                &roles,
                &role(&p.thinking_model),
                layer,
            ),
        ))
        .child(settings_row(
            t,
            t!("assistant.writing"),
            t!("assistant.writing.note"),
            model_select(
                s,
                app.theme.dark,
                "writing-model",
                t!("assistant.writing"),
                &roles,
                &role(&p.writing_model),
                layer,
            ),
        ))
        .child(settings_row(
            t,
            if cli { t!("assistant.command") } else { t!("assistant.endpoint") },
            if cli { t!("assistant.command.note") } else { t!("assistant.endpoint.note") },
            row()
                .gap(8.0)
                .child(
                    TextInput::new(&s.endpoint)
                        .placeholder(if cli { "/path/to/tool run --format json" } else { "https://api.example.com/v1" })
                        .label(if cli { t!("assistant.command") } else { t!("assistant.endpoint") })
                        .width(Some(320.0))
                        .on_edit(|app: &mut App| &mut app.settings.endpoint)
                        .on_submit(|app: &mut App, _| save_endpoint(app))
                        .build(k)
                        .key("endpoint"),
                )
                .child(ui::button(t, "endpoint-save", t!("common.save"), |app, _| save_endpoint(app))),
        ))
        .child(if cli {
            let ready = s.providers.iter().any(|(q, ready)| q.id == p.id && *ready);
            settings_row(
                t,
                t!("assistant.auth"),
                t!("assistant.auth.note"),
                ui::pill(
                    t,
                    "provider-auth",
                    if ready { t!("assistant.auth.ready") } else { t!("assistant.auth.login") },
                    ready.then_some(true),
                ),
            )
        } else {
            stored_key(app)
        });
    card(t, "active-provider", [rows])
}

/// "Stored key": the key saved in this session, masked until revealed. The vault is never
/// read back; a key saved in an earlier session shows only as a mask, as on the web.
fn stored_key(app: &App) -> El {
    let t = &app.theme;
    let s = &app.settings;
    let shown = match &s.session_key {
        Some(key) if s.key_visible => key.clone(),
        Some(_) => "\u{2022}".repeat(12),
        None => {
            "sk-\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}".into()
        }
    };
    let mut control = row()
        .gap(6.0)
        .center_y()
        .child(text(shown).key("stored-key").font(ui::MONO).color(t.text1).a11y_hidden())
        .child(ui::button(
            t,
            "stored-key-show",
            if s.key_visible { t!("assistant.key.hide") } else { t!("assistant.key.show") },
            |app, _| app.settings.key_visible = !app.settings.key_visible,
        ));
    if let Some(key) = s.session_key.clone() {
        control = control.child(ui::button(t, "stored-key-copy", t!("assistant.key.copy"), move |app, tx| {
            tx.copy_secret(key.clone(), std::time::Duration::from_secs(60));
            app.toast(t!("assistant.key.copied"), false);
        }));
    }
    settings_row(t, t!("assistant.key.stored"), t!("assistant.key.stored.note"), control)
}

/// The `.assistant-notes` reassurances at the top of the Assistant page, one quiet line each
/// with its icon, and the way to the Local tools group.
fn assistant_notes(app: &App, cli: bool) -> El {
    let t = &app.theme;
    let note = |icon: &'static rune::Icon, title: &str, body: &str| {
        row().gap(10.0).grow(1.0).min_w(0.0).child(rune::icon(icon, 16.0).color(t.publish).a11y_hidden()).child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.to_string()).font(ui::LABEL).color(t.text1))
                .child(text(body.to_string()).font(ui::SMALL).color(t.text3).wrap()),
        )
    };
    let mut notes =
        row().key("assistant-notes").role("note").w_full().gap(20.0).padding(16.0).radius(8.0).fill(t.sidebar);
    if !cli {
        notes = notes.child(note(&icons::CHECK, t!("assistant.note.vault"), t!("assistant.note.vault.body")));
    }
    notes.child(note(&icons::CLOUD, t!("assistant.note.local"), t!("assistant.note.local.body"))).child(ui::button(
        t,
        "notes-local-tools",
        t!("assistant.local"),
        |_, tx| tx.scroll_into_view("local-tools"),
    ))
}

/// The "Local tools" group: the scan switch, what was found, and each tool's Use.
fn local_tools(app: &App) -> El {
    let t = &app.theme;
    let s = &app.settings;
    let mut body = col().key("local-tools").w_full().gap(10.0).child(toggle_row(
        t,
        "local-tools-scan",
        t!("assistant.local.scan"),
        !s.scan_off,
        |app| {
            app.settings.scan_off = !app.settings.scan_off;
            if app.settings.scan_off {
                app.local_tools = Some(Vec::new());
            } else {
                crate::onboarding::detect(app);
            }
        },
    ));
    if s.scan_off {
        return section(t, t!("assistant.local"), body);
    }
    let found = app.local_tools.as_deref().unwrap_or_default();
    body = body.child(settings_row(
        t,
        t!("assistant.local.here"),
        if found.is_empty() { t!("assistant.local.here.none") } else { t!("assistant.local.here.found") },
        ui::pill(
            t,
            "local-tools-found",
            &if found.is_empty() {
                t!("assistant.local.none").to_string()
            } else {
                tp!("assistant.local.found", found.len())
            },
            None,
        ),
    ));
    let active = s.providers.iter().find(|(p, _)| p.is_active).map(|(p, _)| p.id.clone());
    for tool in found {
        let n = tool.models.len();
        let what = if n > 0 {
            tp!("assistant.local.models", n)
        } else if !tool.exec.is_empty() {
            t!("assistant.local.cli").to_string()
        } else {
            t!("assistant.local.cli_only").to_string()
        };
        let version = (!tool.version.is_empty()).then(|| format!("v{}", tool.version));
        let place = if !tool.command.is_empty() {
            tool.command.clone()
        } else if n > 0 {
            "running".into()
        } else {
            String::new()
        };
        let line: Vec<String> =
            [Some(what), version, Some(place)].into_iter().flatten().filter(|s| !s.is_empty()).collect();
        let routable = n > 0 || !tool.exec.is_empty();
        let adopted =
            active.as_deref() == Some(tool.id.as_str()) && !(tool.base_url.is_empty() && tool.exec.is_empty());
        let key = format!("local-tool-{}", tool.id);
        let control = if routable {
            let picked = tool.clone();
            ui::button(
                t,
                &key,
                if adopted { t!("assistant.local.refresh") } else { t!("common.use") },
                move |app, _| crate::onboarding::adopt(app, picked.clone()),
            )
        } else {
            ui::pill(t, &key, t!("assistant.local.unroutable"), None)
        };
        body = body.child(settings_row(t, &tool.label, &line.join(" · "), control));
    }
    section(
        t,
        t!("assistant.local"),
        col().gap(6.0).child(text(t!("assistant.local.note")).font(ui::SMALL).color(t.text3)).child(body),
    )
}

/// `connectOpenRouter`: the browser sign-in (`quill_core::openrouter::connect`), which
/// stores the key it receives and makes OpenRouter the active provider.
pub(crate) fn connect_openrouter(app: &mut App) {
    app.settings.openrouter = SignIn::Waiting;
    crate::connectors::spawn(
        app,
        |pool, outbox| async move {
            quill_core::openrouter::connect(&pool, crate::connectors::opener(outbox)).await.map_err(|e| e.to_string())
        },
        |app: &mut App, got| match got {
            Ok(p) => {
                app.settings.openrouter = SignIn::Idle;
                crate::provider_setup::signed_in(app, &p);
                app.assistant.provider = Some(p);
                reload(app);
            }
            Err(e) => {
                app.settings.openrouter = SignIn::Failed;
                app.toast(e, true);
            }
        },
    );
}

pub(crate) fn section(t: &Theme, title: &str, body: El) -> El {
    col().w_full().gap(10.0).child(text(title.to_string()).font(ui::GROUP).color(t.text1)).child(body)
}

fn add_tile(t: &Theme, key: &str, brand: Option<&'static str>, label: &str, open: impl Fn(&mut App) + 'static) -> El {
    row()
        .key(key.to_string())
        .role("button")
        .label(t!("assistant.preset.label", name = label))
        .focusable(true)
        .w(176.0)
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .fill(t.main)
        .border(1.0, t.border)
        .hover_border(t.border_strong)
        .hover_scale(1.02)
        .press_scale(0.98)
        .focus_ring(2.0, 1.0, t.focus)
        .pressable_app(move |app: &mut App| open(app))
        .child(crate::brands::mark(t, brand, label, 32.0))
        .child(text(label.to_string()).font(ui::LABEL).color(t.text1).grow(1.0).truncate().a11y_hidden())
        .child(rune::icon(&icons::PLUS, 14.0).color(t.text3).a11y_hidden())
}

fn provider_card(app: &App, p: &Provider, has_key: bool) -> El {
    let t = &app.theme;
    let s = &app.settings;
    let id = p.id.clone();
    let cli = p.protocol == Protocol::Cli;
    let brand = crate::brands::which(&p.id).or_else(|| crate::brands::which(&p.base_url));
    let host = p
        .base_url
        .split_once("://")
        .map_or(p.base_url.as_str(), |(_, r)| r)
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let model =
        if p.default_model.is_empty() { t!("assistant.provider.nomodel").to_string() } else { p.default_model.clone() };
    let (status, ok) = if cli {
        (t!("assistant.provider.cli").to_string(), Some(true))
    } else if has_key {
        (t!("assistant.provider.key").to_string(), Some(true))
    } else if local(&p.base_url) {
        ("On this machine".to_string(), Some(true))
    } else {
        ("Needs a key".to_string(), Some(false))
    };
    let confirming = s.removing.as_deref() == Some(p.id.as_str());
    let (use_id, edit_id, rm_id, yes_id) = (id.clone(), id.clone(), id.clone(), id.clone());
    let mut actions = row().gap(6.0).center_y();
    let usable = ready(p, has_key);
    actions = if p.is_active {
        actions.child(ui::pill(t, &format!("active-{id}"), t!("assistant.provider.active"), Some(true)))
    } else if usable {
        actions.child(ui::button(t, &format!("activate-{id}"), t!("assistant.provider.use"), move |app, _| {
            activate(app, use_id.clone())
        }))
    } else {
        actions.child(ui::primary(t, &format!("finish-{id}"), "Finish setup", move |app, _| {
            crate::provider_setup::edit(app, &use_id)
        }))
    };
    if !cli {
        actions = actions.child(ui::button(
            t,
            &format!("setup-{id}"),
            if has_key { "Manage" } else { "Set up" },
            move |app, _| crate::provider_setup::edit(app, &edit_id),
        ));
    }
    actions = actions.child(ui::icon_button(
        t,
        &format!("remove-provider-{id}"),
        &icons::TRASH,
        &format!("Remove {}", p.label),
        move |app, _| app.settings.removing = Some(rm_id.clone()),
    ));
    let mut card = col()
        .key(format!("provider-{id}"))
        .role("listitem")
        .label(p.label.clone())
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(t.main)
        .border(if p.is_active { 1.5 } else { 1.0 }, if p.is_active { t.accent } else { t.border })
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .flex_wrap()
                .child(crate::brands::mark(t, brand, &p.label, 36.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(160.0)
                        .gap(3.0)
                        .child(text(p.label.clone()).font(ui::LABEL).color(t.text1).truncate())
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .flex_wrap()
                                .child(
                                    text(format!("{host} · {model}"))
                                        .font(ui::SMALL)
                                        .color(t.text3)
                                        .truncate()
                                        .max_w(320.0),
                                )
                                .child(ui::pill(t, &format!("status-{id}"), &status, ok)),
                        ),
                )
                .child(actions),
        );
    if confirming {
        card = card.child(
            row()
                .key(format!("remove-confirm-{id}"))
                .role("alert")
                .w_full()
                .gap(10.0)
                .padding(12.0)
                .center_y()
                .flex_wrap()
                .radius(8.0)
                .fill(t.danger.alpha(0.08))
                .child(
                    text(if cli {
                        format!("Remove {}? You can add it again from Local tools.", p.label)
                    } else {
                        format!("Remove {}? Its key is deleted from the keychain too.", p.label)
                    })
                    .font(ui::SMALL)
                    .color(t.text1)
                    .wrap()
                    .grow(1.0)
                    .min_w(200.0),
                )
                .child(ui::button(t, "remove-provider-cancel", t!("common.cancel"), |app, _| {
                    app.settings.removing = None
                }))
                .child(ui::danger(t, "remove-provider-confirm", "Remove", move |app, _| {
                    crate::provider_setup::remove(app, yes_id.clone())
                })),
        );
    }
    card
}

fn assistant_tab(app: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let t = &app.theme;
    let s = &app.settings;
    let mut list = col().key("provider-list").role("list").w_full().gap(10.0);
    if s.providers.is_empty() {
        list = list.child(
            col()
                .key("provider-empty")
                .w_full()
                .padding(20.0)
                .gap(6.0)
                .radius(12.0)
                .border(1.0, t.border)
                .border_dash(5.0, 4.0)
                .child(text(t!("assistant.providers.empty")).font(ui::LABEL).color(t.text1))
                .child(text("Setting one up takes a minute.").font(ui::SMALL).color(t.text3)),
        );
    }
    for (p, has_key) in &s.providers {
        list = list.child(provider_card(app, p, *has_key));
    }
    let mut presets =
        row().key("provider-presets").role("group").label(t!("assistant.add")).gap(10.0).flex_wrap().w_full();
    for &(key, label, ..) in &PRESETS {
        presets = presets.child(add_tile(t, &format!("preset-{key}"), Some(key), label, move |app| {
            crate::provider_setup::start(app, key)
        }));
    }
    presets = presets.child(add_tile(t, "preset-custom", None, "Own server", crate::provider_setup::start_custom));
    let active = s.providers.iter().find(|(p, _)| p.is_active).map(|(p, _)| p);
    let cli = active.is_some_and(|p| p.protocol == Protocol::Cli);
    let mut page =
        col().w_full().gap(28.0).child(assistant_notes(app, cli)).child(section(t, t!("assistant.providers"), list));
    if let Some(p) = active {
        page = page.child(section(
            t,
            &t!("assistant.provider.settings", name = p.label),
            active_provider(app, k, p, layer),
        ));
    }
    page.child(section(
        t,
        t!("assistant.add"),
        col()
            .gap(8.0)
            .child(
                text("Each one opens a short guided setup: connect it, choose its model, done.")
                    .font(ui::SMALL)
                    .color(t.text3),
            )
            .child(presets),
    ))
    .child(local_tools(app))
}

fn appearance_tab(app: &App, k: &Kit) -> El {
    let t = &app.theme;
    let font = app.settings.settings.as_ref().map(|s| s.font.as_str()).unwrap_or("Arial");
    let mut fonts =
        row().key("reading-fonts").role("radiogroup").label(t!("appearance.font")).gap(8.0).flex_wrap().w_full();
    for name in ["Arial", "Funnel Display", "Inter", "Georgia", "DM Mono"] {
        let on = font == name;
        fonts = fonts.child(
            row()
                .key(format!("font-{name}"))
                .role("radio")
                .label(name)
                .checked(on)
                .focusable(true)
                .h(40.0)
                .px(14.0)
                .center_y()
                .radius(8.0)
                .border(1.0, if on { t.accent } else { t.border })
                .press_scale(0.97)
                .hover(t.hover)
                .focus_ring(2.0, 1.0, t.focus)
                .pressable_app(move |app: &mut App| {
                    patch(app, SettingsPatch { font: Some(name.to_string()), ..Default::default() })
                })
                .child(ui::selection_slot(t, "reading-font", 8.0, on))
                .child(text(name).font(ui::prose(crate::fonts::reading(name))).color(t.text1).a11y_hidden()),
        );
    }
    col()
        .w_full()
        .gap(28.0)
        .child(col().w_full().fill(t.main).pb(4.0).sticky_top(0.0).child(appearance_preview(app)))
        .child(crate::theme_editor::view(app))
        .child(section(t, t!("appearance.font"), fonts))
        .child(section(t, t!("appearance.density"), density_cards(app)))
        .child(section(t, t!("appearance.background"), crate::backgrounds::picker(app, k)))
}

/// A small kahku drawn with everything Appearance sets: the theme, the reading font, the
/// paper texture, the wallpaper with its panel opacity and dim, and the library density.
/// It stays at the top of the page while the controls below it scroll, so every change
/// shows here at once, even while Settings covers the app.
fn appearance_preview(app: &App) -> El {
    let t = &app.theme;
    let w = &app.writing;
    let narrow = app.width < 800.0;
    let bar = |width: f32, colour: rune::Color| {
        el().w(if narrow { width * 0.55 } else { width }).h(4.0).radius(2.0).fill(colour)
    };
    let sidebar = col()
        .w(if narrow { 72.0 } else { 128.0 })
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .fill(crate::backgrounds::surface(app, t.sidebar))
        .child(text("kahku").font(ui::LABEL).color(t.text1))
        .child(bar(72.0, t.text2))
        .child(bar(56.0, t.text3))
        .child(bar(64.0, t.text3));
    let (per_row, tile_w, tile_h) = match (narrow, app.library.compact) {
        (true, _) => (3, 32.0, 14.0),
        (false, true) => (6, 28.0, 12.0),
        (false, false) => (4, 40.0, 16.0),
    };
    let mut tiles = row().gap(if app.library.compact { 6.0 } else { 10.0 });
    for _ in 0..per_row {
        tiles = tiles.child(el().w(tile_w).h(tile_h).radius(4.0).fill(t.main).border(1.0, t.border));
    }
    let page = col()
        .w_full()
        .padding(10.0)
        .gap(4.0)
        .radius(6.0)
        .child(
            text(t!("appearance.preview.title"))
                .font(rune::TextStyle { size: 15.0, weight: 700.0, ..ui::prose(w.reading) })
                .color(t.text1),
        )
        .child({
            let (sample, link, mark) =
                (t!("appearance.preview.sample"), t!("appearance.preview.link"), t!("appearance.preview.mark"));
            let line = format!("{sample} {link} {mark}");
            let link_at = sample.len() + 1;
            let mark_at = link_at + link.len() + 1;
            let mut linked = rune::Span::new(link_at, link_at + link.len());
            linked.color = Some(t.accent);
            linked.underline = Some(t.accent);
            let mut marked = rune::Span::new(mark_at, line.len());
            marked.color = Some(t.highlight_ink);
            marked.bg = Some(t.highlight_bg);
            marked.bg_pad = ui::MARK_PAD;
            rune::rich(line, vec![linked, marked])
                .font(rune::TextStyle { size: 12.0, ..ui::prose(w.reading) })
                .color(t.prose)
                .wrap()
        });
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(12.0)
        .gap(10.0)
        .fill(crate::backgrounds::surface(app, t.main))
        .child(crate::backgrounds::textured(app, page, "preview-texture", None))
        .child(tiles);
    let chat = col()
        .w(110.0)
        .h_full()
        .padding(12.0)
        .gap(8.0)
        .fill(crate::backgrounds::surface(app, t.chat))
        .child(el().w(74.0).h(22.0).radius(8.0).fill(t.active))
        .child(el().w(58.0).h(22.0).radius(8.0).fill(t.hover).self_end());
    let scene = row().w_full().min_h(150.0).child(sidebar).child(main).children((!narrow).then_some(chat));
    col()
        .key("appearance-preview")
        .role("img")
        .label(t!("appearance.preview.label"))
        .w_full()
        .gap(8.0)
        .padding(10.0)
        .radius(14.0)
        .fill(t.main)
        .border(1.0, t.border)
        .shadow(6.0, 24.0, rune::Color::BLACK.alpha(if t.dark { 0.35 } else { 0.12 }))
        .child(
            col()
                .w_full()
                .radius(8.0)
                .clip_rounded(8.0)
                .fill(t.backdrop)
                .a11y_hidden()
                .child(crate::backgrounds::over_wallpaper(app, scene, "preview-wallpaper", 0.0)),
        )
        .child(text(t!("appearance.preview.note")).font(ui::SMALL).color(t.text3).px(4.0))
}

/// `DENSITIES`, each drawn as `DensityThumb` draws it: two rows of tiles at the grid's two measures.
fn densities() -> [(&'static str, &'static str, &'static str); 2] {
    [
        ("comfortable", t!("appearance.density.comfortable"), t!("appearance.density.comfortable.note")),
        ("compact", t!("appearance.density.compact"), t!("appearance.density.compact.note")),
    ]
}

fn density_cards(app: &App) -> El {
    let t = &app.theme;
    let current = app.settings.settings.as_ref().map(|s| s.density.as_str()).unwrap_or("comfortable");
    let mut cards = row().key("density-cards").role("radiogroup").label(t!("appearance.density")).gap(12.0);
    for (id, name, note) in densities() {
        let on = current == id;
        let (per_row, w, h, gap) = if id == "compact" { (4, 27.0, 17.0, 5.0) } else { (3, 40.0, 24.0, 11.0) };
        let mut thumb = col().gap(7.0).padding(11.0).radius(7.0).fill(t.sidebar).a11y_hidden();
        for _ in 0..2 {
            let mut tiles = row().gap(gap);
            for _ in 0..per_row {
                tiles = tiles.child(el().w(w).h(h).radius(2.0).fill(t.main).border(1.0, t.border));
            }
            thumb = thumb.child(tiles);
        }
        cards = cards.child(
            col()
                .key(format!("density-{id}-card"))
                .role("radio")
                .label(name)
                .checked(on)
                .focusable(true)
                .w(194.0)
                .padding(10.0)
                .gap(6.0)
                .radius(6.0)
                .border(if on { 2.0 } else { 1.0 }, if on { t.accent } else { t.border })
                .press_scale(0.97)
                .hover(t.hover)
                .focus_ring(2.0, 1.0, t.focus)
                .pressable_app(move |app: &mut App| {
                    patch(app, SettingsPatch { density: Some(id.to_string()), ..Default::default() })
                })
                .child(ui::check_badge(t, on).absolute(160.0, 18.0))
                .child(thumb)
                .child(text(name).font(ui::LABEL).color(t.text1).a11y_hidden())
                .child(text(note).font(ui::SMALL).color(t.text3).wrap().a11y_hidden()),
        );
    }
    col().gap(10.0).child(text(t!("appearance.density.note")).font(ui::SMALL).color(t.text2)).child(cards)
}

pub(crate) fn toggle_row(t: &Theme, key: &str, label: &str, on: bool, flip: impl Fn(&mut App) + 'static) -> El {
    described_toggle(t, key, label, "", on, flip)
}

/// A switch as one row: its label and what it does on the left, the switch on the right, the
/// whole row pressable and announced as a switch.
fn described_toggle(
    t: &Theme,
    key: &str,
    label: &str,
    description: &str,
    on: bool,
    flip: impl Fn(&mut App) + 'static,
) -> El {
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(text(label.to_string()).font(ui::LABEL).color(t.text1));
    if !description.is_empty() {
        words = words.child(text(description.to_string()).font(ui::SMALL).color(t.text3).wrap());
    }
    row()
        .key(key)
        .role("switch")
        .label(label)
        .checked(on)
        .focusable(true)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .hover(t.hover)
        .focus_ring(2.0, -2.0, t.focus)
        .pressable_app(flip)
        .child(words.a11y_hidden())
        .child(ui::switch(t, on))
}

type WritingToggle = (&'static str, &'static str, &'static str, bool, fn(bool) -> SettingsPatch);

fn writing_tab(app: &App) -> El {
    let t = &app.theme;
    let Some(s) = &app.settings.settings else { return text(t!("settings.loading")).font(ui::BODY).color(t.text3) };
    let toggles = |rows: &[WritingToggle]| {
        rows.iter()
            .map(|&(key, label, note, on, make)| {
                described_toggle(t, key, label, note, on, move |app| patch(app, make(!on)))
            })
            .collect::<Vec<_>>()
    };
    let editing: [WritingToggle; 4] = [
        ("set-autosave", t!("writing.autosave"), t!("writing.autosave.note"), s.autosave, |v| SettingsPatch {
            autosave: Some(v),
            ..Default::default()
        }),
        ("set-spellcheck", t!("writing.spellcheck"), t!("writing.spellcheck.note"), s.spellcheck, |v| SettingsPatch {
            spellcheck: Some(v),
            ..Default::default()
        }),
        ("set-wordcount", t!("writing.wordcount"), t!("writing.wordcount.note"), s.word_count, |v| SettingsPatch {
            word_count: Some(v),
            ..Default::default()
        }),
        ("set-tidy", t!("writing.tidy"), t!("writing.tidy.note"), s.format_on_import, |v| SettingsPatch {
            format_on_import: Some(v),
            ..Default::default()
        }),
    ];
    let assisting: [WritingToggle; 2] = [
        ("set-completions", t!("writing.completions"), t!("writing.completions.note"), s.completions, |v| {
            SettingsPatch { completions: Some(v), ..Default::default() }
        }),
        ("set-voice", t!("writing.voice"), t!("writing.voice.note"), s.natural_voice, |v| SettingsPatch {
            natural_voice: Some(v),
            ..Default::default()
        }),
    ];
    let mut pause = Vec::new();
    for delay in [600_i64, 900, 1400] {
        let on = s.completion_delay == delay;
        let label = if delay < 1000 {
            t!("writing.pause.ms", n = delay)
        } else {
            t!("writing.pause.s", n = crate::i18n::I18N.decimal(delay as f64 / 1000.0, 1))
        };
        pause.push(ui::segment(
            t,
            "completion-pause",
            &format!("completion-pause-{delay}"),
            &label,
            on,
            move |app, _| patch(app, SettingsPatch { completion_delay: Some(delay), ..Default::default() }),
        ));
    }
    let mut assistant_rows = toggles(&assisting);
    assistant_rows.insert(
        1,
        settings_row(
            t,
            t!("writing.pause"),
            t!("writing.pause.note"),
            ui::segmented(t, "completion-pause", t!("writing.pause"), pause),
        ),
    );
    let motion: [WritingToggle; 1] =
        [("set-motion", t!("writing.motion"), t!("writing.motion.note"), s.reduce_motion, |v| SettingsPatch {
            reduce_motion: Some(v),
            ..Default::default()
        })];
    col()
        .w_full()
        .gap(24.0)
        .child(section(t, t!("writing.group.editing"), card(t, "writing-toggles", toggles(&editing))))
        .child(section(t, t!("writing.group.assistant"), card(t, "writing-assistant", assistant_rows)))
        .child(section(t, t!("writing.group.accessibility"), card(t, "writing-access", toggles(&motion))))
        .child(writing_profile(app, &s.writing_profile))
        .child(crate::styles::section(app))
}

/// A language's name in the language the interface is in now.
fn language_name(id: &str) -> &'static str {
    match id {
        "fr" => t!("language.name.fr"),
        "es" => t!("language.name.es"),
        "de" => t!("language.name.de"),
        "ar" => t!("language.name.ar"),
        _ => t!("language.name.en"),
    }
}

/// The Language page: follow the system, or one of the languages kahku comes in, each named
/// in its own language. Documents keep the language they are written in.
fn language_tab(app: &App) -> El {
    let t = &app.theme;
    let chosen = app.settings.settings.as_ref().map(|s| s.language.as_str()).unwrap_or("");
    let current = crate::i18n::I18N.info();
    let choice = |key: String, label: String, note: String, on: bool, id: &'static str| {
        row()
            .key(key)
            .role("radio")
            .label(label.clone())
            .checked(on)
            .focusable(true)
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .hover(t.hover)
            .focus_ring(2.0, -2.0, t.focus)
            .pressable_app(move |app: &mut App| {
                crate::i18n::apply(id);
                patch(app, SettingsPatch { language: Some(id.to_string()), ..Default::default() });
            })
            .child(ui::radio(t, on))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .a11y_hidden()
                    .child(text(label).font(ui::LABEL).color(t.text1))
                    .child(text(note).font(ui::SMALL).color(t.text3)),
            )
    };
    let mut rows = vec![choice(
        "language-system".into(),
        t!("language.system").to_string(),
        t!("language.system.note", name = current.label()),
        chosen.is_empty(),
        "",
    )];
    for info in crate::i18n::languages() {
        let id = info.id();
        rows.push(choice(
            format!("language-{id}"),
            info.label().to_string(),
            language_name(id).to_string(),
            chosen == id,
            id,
        ));
    }
    col()
        .w_full()
        .gap(12.0)
        .child(card(t, "languages", rows).role("radiogroup").label(t!("settings.tab.language")))
        .child(text(t!("language.documents")).font(ui::SMALL).color(t.text3).wrap())
}

/// The "Writing profile" group: what the stored profile measured, or why there is none.
fn writing_profile(app: &App, stored: &str) -> El {
    use crate::profile::Study;
    let t = &app.theme;
    let studying = app.settings.study == Study::Studying;
    let button = if studying {
        ui::button(t, "profile-refresh", t!("profile.studying"), |_, _| {})
    } else {
        ui::button(t, "profile-refresh", t!("profile.refresh"), |app, _| crate::profile::study(app))
    };
    let mut body = col().key("writing-profile").w_full().gap(8.0).child(
        row()
            .w_full()
            .gap(16.0)
            .child(text(t!("profile.note")).font(ui::SMALL).color(t.text3).wrap().grow(1.0))
            .child(button),
    );
    if let crate::profile::Study::Failed(e) = &app.settings.study {
        body = body.child(text(e.clone()).key("profile-error").role("alert").font(ui::SMALL).color(t.danger).wrap());
    }
    let saved: Option<serde_json::Value> =
        serde_json::from_str(stored).ok().filter(|v: &serde_json::Value| v.is_object());
    body = body.child(match saved {
        Some(p) => {
            let number = |v: &serde_json::Value| match v {
                serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
                serde_json::Value::String(s) => s.trim().parse().unwrap_or(0.0),
                _ => 0.0,
            };
            let plain = |v: f64| if v.fract() == 0.0 { format!("{v:.0}") } else { v.to_string() };
            let score = match &p["natural_voice_score"] {
                serde_json::Value::Null => "0".to_string(),
                serde_json::Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let metrics = [
                (plain(number(&p["documents"])), "documents"),
                (crate::usage::grouped(number(&p["words"])), "words"),
                (plain(number(&p["mean_sentence_words"])), t!("profile.metric.sentence")),
                (plain(number(&p["contractions_per_1000_words"])), "contractions/1k"),
                (score, t!("profile.metric.voice")),
            ];
            let mut line = row().key("profile-metrics").gap(14.0).center_y().flex_wrap();
            for (value, label) in metrics {
                line = line.child(
                    row()
                        .gap(4.0)
                        .child(text(value).font(ui::LABEL).color(t.text1))
                        .child(text(label).font(ui::SMALL).color(t.text3)),
                );
            }
            line.child(ui::button(t, "profile-forget", t!("profile.forget"), |app, _| {
                patch(app, SettingsPatch { writing_profile: Some(String::new()), ..Default::default() })
            }))
        }
        None => text(t!("profile.empty")).key("profile-empty").font(ui::SMALL).color(t.text3).wrap(),
    });
    section(t, t!("profile.title"), body)
}

/// Puts `line` under the last row of `rows`, as that row's detail rather than a row of its own.
fn attach(rows: &mut Vec<El>, line: El) {
    if let Some(last) = rows.pop() {
        rows.push(col().w_full().child(last).child(line));
    }
}

fn detail(t: &Theme, line: String) -> El {
    text(line).font(ui::SMALL).color(t.text3).wrap().selectable(true).px(16.0).pb(12.0)
}

/// `SystemPanel`: what this installation can actually do right now.
/// The updater's state and the one action it offers: check now, or restart to finish.
fn updates_row(app: &App) -> El {
    let t = &app.theme;
    let (line, action) = match crate::updates::status(app) {
        crate::updates::Status::Off => (t!("system.updates.off").to_string(), el()),
        crate::updates::Status::Line(line) => (line, el()),
        crate::updates::Status::CanCheck(line) => {
            (line, ui::button(t, "updates-check", t!("system.updates.check"), |app, _| crate::updates::check(app)))
        }
        crate::updates::Status::Ready(line) => (
            line,
            ui::primary(t, "updates-restart", t!("system.updates.restart"), |app, _| crate::updates::restart(app)),
        ),
    };
    settings_row(t, "kahku", &line, action)
}

/// One model's row: loaded or not, with the reason when not.
fn model_row(
    app: &App,
    key: &str,
    title: &str,
    ready: &str,
    missing: &str,
    state: Option<&serde_json::Value>,
) -> Vec<El> {
    let t = &app.theme;
    let ok = state.and_then(|m| m["ready"].as_bool());
    let (text, chip) = if app.settings.system.checking {
        (t!("system.models.checking"), t!("system.chip.checking"))
    } else {
        match ok {
            Some(true) => (ready, t!("system.chip.ready")),
            Some(false) => (missing, t!("system.chip.unavailable")),
            None => (t!("system.models.checking"), t!("system.chip.unknown")),
        }
    };
    let mut rows = vec![settings_row(t, title, text, ui::pill(t, key, chip, ok))];
    if let Some(reason) = state.and_then(|m| m["detail"].as_str()).filter(|d| !d.is_empty() && ok == Some(false)) {
        attach(&mut rows, detail(t, reason.to_string()));
    }
    rows
}

fn system_tab(app: &App) -> El {
    let t = &app.theme;
    let check = &app.settings.system;
    let checking = check.checking;
    let report = check.report.as_ref();
    let note = col()
        .role("note")
        .gap(4.0)
        .padding(14.0)
        .radius(8.0)
        .border(1.0, t.border)
        .child(text(t!("system.note")).font(ui::LABEL).color(t.text1))
        .child(text(t!("system.note.body")).font(ui::SMALL).color(t.text2).wrap());
    let search = report.map(|r| &r["search"]).filter(|s| !s.is_null());
    let search_ok = search.and_then(|s| s["ok"].as_bool());
    let search_text = match search_ok {
        _ if checking => t!("system.search.checking"),
        Some(true) => t!("system.search.ok"),
        Some(false) => t!("system.search.none"),
        None => t!("system.search.checking"),
    };
    let search_chip = match search_ok {
        _ if checking => t!("system.chip.checking"),
        Some(true) => t!("system.chip.ready"),
        Some(false) => t!("system.chip.unavailable"),
        None => t!("system.chip.unknown"),
    };
    let mut services = vec![settings_row(
        t,
        t!("system.search"),
        search_text,
        row().gap(8.0).center_y().child(ui::pill(t, "system-search", search_chip, search_ok)).child(if checking {
            ui::button(t, "system-check", t!("system.search.again"), |_, _| {})
        } else {
            ui::button(t, "system-check", t!("system.search.again"), |app, _| load_system(app))
        }),
    )];
    if let Some(s) = search.filter(|_| !checking) {
        let line = if search_ok == Some(true) {
            t!("system.search.results", results = tp!("system.search.count", s["results"].as_u64().unwrap_or(0)))
        } else {
            s["detail"].as_str().unwrap_or_default().to_string()
        };
        if !line.is_empty() {
            attach(&mut services, detail(t, line));
        }
    }
    let models = report.map(|r| &r["models"]);
    services.extend(model_row(
        app,
        "system-embedding",
        t!("system.embedding"),
        t!("system.embedding.ready"),
        t!("system.embedding.missing"),
        models.map(|m| &m["embedding"]),
    ));
    services.extend(model_row(
        app,
        "system-ocr",
        t!("system.ocr"),
        t!("system.ocr.ready"),
        t!("system.ocr.missing"),
        models.map(|m| &m["ocr"]),
    ));
    let mut records = vec![settings_row(
        t,
        t!("system.ledger"),
        t!("system.ledger.note"),
        ui::pill(
            t,
            "system-ledger",
            if report.is_none() { t!("system.chip.unknown") } else { t!("system.chip.local") },
            None,
        ),
    )];
    if let Some(ledger) = report.and_then(|r| r["ledger"]["path"].as_str()) {
        attach(&mut records, detail(t, ledger.to_string()));
    }
    let machine = report.map(|r| &r["app"]).filter(|p| !p.is_null());
    let described = machine.map_or_else(
        || t!("system.machine.waiting").to_string(),
        |p| {
            format!(
                "{} · app {}",
                p["platform"].as_str().unwrap_or_default(),
                p["version"].as_str().unwrap_or_default()
            )
        },
    );
    records.push(settings_row(
        t,
        t!("system.machine"),
        &described,
        ui::pill(
            t,
            "system-machine",
            if checking {
                t!("system.chip.checking")
            } else if report.is_some() {
                t!("system.chip.reported")
            } else {
                t!("system.chip.noreport")
            },
            None,
        ),
    ));
    if let Some(workspace) = machine.and_then(|p| p["workspace"].as_str()) {
        attach(&mut records, detail(t, workspace.to_string()));
    }
    col()
        .key("system-panel")
        .w_full()
        .gap(24.0)
        .child(note)
        .child(section(
            t,
            t!("system.services"),
            col().gap(6.0).child(text(t!("system.services.note")).font(ui::SMALL).color(t.text3)).child(card(
                t,
                "system-services",
                services,
            )),
        ))
        .child(section(t, "Agents", card(t, "system-agents", crate::agents::rows(app))))
        .child(section(t, t!("system.updates"), card(t, "system-updates", [updates_row(app)])))
        .child(section(t, "Backup", crate::backup::panel(app)))
        .child(section(
            t,
            t!("system.records"),
            col().gap(6.0).child(text(t!("system.records.note")).font(ui::SMALL).color(t.text3)).child(card(
                t,
                "system-records",
                records,
            )),
        ))
}

pub fn view(app: &App, _cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let t = &app.theme;
    let k = Kit::neutral(app.theme.dark);
    let s = &app.settings;
    let narrow = app.width < 800.0;
    let mut tabs = col()
        .key("settings-tabs")
        .role("tablist")
        .label(t!("settings.title"))
        .w(if narrow { 40.0 } else { 208.0 })
        .gap(2.0)
        .focus_group();
    let mut group = None;
    for (tab, id, icon, heading) in TABS {
        if group != Some(heading) {
            group = Some(heading);
            tabs = tabs.child(if narrow {
                el().w(24.0).h(1.0).mx(8.0).my(10.0).fill(t.border).a11y_hidden()
            } else {
                text(group_name(heading)).font(ui::SMALL).color(t.text3).px(10.0).pt(14.0).pb(4.0)
            });
        }
        let on = s.tab == tab;
        let name = tab_name(tab);
        let tab_row =
            row()
                .key(format!("settings-tab-{id}"))
                .role("tab")
                .label(name)
                .checked(on)
                .focusable(true)
                .h(32.0)
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(6.0)
                .hover(t.hover)
                .focus_ring(2.0, 1.0, t.focus)
                .pressable_app(move |app: &mut App| {
                    app.settings.tab = tab;
                    if tab == Tab::Usage {
                        crate::usage::load(app);
                    }
                    if tab == Tab::Connectors {
                        crate::connectors::load(app);
                    }
                    if tab == Tab::System {
                        load_system(app);
                    }
                })
                .child(ui::selection_slot(t, "settings-tabs", 6.0, on))
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(rune::icon(icon, 16.0).color(if on { t.text1 } else { t.text3 }).a11y_hidden())
                        .children((!narrow).then(|| {
                            text(name).font(ui::LABEL).color(if on { t.text1 } else { t.text2 }).a11y_hidden()
                        })),
                );
        tabs = tabs.child(if narrow { tab_row.w(40.0).px(0.0).center().help(name) } else { tab_row });
    }
    let body = match s.tab {
        Tab::Assistant => assistant_tab(app, &k, layer).key("page-assistant"),
        Tab::Appearance => appearance_tab(app, &k).key("page-appearance"),
        Tab::Writing => writing_tab(app).key("page-writing"),
        Tab::Language => language_tab(app).key("page-language"),
        Tab::System => system_tab(app).key("page-system"),
        Tab::Connectors => crate::connectors::tab(app, &k).key("page-connectors"),
        Tab::Usage => crate::usage::tab(app).key("page-usage"),
    };
    let header = row()
        .key("settings-header")
        .w_full()
        .gap(16.0)
        .px(28.0)
        .pt(22.0)
        .pb(18.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tab_name(s.tab)).key("settings-page-title").role("heading").font(ui::HEADING).color(t.text1),
                )
                .child(text(tab_blurb(s.tab)).font(ui::SMALL).color(t.text3).wrap()),
        )
        .child(ui::icon_button(t, "close-settings", &icons::X, t!("settings.close"), |app, _| {
            app.settings.open = false
        }));
    let mut page = col().w_full().px(28.0).py(24.0).gap(16.0);
    if let Some(e) = &s.error {
        page = page.child(ui::notice_error(t, e));
    }
    let panel = col().key("settings-body").instant_changes().grow(1.0).min_w(0.0).h_full().child(header).child(
        col().grow(1.0).min_h(0.0).w_full().scroll(rune::ScrollSpec { stick_bottom: false }).child(page.child(body)),
    );
    let nav = col()
        .h_full()
        .fill(t.sidebar)
        .px(12.0)
        .pt(22.0)
        .gap(4.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .children((!narrow).then(|| text(t!("settings.title")).font(ui::HEADING).color(t.text1).px(10.0).pb(6.0)))
        .child(tabs);
    let sheet = row()
        .key("settings-sheet")
        .role("dialog")
        .label(t!("settings.title"))
        .w_full()
        .max_w(980.0)
        .h_full()
        .max_h(660.0)
        .radius(10.0)
        .fill(t.main)
        .border(1.0, t.border_strong)
        .clip_rounded(10.0)
        .child(nav)
        .child(panel);
    let flow = crate::provider_setup::view(app)
        .or_else(|| crate::theme_editor::modal(app, &k))
        .or_else(|| crate::styles::modal(app))
        .or_else(|| crate::connectors::modal(app, &k));
    let sheet = if flow.is_some() { sheet } else { sheet.modal(true, |app: &mut App| app.settings.open = false) };
    let scrim = col()
        .key("settings-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .padding(16.0)
        .center()
        .fill(t.scrim)
        .child(sheet);
    match flow {
        Some(flow) => scrim.child(flow),
        None => scrim,
    }
}
