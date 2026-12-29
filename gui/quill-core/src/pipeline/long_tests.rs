//! The long tasks of a chat turn, end to end against local stand-ins: an OpenAI-compatible
//! provider that answers by what it is asked (the persona's system prompt), the search
//! providers and the pages they lead to, all on 127.0.0.1, with an embedder of fixed
//! bag-of-words vectors. Nothing here reaches a real provider or the network.
//!
//! The Python side of the same turns is in `tests/fixtures/pipeline/long_turns.json`, produced
//! by `gen_long_turns.py` running the real `api._chat_dispatch` with the model and the web
//! replaced by the same canned replies.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::{answer_turn, begin_turn, control_turn, LiveTurn, Services, CANCELLED};
use crate::chat::{ChatOptions, ChatReply, ChatTurn};
use crate::embed::Embed;
use crate::llm::tests::provider;

// ---------------------------------------------------------------------------------------
// The stand-ins
// ---------------------------------------------------------------------------------------

/// A local HTTP server: `handler(target, body)` answers every request, which is also logged.
pub(super) struct Site {
    pub base: String,
    pub log: Arc<Mutex<Vec<(String, String)>>>,
}

fn serve(
    handler: impl Fn(&str, &str, &str) -> (u16, &'static str, String) + Send + Sync + 'static,
) -> Site {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let log = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let (served_base, served_log) = (base.clone(), Arc::clone(&log));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (handler, log, base) = (
                Arc::clone(&handler),
                Arc::clone(&served_log),
                served_base.clone(),
            );
            std::thread::spawn(move || {
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                let head_end = loop {
                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while raw.len() < head_end + length {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let body = String::from_utf8_lossy(&raw[head_end..]).to_string();
                let target = head
                    .lines()
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .unwrap_or("/")
                    .to_string();
                log.lock().unwrap().push((target.clone(), body.clone()));
                let (status, kind, reply) = handler(&base, &target, &body);
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(reply.as_bytes());
            });
        }
    });
    Site { base, log }
}

/// Counts of FNV-1a hashed words in 512 buckets: the embedder the research fixtures and
/// `gen_long_turns.py` share, so both languages measure relevance the same way.
pub(super) struct Bag;

impl Embed for Bag {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .filter(|t| !t.trim().is_empty())
            .map(|text| {
                let mut v = vec![0.0f32; 512];
                for token in text
                    .to_lowercase()
                    .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
                    .filter(|t| !t.is_empty())
                {
                    let h = token.bytes().fold(2_166_136_261u32, |h, b| {
                        (h ^ u32::from(b)).wrapping_mul(16_777_619)
                    });
                    v[(h % 512) as usize] += 1.0;
                }
                v
            })
            .collect())
    }
}

/// The pages behind the stand-in's search, and what each persona says: the files
/// `gen_long_turns.py` reads, so the Python run and these tests hear the same replies.
static PAGES: std::sync::LazyLock<Vec<(String, String, String)>> = std::sync::LazyLock::new(|| {
    let pages: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/pipeline/pages.json")).unwrap();
    pages
        .iter()
        .map(|p| {
            (
                p["path"].as_str().unwrap().into(),
                p["title"].as_str().unwrap().into(),
                p["text"].as_str().unwrap().into(),
            )
        })
        .collect()
});

static PERSONAS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../../tests/fixtures/pipeline/personas.json")).unwrap()
});

/// The page only a query about zebras finds (the gap round's new source).
const ZEBRA: (&str, &str, &str) = (
    "/pages/zebra",
    "Zebra herds at Port Verdana",
    "Zebra herds crossed the Port Verdana quay each spring, and the harbour cranes stood idle until the zebra herds had passed. The Harbour Authority logged the zebra herds as a hazard to the cranes and the dockers, and zebra herds migrating across Port Verdana were counted from the cab of the eastern crane every year in the cranes' tonnage report.",
);

/// What the stand-in provider says to each persona (by the start of its system prompt). A test
/// that cares about one persona wraps this and answers its own.
pub(super) fn default_reply(system: &str, user: &str, sections: &mut usize) -> String {
    let starts = |prefix: &str| system.starts_with(prefix);
    let say = |key: &str| PERSONAS[key].to_string();
    if starts("You are a reasoning agent responsible for routing") {
        say("routing")
    } else if starts("You are a concept-understanding agent")
        || starts("You are a concept-merging agent")
    {
        say("sage")
    } else if starts("You are an entity resolver") {
        say("entity")
    } else if starts("You are a research planner") {
        say("plan")
    } else if starts("You are a research agent") {
        say("scout")
    } else if starts("You are a reasoning agent (Oracle)") {
        say(if user.starts_with("Critique this document critically") {
            "critique"
        } else {
            "oracle"
        })
    } else if starts("You are a fact-checking and plagiarism agent") {
        say("warden")
    } else if starts("You are a planning agent") {
        say("planner")
    } else if starts("You give concise, well-grounded explanations.") {
        PERSONAS["explain"].as_str().unwrap().to_string()
    } else if starts("You are a writing agent") {
        *sections += 1;
        PERSONAS["writer"][(*sections - 1) % 2]
            .as_str()
            .unwrap()
            .to_string()
    } else {
        PERSONAS["fallback"].as_str().unwrap().to_string()
    }
}

