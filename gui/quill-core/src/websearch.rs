//! Web search for the research pipeline, without a SearXNG instance.
//!
//! The Python engine (`components/researchEngine.py`) asks SearXNG first and
//! falls back to the DuckDuckGo and Bing scrapers. This module goes straight to
//! providers that need no key and no server:
//!
//! 1. DuckDuckGo's HTML page (`_ddg`),
//! 2. Bing's RSS feed (`_bing`),
//! 3. Wikipedia's search API,
//! 4. OpenAlex works search (the engine's scholarly lane, `_openalex_hits`).
//!
//! [`search`] asks them in that order and stops as soon as it has `limit` hits,
//! so a healthy scraper means no request to the encyclopedia or the paper index.
//! Hits are merged and de-duplicated by normalised URL, hits the engine could
//! never fetch (blocked domains, no host, not http) are dropped, and a failing
//! provider only means fewer hits: nothing here returns an error.
//!
//! Every hit is `{title, url, snippet}`, the shape `ResearchEngine.search`
//! returns. OpenAlex hits also carry `is_pdf`, `doi`, `year` and `venue`, as the
//! scholarly lane's hits do.
//!
//! `QUILL_WEBSEARCH_BASE` points every provider at `{base}/duckduckgo`,
//! `{base}/bing`, `{base}/wikipedia` and `{base}/openalex`, so tests can run the
//! whole search against a local stand-in (the `QUILL_VERIFY_BASE` pattern).

use std::collections::HashMap;
use std::time::Duration;

use reqwest::header::{ACCEPT, ACCEPT_ENCODING, USER_AGENT};
use reqwest::{Client, Url};
use serde::Serialize;
use serde_json::Value;

use crate::verify::{decode_entities, py_strip};

/// The scrapers' identity: DuckDuckGo and Bing answer a bot-looking agent with
/// a challenge page (`_HTTP_DEFAULT_HEADERS`).
pub(crate) const BROWSER_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:124.0) Gecko/20100101 Firefox/124.0";
/// The APIs' identity: Wikipedia and OpenAlex ask clients to say who they are.
const API_UA: &str = concat!(
    "Quill/",
    env!("CARGO_PKG_VERSION"),
    " (local-first writing app; +https://github.com/mars-shal/Quill)"
);
/// OpenAlex's polite pool, the address the Python scholarly lane sends.
const MAILTO: &str = "quill@example.com";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A snippet is cut to this many characters, like the Python `[:300]`.
const SNIPPET_CHARS: usize = 300;

// ---------------------------------------------------------------------------
// Endpoints
// ---------------------------------------------------------------------------

/// Origin of every provider. The default points at the real hosts; tests point
/// each one at a local mock server.
#[derive(Debug, Clone)]
pub(crate) struct Endpoints {
    duckduckgo: String,
    bing: String,
    wikipedia: String,
    openalex: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            duckduckgo: "https://html.duckduckgo.com".into(),
            bing: "https://www.bing.com".into(),
            wikipedia: "https://en.wikipedia.org".into(),
            openalex: "https://api.openalex.org".into(),
        }
    }
}

impl Endpoints {
    /// Every provider under one base: `{base}/duckduckgo`, `{base}/bing`, ...
    pub(crate) fn under(base: &str) -> Self {
        let base = base.trim().trim_end_matches('/');
        Self {
            duckduckgo: format!("{base}/duckduckgo"),
            bing: format!("{base}/bing"),
            wikipedia: format!("{base}/wikipedia"),
            openalex: format!("{base}/openalex"),
        }
    }

