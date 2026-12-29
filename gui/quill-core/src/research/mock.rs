//! Local stand-ins for the network: HTTP servers that answer like the search
//! providers, the fetched pages and PDFs, and an OpenAI-compatible model, all on
//! 127.0.0.1, so a research run can be driven without touching a real site.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine as _;
use serde_json::{json, Value};

use super::*;
use crate::llm::tests::{chat_reply, provider, provider_server};

// ---------------------------------------------------------------------------
// The stand-ins
// ---------------------------------------------------------------------------

pub(super) struct Reply {
    pub(super) status: u16,
    pub(super) kind: &'static str,
    pub(super) body: Vec<u8>,
}

impl Reply {
    pub(super) fn html(body: &str) -> Self {
        Self::bytes("text/html", body.as_bytes().to_vec())
    }

    pub(super) fn json(body: &Value) -> Self {
        Self::bytes("application/json", body.to_string().into_bytes())
    }

    pub(super) fn bytes(kind: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            kind,
            body,
        }
    }

    pub(super) fn status(status: u16) -> Self {
        Self {
            status,
            kind: "text/plain",
            body: Vec::new(),
        }
    }
}

/// A local HTTP server: `handler(base, target)` answers every request, and the
/// targets requested are logged in order.
pub(super) struct Mock {
    pub(super) base: String,
    pub(super) log: Arc<Mutex<Vec<String>>>,
}

pub(super) fn serve(handler: impl Fn(&str, &str) -> Reply + Send + Sync + 'static) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    let base = format!(
        "http://127.0.0.1:{}",
        listener.local_addr().expect("addr").port()
    );
    let log = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let (server_base, server_log) = (base.clone(), Arc::clone(&log));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (handler, base, log) = (
                Arc::clone(&handler),
                server_base.clone(),
                Arc::clone(&server_log),
            );
            std::thread::spawn(move || {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&raw).to_string();
                let target = head
                    .lines()
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .unwrap_or("/")
                    .to_string();
                log.lock().unwrap().push(target.clone());
                let reply = handler(&base, &target);
                let head = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.status,
                    reply.kind,
                    reply.body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&reply.body);
            });
        }
    });
    Mock { base, log }
}

pub(super) fn query_param(target: &str, name: &str) -> String {
    reqwest::Url::parse(&format!("http://x{target}"))
        .ok()
        .and_then(|url| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, v)| v.into_owned())
        })
        .unwrap_or_default()
}

pub(super) fn ddg_html(base: &str, hits: &[Value]) -> String {
    let rows: String = hits
        .iter()
        .map(|hit| {
            format!(
                "<div class=\"result\"><a class=\"result__a\" href=\"{base}{}\">{}</a><a class=\"result__snippet\">{}</a></div>",
                hit["path"].as_str().unwrap_or_default(),
                hit["title"].as_str().unwrap_or_default(),
                hit["snippet"].as_str().unwrap_or_default()
            )
        })
        .collect();
    format!("<html><body>{rows}</body></html>")
}

pub(super) fn pdf_bytes(case_pages: &Value, path: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(case_pages[path]["pdf_b64"].as_str().expect("a pdf page"))
        .expect("base64")
}

/// What a recorded request log means: the DuckDuckGo queries and the pages
/// fetched, in order. The other providers are asked only to be told "nothing".
pub(super) fn events(mock: &Mock) -> Vec<Value> {
    mock.log
        .lock()
        .unwrap()
        .iter()
        .filter_map(|target| {
            if target.starts_with("/duckduckgo/") {
                Some(json!(["search", query_param(target, "q")]))
            } else if ["/bing", "/wikipedia", "/openalex"]
                .iter()
                .any(|p| target.starts_with(p))
            {
                None
            } else {
                Some(json!(["get", target.split('?').next().unwrap_or_default()]))
            }
        })
        .collect()
}

/// A mock site serving a fixture case: its search table, its pages and PDFs.
pub(super) fn site(case: &Value) -> Mock {
    let (search, pages) = (
        case["site"]["search"].clone(),
        case["site"]["pages"].clone(),
    );
    serve(move |base, target| {
        if target.starts_with("/duckduckgo/") {
            let hits = search[query_param(target, "q")]
                .as_array()
                .cloned()
                .unwrap_or_default();
            Reply::html(&ddg_html(base, &hits))
        } else if target.starts_with("/openalex") {
            Reply::json(&json!({"results": []}))
        } else if target.starts_with("/bing") || target.starts_with("/wikipedia") {
            Reply::status(404)
        } else {
            let path = target.split('?').next().unwrap_or_default();
            match &pages[path] {
                page if page["html"].is_string() => {
                    Reply::html(page["html"].as_str().unwrap_or_default())
                }
                page if page["pdf_b64"].is_string() => {
                    Reply::bytes("application/pdf", pdf_bytes(&pages, path))
                }
                _ => Reply::status(404),
            }
        }
    })
}

pub(super) fn options_of(case: &Value, base: &str) -> ResearchOptions {
    let number = |key: &str| case["options"][key].as_u64().map(|n| n as usize);
    ResearchOptions {
        max_iterations: number("max_iterations").unwrap(),
        pages_per_query: number("pages_per_query").unwrap(),
        max_pages_total: number("max_pages_total").unwrap(),
        dork: case["options"]["dork"].as_bool(),
        dork_queries: number("dork_queries"),
        min_pdf_sources: number("min_pdf_sources"),
        search_base: Some(base.to_string()),
        ..ResearchOptions::default()
    }
}

/// A provider that answers with `replies`, in order, and the requests it saw.
pub(super) fn model(replies: &[&str]) -> (ResolvedProvider, std::sync::mpsc::Receiver<Value>) {
    let (base, seen) = provider_server(replies.iter().map(|r| (200, chat_reply(r))).collect());
    let mut provider = provider(&base, "openai_chat");
    provider.thinking_model = "think-model".into();
    (provider, seen)
}

/// The expected payload pointed at this run's mock server. The URLs hash into
/// the source ids, so those are recomputed for the new URLs.
pub(super) fn retarget(want: &Value, base: &str) -> Value {
    let mut text = want.to_string().replace("http://mock.test", base);
    for source in want["sources"].as_array().into_iter().flatten() {
        let url = source["url"]
            .as_str()
            .unwrap_or_default()
            .replace("http://mock.test", base);
        let new = source_id(&url, source["doi"].as_str().unwrap_or_default()).expect("an id");
        text = text.replace(source["id"].as_str().unwrap_or_default(), &new);
    }
    serde_json::from_str(&text).expect("json")
}

pub(super) fn fixture() -> &'static Vec<Value> {
    static CASES: OnceLock<Vec<Value>> = OnceLock::new();
    CASES.get_or_init(|| {
        serde_json::from_str(include_str!("../../tests/fixtures/research/e2e.json"))
            .expect("e2e.json")
    })
}

/// The first fixture PDF, a one-page report with text for the PDF lane.
pub(super) fn report_pdf() -> Vec<u8> {
    pdf_bytes(&fixture()[0]["site"]["pages"], "/docs/verdana-cranes.pdf")
}

pub(super) type Seen = Vec<(String, Value)>;