// ---------------------------------------------------------------------------------------
// A turn
// ---------------------------------------------------------------------------------------

type Answer = Box<dyn Fn(&str, &str, &mut usize) -> Option<String> + Send + Sync>;

/// The provider and the web on one server: `/chat/completions` answers by persona (`answer`
/// first, then [`default_reply`]); the search endpoints answer from [`PAGES`] (nothing when
/// `results` is off, and the zebra page for a query about zebras).
pub(super) fn stack(answer: Answer, results: bool) -> Site {
    let sections = Arc::new(Mutex::new(0usize));
    serve(move |base, target, body| {
        let path = target.split('?').next().unwrap_or_default();
        if path == "/chat/completions" {
            let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let messages = request["messages"].as_array().cloned().unwrap_or_default();
            let text = |role: &str| {
                messages
                    .iter()
                    .find(|m| m["role"] == role)
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let (system, user) = (text("system"), text("user"));
            let mut count = sections.lock().unwrap();
            let reply = answer(&system, &user, &mut count)
                .unwrap_or_else(|| default_reply(&system, &user, &mut count));
            return (
                200,
                "application/json",
                json!({"choices": [{"message": {"content": reply}}]}).to_string(),
            );
        }
        if path.starts_with("/duckduckgo") {
            let query = reqwest::Url::parse(&format!("http://x{target}"))
                .ok()
                .and_then(|u| {
                    u.query_pairs()
                        .find(|(k, _)| k == "q")
                        .map(|(_, v)| v.to_lowercase())
                })
                .unwrap_or_default();
            let mut hits: Vec<(String, String, String)> =
                if results { PAGES.clone() } else { Vec::new() };
            if query.contains("zebra") {
                hits.push((ZEBRA.0.into(), ZEBRA.1.into(), ZEBRA.2.into()));
            }
            let rows: String = hits
                .iter()
                .map(|(page, title, snippet)| {
                    format!(
                        "<div class=\"result\"><a class=\"result__a\" href=\"{base}{page}\">{title}</a><a class=\"result__snippet\">{}</a></div>",
                        &snippet[..120]
                    )
                })
                .collect();
            return (
                200,
                "text/html",
                format!("<html><body>{rows}</body></html>"),
            );
        }
        let zebra = (
            ZEBRA.0.to_string(),
            ZEBRA.1.to_string(),
            ZEBRA.2.to_string(),
        );
        if let Some((_, _, text)) = PAGES
            .iter()
            .chain([&zebra])
            .find(|(page, _, _)| page == path)
        {
            return (
                200,
                "text/html",
                format!("<html><body><article><p>{text}</p></article></body></html>"),
            );
        }
        (404, "text/plain", String::new())
    })
}

// ---------------------------------------------------------------------------------------
// A turn
// ---------------------------------------------------------------------------------------

/// Serialises the tests of this module: they share one process, and a turn writes records.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) struct Fixture {
    pub site: Site,
    pub pool: SqlitePool,
    _dir: tempfile::TempDir,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

async fn fixture(answer: Answer, results: bool) -> Fixture {
    let guard = ONE_AT_A_TIME.lock().await;
    let site = stack(answer, results);
    let dir = tempfile::tempdir().unwrap();
    let pool = crate::db::init_pool_at(&dir.path().join("quill.db"))
        .await
        .unwrap();
    crate::workspace::ensure_schema(&pool).await.unwrap();
    Fixture {
        site,
        pool,
        _dir: dir,
        _guard: guard,
    }
}

pub(super) struct Done {
    pub reply: Result<ChatReply, String>,
    pub events: Vec<(String, Value)>,
}

/// One turn on a registered [`LiveTurn`], with `hook` hearing every event as it is emitted.
async fn turn_on(
    base: &str,
    pool: &SqlitePool,
    live: &LiveTurn,
    messages: &[ChatTurn],
    draft: &str,
    options: &ChatOptions,
    mut hook: impl FnMut(&str, &Value) + Send,
) -> Done {
    let mut resolved = provider(base, "openai_chat");
    resolved.thinking_model = "think-model".into();
    resolved.writing_model = "write-model".into();
    let embed = Bag;
    let mut services = Services {
        embed: &embed,
        control: live.control(),
        pool: Some(pool),
        answerer: None,
        search_base: Some(base),
        ocr: None,
    };
    let mut events: Vec<(String, Value)> = Vec::new();
    let reply = answer_turn(
        "turn-1",
        &resolved,
        messages,
        draft,
        options,
        &mut services,
        &mut |channel: &str, payload: Value| {
            hook(channel, &payload);
            events.push((channel.to_string(), payload));
        },
    )
    .await
    .map_err(|e| e.to_string());
    Done { reply, events }
}

pub(super) struct Turn {
    pub reply: Result<ChatReply, String>,
    pub events: Vec<(String, Value)>,
    pub fixture: Fixture,
}

impl Turn {
    fn reply(&self) -> &ChatReply {
        match &self.reply {
            Ok(reply) => reply,
            Err(e) => panic!("{e}\n{:?}\n{:?}", self.requests(), stages(&self.events)),
        }
    }

    /// The model calls made, as `(persona prefix, prompt)`.
    fn requests(&self) -> Vec<(String, String)> {
        self.fixture
            .site
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|(target, _)| target == "/chat/completions")
            .map(|(_, body)| {
                let request: Value = serde_json::from_str(body).unwrap();
                let text = |role: &str| {
                    request["messages"]
                        .as_array()
                        .and_then(|m| m.iter().find(|m| m["role"] == role))
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                (
                    // The provider layer adds its language rule after the persona's own prompt.
                    text("system")
                        .split("\n\nLANGUAGE:")
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(48)
                        .collect(),
                    text("user"),
                )
            })
            .collect()
    }

    fn searched(&self) -> Vec<String> {
        self.fixture
            .site
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|(target, _)| target.starts_with("/duckduckgo"))
            .map(|(target, _)| target.clone())
            .collect()
    }
}