    /// The real hosts, or everything under `QUILL_WEBSEARCH_BASE` when it is set.
    pub(crate) fn configured() -> Self {
        match std::env::var("QUILL_WEBSEARCH_BASE") {
            Ok(base) if !base.trim().is_empty() => Self::under(&base),
            _ => Self::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Result shape
// ---------------------------------------------------------------------------

/// One search hit. Serialises to the dict the research engine consumes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    /// OpenAlex only: the URL is the open-access PDF.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_pdf: Option<bool>,
    /// OpenAlex only: the DOI without its `https://doi.org/` prefix, or empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    /// OpenAlex only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i64>,
    /// OpenAlex only: the journal or repository name, or empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub venue: Option<String>,
}

impl Hit {
    fn new(title: String, url: String, snippet: String) -> Self {
        Self {
            title,
            url,
            snippet,
            is_pdf: None,
            doi: None,
            year: None,
            venue: None,
        }
    }
}

fn cap(text: &str) -> String {
    text.chars().take(SNIPPET_CHARS).collect()
}

// ---------------------------------------------------------------------------
// HTTP (`_http_get`)
// ---------------------------------------------------------------------------

struct Profile {
    user_agent: &'static str,
    accept: &'static str,
    timeout: Duration,
}

/// `_http_get`'s defaults: a Firefox agent, 12 seconds.
const SCRAPER: Profile = Profile {
    user_agent: BROWSER_UA,
    accept: "text/html,application/rss+xml",
    timeout: Duration::from_secs(12),
};

/// A JSON API: a polite agent, the 20 seconds the OpenAlex lane allows.
const API: Profile = Profile {
    user_agent: API_UA,
    accept: "application/json",
    timeout: Duration::from_secs(20),
};

/// The one outbound path of every provider.
pub(crate) struct Http {
    pub(crate) client: Client,
}

impl Http {
    pub(crate) fn new() -> Self {
        let builder = Client::builder().connect_timeout(CONNECT_TIMEOUT);
        // Tests talk to a loopback mock; a proxy in the environment must not
        // sit in between.
        #[cfg(test)]
        let builder = builder.no_proxy();
        Self {
            client: builder.build().unwrap_or_else(|_| Client::new()),
        }
    }

    /// The response body. A blocked URL, a transport failure and an HTTP error
    /// status are all an `Err`, which a provider turns into no hits.
    async fn get(
        &self,
        url: &str,
        params: &[(&str, String)],
        profile: &Profile,
    ) -> Result<Vec<u8>, String> {
        let target = Url::parse_with_params(url, params)
            .map_err(|err| format!("unusable url {url:?}: {err}"))?;
        if let Some(reason) = blocked_reason(target.as_str()) {
            return Err(format!("blocked url ({reason}): {target}"));
        }
        let failed = |err: reqwest::Error| err.without_url().to_string();
        let response = self
            .client
            .get(target)
            .header(USER_AGENT, profile.user_agent)
            .header(ACCEPT, profile.accept)
            // Ask for the bytes as they are: a proxy that mislabels a gzip body
            // otherwise fails deep in the decoder.
            .header(ACCEPT_ENCODING, "identity")
            .timeout(profile.timeout)
            .send()
            .await
            .map_err(failed)?
            .error_for_status()
            .map_err(failed)?;
        response
            .bytes()
            .await
            .map(|body| body.to_vec())
            .map_err(failed)
    }
}

// ---------------------------------------------------------------------------
// URL safety (`utilis/safety.py::is_blocked_url`)
// ---------------------------------------------------------------------------

/// Host suffixes, matched on a dot boundary: `pornhub.com` blocks
/// `es.pornhub.com` but not `notpornhub.com`.
const BLOCKED_DOMAINS: &[&str] = &[
    // adult / explicit
    "pornhub.com",
    "xvideos.com",
    "xnxx.com",
    "redtube.com",
    "youporn.com",
    "tube8.com",
    "spankbang.com",
    "beeg.com",
    "xhamster.com",
    "hclips.com",
    "drtuber.com",
    "tnaflix.com",
    "eporner.com",
    "nuvid.com",
    "fantasticnudepics.com",
    "onlyfans.com",
    "fansly.com",
    "chaturbate.com",
    "stripchat.com",
    "bongacams.com",
    "livejasmin.com",
    "cam4.com",
    "myfreecams.com",
    "fapdu.com",
    "efukt.com",
    "motherless.com",
    "spanicbang.com",
    "bangbros.com",
    "realityking.com",
    "braazzers.com",
    "bangbrosnetwork.com",
    // gambling
    "bet365.com",
    "draftkings.com",
    "fanduel.com",
    "betmgm.com",
    "williamhill.com",
    "paddypower.com",
    "bwin.com",
    "888casino.com",
    "partycasino.com",
    "stake.com",
    "betonline.ag",
    "bovada.lv",
    // gore / shock
    "liveleak.com",
    "bestgore.com",
    "theync.com",
    "goreview.com",
    "freakytaboo.com",
    "documenting-reality.com",
    // link shorteners (unresolvable destination = unverifiable provenance)
    "bit.ly",
    "tinyurl.com",
    "t.co",
    "goo.gl",
    "ow.ly",
    "is.gd",
    "cutt.ly",
    "rb.gy",
    "shorturl.at",
    "tiny.cc",
    "t.ly",
    // scraping / redirector junk
    "web.archive.org.cache",
    "bitly.io",
];

/// Broad adult terms, matched as a whole host label.
const BLOCKED_HOST_LABELS: &[&str] = &[
    "xxx", "porn", "pornhub", "nsfw", "hentai", "xxxvideo", "sexfilm",
];

/// Why the engine would refuse to fetch `url`, or `None` when it would not.
/// Only http and https with a host pass, as in the Python gate.
pub(crate) fn blocked_reason(url: &str) -> Option<String> {
    let raw = url.trim();
    if raw.is_empty() {
        return Some("empty-url".into());
    }
    let Ok(parsed) = Url::parse(raw) else {
        return Some("unparseable-url".into());
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Some(format!("scheme:{}", parsed.scheme()));
    }
    // `urlparse` reads a host only after `//` and no further slash; the WHATWG
    // parser forgives both (`http:///go/x` becomes host `go`).
    let after_scheme = raw.split_once(':').map_or("", |(_, rest)| rest);
    let host = parsed
        .host_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .trim_end_matches('.')
        .to_string();
    if !after_scheme.starts_with("//") || after_scheme[2..].starts_with('/') || host.is_empty() {
        return Some("no-host".into());
    }
    if let Some(domain) = BLOCKED_DOMAINS
        .iter()
        .find(|domain| host == **domain || host.ends_with(&format!(".{domain}")))
    {
        return Some(format!("domain:{domain}"));
    }
    host.split('.')
        .find(|label| BLOCKED_HOST_LABELS.contains(label))
        .map(|label| format!("host-label:{label}"))
}

// ---------------------------------------------------------------------------
// A small HTML tokenizer
//
// The result pages are machine generated and shallow, so a scanner that keeps
// tag names, attributes and decoded text is all the scrapers need. It follows
// `html.parser` where that decides the result: comments and declarations are
// dropped, `<script>` and `<style>` content is not text, a tag cut off by the
// end of the input is dropped, entities are decoded.
// ---------------------------------------------------------------------------

enum Ev {
    Open {
        name: String,
        attrs: Vec<(String, String)>,
        /// `<tag/>`: opens and closes at once.
        empty: bool,
    },
    Close(String),
    Text(String),
}

fn tokenize(html: &str) -> Vec<Ev> {
    let b = html.as_bytes();
    let mut events = Vec::new();
    let (mut i, mut text_from) = (0, 0);
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let markup = match b.get(i + 1).copied() {
            Some(c) if c.is_ascii_alphabetic() || c == b'!' || c == b'?' => true,
            Some(b'/') => b.get(i + 2).is_some_and(u8::is_ascii_alphabetic),
            _ => false,
        };
        if !markup {
            i += 1;
            continue;
        }
        push_text(&mut events, &html[text_from..i]);
        if matches!(b[i + 1], b'!' | b'?') {
            i = declaration_end(b, i);
        } else {
            let Some((end, event)) = parse_tag(html, i) else {
                // A tag cut off by the end of the input is dropped, not text.
                return events;
            };
            // Script and style content is code, never page text: skip to its end tag.
            let raw_text_end = match &event {
                Ev::Open {
                    name, empty: false, ..
                } if matches!(name.as_str(), "script" | "style") => {
                    Some(find_ci(b, format!("</{name}").as_bytes(), end).unwrap_or(b.len()))
                }
                _ => None,
            };
            events.push(event);
            i = raw_text_end.unwrap_or(end);
        }
        text_from = i;
    }
    push_text(&mut events, &html[text_from..]);
    events
}

fn push_text(events: &mut Vec<Ev>, raw: &str) {
    if !raw.is_empty() {
        events.push(Ev::Text(decode_entities(raw)));
    }
}

/// First index at or after `from` where `needle` occurs, ignoring ASCII case.
fn find_ci(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let last = haystack.len().checked_sub(needle.len())?;
    (from..=last).find(|&k| haystack[k..k + needle.len()].eq_ignore_ascii_case(needle))
}

/// Index just past a comment, declaration or processing instruction at `i`.
fn declaration_end(b: &[u8], i: usize) -> usize {
    if b[i..].starts_with(b"<!--") {
        find_ci(b, b"-->", i + 4).map_or(b.len(), |k| k + 3)
    } else {
        b[i..]
            .iter()
            .position(|&c| c == b'>')
            .map_or(b.len(), |k| i + k + 1)
    }
}

/// The tag at `i` (which holds `<` and a name start) and the index after it.
/// `None` when the input ends inside the tag.
fn parse_tag(html: &str, i: usize) -> Option<(usize, Ev)> {
    let b = html.as_bytes();
    let skip_space = |mut j: usize| {
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        j
    };
    let mut j = i + 1;
    let closing = b[j] == b'/';
    if closing {
        j += 1;
    }
    let name_from = j;
    while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b'/' | b'>') {
        j += 1;
    }
    let name = html[name_from..j].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut empty = false;
    loop {
        j = skip_space(j);
        match b.get(j)? {
            b'>' => {
                j += 1;
                break;
            }
            b'/' => {
                empty = b.get(j + 1) == Some(&b'>');
                j += 1;
                continue;
            }
            _ => {}
        }
        let key_from = j;
        while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b'=' | b'>' | b'/') {
            j += 1;
        }
        if j == key_from {
            j += 1;
            continue;
        }
        let key = html[key_from..j].to_ascii_lowercase();
        let mut value = String::new();
        j = skip_space(j);
        if b.get(j) == Some(&b'=') {
            j = skip_space(j + 1);
            match *b.get(j)? {
                quote @ (b'"' | b'\'') => {
                    let from = j + 1;
                    j = from + b[from..].iter().position(|&c| c == quote)?;
                    value = decode_entities(&html[from..j]);
                    j += 1;
                }
                _ => {
                    let from = j;
                    while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                        j += 1;
                    }
                    value = decode_entities(&html[from..j]);
                }
            }
        }
        attrs.push((key, value));
    }
    let event = if closing {
        Ev::Close(name)
    } else {
        Ev::Open { name, attrs, empty }
    };
    Some((j, event))
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// CSS `.class`: one of the whitespace-separated tokens of `class`.
fn has_class(attrs: &[(String, String)], class: &str) -> bool {
    attr(attrs, "class").is_some_and(|value| value.split_whitespace().any(|c| c == class))
}