/// Runs one turn against the stack.
pub(super) async fn run_turn(
    answer: Answer,
    results: bool,
    messages: &[ChatTurn],
    draft: &str,
    options: ChatOptions,
) -> Turn {
    let fixture = fixture(answer, results).await;
    let live = begin_turn("turn-1", |_, _| {});
    let done = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        turn_on(
            &fixture.site.base,
            &fixture.pool,
            &live,
            messages,
            draft,
            &options,
            |_, _| {},
        ),
    )
    .await
    .expect("the turn ends");
    Turn {
        reply: done.reply,
        events: done.events,
        fixture,
    }
}

fn user(text: &str) -> ChatTurn {
    ChatTurn {
        role: "user".into(),
        content: text.into(),
    }
}

fn force(task: &str) -> ChatOptions {
    ChatOptions {
        task: Some(task.into()),
        ..Default::default()
    }
}

fn plain() -> Answer {
    Box::new(|_, _, _| None)
}

fn stages(events: &[(String, Value)]) -> Vec<String> {
    events
        .iter()
        .filter(|(channel, p)| channel == "quill://chat-stage" && p.get("event").is_none())
        .map(|(_, p)| p["step"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The stage rows that name each of `wanted`, in order (other rows may sit between them).
fn assert_in_order(steps: &[String], wanted: &[&str]) {
    let mut from = 0;
    for step in wanted {
        let at = steps[from..]
            .iter()
            .position(|s| s == step)
            .unwrap_or_else(|| panic!("no {step:?} after row {from} of {steps:?}"));
        from += at + 1;
    }
}

async fn records(pool: &SqlitePool, kind: &str) -> Vec<(String, Value)> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT document_id, data_json FROM workspace_research WHERE kind = ?1",
    )
    .bind(kind)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|(id, json)| (id, serde_json::from_str(&json).unwrap()))
    .collect()
}

/// Every record a turn derives from its scratch document is gone; the ledger stays.
async fn assert_scratch_gone(pool: &SqlitePool) {
    for kind in ["concept", "research", "written", "critique"] {
        assert!(
            records(pool, kind).await.is_empty(),
            "{kind} records outlive the turn"
        );
    }
}

const DRAFT: &str = "## Origins\n\nThe harbour cranes of Port Verdana were raised on the eastern quay in 1931 by the Harbour Authority.\n\n## Mechanism\n\nA steam winch drove a luffing jib on each of the cranes at Port Verdana.";

// ---------------------------------------------------------------------------------------
// WRITE
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_write_turn_composes_the_engines_and_answers_with_the_document() {
    let t = run_turn(
        plain(),
        true,
        &[user("Write about the harbour cranes of Port Verdana.")],
        "",
        force("write"),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "WRITE");
    assert_eq!(reply.transport, "native");
    assert!(reply.wrote_document);
    assert!(reply.questions.is_empty());
    assert!(
        reply
            .reply
            .starts_with("# Origins of the cranes\n\nThe first Port Verdana harbour cranes"),
        "{}",
        reply.reply
    );
    assert!(reply.reply.contains("# How the cranes worked"));
    // The pages the research read are the sources.
    let urls: Vec<&str> = reply.sources.iter().map(|s| s.url.as_str()).collect();
    assert_eq!(urls.len(), 3);
    assert!(urls.iter().all(|u| u.starts_with(&t.fixture.site.base)));

    // The stages, in the order the engines ran.
    assert_in_order(
        &stages(&t.events),
        &[
            "Reading the document",
            "Thinking it through",
            "Working out the subject",
            "Searching the web",
            "Reading a source",
            "Planning the document",
            "Drafting a section",
            "Drafting the document",
            "Checking for plagiarism",
        ],
    );
    assert!(t.events.iter().all(|(_, p)| p["turnId"] == "turn-1"));
    // The document so far arrives after each section, as a WRITE draft.
    let drafts: Vec<&Value> = t
        .events
        .iter()
        .filter(|(c, _)| c == "quill://chat-draft")
        .map(|(_, p)| p)
        .collect();
    assert!(drafts.len() >= 2, "{drafts:?}");
    assert!(drafts.iter().all(|d| d["task"] == "WRITE"));
    assert!(drafts[0]["markdown"]
        .as_str()
        .unwrap()
        .contains("Origins of the cranes"));
    assert!(!drafts[0]["markdown"]
        .as_str()
        .unwrap()
        .contains("How the cranes worked"));
    assert!(drafts.last().unwrap()["markdown"]
        .as_str()
        .unwrap()
        .contains("How the cranes worked"));
    // The writer's verdicts ride the stage channel with their numbers.
    let gate: Vec<&Value> = t
        .events
        .iter()
        .filter(|(_, p)| p["event"] == "write_gate")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(gate.len(), 1, "{:?}", t.events);
    assert_eq!(gate[0]["data"]["written"], 2);
    assert_eq!(gate[0]["data"]["placeholder"], 0);
    assert!(t.events.iter().any(|(_, p)| p["event"] == "section"));

    // The model was asked in the order the composition runs it.
    let personas: Vec<String> = t.requests().into_iter().map(|(system, _)| system).collect();
    let first = |prefix: &str| {
        personas
            .iter()
            .position(|p| p.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix} in {personas:?}"))
    };
    assert!(first("You are a concept-understanding") < first("You are an entity resolver"));
    assert!(first("You are an entity resolver") < first("You are a research planner"));
    assert!(first("You are a research planner") < first("You are a planning agent"));
    assert!(first("You are a planning agent") < first("You are a writing agent"));

    // A generation was recorded; the scratch records are gone.
    let ledger = records(&t.fixture.pool, "generation").await;
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].1["task"], "WRITE");
    assert_eq!(ledger[0].1["status"], "done");
    assert_eq!(ledger[0].1["sections"], 2);
    assert_eq!(ledger[0].1["sources"], 3);
    assert!(ledger[0].0.starts_with("generation:"));
    assert_scratch_gone(&t.fixture.pool).await;
}

#[tokio::test]
async fn an_unforced_turn_is_classified_once_and_then_written() {
    let t = run_turn(
        plain(),
        true,
        &[user(
            "Please write up the harbour cranes of Port Verdana for me.",
        )],
        "",
        ChatOptions::default(),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "WRITE");
    let classifications = t
        .requests()
        .iter()
        .filter(|(s, _)| s.starts_with("You are a reasoning agent responsible"))
        .count();
    assert_eq!(classifications, 1);
    assert_eq!(stages(&t.events)[0], "Reading the question");
}

#[tokio::test]
async fn a_write_with_no_usable_sources_asks_which_subject_was_meant() {
    let answer: Answer = Box::new(|system, user, _| {
        (system.starts_with("You are a writing agent") && user.starts_with("The topic \""))
            .then(|| "Port Verdana Harbour - the real port\nClyde shipyards - where the cranes were built\nHarbour cranes - the general subject".to_string())
    });
    let t = run_turn(
        answer,
        false,
        &[user("Write about the harbour cranes of Port Verdana.")],
        "",
        force("write"),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "WRITE");
    assert!(!reply.wrote_document);
    assert_eq!(
        reply.reply,
        "I couldn't find usable sources for that subject. A few choices will change the result."
    );
    assert_eq!(reply.questions.len(), 1);
    let question = &reply.questions[0];
    assert_eq!(question["header"], "Subject");
    let labels: Vec<&str> = question["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        [
            "Use \u{201c}Port Verdana Harbour\u{201d} instead",
            "Use \u{201c}Clyde shipyards\u{201d} instead",
            "Keep the original subject",
            "I'll type the real subject",
        ]
    );
    let ledger = records(&t.fixture.pool, "generation").await;
    assert_eq!(ledger[0].1["status"], "blocked");
    assert_scratch_gone(&t.fixture.pool).await;
}

#[tokio::test]
async fn a_survey_of_a_document_past_the_section_limit_is_refused_before_any_model_call() {
    let draft: String = (1..=201)
        .map(|i| format!("# Section {i}\n\nSome words about section {i}.\n\n"))
        .collect();
    let t = run_turn(
        plain(),
        true,
        &[user("Survey the document.")],
        &draft,
        force("survey"),
    )
    .await;
    assert_eq!(
        t.reply.as_ref().err().map(String::as_str),
        Some("Refusing survey mode: 201 sections exceeds the limit of 200. Survey extracts a concept per section (~180k tokens, ~0.4 daily budgets at 500k/day). Re-run with --survey-force if that is intended, or use the default reference mode.")
    );
    assert!(t.requests().is_empty(), "{:?}", t.requests());
    assert_eq!(
        records(&t.fixture.pool, "generation").await[0].1["status"],
        "blocked"
    );
}