/// Index of the end tag that closes the element opened at `open`, or the end
/// of `events` when it is never closed.
fn element_end(events: &[Ev], open: usize) -> usize {
    let Ev::Open { name: tag, .. } = &events[open] else {
        return open;
    };
    let mut depth = 1;
    for (k, event) in events.iter().enumerate().skip(open + 1) {
        match event {
            Ev::Open {
                name, empty: false, ..
            } if name == tag => depth += 1,
            Ev::Close(name) if name == tag => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            _ => {}
        }
    }
    events.len()
}

/// `tag.get_text(strip=True)`: every text node stripped, joined with nothing
/// between them. `Rust <b>lang</b> site` reads `Rustlangsite`, as it does in
/// the Python scrapers.
fn stripped_text(events: &[Ev]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            Ev::Text(text) => Some(py_strip(text)),
            _ => None,
        })
        .collect()
}

/// The text of `html` with tags removed and whitespace collapsed.
fn plain_text(html: &str) -> String {
    let text: String = tokenize(html)
        .iter()
        .filter_map(|event| match event {
            Ev::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// DuckDuckGo (`_ddg`)
// ---------------------------------------------------------------------------

/// Hits from DuckDuckGo's HTML endpoint. Empty when it is unreachable or the
/// page holds no results.
pub async fn duckduckgo(query: &str, limit: usize) -> Vec<Hit> {
    duckduckgo_with(&Http::new(), &Endpoints::configured(), query, limit).await
}

async fn duckduckgo_with(
    http: &Http,
    endpoints: &Endpoints,
    query: &str,
    limit: usize,
) -> Vec<Hit> {
    let url = format!("{}/html/", endpoints.duckduckgo);
    match http.get(&url, &[("q", query.to_string())], &SCRAPER).await {
        Ok(body) => parse_duckduckgo(&String::from_utf8_lossy(&body), limit),
        Err(err) => {
            tracing::debug!("duckduckgo failed: {err}");
            Vec::new()
        }
    }
}

/// `div.result` blocks holding an `a.result__a`; the link's `href` is run
/// through [`resolve_duckduckgo`].
fn parse_duckduckgo(html: &str, limit: usize) -> Vec<Hit> {
    let events = tokenize(html);
    let mut hits = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let Ev::Open {
            name,
            attrs,
            empty: false,
        } = event
        else {
            continue;
        };
        if name != "div" || !has_class(attrs, "result") {
            continue;
        }
        let block = &events[i + 1..element_end(&events, i)];
        let Some((link, title)) = anchor(block, "result__a") else {
            continue;
        };
        let href = resolve_duckduckgo(attr(link, "href").unwrap_or(""));
        if href.is_empty() {
            continue;
        }
        let snippet = anchor(block, "result__snippet").map_or_else(String::new, |(_, text)| text);
        hits.push(Hit::new(title, href, cap(&snippet)));
    }
    hits.truncate(limit);
    hits
}

/// The first `<a class=...>` in `block`: its attributes and stripped text.
fn anchor<'a>(block: &'a [Ev], class: &str) -> Option<(&'a [(String, String)], String)> {
    let at = block.iter().position(
        |event| matches!(event, Ev::Open { name, attrs, .. } if name == "a" && has_class(attrs, class)),
    )?;
    let Ev::Open { attrs, empty, .. } = &block[at] else {
        return None;
    };
    let text = if *empty {
        String::new()
    } else {
        stripped_text(&block[at + 1..element_end(block, at)])
    };
    Some((attrs, text))
}

/// `_resolve_ddg`: DuckDuckGo wraps every result in
/// `//duckduckgo.com/l/?uddg=<url>`; the link is the `uddg` value.
fn resolve_duckduckgo(href: &str) -> String {
    if href.is_empty() {
        return String::new();
    }
    let href = match href.strip_prefix("//") {
        Some(rest) => format!("https://{rest}"),
        None => href.to_string(),
    };
    if let Ok(url) = Url::parse(&href) {
        if url
            .host_str()
            .is_some_and(|host| host.contains("duckduckgo.com"))
            && url.path().starts_with("/l/")
        {
            if let Some((_, target)) = url
                .query_pairs()
                .find(|(key, value)| key == "uddg" && !value.is_empty())
            {
                return target.into_owned();
            }
        }
    }
    href
}

// ---------------------------------------------------------------------------
// Bing (`_bing`)
// ---------------------------------------------------------------------------

/// Hits from Bing's RSS feed (`format=rss`). Empty when it is unreachable or
/// answers with something that is not RSS.
pub async fn bing(query: &str, limit: usize) -> Vec<Hit> {
    bing_with(&Http::new(), &Endpoints::configured(), query, limit).await
}

async fn bing_with(http: &Http, endpoints: &Endpoints, query: &str, limit: usize) -> Vec<Hit> {
    let url = format!("{}/search", endpoints.bing);
    let params = [("q", query.to_string()), ("format", "rss".to_string())];
    match http.get(&url, &params, &SCRAPER).await {
        Ok(body) => parse_bing(&body, limit),
        Err(err) => {
            tracing::debug!("bing failed: {err}");
            Vec::new()
        }
    }
}

/// RSS is XML: `<link>` is a void element in HTML, so an HTML parser would
/// silently lose every URL. Items without a title or an http(s) link are dropped.
fn parse_bing(body: &[u8], limit: usize) -> Vec<Hit> {
    let xml = String::from_utf8_lossy(body);
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let Ok(doc) = roxmltree::Document::parse_with_options(&xml, options) else {
        return Vec::new();
    };
    // ElementTree's `findtext`: the text before a child element's first child.
    let child_text = |item: roxmltree::Node, tag: &str| -> String {
        item.children()
            .find(|node| node.has_tag_name(tag))
            .and_then(|node| node.first_child())
            .filter(|first| first.is_text())
            .and_then(|first| first.text())
            .map(|text| py_strip(text).to_string())
            .unwrap_or_default()
    };
    let mut hits = Vec::new();
    for item in doc.descendants().filter(|node| node.has_tag_name("item")) {
        let (title, link) = (child_text(item, "title"), child_text(item, "link"));
        let description = child_text(item, "description");
        let scheme = link.to_ascii_lowercase();
        if title.is_empty()
            || link.is_empty()
            || !(scheme.starts_with("http://") || scheme.starts_with("https://"))
        {
            continue;
        }
        hits.push(Hit::new(title, link, cap(&description)));
    }
    hits.truncate(limit);
    hits
}

// ---------------------------------------------------------------------------
// Wikipedia
// ---------------------------------------------------------------------------

/// Hits from English Wikipedia's search API: page title, article URL and the
/// plain-text excerpt around the match.
pub async fn wikipedia(query: &str, limit: usize) -> Vec<Hit> {
    wikipedia_with(&Http::new(), &Endpoints::configured(), query, limit).await
}

async fn wikipedia_with(http: &Http, endpoints: &Endpoints, query: &str, limit: usize) -> Vec<Hit> {
    let url = format!("{}/w/api.php", endpoints.wikipedia);
    let params = [
        ("action", "query".to_string()),
        ("list", "search".to_string()),
        ("srsearch", query.to_string()),
        ("srlimit", limit.clamp(1, 50).to_string()),
        ("srprop", "snippet".to_string()),
        ("format", "json".to_string()),
        ("utf8", "1".to_string()),
    ];
    let body = match http.get(&url, &params, &API).await {
        Ok(body) => body,
        Err(err) => {
            tracing::debug!("wikipedia failed: {err}");
            return Vec::new();
        }
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return Vec::new();
    };
    parse_wikipedia(&payload, &endpoints.wikipedia, limit)
}

fn parse_wikipedia(payload: &Value, origin: &str, limit: usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    for item in payload["query"]["search"].as_array().into_iter().flatten() {
        let title = item["title"].as_str().unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let snippet = plain_text(item["snippet"].as_str().unwrap_or(""));
        hits.push(Hit::new(
            title.to_string(),
            format!("{origin}/wiki/{}", article_path(title)),
            cap(&snippet),
        ));
    }
    hits.truncate(limit);
    hits
}

/// A title as it appears in an article URL: spaces are underscores and only
/// the characters Wikipedia itself leaves bare stay bare.
fn article_path(title: &str) -> String {
    let mut path = String::with_capacity(title.len());
    for byte in title.replace(' ', "_").bytes() {
        if byte.is_ascii_alphanumeric() || b"_-.~!*'(),:;@$/".contains(&byte) {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    path
}

// ---------------------------------------------------------------------------
// OpenAlex (`_openalex_hits`)
// ---------------------------------------------------------------------------

/// Open-access papers from OpenAlex works search. The URL is the open-access
/// PDF when there is one, else the landing page, else the DOI link; the
/// snippet is the start of the abstract.
pub async fn openalex(query: &str, limit: usize) -> Vec<Hit> {
    openalex_with(&Http::new(), &Endpoints::configured(), query, limit).await
}

pub(crate) async fn openalex_with(
    http: &Http,
    endpoints: &Endpoints,
    query: &str,
    limit: usize,
) -> Vec<Hit> {
    let url = format!("{}/works", endpoints.openalex);
    let params = [
        ("search", query.to_string()),
        ("filter", "is_oa:true".to_string()),
        (
            "select",
            "doi,title,publication_year,primary_location,best_oa_location,abstract_inverted_index"
                .to_string(),
        ),
        ("per-page", limit.clamp(1, 25).to_string()),
        ("mailto", MAILTO.to_string()),
    ];
    let body = match http.get(&url, &params, &API).await {
        Ok(body) => body,
        Err(err) => {
            tracing::debug!("openalex failed: {err}");
            return Vec::new();
        }
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return Vec::new();
    };
    let mut hits: Vec<Hit> = payload["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(openalex_hit)
        .collect();
    hits.truncate(limit);
    hits
}

fn openalex_hit(work: &Value) -> Option<Hit> {
    let (primary, best) = (&work["primary_location"], &work["best_oa_location"]);
    let text = |value: &Value| value.as_str().unwrap_or("").trim().to_string();
    let pdf = [text(&best["pdf_url"]), text(&primary["pdf_url"])]
        .into_iter()
        .find(|url| !url.is_empty())
        .unwrap_or_default();
    let landing = text(&primary["landing_page_url"]);
    let doi = text(&work["doi"]).replace("https://doi.org/", "");
    let url = [
        pdf.clone(),
        landing,
        if doi.is_empty() {
            String::new()
        } else {
            format!("https://doi.org/{doi}")
        },
    ]
    .into_iter()
    .find(|url| !url.is_empty())?;
    let title = work["title"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        return None;
    }
    let venue = primary["source"]["display_name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let year = work["publication_year"].as_i64();
    let mut snippet = abstract_text(&work["abstract_inverted_index"]);
    if snippet.is_empty() {
        let year = year.filter(|y| *y != 0).map(|y| y.to_string());
        snippet = [Some(venue.clone()), year]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    Some(Hit {
        is_pdf: Some(!pdf.is_empty()),
        doi: Some(doi),
        year,
        venue: Some(venue),
        ..Hit::new(title, url, cap(&snippet))
    })
}

/// The abstract OpenAlex stores as `{word: [positions]}`, put back in order.
fn abstract_text(index: &Value) -> String {
    let mut words: Vec<(u64, &str)> = index
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(word, positions)| {
            positions
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|at| at.as_u64().map(|at| (at, word.as_str())))
        })
        .collect();
    words.sort_unstable_by_key(|(at, _)| *at);
    words
        .into_iter()
        .map(|(_, word)| word)
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Merging
// ---------------------------------------------------------------------------

/// Hits in the order providers were asked, one per page.
struct Merge {
    limit: usize,
    hits: Vec<Hit>,
    at: HashMap<String, usize>,
}

impl Merge {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            hits: Vec::new(),
            at: HashMap::new(),
        }
    }

    fn is_full(&self) -> bool {
        self.hits.len() >= self.limit
    }

    /// Adds `hits` that have a title and a fetchable URL and are new. A page
    /// seen before keeps its first hit, taking a snippet if it had none.
    fn add(&mut self, hits: Vec<Hit>) {
        for mut hit in hits {
            hit.title = hit.title.trim().to_string();
            hit.url = hit.url.trim().to_string();
            if hit.title.is_empty() || blocked_reason(&hit.url).is_some() {
                continue;
            }
            let key = dedup_key(&hit.url);
            if let Some(&seen) = self.at.get(&key) {
                if self.hits[seen].snippet.is_empty() {
                    self.hits[seen].snippet = hit.snippet;
                }
            } else if !self.is_full() {
                self.at.insert(key, self.hits.len());
                self.hits.push(hit);
            }
        }
    }
}

/// Two URLs with the same key are the same page for a reader: scheme, `www.`,
/// fragment, a trailing slash, query order and tracking parameters do not count.
fn dedup_key(url: &str) -> String {
    let Ok(parsed) = Url::parse(url) else {
        return url.trim().to_lowercase();
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let port = parsed.port().map_or_else(String::new, |p| format!(":{p}"));
    let mut query: Vec<String> = parsed
        .query_pairs()
        .filter(|(key, _)| !key.starts_with("utm_") && !matches!(&**key, "fbclid" | "gclid"))
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    query.sort();
    format!(
        "{host}{port}{}?{}",
        parsed.path().trim_end_matches('/'),
        query.join("&")
    )
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Up to `limit` hits for `query`, as the dicts the research engine reads.
///
/// DuckDuckGo first, then Bing, Wikipedia and OpenAlex, each asked only while
/// there are fewer than `limit` hits. A provider that fails or answers with
/// junk contributes nothing; when all of them do, the list is empty. This never
/// returns an error.
pub async fn search(query: &str, limit: usize) -> Vec<Value> {
    search_with(&Http::new(), &Endpoints::configured(), query, limit).await
}

pub(crate) async fn search_with(
    http: &Http,
    endpoints: &Endpoints,
    query: &str,
    limit: usize,
) -> Vec<Value> {
    if query.trim().is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut merge = Merge::new(limit);
    merge.add(duckduckgo_with(http, endpoints, query, limit).await);
    if !merge.is_full() {
        merge.add(bing_with(http, endpoints, query, limit).await);
    }
    if !merge.is_full() {
        merge.add(wikipedia_with(http, endpoints, query, limit).await);
    }
    if !merge.is_full() {
        merge.add(openalex_with(http, endpoints, query, limit).await);
    }
    merge
        .hits
        .iter()
        .filter_map(|hit| serde_json::to_value(hit).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex, OnceLock};

    const DDG: &str = include_str!("../tests/fixtures/websearch/ddg.html");
    const DDG_EMPTY: &str = include_str!("../tests/fixtures/websearch/ddg_empty.html");
    const BING: &str = include_str!("../tests/fixtures/websearch/bing.rss");
    const BING_BAD: &str = include_str!("../tests/fixtures/websearch/bing_bad.xml");
    const WIKIPEDIA: &str = include_str!("../tests/fixtures/websearch/wikipedia.json");
    const OPENALEX: &str = include_str!("../tests/fixtures/websearch/openalex.json");

    // ----- parity with the Python parsers ---------------------------------
    //
    // parity_cases.json holds what `_ddg`, `_bing`, `_openalex_hits`,
    // `_resolve_ddg` and `is_blocked_url` return for the fixtures and URLs
    // listed in tests/fixtures/websearch/gen_cases.py.

    fn parity(section: &str) -> &'static Vec<Value> {
        static CASES: OnceLock<Value> = OnceLock::new();
        CASES.get_or_init(|| {
            serde_json::from_str(include_str!(
                "../tests/fixtures/websearch/parity_cases.json"
            ))
            .unwrap()
        })[section]
            .as_array()
            .unwrap_or_else(|| panic!("no section {section}"))
    }

    fn expected_hits(section: &str, fixture: &str) -> &'static Vec<Value> {
        parity(section)
            .iter()
            .find(|case| case["fixture"] == fixture)
            .unwrap_or_else(|| panic!("no case for {fixture}"))["hits"]
            .as_array()
            .unwrap()
    }

    fn title_url_snippet(hits: &[Hit]) -> Vec<Value> {
        hits.iter()
            .map(|h| json!({"title": h.title, "url": h.url, "snippet": h.snippet}))
            .collect()
    }

    #[test]
    fn duckduckgo_matches_python() {
        for fixture in ["ddg.html", "ddg_empty.html"] {
            let html = if fixture == "ddg.html" {
                DDG
            } else {
                DDG_EMPTY
            };
            assert_eq!(
                title_url_snippet(&parse_duckduckgo(html, 8)),
                *expected_hits("duckduckgo", fixture),
                "{fixture}"
            );
        }
    }

    #[test]
    fn duckduckgo_reads_the_fixture_sensibly() {
        let hits = parse_duckduckgo(DDG, 8);
        assert_eq!(hits.len(), 8);
        assert_eq!(hits[0].url, "https://www.rust-lang.org/");
        assert_eq!(hits[0].title, "Rust Programming Language");
        // The redirect wrapper is gone, percent-escapes are decoded.
        assert_eq!(
            hits[1].url,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        assert_eq!(hits[2].title, "Rust & Go: a comparison '2024'");
        // The script block's fake result is not a hit; a result without a
        // snippet or without a link is handled.
        assert!(hits.iter().all(|h| h.url != "https://script.invalid/"));
        assert_eq!(hits[3].snippet, "");
        assert!(hits
            .iter()
            .all(|h| h.title != "Broken result without a link"));
        assert_eq!(hits[5].snippet.chars().count(), SNIPPET_CHARS);
        assert_eq!(parse_duckduckgo(DDG, 3).len(), 3);
        assert!(parse_duckduckgo("", 8).is_empty());
    }

    #[test]
    fn bing_matches_python() {
        for (fixture, body) in [("bing.rss", BING), ("bing_bad.xml", BING_BAD)] {
            assert_eq!(
                title_url_snippet(&parse_bing(body.as_bytes(), 8)),
                *expected_hits("bing", fixture),
                "{fixture}"
            );
        }
    }

    #[test]
    fn bing_reads_the_fixture_sensibly() {
        let hits = parse_bing(BING.as_bytes(), 8);
        assert_eq!(hits.len(), 7);
        assert_eq!(hits[2].title, "Padded & escaped title");
        assert_eq!(hits[2].url, "https://padded.example.org/page?a=1&b=2");
        assert!(hits.iter().all(|h| h.url.starts_with("http")));
        assert_eq!(parse_bing(BING.as_bytes(), 2).len(), 2);
        assert!(parse_bing(b"", 8).is_empty());
        assert!(parse_bing(&[0xff, 0xfe, b'<'], 8).is_empty());
    }

    #[test]
    fn openalex_matches_python() {
        let payload: Value = serde_json::from_str(OPENALEX).unwrap();
        let hits: Vec<Hit> = payload["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(openalex_hit)
            .collect();
        let expected = expected_hits("openalex", "openalex.json");
        assert_eq!(hits.len(), expected.len());
        for (hit, want) in hits.iter().zip(expected) {
            assert_eq!(hit.title, want["title"]);
            assert_eq!(hit.url, want["url"]);
            assert_eq!(hit.is_pdf, want["is_pdf"].as_bool());
            assert_eq!(hit.doi.as_deref(), want["doi"].as_str());
            assert_eq!(hit.year, want["year"].as_i64());
            assert_eq!(hit.venue.as_deref(), want["venue"].as_str());
        }
    }

    #[test]
    fn openalex_snippet_is_the_abstract() {
        let payload: Value = serde_json::from_str(OPENALEX).unwrap();
        let works = payload["results"].as_array().unwrap();
        // Words come back in position order, a repeated word at each position.
        assert_eq!(
            openalex_hit(&works[0]).unwrap().snippet,
            "Rust is a systems language that prevents data races. Rust ownership makes this possible."
        );
        // No abstract: venue and year, as the Python lane writes them.
        assert_eq!(
            openalex_hit(&works[1]).unwrap().snippet,
            "Journal of Systems and Software 2021"
        );
        assert_eq!(abstract_text(&Value::Null), "");
    }

    #[test]
    fn openalex_falls_back_to_the_doi_link() {
        let work = json!({
            "doi": "https://doi.org/10.1000/xyz",
            "title": "Only a DOI",
            "publication_year": 2022,
            "primary_location": null,
        });
        let hit = openalex_hit(&work).unwrap();
        assert_eq!(hit.url, "https://doi.org/10.1000/xyz");
        assert_eq!(hit.doi.as_deref(), Some("10.1000/xyz"));
        assert_eq!(hit.is_pdf, Some(false));
        assert!(openalex_hit(&json!({"title": "No location, no DOI"})).is_none());
        assert!(openalex_hit(&json!(null)).is_none());
    }

    #[test]
    fn wikipedia_reads_the_fixture() {
        let payload: Value = serde_json::from_str(WIKIPEDIA).unwrap();
        let hits = parse_wikipedia(&payload, "https://en.wikipedia.org", 10);
        assert_eq!(hits.len(), 4);
        assert_eq!(hits[0].title, "Rust (programming language)");
        assert_eq!(
            hits[0].url,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        // Markup is gone, entities are decoded, whitespace is collapsed.
        assert_eq!(
            hits[0].snippet,
            "Rust is a general-purpose programming language emphasizing performance, type safety, and concurrency. It enforces memory safety\""
        );
        assert_eq!(
            hits[1].snippet,
            "Rust is an iron oxide, a usually reddish-brown oxide formed by the reaction of iron and oxygen & moisture"
        );
        assert_eq!(hits[2].url, "https://en.wikipedia.org/wiki/C%2B%2B");
        assert_eq!(
            hits[3].url,
            "https://en.wikipedia.org/wiki/Ada_Lovelace's_notes"
        );
        assert_eq!(parse_wikipedia(&payload, "https://x", 2).len(), 2);
        assert!(parse_wikipedia(&json!({"query": 5}), "https://x", 5).is_empty());
    }

    #[test]
    fn article_paths_match_wikipedia() {
        assert_eq!(
            article_path("Rust (programming language)"),
            "Rust_(programming_language)"
        );
        assert_eq!(article_path("AT&T"), "AT%26T");
        assert_eq!(article_path("Zürich"), "Z%C3%BCrich");
        assert_eq!(article_path("What?#"), "What%3F%23");
    }

    #[test]
    fn duckduckgo_links_resolve_like_python() {
        for case in parity("resolve_ddg") {
            let href = case["href"].as_str().unwrap();
            assert_eq!(
                resolve_duckduckgo(href),
                case["url"].as_str().unwrap(),
                "{href}"
            );
        }
    }

    #[test]
    fn blocked_urls_match_python() {
        for case in parity("blocked") {
            let url = case["url"].as_str().unwrap();
            assert_eq!(
                blocked_reason(url).is_some(),
                case["blocked"].as_bool().unwrap(),
                "{url:?}"
            );
        }
    }

    #[test]
    fn tokenizer_handles_awkward_markup() {
        let html = "<DIV Class='Result  extra' data-x=1 hidden><a href=x/y class=\"result__a\">t&amp;t</a><br/><!-- <a class=result__a> --><p>cut <b";
        let events = tokenize(html);
        let Ev::Open { name, attrs, .. } = &events[0] else {
            panic!("no div");
        };
        assert_eq!(name, "div");
        // The class value keeps its case; only names are lower-cased.
        assert!(has_class(attrs, "Result") && !has_class(attrs, "result"));
        assert_eq!(attr(attrs, "data-x"), Some("1"));
        assert_eq!(attr(attrs, "hidden"), Some(""));
        let (link, text) = anchor(&events, "result__a").unwrap();
        assert_eq!(attr(link, "href"), Some("x/y"));
        assert_eq!(text, "t&t");
        // The commented-out anchor and the tag cut off at the end are not there.
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Ev::Open { name, .. } if name == "a"))
                .count(),
            1
        );
        assert!(!events
            .iter()
            .any(|e| matches!(e, Ev::Text(t) if t.contains("<b"))));
        assert_eq!(plain_text("a <b>b</b>\n  c &lt; d"), "a b c < d");
    }

    // ----- merging ---------------------------------------------------------

    fn hit(title: &str, url: &str, snippet: &str) -> Hit {
        Hit::new(title.into(), url.into(), snippet.into())
    }

    #[test]
    fn equivalent_urls_share_a_key() {
        let key = dedup_key("https://www.rust-lang.org/learn/");
        for same in [
            "http://rust-lang.org/learn/#install",
            "https://RUST-LANG.org/learn?utm_source=news&utm_medium=x",
            "https://rust-lang.org/learn?fbclid=abc",
        ] {
            assert_eq!(dedup_key(same), key, "{same}");
        }
        for other in [
            "https://rust-lang.org/learn/book",
            "https://rust-lang.org:8443/learn",
            "https://blog.rust-lang.org/learn",
            "https://rust-lang.org/learn?page=2",
        ] {
            assert_ne!(dedup_key(other), key, "{other}");
        }
        assert_eq!(
            dedup_key("https://a.example/p?b=2&a=1"),
            dedup_key("https://a.example/p?a=1&b=2")
        );
    }

    #[test]
    fn merge_dedupes_filters_and_caps() {
        let mut merge = Merge::new(3);
        merge.add(vec![
            hit("A", "https://www.example.com/a/", ""),
            hit("", "https://example.com/untitled", "no title"),
            hit("Bad host", "/relative", "x"),
            hit("Porn", "https://es.pornhub.com/x", "x"),
            hit("Short link", "https://bit.ly/abc", "x"),
            hit("  B  ", " https://example.com/b ", "b"),
        ]);
        merge.add(vec![
            hit("A again", "http://example.com/a#top", "filled in"),
            hit("C", "https://example.com/c", "c"),
            hit("D", "https://example.com/d", "past the cap"),
        ]);
        let hits: Vec<_> = merge
            .hits
            .iter()
            .map(|h| (&*h.title, &*h.url, &*h.snippet))
            .collect();
        assert_eq!(
            hits,
            [
                ("A", "https://www.example.com/a/", "filled in"),
                ("B", "https://example.com/b", "b"),
                ("C", "https://example.com/c", "c"),
            ]
        );
        assert!(merge.is_full());
    }

    // ----- mock server -----------------------------------------------------

    struct Route {
        path: &'static str,
        status: u16,
        content_type: &'static str,
        body: Vec<u8>,
    }

    fn route(
        path: &'static str,
        status: u16,
        content_type: &'static str,
        body: impl Into<Vec<u8>>,
    ) -> Route {
        Route {
            path,
            status,
            content_type,
            body: body.into(),
        }
    }

    /// (request target, lower-cased header block) of every request served.
    type Log = Arc<Mutex<Vec<(String, String)>>>;

    /// Answers each request with the route for its path, or a 404. Returns the
    /// origin and the request log.
    fn start_mock(routes: Vec<Route>) -> (String, Log) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let log = Log::default();
        let shared = (Arc::new(routes), log.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (routes, log) = (shared.0.clone(), shared.1.clone());
                std::thread::spawn(move || serve(stream, &routes, &log));
            }
        });
        (origin, log)
    }

    fn serve(mut stream: std::net::TcpStream, routes: &[Route], log: &Log) {
        let mut request = Vec::new();
        let mut chunk = [0u8; 2048];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => request.extend_from_slice(&chunk[..n]),
            }
        }
        let head = String::from_utf8_lossy(&request).into_owned();
        let target = head.split_whitespace().nth(1).unwrap_or("/").to_string();
        log.lock()
            .unwrap()
            .push((target.clone(), head.to_lowercase()));
        let path = target.split_once('?').map_or(&*target, |(path, _)| path);
        let (head, body) = match routes.iter().find(|r| r.path == path) {
            None => ("HTTP/1.1 404 Not Found\r\n".to_string(), Vec::new()),
            Some(r) => (
                format!(
                    "HTTP/1.1 {} X\r\nContent-Type: {}\r\n",
                    r.status, r.content_type
                ),
                r.body.clone(),
            ),
        };
        let head = format!(
            "{head}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body);
    }

    /// An origin nothing listens on: every request is refused at once.
    fn dead_origin() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    }

    fn requests(log: &Log) -> Vec<(String, String)> {
        log.lock().unwrap().clone()
    }

    async fn run(origin: &str, query: &str, limit: usize) -> Vec<Value> {
        search_with(&Http::new(), &Endpoints::under(origin), query, limit).await
    }

    fn urls(hits: &[Value]) -> Vec<&str> {
        hits.iter().map(|h| h["url"].as_str().unwrap()).collect()
    }

    // ----- end to end ------------------------------------------------------

    #[tokio::test]
    async fn search_merges_providers_and_survives_a_failing_one() {
        // OpenAlex repeats a page Bing returned, under another scheme and host
        // spelling (`Learn Rust`); the other two works are new.
        let openalex = json!({"results": [
            {"title": "The Rust book", "primary_location": {"landing_page_url": "http://DOC.rust-lang.org/book"},
             "abstract_inverted_index": {"Read": [0], "online.": [1]}},
            {"title": "Learn Rust", "primary_location": {"landing_page_url": "https://www.rust-lang.org/learn"}},
            {"title": "A paper", "doi": "https://doi.org/10.1000/paper", "publication_year": 2023,
             "primary_location": {"landing_page_url": "https://journal.example.org/paper", "source": {"display_name": "J. Rust"}}},
        ]});
        let (origin, log) = start_mock(vec![
            route("/duckduckgo/html/", 500, "text/plain", "boom"),
            route("/bing/search", 200, "application/rss+xml", BING),
            route("/wikipedia/w/api.php", 200, "application/json", WIKIPEDIA),
            route(
                "/openalex/works",
                200,
                "application/json",
                openalex.to_string(),
            ),
        ]);
        let hits = run(&origin, "rust language", 20).await;

        // Bing's seven, Wikipedia's four, OpenAlex's two new works.
        assert_eq!(hits.len(), 13, "{hits:#?}");
        let urls = urls(&hits);
        assert_eq!(urls[0], "https://www.rust-lang.org/");
        let keys: Vec<_> = urls.iter().map(|u| dedup_key(u)).collect();
        let unique: std::collections::HashSet<_> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len(), "duplicate pages in {urls:?}");
        // Scrapers first, then the encyclopedia, then the paper index.
        let position = |needle: &str| urls.iter().position(|u| u.contains(needle)).unwrap();
        assert!(position("padded.example.org") < position("/wikipedia/wiki/"));
        assert!(position("/wikipedia/wiki/") < position("journal.example.org"));
        // Bing's `learn` page took OpenAlex's duplicate; the paper keeps its own fields.
        assert_eq!(
            urls.iter()
                .filter(|u| u.contains("rust-lang.org/learn"))
                .count(),
            1
        );
        let paper = hits.last().unwrap();
        assert_eq!(paper["url"], "https://journal.example.org/paper");
        assert_eq!(paper["doi"], "10.1000/paper");
        assert_eq!(paper["year"], 2023);
        assert_eq!(paper["venue"], "J. Rust");
        assert_eq!(paper["is_pdf"], false);
        // Scraper hits are exactly {title, url, snippet}.
        assert_eq!(hits[0].as_object().unwrap().len(), 3);
        assert_eq!(hits[0]["title"], "Rust Programming Language");

        let seen = requests(&log);
        let find = |path: &str| {
            seen.iter()
                .find(|(target, _)| target.starts_with(path))
                .unwrap()
        };
        let ddg = find("/duckduckgo/html/");
        assert!(ddg.0.contains("q=rust+language"), "{}", ddg.0);
        assert!(ddg.1.contains("user-agent: mozilla/5.0"), "{}", ddg.1);
        assert!(ddg.1.contains("accept-encoding: identity"), "{}", ddg.1);
        let bing = find("/bing/search");
        assert!(bing.0.contains("q=rust+language") && bing.0.contains("format=rss"));
        let wiki = find("/wikipedia/w/api.php");
        assert!(wiki.1.contains("user-agent: quill/"), "{}", wiki.1);
        assert!(wiki.0.contains("action=query") && wiki.0.contains("list=search"));
        let alex = find("/openalex/works");
        assert!(alex.0.contains("search=rust+language") && alex.0.contains("mailto="));
        assert!(alex.0.contains("per-page=20"), "{}", alex.0);
    }

    #[tokio::test]
    async fn search_stops_at_the_limit_without_asking_further_providers() {
        let (origin, log) = start_mock(vec![route("/duckduckgo/html/", 200, "text/html", DDG)]);
        let hits = run(&origin, "rust", 3).await;
        assert_eq!(hits.len(), 3);
        assert_eq!(
            hits[1]["url"],
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        let seen = requests(&log);
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].0.starts_with("/duckduckgo/html/"));
    }

    #[tokio::test]
    async fn search_falls_through_to_later_providers_when_the_scraper_is_empty() {
        let (origin, log) = start_mock(vec![
            route("/duckduckgo/html/", 200, "text/html", DDG_EMPTY),
            route("/bing/search", 200, "text/xml", BING_BAD),
            route("/wikipedia/w/api.php", 200, "application/json", WIKIPEDIA),
        ]);
        let hits = run(&origin, "rust", 5).await;
        assert_eq!(hits.len(), 4);
        assert!(urls(&hits).iter().all(|u| u.contains("/wikipedia/wiki/")));
        // OpenAlex was still asked for the missing fifth and answered 404.
        assert_eq!(requests(&log).len(), 4);
    }

    #[tokio::test]
    async fn search_returns_nothing_when_every_provider_is_junk() {
        let (origin, _) = start_mock(vec![
            route(
                "/duckduckgo/html/",
                200,
                "text/html",
                b"\xff\xfe<<<div class=result><a".to_vec(),
            ),
            route(
                "/bing/search",
                200,
                "application/rss+xml",
                "<rss><channel><item><title>x",
            ),
            route(
                "/wikipedia/w/api.php",
                200,
                "application/json",
                r#"{"query": 5}"#,
            ),
            route("/openalex/works", 200, "application/json", "[1, 2, 3]"),
        ]);
        assert!(run(&origin, "rust", 8).await.is_empty());
    }

    #[tokio::test]
    async fn search_returns_nothing_when_every_provider_is_unreachable() {
        assert!(run(&dead_origin(), "rust", 8).await.is_empty());
        // Every path answers 404.
        let (origin, _) = start_mock(Vec::new());
        assert!(run(&origin, "rust", 8).await.is_empty());
    }

    #[tokio::test]
    async fn search_drops_hits_the_engine_could_not_fetch() {
        let rss = "<rss><channel>\
            <item><title>Adult</title><link>https://es.pornhub.com/x</link></item>\
            <item><title>Short</title><link>https://bit.ly/abc</link></item>\
            <item><title>Label</title><link>https://xxx.example.com/</link></item>\
            <item><title>Good</title><link>https://good.example.org/a</link><description>ok</description></item>\
            </channel></rss>";
        let (origin, _) = start_mock(vec![route("/bing/search", 200, "application/rss+xml", rss)]);
        let hits = run(&origin, "rust", 8).await;
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(
            hits[0],
            json!({"title": "Good", "url": "https://good.example.org/a", "snippet": "ok"})
        );
    }

    #[tokio::test]
    async fn blank_queries_and_zero_limits_send_nothing() {
        let (origin, log) = start_mock(vec![route("/duckduckgo/html/", 200, "text/html", DDG)]);
        assert!(run(&origin, "  ", 8).await.is_empty());
        assert!(run(&origin, "rust", 0).await.is_empty());
        assert!(requests(&log).is_empty());
    }

    #[tokio::test]
    async fn provider_functions_take_the_configured_endpoints() {
        let (origin, _) = start_mock(vec![
            route("/duckduckgo/html/", 200, "text/html", DDG),
            route("/bing/search", 200, "application/rss+xml", BING),
            route("/wikipedia/w/api.php", 200, "application/json", WIKIPEDIA),
            route("/openalex/works", 200, "application/json", OPENALEX),
        ]);
        let (http, endpoints) = (Http::new(), Endpoints::under(&format!("{origin}/")));
        assert_eq!(duckduckgo_with(&http, &endpoints, "q", 8).await.len(), 8);
        assert_eq!(duckduckgo_with(&http, &endpoints, "q", 2).await.len(), 2);
        assert_eq!(bing_with(&http, &endpoints, "q", 8).await.len(), 7);
        assert_eq!(wikipedia_with(&http, &endpoints, "q", 8).await.len(), 4);
        let papers = openalex_with(&http, &endpoints, "q", 8).await;
        assert_eq!(papers.len(), 3);
        assert_eq!(papers[0].url, "https://dl.acm.org/doi/pdf/10.1145/3386321");
        assert_eq!(papers[0].is_pdf, Some(true));
    }

    #[test]
    fn the_base_variable_points_every_provider_at_one_origin() {
        // The only test that touches the process environment.
        std::env::set_var("QUILL_WEBSEARCH_BASE", " http://127.0.0.1:9/mock/ ");
        let set = Endpoints::configured();
        std::env::remove_var("QUILL_WEBSEARCH_BASE");
        assert_eq!(set.duckduckgo, "http://127.0.0.1:9/mock/duckduckgo");
        assert_eq!(set.bing, "http://127.0.0.1:9/mock/bing");
        assert_eq!(set.wikipedia, "http://127.0.0.1:9/mock/wikipedia");
        assert_eq!(set.openalex, "http://127.0.0.1:9/mock/openalex");
        let default = Endpoints::configured();
        assert_eq!(default.duckduckgo, "https://html.duckduckgo.com");
        assert_eq!(default.bing, "https://www.bing.com");
        assert_eq!(default.wikipedia, "https://en.wikipedia.org");
        assert_eq!(default.openalex, "https://api.openalex.org");
    }
}