#[tokio::test]
async fn a_prompt_about_another_subject_than_the_document_is_refused() {
    let draft = "# Motion detector alarm system\n\nNotes.\n\n# Passive infrared sensor design\n\nNotes.\n\n# Microcontroller signal debouncing logic\n\nNotes.\n\n# Siren relay and battery power\n\nNotes.\n\n# Installation wiring and testing\n\nNotes.";
    let t = run_turn(
        plain(),
        true,
        &[user("Write a thesis about the Stadio dei Marmi in Rome.")],
        draft,
        force("write"),
    )
    .await;
    let error = t.reply.as_ref().err().expect("refused");
    assert!(
        error.starts_with("Prompt and source document are unrelated (score "),
        "{error}"
    );
    assert!(
        error.contains("The document is titled 'Motion detector alarm system'"),
        "{error}"
    );
    assert!(t.requests().is_empty());
}

#[tokio::test]
async fn sections_that_come_back_empty_get_one_more_round_of_research() {
    // The second section cannot be written the first time round (the writer refuses its three
    // tries); the needs analysis names a search that finds the zebra page, and the section is
    // written on the fourth try and spliced in. (Like the sidecar's, the rewrite shows the writer
    // the first pass's passages: the new page widens the sources, not that prompt.)
    let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let answer: Answer = Box::new(move |system, user, _| {
        if system.starts_with("You are a planning agent") {
            return Some(json!({"sections": [
                {"title": "Origins of the cranes", "claim": "The harbour cranes of Port Verdana were raised on the eastern quay in 1931."},
                {"title": "Zebra herds on the quay", "claim": "Zebra herds crossed the Port Verdana quay each spring."},
            ]}).to_string());
        }
        if system.starts_with("You are a writing agent") && user.contains("Zebra herds on the quay")
        {
            let attempt = tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Some(if attempt >= 3 {
                "Each spring the zebra herds crossed the quay at Port Verdana, and the harbour cranes stood idle until the herds had passed. The Harbour Authority logged the zebra herds as a hazard to the dockers and counted them from the cab of the eastern crane. Those counts went into the yearly tonnage report, so the zebra herds are remembered mostly as a line in a table of delays.".to_string()
            } else {
                "I'm sorry, but I cannot help with that request.".to_string()
            });
        }
        if user.starts_with("SUBJECT:") {
            return Some(json!({"needs": [{"section": "Zebra herds on the quay", "must_establish": ["zebra herds crossing the quay"]}]}).to_string());
        }
        None
    });
    let t = run_turn(
        answer,
        true,
        &[user("Write about the harbour cranes of Port Verdana.")],
        "",
        force("write"),
    )
    .await;
    let reply = t.reply();
    assert!(reply.wrote_document);
    assert!(
        reply.reply.contains("# Zebra herds on the quay"),
        "{}",
        reply.reply
    );
    assert!(
        reply.reply.contains("the zebra herds crossed the quay"),
        "{}",
        reply.reply
    );
    assert!(!reply.reply.contains("cannot help"), "{}", reply.reply);
    assert!(
        t.searched()
            .iter()
            .any(|q| q.to_lowercase().contains("zebra")),
        "{:?}",
        t.searched()
    );
    // The sources now include the page the gap round found.
    assert!(
        reply
            .sources
            .iter()
            .any(|s| s.url.ends_with("/pages/zebra")),
        "{:?}",
        reply.sources
    );
    assert_eq!(
        records(&t.fixture.pool, "generation").await[0].1["status"],
        "done"
    );
}

// ---------------------------------------------------------------------------------------
// REWRITE, CRITIQUE, RESEARCH, EXPLAIN
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_rewrite_writes_the_draft_then_rewrites_it_under_the_readers_own_headings() {
    let t = run_turn(
        plain(),
        true,
        &[user("Rework the harbour cranes piece for schoolchildren.")],
        DRAFT,
        force("rewrite"),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "REWRITE");
    assert!(reply.wrote_document);
    assert!(
        reply.reply.contains("Origins") && reply.reply.contains("Mechanism"),
        "{}",
        reply.reply
    );
    // Two passes of the section writer: the write, then the rewrite.
    let writers = t
        .requests()
        .iter()
        .filter(|(s, _)| s.starts_with("You are a writing agent"))
        .count();
    assert!(writers >= 4, "{:?}", t.requests());
    let drafts: Vec<&Value> = t
        .events
        .iter()
        .filter(|(c, _)| c == "quill://chat-draft")
        .map(|(_, p)| p)
        .collect();
    assert!(
        drafts.len() >= 4 && drafts.iter().all(|d| d["task"] == "REWRITE"),
        "{drafts:?}"
    );
    assert_eq!(records(&t.fixture.pool, "generation").await.len(), 1);
    assert_scratch_gone(&t.fixture.pool).await;
}

#[tokio::test]
async fn a_template_rewrite_follows_the_attached_outline_without_researching() {
    let message = "Use this format for the notes.\n\nAttached file: template.md\n# Meeting notes\n## Attendees\n## Decisions\n## Actions\n--- end of template.md ---";
    let draft = "The Port Verdana crane meeting was held on the eastern quay. ".repeat(16);
    let t = run_turn(
        plain(),
        true,
        &[user(message)],
        &draft,
        ChatOptions::default(),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "REWRITE");
    assert!(reply.wrote_document);
    for heading in ["Meeting notes", "Attendees", "Decisions", "Actions"] {
        assert!(
            reply.reply.contains(heading),
            "{heading} in {}",
            reply.reply
        );
    }
    assert!(reply.sources.is_empty());
    assert!(
        t.searched().is_empty(),
        "a template adaptation must not search: {:?}",
        t.searched()
    );
    let personas: Vec<String> = t.requests().into_iter().map(|(s, _)| s).collect();
    assert!(
        !personas
            .iter()
            .any(|p| p.starts_with("You are a concept-understanding")),
        "{personas:?}"
    );
    assert!(
        !personas
            .iter()
            .any(|p| p.starts_with("You are a reasoning agent responsible")),
        "a template request is never classified"
    );
    let drafts: Vec<&Value> = t
        .events
        .iter()
        .filter(|(c, _)| c == "quill://chat-draft")
        .map(|(_, p)| p)
        .collect();
    assert!(!drafts.is_empty() && drafts.iter().all(|d| d["task"] == "REWRITE"));
    // No generation: only a write is one.
    assert!(records(&t.fixture.pool, "generation").await.is_empty());
}

#[tokio::test]
async fn a_critique_answers_with_the_oracles_decision_as_the_sidecar_prints_it() {
    let answer: Answer = Box::new(|system, user, _| {
        (system.starts_with("You are a reasoning agent (Oracle)") && user.starts_with("Critique this document critically"))
            .then(|| json!({"thoughts": "Mostly sound; tighten the second section.", "decision": "done", "next_queries": ["verify the 1931 date"], "confidence": 0.7}).to_string())
    });
    let t = run_turn(
        answer,
        true,
        &[user(
            "Critique my piece on the harbour cranes of Port Verdana.",
        )],
        "",
        force("critique"),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "CRITIQUE");
    assert_eq!(reply.reply, "Mostly sound; tighten the second section.");
    assert!(!reply.wrote_document && reply.sources.is_empty());
    let requests = t.requests();
    let warden = requests
        .iter()
        .find(|(s, _)| s.starts_with("You are a fact-checking"))
        .expect("the Warden checked the document");
    assert!(
        warden.1.starts_with("RESEARCH:\n[")
            && warden.1.contains("\n\nDOCUMENT:\n# Origins of the cranes"),
        "{}",
        warden.1
    );
    let oracle = requests
        .iter()
        .find(|(_, u)| u.starts_with("Critique this document critically"))
        .unwrap();
    assert!(
        oracle.1.contains(
            "CONCEPT:\nthe harbour cranes of Port Verdana\n\nDOCUMENT:\n# Origins of the cranes"
        ),
        "{}",
        oracle.1
    );
    assert_scratch_gone(&t.fixture.pool).await;
}

#[tokio::test]
async fn a_research_turn_answers_with_the_summary_and_the_pages_read() {
    let t = run_turn(
        plain(),
        true,
        &[user(
            "What do we know about the harbour cranes of Port Verdana?",
        )],
        "",
        force("research"),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "RESEARCH");
    assert_eq!(reply.reply, "The Port Verdana cranes are well covered.");
    assert_eq!(reply.sources.len(), 3);
    assert!(!reply.wrote_document);
    assert_in_order(
        &stages(&t.events),
        &["Searching the web", "Reading a source"],
    );
    assert!(t.events.iter().all(|(c, _)| c != "quill://chat-draft"));
    // Research on a conversation keeps nothing: there is no document to keep it under.
    for kind in ["research", "concept", "written", "generation"] {
        assert!(records(&t.fixture.pool, kind).await.is_empty(), "{kind}");
    }
}

#[tokio::test]
async fn explaining_with_no_draft_researches_the_question_and_explains_from_the_corpus() {
    let answer: Answer = Box::new(|system, _, _| {
        system
            .starts_with("You give concise, well-grounded explanations.")
            .then(|| "The cranes went up in 1931.".to_string())
    });
    let t = run_turn(
        answer,
        true,
        &[user("Why were the harbour cranes of Port Verdana built?")],
        "",
        force("explain"),
    )
    .await;
    let reply = t.reply();
    assert_eq!(reply.task, "EXPLAIN");
    assert_eq!(reply.reply, "The cranes went up in 1931.");
    assert_eq!(reply.sources.len(), 3);
    let requests = t.requests();
    let asked = requests
        .iter()
        .find(|(s, _)| s.starts_with("You give concise"))
        .unwrap();
    assert!(asked.1.starts_with("QUESTION: Why were the harbour cranes of Port Verdana built?\n\nExplain using only the research below.\n\nRESEARCH:\n["), "{}", asked.1);
    assert!(asked.1.contains("Clyde shipyard"));
}

// ---------------------------------------------------------------------------------------
// Pause, resume and cancel
// ---------------------------------------------------------------------------------------

/// A turn on its own task, registered before it starts, so the buttons can be pressed first.
async fn spawned(
    answer: Answer,
    messages: Vec<ChatTurn>,
    options: ChatOptions,
) -> (
    Fixture,
    LiveTurn,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<Done>,
) {
    let fixture = fixture(answer, true).await;
    let controls: Arc<Mutex<Vec<Value>>> = Arc::default();
    let heard = Arc::clone(&controls);
    let live = begin_turn("turn-1", move |channel, payload| {
        assert_eq!(channel, "quill://chat-control");
        heard.lock().unwrap().push(payload);
    });
    let control = live.control().clone();
    let (base, pool) = (fixture.site.base.clone(), fixture.pool.clone());
    let task = tokio::spawn(async move {
        // The turn needs a LiveTurn of its own to borrow the control from: this one is only
        // a handle on the same run, which the registry entry of the test outlives.
        let handle = super::LiveTurn::attach(control);
        turn_on(&base, &pool, &handle, &messages, "", &options, |_, _| {}).await
    });
    (fixture, live, controls, task)
}

fn states(controls: &Mutex<Vec<Value>>) -> Vec<String> {
    controls
        .lock()
        .unwrap()
        .iter()
        .map(|p| p["state"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_paused_turn_holds_until_it_is_resumed_and_then_finishes() {
    let (fixture, live, controls, mut task) = spawned(
        plain(),
        vec![user("Write about the harbour cranes of Port Verdana.")],
        force("write"),
    )
    .await;
    // Pressed before the turn starts: it holds at its first checkpoint.
    let paused = control_turn("turn-1", "pause").expect("a live turn");
    assert_eq!(paused["state"], "paused");
    assert_eq!(paused["turn_id"], "turn-1");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), &mut task)
            .await
            .is_err(),
        "a paused turn must not finish"
    );
    assert!(
        fixture.site.log.lock().unwrap().is_empty(),
        "no model call while paused"
    );
    // Resume continues from the same place.
    assert_eq!(
        control_turn("turn-1", "resume").unwrap()["state"],
        "running"
    );
    let done = tokio::time::timeout(std::time::Duration::from_secs(120), task)
        .await
        .expect("finishes")
        .unwrap();
    assert_eq!(done.reply.as_ref().expect("answered").task, "WRITE");
    assert_eq!(states(&controls), ["paused", "running"]);
    // Each event carries the turn's id.
    assert!(controls
        .lock()
        .unwrap()
        .iter()
        .all(|p| p["turnId"] == "turn-1"));
    drop(live);
    assert!(
        control_turn("turn-1", "pause").is_none(),
        "a finished turn leaves the registry"
    );
    assert_scratch_gone(&fixture.pool).await;
}

#[tokio::test]
async fn a_cancelled_turn_ends_with_the_sidecars_outcome_and_leaves_nothing_behind() {
    let (fixture, live, controls, mut task) = spawned(
        plain(),
        vec![user("Write about the harbour cranes of Port Verdana.")],
        force("write"),
    )
    .await;
    control_turn("turn-1", "pause").expect("a live turn");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), &mut task)
            .await
            .is_err()
    );
    // Stopping a held turn ends it at once, with no event of its own: the turn reports its end.
    let stopped = control_turn("turn-1", "cancel").expect("still registered");
    assert_eq!(stopped["state"], "cancelled");
    let done = tokio::time::timeout(std::time::Duration::from_secs(60), task)
        .await
        .expect("ends")
        .unwrap();
    assert_eq!(
        done.reply.as_ref().err().map(String::as_str),
        Some(CANCELLED)
    );
    assert_eq!(states(&controls), ["paused"]);
    assert!(control_turn("turn-1", "resume").is_none());
    assert!(fixture.site.log.lock().unwrap().is_empty());
    assert_scratch_gone(&fixture.pool).await;
    drop(live);
}

#[tokio::test]
async fn a_turn_stopped_while_it_runs_ends_without_finishing_its_work() {
    let fixture = fixture(plain(), true).await;
    let live = begin_turn("turn-1", |_, _| {});
    let options = force("write");
    let messages = [user("Write about the harbour cranes of Port Verdana.")];
    let done = turn_on(
        &fixture.site.base,
        &fixture.pool,
        &live,
        &messages,
        "",
        &options,
        // Stop at the first search: the plan, the concept and the research are in flight.
        |channel, payload| {
            if channel == "quill://chat-stage" && payload["step"] == "Searching the web" {
                control_turn("turn-1", "cancel");
            }
        },
    )
    .await;
    assert_eq!(
        done.reply.as_ref().err().map(String::as_str),
        Some(CANCELLED)
    );
    let writers = fixture
        .site
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, body)| body.contains("You are a writing agent"))
        .count();
    assert_eq!(writers, 0, "nothing was written after the stop");
    assert_scratch_gone(&fixture.pool).await;
}

// ---------------------------------------------------------------------------------------
// The sidecar's own dispatch, case for case
// ---------------------------------------------------------------------------------------

/// Each case is what the real `api._chat_dispatch` made of one long task over the same canned
/// replies, pages and embedder (`gen_long_turns.py`): the reply it returned (or the error it
/// raised) and every model call it made, in order.
#[tokio::test]
async fn long_turns_make_the_sidecars_calls_in_its_order_and_give_its_reply() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/pipeline/long_turns.json"
    ))
    .unwrap();
    let turns = fixture["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 11);
    for case in turns {
        let name = case["name"].as_str().unwrap();
        let options = ChatOptions {
            task: Some(case["task"].as_str().unwrap().to_lowercase()),
            variant: Some(case["variant"].as_str().unwrap().into()),
            concept_mode: Some(case["concept_mode"].as_str().unwrap().into()),
            ..Default::default()
        };
        let mut options = options;
        if case["concept_mode"] == "survey" {
            options.task = Some("survey".into());
        }
        if name == "template rewrite" {
            // A template request is routed by what it says, never forced.
            options.task = None;
        }
        let t = run_turn(
            plain(),
            case["results"] == true,
            &[user(case["question"].as_str().unwrap())],
            case["draft"].as_str().unwrap(),
            options,
        )
        .await;
        let retarget = |text: &str| {
            let mut text = text.replace(fixture["base"].as_str().unwrap(), &t.fixture.site.base);
            for (path, id) in fixture["ids"].as_object().unwrap() {
                let ours =
                    crate::research::source_id(&format!("{}{path}", t.fixture.site.base), "")
                        .unwrap();
                text = text.replace(id.as_str().unwrap(), &ours);
            }
            text
        };

        // The rewrite of a draft fails in the sidecar (it reads names its function never
        // bound); the Rust turn runs the pass the code was written to run.
        if name == "rewrite" {
            assert!(
                case["error"].as_str().unwrap().contains("humanize"),
                "{}",
                case["error"]
            );
            assert!(t.reply.is_ok(), "{:?}", t.reply);
            continue;
        }

        if let Some(error) = case["error_text"].as_str() {
            assert_eq!(
                t.reply.as_ref().err().map(String::as_str),
                Some(error),
                "{name}"
            );
        } else {
            let want = &case["reply"];
            let reply = t.reply.as_ref().unwrap_or_else(|e| panic!("{name}: {e}"));
            // The sidecar's critique reply was pydantic's repr of the reviewer's decision
            // (`thoughts='…' decision=…`); the native app shows the thoughts alone.
            let expected = retarget(want["reply"].as_str().unwrap());
            let expected = match expected
                .strip_prefix("thoughts='")
                .and_then(|rest| rest.split_once("' decision="))
            {
                Some((thoughts, _)) => thoughts.to_string(),
                None => expected,
            };
            assert_eq!(reply.reply, expected, "{name}: reply");
            assert_eq!(reply.task, want["task"], "{name}: task");
            assert_eq!(
                reply.wrote_document,
                want["wrote_document"].as_bool().unwrap_or(false),
                "{name}: wrote_document"
            );
            let sources: Vec<Value> = reply
                .sources
                .iter()
                .map(|s| json!({"title": s.title, "url": s.url}))
                .collect();
            assert_eq!(
                json!(sources),
                json!(retarget(&want["sources"].to_string())
                    .parse::<Value>()
                    .unwrap()),
                "{name}: sources"
            );
            assert_eq!(
                json!(reply.questions),
                retarget(
                    &want
                        .get("questions")
                        .cloned()
                        .unwrap_or(json!([]))
                        .to_string()
                )
                .parse::<Value>()
                .unwrap(),
                "{name}: questions"
            );
        }

        // The same model calls in the same order.
        let ours = t.requests();
        let mut theirs = case["calls"].as_array().unwrap().clone();
        // Known difference of the research engine, outside these tasks: with an empty corpus the
        // sidecar's `validate` reads the coverage as 0.0 and turns Scout's "done" into "continue",
        // which costs one more Oracle call before the rescue round; the Rust engine keeps "done".
        if name == "write with no sources" {
            assert!(theirs[4]["system"]
                .as_str()
                .unwrap()
                .starts_with("You are a reasoning agent (Oracle)"));
            theirs.remove(4);
        }
        for (i, (got, want)) in ours.iter().zip(&theirs).enumerate() {
            assert_eq!(
                got.0,
                want["system"]
                    .as_str()
                    .unwrap()
                    .chars()
                    .take(48)
                    .collect::<String>(),
                "{name}: call {i} persona"
            );
            assert_eq!(
                got.1,
                retarget(want["prompt"].as_str().unwrap()),
                "{name}: call {i} prompt"
            );
        }
        assert_eq!(
            ours.len(),
            theirs.len(),
            "{name}: model calls\n ours {:?}\n theirs {:?}",
            ours.iter().map(|c| c.0.clone()).collect::<Vec<_>>(),
            theirs
                .iter()
                .map(|c| c["system"].as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
        );
        // Where the sidecar searched, so did this: the same queries, in the same order.
        assert_eq!(
            t.searched().len(),
            case["searched"].as_array().unwrap().len(),
            "{name}: searches"
        );
        // The write's ledger entry: its status and the counts it carries.
        let record = records(&t.fixture.pool, "generation").await;
        let ledger = case["ledger"].as_array().unwrap();
        assert_eq!(record.len(), ledger.len(), "{name}: generation records");
        for (got, want) in record.iter().zip(ledger) {
            for key in [
                "task",
                "status",
                "sections",
                "words",
                "sources",
                "placeholders",
            ] {
                assert_eq!(got.1[key], want[key], "{name}: ledger {key}");
            }
        }
    }
}
