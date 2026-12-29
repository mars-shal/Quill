//! Citation and copied-passage checks against open indexes.
//!
//! A port of `utilis/verification.py` (the sidecar's `/verify` route), so the
//! native and Tauri apps run it without the Python sidecar. Every output key,
//! value type, rounding and status label matches the Python report, which both
//! front ends parse.
//!
//! The sources are all open: Crossref (DOI metadata), OpenAlex (works,
//! journals, retraction flags, full-text search), ORCID (employment records),
//! Wikidata (entity lookup) and Wikipedia (a web-copy check). A DOI that
//! resolves is `verified`; a reference without a DOI is only `probable` when
//! Crossref's best candidate shares enough of its words; a failed lookup is a
//! status (`not_found`, `unreachable`), never an error for the document.
//!
//! The crate carries no regex or HTML-parser dependency, so the patterns the
//! Python uses are written out by hand over `char` slices (Python indexes by
//! code point too). Each helper states the pattern it replaces.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::Client;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};

const UA: &str =
    "QuillEval/1.0 (open-source citation and plagiarism checks; mailto:eval@example.com)";
const MAILTO: &str = "eval@example.com";
const TIMEOUT: Duration = Duration::from_secs(25);
const MAX_REDIRECTS: usize = 30;

/// `api.py::_verify`: shorter text is rejected, longer text is cut.
const MIN_TEXT_CHARS: usize = 80;
const MAX_TEXT_CHARS: usize = 40_000;

/// Base URL of every service. The default points at the real hosts; tests
/// point each one at a local mock server.
#[derive(Debug, Clone)]
struct Endpoints {
    crossref: String,
    openalex: String,
    orcid: String,
    wikidata: String,
    wikipedia: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            crossref: "https://api.crossref.org".into(),
            openalex: "https://api.openalex.org".into(),
            orcid: "https://pub.orcid.org".into(),
            wikidata: "https://www.wikidata.org".into(),
            wikipedia: "https://en.wikipedia.org".into(),
        }
    }
}

impl Endpoints {
    /// The real hosts, or every service under `QUILL_VERIFY_BASE` (`{base}/crossref`,
    /// `{base}/openalex`, ...) when it is set, so the app's own tests can check a draft
    /// against a local stand-in and never reach the public indexes.
    fn configured() -> Self {
        match std::env::var("QUILL_VERIFY_BASE") {
            Ok(base) if !base.trim().is_empty() => {
                let base = base.trim().trim_end_matches('/');
                Self {
                    crossref: format!("{base}/crossref"),
                    openalex: format!("{base}/openalex"),
                    orcid: format!("{base}/orcid"),
                    wikidata: format!("{base}/wikidata"),
                    wikipedia: format!("{base}/wikipedia"),
                }
            }
            _ => Self::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// The `/verify` handler: validates and bounds the text, then runs
/// [`analyse_document`]. No model provider is involved.
pub async fn verify_response(text: &str) -> AppResult<Value> {
    verify_response_with(text, &Endpoints::configured()).await
}

async fn verify_response_with(text: &str, endpoints: &Endpoints) -> AppResult<Value> {
    let text = py_strip(text);
    if text.chars().count() < MIN_TEXT_CHARS {
        return Err(AppError::Validation("text is too short to verify".into()));
    }
    let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
    Ok(analyse_document_with(&text, endpoints).await)
}

/// Resolve the DOIs and reference lines in `text`, check its URLs, list
/// dangling `[n]` citations and scan for copied passages. Mirrors Python's
/// `analyse_document` dict exactly.
pub async fn analyse_document(text: &str) -> Value {
    analyse_document_with(text, &Endpoints::configured()).await
}

async fn analyse_document_with(text: &str, endpoints: &Endpoints) -> Value {
    let http = Http::new(endpoints);
    let dois = extract_dois(text);
    let urls = extract_urls(text);
    let mut citations = Vec::new();
    for doi in &dois {
        citations.push(http.verify_citation(Some(doi), "").await);
    }
    // A short "References" line without a DOI can still be checked against
    // Crossref. `reference_lines` is the shared detector, so the dialog sees
    // the same entries the run's citation check did.
    let lines = reference_lines(text, &dois);
    let mut probable = Vec::new();
    for line in lines.iter().take(6) {
        probable.push(http.verify_citation(None, line).await);
    }
    let mut url_checks = Vec::new();
    for url in urls.iter().take(8) {
        let page = http.page(url).await;
        let title = page.as_deref().map(page_title).unwrap_or_default();
        url_checks.push(json!({
            "url": url,
            "status": if page.is_some() { "reachable" } else { "unreachable" },
            "title": take_chars(&title, 160),
        }));
    }
    let verified = citations
        .iter()
        .filter(|item| item["status"] == "verified")
        .count();
    json!({
        "dois": dois,
        "urls": urls,
        "url_checks": url_checks,
        "citations": citations,
        "reference_lines": probable,
        "verified_dois": verified,
        "dangling_citations": dangling_citations(text),
        "plagiarism": http.plagiarism_scan(text, 5).await,
    })
}

/// Verify the citations in `text` and attach journal-quality metadata.
///
/// Each entry carries a `quality` block and a `high_impact` flag: a work is
/// high impact when its journal's 2-year mean citedness is at least 2.0 or the
/// work itself has at least 50 citations.
pub async fn annotate_references(text: &str) -> Value {
    annotate_references_with(text, &Endpoints::configured()).await
}

async fn annotate_references_with(text: &str, endpoints: &Endpoints) -> Value {
    let http = Http::new(endpoints);
    let dois = extract_dois(text);
    let mut references: Vec<Value> = Vec::new();

    for doi in &dois {
        let result = http.verify_citation(Some(doi), "").await;
        let openalex = get_or_truthy(&result, "openalex", json!({}));
        let crossref = get_or_truthy(&result, "crossref", json!({}));
        let metrics = if truthy(&openalex) {
            http.journal_metrics(doi, Some(&openalex)).await
        } else {
            None
        };
        let quality = quality_block(&openalex, &crossref, metrics.as_ref());
        references.push(json!({
            "input": doi,
            "kind": "doi",
            "status": get(&result, "status"),
            "doi": first_truthy(&[get(&openalex, "doi"), get(&crossref, "doi")], json!(doi)),
            "title": first_truthy(&[get(&openalex, "title"), get(&crossref, "title")], json!("")),
            "high_impact": is_high_impact(&quality),
            "quality": quality,
            "journal_metrics": metrics,
            "verification": result,
        }));
    }

    for line in reference_lines(text, &dois) {
        let result = http.verify_citation(None, &line).await;
        let best = get_or_truthy(&result, "best_match", json!({}));
        let matched_doi = get_or_truthy(&best, "doi", json!(""));
        let mut openalex = json!({});
        let mut metrics = None;
        if result["status"] == "probable" && truthy(&matched_doi) {
            // Only probable matches have a reliable DOI; resolve its quality
            // once and reuse the work for the journal lookup.
            if let Some(work) = http.openalex_lookup(str_of(&matched_doi)).await {
                metrics = http
                    .journal_metrics(str_of(&matched_doi), Some(&work))
                    .await;
                openalex = work;
            }
        }
        let quality = quality_block(&openalex, &best, metrics.as_ref());
        references.push(json!({
            "input": line,
            "kind": "reference",
            "status": get(&result, "status"),
            "doi": first_truthy(&[get(&openalex, "doi")], matched_doi),
            "title": first_truthy(&[get(&openalex, "title"), get(&best, "title")], json!("")),
            "high_impact": is_high_impact(&quality),
            "quality": quality,
            "journal_metrics": metrics,
            "verification": result,
        }));
    }

    let count = |status: &str| references.iter().filter(|r| r["status"] == status).count();
    let summary = json!({
        "total": references.len(),
        "verified": count("verified"),
        // A reference without a DOI can still resolve: Crossref matches it by
        // title. Counting those separately keeps "verified" meaning "DOI
        // resolved" while leaving a real number for URL-only bibliographies.
        "probable": count("probable"),
        "not_found": count("not_found"),
        "retracted": references.iter().filter(|r| truthy(&r["quality"]["is_retracted"])).count(),
        "high_impact": references.iter().filter(|r| r["high_impact"] == true).count(),
        // Inline citations that point at a number the list does not carry.
        "dangling_citations": dangling_citations(text),
    });
    json!({"dois": dois, "references": references, "summary": summary})
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

/// Python's `_get`/`_json` pair plus one method per index lookup.
struct Http<'a> {
    client: Client,
    eps: &'a Endpoints,
}

impl<'a> Http<'a> {
    fn new(eps: &'a Endpoints) -> Self {
        let builder = Client::builder()
            .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
            .connect_timeout(TIMEOUT)
            .read_timeout(TIMEOUT);
        // Tests talk to a loopback mock; a proxy in the environment must not
        // sit in between.
        #[cfg(test)]
        let builder = builder.no_proxy();
        Self {
            client: builder.build().unwrap_or_else(|_| Client::new()),
            eps,
        }
    }

    /// `_get`: a response body, or `None` for a 404, any other HTTP error or
    /// a transport failure. The body is read here, like `requests` does, so a
    /// failure while reading it also counts as unreachable.
    async fn fetch(
        &self,
        url: &str,
        query: &[(&str, String)],
        accept: &str,
    ) -> Option<reqwest::Response> {
        let mut request = self
            .client
            .get(url)
            .header(USER_AGENT, UA)
            .header(ACCEPT, accept);
        if !query.is_empty() {
            request = request.query(query);
        }
        let response = request.send().await.ok()?;
        let status = response.status();
        if status.is_client_error() || status.is_server_error() {
            return None;
        }
        Some(response)
    }

    /// `_json`: the parsed body, or `None` when the lookup or the parse fails.
    async fn json(&self, url: &str, query: &[(&str, String)]) -> Option<Value> {
        // The body is read inside the lookup, like `requests` does, so a
        // failure while reading it is a failed lookup too.
        let body = self
            .fetch(url, query, "application/json")
            .await?
            .bytes()
            .await
            .ok()?;
        serde_json::from_slice(&body).ok()
    }

    /// A page fetched as HTML (the URL check). `None` means unreachable.
    async fn page(&self, url: &str) -> Option<String> {
        self.fetch(url, &[], "text/html").await?.text().await.ok()
    }

    async fn crossref_lookup(&self, doi: &str) -> Option<Value> {
        let data = self
            .json(
                &format!("{}/works/{}", self.eps.crossref, quote(doi, "/")),
                &[],
            )
            .await?;
        if !truthy(&data) || data.get("message").is_none() {
            return None;
        }
        let m = &data["message"];
        let mut authors = Vec::new();
        for author in items(m, "author") {
            let name = [get(&author, "given"), get(&author, "family")]
                .iter()
                .filter(|x| truthy(x))
                .map(|x| str_of(x).to_string())
                .collect::<Vec<_>>()
                .join(" ");
            if !name.is_empty() {
                authors.push(name);
            }
        }
        let mut year = Value::Null;
        for key in ["published-print", "published-online", "issued", "created"] {
            let parts = items(&get_or_truthy(m, key, json!({})), "date-parts");
            if let Some(first) = parts.first().filter(|p| truthy(p)) {
                year = first.get(0).cloned().unwrap_or(Value::Null);
                break;
            }
        }
        Some(json!({
            "source": "crossref",
            "doi": get_or(m, "DOI", json!(doi)),
            "title": first_or_blank(m, "title"),
            "authors": authors,
            "year": year,
            "venue": first_or_blank(m, "container-title"),
            "publisher": get_or(m, "publisher", json!("")),
            "url": get_or(m, "URL", json!("")),
        }))
    }

    async fn openalex_lookup(&self, doi: &str) -> Option<Value> {
        let url = format!(
            "{}/works/https://doi.org/{}?mailto={MAILTO}",
            self.eps.openalex,
            quote(doi, "/")
        );
        let data = self.json(&url, &[]).await?;
        if !truthy(&data) {
            return None;
        }
        let mut authors = Vec::new();
        let mut institutions = Vec::new();
        let mut orcids = Vec::new();
        let mut countries = Vec::new();
        for authorship in items(&data, "authorships") {
            let author = get_or_truthy(&authorship, "author", json!({}));
            if truthy(&get(&author, "display_name")) {
                authors.push(get(&author, "display_name"));
            }
            if truthy(&get(&author, "orcid")) {
                let orcid = str_of(&author["orcid"]);
                orcids.push(json!(orcid.rsplit('/').next().unwrap_or(orcid)));
            }
            for inst in items(&authorship, "institutions") {
                if truthy(&get(&inst, "display_name")) {
                    institutions.push(get(&inst, "display_name"));
                }
                if truthy(&get(&inst, "country_code")) {
                    countries.push(get(&inst, "country_code"));
                }
            }
        }
        let primary_location = get_or_truthy(&data, "primary_location", json!({}));
        let source = get_or_truthy(&primary_location, "source", json!({}));
        let doi_field =
            str_of(&get_or_truthy(&data, "doi", json!(""))).replace("https://doi.org/", "");
        Some(json!({
            "source": "openalex",
            "id": get_or(&data, "id", json!("")),
            "doi": doi_field,
            "title": get_or(&data, "title", json!("")),
            "authors": authors,
            "year": get(&data, "publication_year"),
            "venue": get_or(&source, "display_name", json!("")),
            "cited_by": get_or(&data, "cited_by_count", json!(0)),
            "is_retracted": truthy(&get(&data, "is_retracted")),
            "type": get_or(&data, "type", json!("")),
            "institutions": dedup(institutions),
            "countries": dedup(countries),
            "orcids": dedup(orcids),
            "source_id": get_or_truthy(&source, "id", json!("")),
            "issn_l": get_or_truthy(&source, "issn_l", json!("")),
            "is_oa": truthy(&get(&get_or_truthy(&data, "open_access", json!({})), "is_oa")),
            "host_venue": get_or(&source, "display_name", json!("")),
        }))
    }

    /// Journal-level quality metrics for a DOI's host source. `openalex` may
    /// be passed in when the work lookup has already been done. `None` on any
    /// missing field or lookup failure.
    async fn journal_metrics(&self, doi: &str, openalex: Option<&Value>) -> Option<Value> {
        let looked_up;
        let work = match openalex {
            Some(work) => work,
            None => {
                looked_up = self.openalex_lookup(doi).await?;
                &looked_up
            }
        };
        if !truthy(work) {
            return None;
        }
        let source_id = str_of(&get_or_truthy(work, "source_id", json!("")))
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        if source_id.is_empty() {
            return None;
        }
        let url = format!(
            "{}/sources/{}?mailto={MAILTO}",
            self.eps.openalex,
            quote(&source_id, "/")
        );
        let data = self.json(&url, &[]).await?;
        if !truthy(&data) {
            return None;
        }
        let stats = get_or_truthy(&data, "summary_stats", json!({}));
        Some(json!({
            "journal": first_truthy(&[get(&data, "display_name"), get(work, "venue")], json!("")),
            "issn_l": first_truthy(&[get(&data, "issn_l"), get(work, "issn_l")], json!("")),
            "2yr_mean_citedness": get(&stats, "2yr_mean_citedness"),
            "works_count": get_or(&data, "works_count", get(&stats, "works_count")),
            "cited_by_count": get_or(&data, "cited_by_count", get(&stats, "cited_by_count")),
        }))
    }

    async fn search_crossref(&self, query: &str, rows: u32) -> Vec<Value> {
        let data = self
            .json(
                &format!("{}/works", self.eps.crossref),
                &[
                    ("query.bibliographic", query.to_string()),
                    ("rows", rows.to_string()),
                    ("mailto", MAILTO.to_string()),
                ],
            )
            .await
            .unwrap_or(Value::Null);
        let message = get_or_truthy(&data, "message", json!({}));
        items(&message, "items")
            .iter()
            .map(|m| {
                let issued = get_or_truthy(m, "issued", json!({}));
                let year = items(&issued, "date-parts")
                    .first()
                    .and_then(|first| first.get(0).cloned())
                    .unwrap_or(Value::Null);
                json!({
                    "doi": get_or(m, "DOI", json!("")),
                    "title": first_or_blank(m, "title"),
                    "year": year,
                    "venue": first_or_blank(m, "container-title"),
                })
            })
            .collect()
    }

    async fn orcid_employment(&self, orcid: &str) -> Vec<Value> {
        let data = self
            .json(
                &format!("{}/v3.0/{}/employments", self.eps.orcid, quote(orcid, "/")),
                &[],
            )
            .await
            .unwrap_or(Value::Null);
        let mut orgs = Vec::new();
        for group in items(&data, "affiliation-group") {
            for summary in items(&group, "summaries") {
                let employment = get_or_truthy(&summary, "employment-summary", json!({}));
                let organization = get_or_truthy(&employment, "organization", json!({}));
                let name = get(&organization, "name");
                if truthy(&name) {
                    orgs.push(name);
                }
            }
        }
        dedup_vec(orgs)
    }

    async fn wikidata_lookup(&self, title: &str) -> Option<Value> {
        let data = self
            .json(
                &format!("{}/w/api.php", self.eps.wikidata),
                &[
                    ("action", "wbsearchentities".to_string()),
                    ("search", title.to_string()),
                    ("language", "en".to_string()),
                    ("format", "json".to_string()),
                    ("limit", "1".to_string()),
                ],
            )
            .await
            .unwrap_or(Value::Null);
        let hit = items(&data, "search").into_iter().next()?;
        Some(json!({
            "qid": get(&hit, "id"),
            "label": get(&hit, "label"),
            "description": get(&hit, "description"),
        }))
    }

    /// `verify_citation(doi, reference)`: a non-empty `doi` is resolved
    /// directly, otherwise the reference line is matched by title.
    async fn verify_citation(&self, doi: Option<&str>, reference: &str) -> Value {
        let doi = py_strip(doi.unwrap_or(""));
        if !doi.is_empty() {
            return self.verify_doi(doi).await;
        }
        let candidates = self.search_crossref(&reference_query(reference), 3).await;
        if candidates.is_empty() {
            return json!({"input": reference, "status": "not_found", "reason": "no Crossref match"});
        }
        let mut best = &candidates[0];
        let mut similarity = title_match_score(reference, str_of(&best["title"]));
        for item in &candidates[1..] {
            let score = title_match_score(reference, str_of(&item["title"]));
            if score > similarity {
                best = item;
                similarity = score;
            }
        }
        json!({
            "input": reference,
            "status": if similarity >= 0.75 { "probable" } else { "unverified" },
            "similarity": round3(similarity),
            "best_match": best,
            "candidates": candidates,
        })
    }

    async fn verify_doi(&self, doi: &str) -> Value {
        let crossref = self.crossref_lookup(doi).await;
        let openalex = self.openalex_lookup(doi).await;
        let Some(base) = openalex.as_ref().or(crossref.as_ref()) else {
            return json!({
                "input": doi,
                "status": "not_found",
                "reason": "DOI did not resolve at Crossref or OpenAlex",
            });
        };
        let none = json!({});
        let alex = openalex.as_ref().unwrap_or(&none);
        let wikidata = if truthy(&get(base, "title")) {
            self.wikidata_lookup(str_of(&base["title"])).await
        } else {
            None
        };
        let mut employment = Vec::new();
        for orcid in get_or(alex, "orcids", json!([]))
            .as_array()
            .map(|a| a.iter().take(2).cloned().collect::<Vec<_>>())
            .unwrap_or_default()
        {
            employment.push(json!({
                "orcid": orcid,
                "employment": self.orcid_employment(str_of(&orcid)).await,
            }));
        }
        let osint = json!({
            "institutions": get_or(alex, "institutions", json!([])),
            "countries": get_or(alex, "countries", json!([])),
            "cited_by": get(alex, "cited_by"),
            "is_retracted": get(alex, "is_retracted"),
            "wikidata": wikidata,
            "orcid_employment": employment,
        });
        json!({
            "input": doi,
            "status": "verified",
            "crossref": crossref,
            "openalex": openalex,
            "osint": osint,
        })
    }

    async fn openalex_phrase(&self, phrase: &str, limit: u32) -> Vec<Value> {
        let url = format!(
            "{}/works?filter=fulltext.search:{}&per-page={limit}&mailto={MAILTO}",
            self.eps.openalex,
            quote(&format!("\"{phrase}\""), "/")
        );
        let mut data = self.json(&url, &[]).await.unwrap_or(Value::Null);
        if items(&data, "results").is_empty() {
            // Exact fulltext search is strict. Fall back to the ordinary
            // search, then compare abstracts, so a paraphrased match is still
            // visible.
            data = self
                .json(
                    &format!("{}/works", self.eps.openalex),
                    &[
                        ("search", phrase.to_string()),
                        ("per-page", limit.to_string()),
                        ("mailto", MAILTO.to_string()),
                    ],
                )
                .await
                .unwrap_or(Value::Null);
        }
        items(&data, "results")
            .iter()
            .map(|work| {
                json!({
                    "title": get_or(work, "title", json!("")),
                    "doi": str_of(&get_or_truthy(work, "doi", json!(""))).replace("https://doi.org/", ""),
                    "url": get_or(work, "id", json!("")),
                    "abstract": abstract_text(work.get("abstract_inverted_index")),
                })
            })
            .collect()
    }

    /// Wikipedia's open search API for the exact phrase. Useful as a web-copy
    /// check even though it is not a scholarly index.
    async fn wikipedia(&self, phrase: &str, limit: u32) -> Vec<Value> {
        let data = self
            .json(
                &format!("{}/w/api.php", self.eps.wikipedia),
                &[
                    ("action", "query".to_string()),
                    ("list", "search".to_string()),
                    ("srsearch", format!("\"{phrase}\"")),
                    ("srlimit", limit.to_string()),
                    ("format", "json".to_string()),
                    ("utf8", "1".to_string()),
                ],
            )
            .await
            .unwrap_or(Value::Null);
        let query = get_or_truthy(&data, "query", json!({}));
        items(&query, "search")
            .iter()
            .map(|hit| {
                let title = str_of(&get_or(hit, "title", json!(""))).to_string();
                let snippet = html_text(str_of(&get_or(hit, "snippet", json!(""))));
                json!({
                    "title": title,
                    "url": format!("https://en.wikipedia.org/wiki/{}", quote(&title.replace(' ', "_"), "/")),
                    "snippet": take_chars(&snippet, 300),
                    "phrase_found": snippet.to_lowercase().contains(&phrase.to_lowercase()),
                })
            })
            .collect()
    }

    async fn plagiarism_scan(&self, text: &str, max_sentences: usize) -> Value {
        // Prefer long, distinctive sentences, spread across the document.
        let candidates: Vec<String> = sentences(text)
            .into_iter()
            .filter(|s| s.chars().count() >= 90 && !s.starts_with('#'))
            .collect();
        let step = (candidates.len() / max_sentences).max(1);
        let selected = candidates.iter().step_by(step).take(max_sentences);

        let mut matches = Vec::new();
        for sentence in selected {
            let phrase = words(sentence).take(14).collect::<Vec<_>>().join(" ");
            let scholarly = self.openalex_phrase(&phrase, 3).await;
            let web = self.wikipedia(&phrase, 3).await;
            let mut best_similarity = 0.0_f64;
            let mut best_title = json!("");
            for work in &scholarly {
                let abstract_head = take_chars(str_of(&work["abstract"]), 1200);
                let score = ngram_overlap(sentence, str_of(&work["title"]), 4).max(ngram_overlap(
                    sentence,
                    &abstract_head,
                    4,
                ));
                if score > best_similarity {
                    best_similarity = score;
                    best_title = work["title"].clone();
                }
            }
            let web_found = web.iter().any(|hit| hit["phrase_found"] == true);
            matches.push(json!({
                "sentence": sentence,
                "query": phrase,
                "scholarly": scholarly,
                "web": web,
                "best_similarity": round3(best_similarity),
                "best_title": best_title,
                "web_phrase_found": web_found,
                "flagged": best_similarity >= 0.35 || web_found,
            }));
        }
        let flagged = matches.iter().filter(|m| m["flagged"] == true).count();
        json!({
            "checked_sentences": matches.len(),
            "flagged_sentences": flagged,
            "matches": matches,
        })
    }
}

/// OpenAlex ships abstracts as an inverted index (word -> positions).
fn abstract_text(inverted: Option<&Value>) -> String {
    let Some(map) = inverted.and_then(Value::as_object) else {
        return String::new();
    };
    let mut words: Vec<(i64, &str)> = Vec::new();
    for (word, positions) in map {
        for pos in positions.as_array().into_iter().flatten() {
            if let Some(pos) = pos.as_i64() {
                words.push((pos, word));
            }
        }
    }
    words.sort_unstable();
    words
        .into_iter()
        .map(|(_, word)| word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn quality_block(openalex: &Value, crossref: &Value, metrics: Option<&Value>) -> Value {
    let metrics = metrics.cloned().unwrap_or_else(|| json!({}));
    json!({
        "venue": first_truthy(&[get(openalex, "venue"), get(crossref, "venue")], json!("")),
        "year": first_truthy(&[get(openalex, "year"), get(crossref, "year")], Value::Null),
        "cited_by": get(openalex, "cited_by"),
        "2yr_mean_citedness": get(&metrics, "2yr_mean_citedness"),
        "is_oa": get(openalex, "is_oa"),
        "is_retracted": get(openalex, "is_retracted"),
    })
}

fn is_high_impact(quality: &Value) -> bool {
    let number = |key: &str| get(quality, key).as_f64().unwrap_or(0.0);
    number("2yr_mean_citedness") >= 2.0 || number("cited_by") >= 50.0
}

// ---------------------------------------------------------------------------
// JSON helpers: Python's dict semantics over `serde_json::Value`
// ---------------------------------------------------------------------------

/// Python truthiness.
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// `d.get(key)`.
fn get(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}

/// `d.get(key, default)`.
fn get_or(v: &Value, key: &str, default: Value) -> Value {
    v.get(key).cloned().unwrap_or(default)
}

/// `d.get(key) or default`.
fn get_or_truthy(v: &Value, key: &str, default: Value) -> Value {
    match v.get(key) {
        Some(x) if truthy(x) => x.clone(),
        _ => default,
    }
}

/// `a or b or ... or default`.
fn first_truthy(candidates: &[Value], default: Value) -> Value {
    candidates
        .iter()
        .find(|v| truthy(v))
        .cloned()
        .unwrap_or(default)
}

/// `for x in (d.get(key) or [])`.
fn items(v: &Value, key: &str) -> Vec<Value> {
    v.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `(d.get(key) or [""])[0]`.
fn first_or_blank(v: &Value, key: &str) -> Value {
    match v.get(key) {
        Some(Value::Array(a)) => a.first().cloned().unwrap_or_else(|| json!("")),
        Some(Value::String(s)) => json!(s.chars().next().map(String::from).unwrap_or_default()),
        _ => json!(""),
    }
}

/// `list(dict.fromkeys(values))`.
fn dedup_vec(values: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for v in values {
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn dedup(values: Vec<Value>) -> Value {
    Value::Array(dedup_vec(values))
}

/// Python's `round(x, 3)`: the nearest double to the exactly rounded decimal.
fn round3(x: f64) -> f64 {
    format!("{x:.3}").parse().unwrap_or(x)
}

// ---------------------------------------------------------------------------
// Python string semantics
// ---------------------------------------------------------------------------

/// Python's `str.isspace` / regex `\s` for `str`: `White_Space` plus the four
/// information separators U+001C..U+001F.
pub(crate) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// First code point of each run of ten decimal digits (Unicode `Nd`), which is
/// what Python's `\d` matches for `str` patterns and what `int()` accepts.
const DECIMAL_STARTS: [u32; 76] = [
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
    0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
    0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0, 0xff10,
    0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0,
    0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0, 0x11950, 0x11bf0, 0x11c50, 0x11d50,
    0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50, 0x16d70, 0x1ccf0, 0x1d7ce, 0x1d7d8,
    0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
];

pub(crate) fn decimal_value(c: char) -> Option<u32> {
    let cp = c as u32;
    let run = DECIMAL_STARTS.partition_point(|&start| start <= cp);
    let start = *DECIMAL_STARTS.get(run.checked_sub(1)?)?;
    (cp < start + 10).then(|| cp - start)
}

pub(crate) fn is_decimal(c: char) -> bool {
    decimal_value(c).is_some()
}

/// Inclusive code point ranges (start, end, start, end, ...) matched by
/// Python's `\w` for `str` patterns: `isalnum()` or `_`. Rust's
/// `char::is_alphanumeric` also admits combining marks and circled letters
/// (`Other_Alphabetic`), which Python does not, so the table is spelled out.
const WORD_RANGES: [u32; 1542] = [
    0x30, 0x39, 0x41, 0x5a, 0x5f, 0x5f, 0x61, 0x7a, 0xaa, 0xaa, 0xb2, 0xb3, 0xb5, 0xb5, 0xb9, 0xba,
    0xbc, 0xbe, 0xc0, 0xd6, 0xd8, 0xf6, 0xf8, 0x2c1, 0x2c6, 0x2d1, 0x2e0, 0x2e4, 0x2ec, 0x2ec,
    0x2ee, 0x2ee, 0x370, 0x374, 0x376, 0x377, 0x37a, 0x37d, 0x37f, 0x37f, 0x386, 0x386, 0x388,
    0x38a, 0x38c, 0x38c, 0x38e, 0x3a1, 0x3a3, 0x3f5, 0x3f7, 0x481, 0x48a, 0x52f, 0x531, 0x556,
    0x559, 0x559, 0x560, 0x588, 0x5d0, 0x5ea, 0x5ef, 0x5f2, 0x620, 0x64a, 0x660, 0x669, 0x66e,
    0x66f, 0x671, 0x6d3, 0x6d5, 0x6d5, 0x6e5, 0x6e6, 0x6ee, 0x6fc, 0x6ff, 0x6ff, 0x710, 0x710,
    0x712, 0x72f, 0x74d, 0x7a5, 0x7b1, 0x7b1, 0x7c0, 0x7ea, 0x7f4, 0x7f5, 0x7fa, 0x7fa, 0x800,
    0x815, 0x81a, 0x81a, 0x824, 0x824, 0x828, 0x828, 0x840, 0x858, 0x860, 0x86a, 0x870, 0x887,
    0x889, 0x88e, 0x8a0, 0x8c9, 0x904, 0x939, 0x93d, 0x93d, 0x950, 0x950, 0x958, 0x961, 0x966,
    0x96f, 0x971, 0x980, 0x985, 0x98c, 0x98f, 0x990, 0x993, 0x9a8, 0x9aa, 0x9b0, 0x9b2, 0x9b2,
    0x9b6, 0x9b9, 0x9bd, 0x9bd, 0x9ce, 0x9ce, 0x9dc, 0x9dd, 0x9df, 0x9e1, 0x9e6, 0x9f1, 0x9f4,
    0x9f9, 0x9fc, 0x9fc, 0xa05, 0xa0a, 0xa0f, 0xa10, 0xa13, 0xa28, 0xa2a, 0xa30, 0xa32, 0xa33,
    0xa35, 0xa36, 0xa38, 0xa39, 0xa59, 0xa5c, 0xa5e, 0xa5e, 0xa66, 0xa6f, 0xa72, 0xa74, 0xa85,
    0xa8d, 0xa8f, 0xa91, 0xa93, 0xaa8, 0xaaa, 0xab0, 0xab2, 0xab3, 0xab5, 0xab9, 0xabd, 0xabd,
    0xad0, 0xad0, 0xae0, 0xae1, 0xae6, 0xaef, 0xaf9, 0xaf9, 0xb05, 0xb0c, 0xb0f, 0xb10, 0xb13,
    0xb28, 0xb2a, 0xb30, 0xb32, 0xb33, 0xb35, 0xb39, 0xb3d, 0xb3d, 0xb5c, 0xb5d, 0xb5f, 0xb61,
    0xb66, 0xb6f, 0xb71, 0xb77, 0xb83, 0xb83, 0xb85, 0xb8a, 0xb8e, 0xb90, 0xb92, 0xb95, 0xb99,
    0xb9a, 0xb9c, 0xb9c, 0xb9e, 0xb9f, 0xba3, 0xba4, 0xba8, 0xbaa, 0xbae, 0xbb9, 0xbd0, 0xbd0,
    0xbe6, 0xbf2, 0xc05, 0xc0c, 0xc0e, 0xc10, 0xc12, 0xc28, 0xc2a, 0xc39, 0xc3d, 0xc3d, 0xc58,
    0xc5a, 0xc5d, 0xc5d, 0xc60, 0xc61, 0xc66, 0xc6f, 0xc78, 0xc7e, 0xc80, 0xc80, 0xc85, 0xc8c,
    0xc8e, 0xc90, 0xc92, 0xca8, 0xcaa, 0xcb3, 0xcb5, 0xcb9, 0xcbd, 0xcbd, 0xcdd, 0xcde, 0xce0,
    0xce1, 0xce6, 0xcef, 0xcf1, 0xcf2, 0xd04, 0xd0c, 0xd0e, 0xd10, 0xd12, 0xd3a, 0xd3d, 0xd3d,
    0xd4e, 0xd4e, 0xd54, 0xd56, 0xd58, 0xd61, 0xd66, 0xd78, 0xd7a, 0xd7f, 0xd85, 0xd96, 0xd9a,
    0xdb1, 0xdb3, 0xdbb, 0xdbd, 0xdbd, 0xdc0, 0xdc6, 0xde6, 0xdef, 0xe01, 0xe30, 0xe32, 0xe33,
    0xe40, 0xe46, 0xe50, 0xe59, 0xe81, 0xe82, 0xe84, 0xe84, 0xe86, 0xe8a, 0xe8c, 0xea3, 0xea5,
    0xea5, 0xea7, 0xeb0, 0xeb2, 0xeb3, 0xebd, 0xebd, 0xec0, 0xec4, 0xec6, 0xec6, 0xed0, 0xed9,
    0xedc, 0xedf, 0xf00, 0xf00, 0xf20, 0xf33, 0xf40, 0xf47, 0xf49, 0xf6c, 0xf88, 0xf8c, 0x1000,
    0x102a, 0x103f, 0x1049, 0x1050, 0x1055, 0x105a, 0x105d, 0x1061, 0x1061, 0x1065, 0x1066, 0x106e,
    0x1070, 0x1075, 0x1081, 0x108e, 0x108e, 0x1090, 0x1099, 0x10a0, 0x10c5, 0x10c7, 0x10c7, 0x10cd,
    0x10cd, 0x10d0, 0x10fa, 0x10fc, 0x1248, 0x124a, 0x124d, 0x1250, 0x1256, 0x1258, 0x1258, 0x125a,
    0x125d, 0x1260, 0x1288, 0x128a, 0x128d, 0x1290, 0x12b0, 0x12b2, 0x12b5, 0x12b8, 0x12be, 0x12c0,
    0x12c0, 0x12c2, 0x12c5, 0x12c8, 0x12d6, 0x12d8, 0x1310, 0x1312, 0x1315, 0x1318, 0x135a, 0x1369,
    0x137c, 0x1380, 0x138f, 0x13a0, 0x13f5, 0x13f8, 0x13fd, 0x1401, 0x166c, 0x166f, 0x167f, 0x1681,
    0x169a, 0x16a0, 0x16ea, 0x16ee, 0x16f8, 0x1700, 0x1711, 0x171f, 0x1731, 0x1740, 0x1751, 0x1760,
    0x176c, 0x176e, 0x1770, 0x1780, 0x17b3, 0x17d7, 0x17d7, 0x17dc, 0x17dc, 0x17e0, 0x17e9, 0x17f0,
    0x17f9, 0x1810, 0x1819, 0x1820, 0x1878, 0x1880, 0x1884, 0x1887, 0x18a8, 0x18aa, 0x18aa, 0x18b0,
    0x18f5, 0x1900, 0x191e, 0x1946, 0x196d, 0x1970, 0x1974, 0x1980, 0x19ab, 0x19b0, 0x19c9, 0x19d0,
    0x19da, 0x1a00, 0x1a16, 0x1a20, 0x1a54, 0x1a80, 0x1a89, 0x1a90, 0x1a99, 0x1aa7, 0x1aa7, 0x1b05,
    0x1b33, 0x1b45, 0x1b4c, 0x1b50, 0x1b59, 0x1b83, 0x1ba0, 0x1bae, 0x1be5, 0x1c00, 0x1c23, 0x1c40,
    0x1c49, 0x1c4d, 0x1c7d, 0x1c80, 0x1c8a, 0x1c90, 0x1cba, 0x1cbd, 0x1cbf, 0x1ce9, 0x1cec, 0x1cee,
    0x1cf3, 0x1cf5, 0x1cf6, 0x1cfa, 0x1cfa, 0x1d00, 0x1dbf, 0x1e00, 0x1f15, 0x1f18, 0x1f1d, 0x1f20,
    0x1f45, 0x1f48, 0x1f4d, 0x1f50, 0x1f57, 0x1f59, 0x1f59, 0x1f5b, 0x1f5b, 0x1f5d, 0x1f5d, 0x1f5f,
    0x1f7d, 0x1f80, 0x1fb4, 0x1fb6, 0x1fbc, 0x1fbe, 0x1fbe, 0x1fc2, 0x1fc4, 0x1fc6, 0x1fcc, 0x1fd0,
    0x1fd3, 0x1fd6, 0x1fdb, 0x1fe0, 0x1fec, 0x1ff2, 0x1ff4, 0x1ff6, 0x1ffc, 0x2070, 0x2071, 0x2074,
    0x2079, 0x207f, 0x2089, 0x2090, 0x209c, 0x2102, 0x2102, 0x2107, 0x2107, 0x210a, 0x2113, 0x2115,
    0x2115, 0x2119, 0x211d, 0x2124, 0x2124, 0x2126, 0x2126, 0x2128, 0x2128, 0x212a, 0x212d, 0x212f,
    0x2139, 0x213c, 0x213f, 0x2145, 0x2149, 0x214e, 0x214e, 0x2150, 0x2189, 0x2460, 0x249b, 0x24ea,
    0x24ff, 0x2776, 0x2793, 0x2c00, 0x2ce4, 0x2ceb, 0x2cee, 0x2cf2, 0x2cf3, 0x2cfd, 0x2cfd, 0x2d00,
    0x2d25, 0x2d27, 0x2d27, 0x2d2d, 0x2d2d, 0x2d30, 0x2d67, 0x2d6f, 0x2d6f, 0x2d80, 0x2d96, 0x2da0,
    0x2da6, 0x2da8, 0x2dae, 0x2db0, 0x2db6, 0x2db8, 0x2dbe, 0x2dc0, 0x2dc6, 0x2dc8, 0x2dce, 0x2dd0,
    0x2dd6, 0x2dd8, 0x2dde, 0x2e2f, 0x2e2f, 0x3005, 0x3007, 0x3021, 0x3029, 0x3031, 0x3035, 0x3038,
    0x303c, 0x3041, 0x3096, 0x309d, 0x309f, 0x30a1, 0x30fa, 0x30fc, 0x30ff, 0x3105, 0x312f, 0x3131,
    0x318e, 0x3192, 0x3195, 0x31a0, 0x31bf, 0x31f0, 0x31ff, 0x3220, 0x3229, 0x3248, 0x324f, 0x3251,
    0x325f, 0x3280, 0x3289, 0x32b1, 0x32bf, 0x3400, 0x4dbf, 0x4e00, 0xa48c, 0xa4d0, 0xa4fd, 0xa500,
    0xa60c, 0xa610, 0xa62b, 0xa640, 0xa66e, 0xa67f, 0xa69d, 0xa6a0, 0xa6ef, 0xa717, 0xa71f, 0xa722,
    0xa788, 0xa78b, 0xa7cd, 0xa7d0, 0xa7d1, 0xa7d3, 0xa7d3, 0xa7d5, 0xa7dc, 0xa7f2, 0xa801, 0xa803,
    0xa805, 0xa807, 0xa80a, 0xa80c, 0xa822, 0xa830, 0xa835, 0xa840, 0xa873, 0xa882, 0xa8b3, 0xa8d0,
    0xa8d9, 0xa8f2, 0xa8f7, 0xa8fb, 0xa8fb, 0xa8fd, 0xa8fe, 0xa900, 0xa925, 0xa930, 0xa946, 0xa960,
    0xa97c, 0xa984, 0xa9b2, 0xa9cf, 0xa9d9, 0xa9e0, 0xa9e4, 0xa9e6, 0xa9fe, 0xaa00, 0xaa28, 0xaa40,
    0xaa42, 0xaa44, 0xaa4b, 0xaa50, 0xaa59, 0xaa60, 0xaa76, 0xaa7a, 0xaa7a, 0xaa7e, 0xaaaf, 0xaab1,
    0xaab1, 0xaab5, 0xaab6, 0xaab9, 0xaabd, 0xaac0, 0xaac0, 0xaac2, 0xaac2, 0xaadb, 0xaadd, 0xaae0,
    0xaaea, 0xaaf2, 0xaaf4, 0xab01, 0xab06, 0xab09, 0xab0e, 0xab11, 0xab16, 0xab20, 0xab26, 0xab28,
    0xab2e, 0xab30, 0xab5a, 0xab5c, 0xab69, 0xab70, 0xabe2, 0xabf0, 0xabf9, 0xac00, 0xd7a3, 0xd7b0,
    0xd7c6, 0xd7cb, 0xd7fb, 0xf900, 0xfa6d, 0xfa70, 0xfad9, 0xfb00, 0xfb06, 0xfb13, 0xfb17, 0xfb1d,
    0xfb1d, 0xfb1f, 0xfb28, 0xfb2a, 0xfb36, 0xfb38, 0xfb3c, 0xfb3e, 0xfb3e, 0xfb40, 0xfb41, 0xfb43,
    0xfb44, 0xfb46, 0xfbb1, 0xfbd3, 0xfd3d, 0xfd50, 0xfd8f, 0xfd92, 0xfdc7, 0xfdf0, 0xfdfb, 0xfe70,
    0xfe74, 0xfe76, 0xfefc, 0xff10, 0xff19, 0xff21, 0xff3a, 0xff41, 0xff5a, 0xff66, 0xffbe, 0xffc2,
    0xffc7, 0xffca, 0xffcf, 0xffd2, 0xffd7, 0xffda, 0xffdc, 0x10000, 0x1000b, 0x1000d, 0x10026,
    0x10028, 0x1003a, 0x1003c, 0x1003d, 0x1003f, 0x1004d, 0x10050, 0x1005d, 0x10080, 0x100fa,
    0x10107, 0x10133, 0x10140, 0x10178, 0x1018a, 0x1018b, 0x10280, 0x1029c, 0x102a0, 0x102d0,
    0x102e1, 0x102fb, 0x10300, 0x10323, 0x1032d, 0x1034a, 0x10350, 0x10375, 0x10380, 0x1039d,
    0x103a0, 0x103c3, 0x103c8, 0x103cf, 0x103d1, 0x103d5, 0x10400, 0x1049d, 0x104a0, 0x104a9,
    0x104b0, 0x104d3, 0x104d8, 0x104fb, 0x10500, 0x10527, 0x10530, 0x10563, 0x10570, 0x1057a,
    0x1057c, 0x1058a, 0x1058c, 0x10592, 0x10594, 0x10595, 0x10597, 0x105a1, 0x105a3, 0x105b1,
    0x105b3, 0x105b9, 0x105bb, 0x105bc, 0x105c0, 0x105f3, 0x10600, 0x10736, 0x10740, 0x10755,
    0x10760, 0x10767, 0x10780, 0x10785, 0x10787, 0x107b0, 0x107b2, 0x107ba, 0x10800, 0x10805,
    0x10808, 0x10808, 0x1080a, 0x10835, 0x10837, 0x10838, 0x1083c, 0x1083c, 0x1083f, 0x10855,
    0x10858, 0x10876, 0x10879, 0x1089e, 0x108a7, 0x108af, 0x108e0, 0x108f2, 0x108f4, 0x108f5,
    0x108fb, 0x1091b, 0x10920, 0x10939, 0x10980, 0x109b7, 0x109bc, 0x109cf, 0x109d2, 0x10a00,
    0x10a10, 0x10a13, 0x10a15, 0x10a17, 0x10a19, 0x10a35, 0x10a40, 0x10a48, 0x10a60, 0x10a7e,
    0x10a80, 0x10a9f, 0x10ac0, 0x10ac7, 0x10ac9, 0x10ae4, 0x10aeb, 0x10aef, 0x10b00, 0x10b35,
    0x10b40, 0x10b55, 0x10b58, 0x10b72, 0x10b78, 0x10b91, 0x10ba9, 0x10baf, 0x10c00, 0x10c48,
    0x10c80, 0x10cb2, 0x10cc0, 0x10cf2, 0x10cfa, 0x10d23, 0x10d30, 0x10d39, 0x10d40, 0x10d65,
    0x10d6f, 0x10d85, 0x10e60, 0x10e7e, 0x10e80, 0x10ea9, 0x10eb0, 0x10eb1, 0x10ec2, 0x10ec4,
    0x10f00, 0x10f27, 0x10f30, 0x10f45, 0x10f51, 0x10f54, 0x10f70, 0x10f81, 0x10fb0, 0x10fcb,
    0x10fe0, 0x10ff6, 0x11003, 0x11037, 0x11052, 0x1106f, 0x11071, 0x11072, 0x11075, 0x11075,
    0x11083, 0x110af, 0x110d0, 0x110e8, 0x110f0, 0x110f9, 0x11103, 0x11126, 0x11136, 0x1113f,
    0x11144, 0x11144, 0x11147, 0x11147, 0x11150, 0x11172, 0x11176, 0x11176, 0x11183, 0x111b2,
    0x111c1, 0x111c4, 0x111d0, 0x111da, 0x111dc, 0x111dc, 0x111e1, 0x111f4, 0x11200, 0x11211,
    0x11213, 0x1122b, 0x1123f, 0x11240, 0x11280, 0x11286, 0x11288, 0x11288, 0x1128a, 0x1128d,
    0x1128f, 0x1129d, 0x1129f, 0x112a8, 0x112b0, 0x112de, 0x112f0, 0x112f9, 0x11305, 0x1130c,
    0x1130f, 0x11310, 0x11313, 0x11328, 0x1132a, 0x11330, 0x11332, 0x11333, 0x11335, 0x11339,
    0x1133d, 0x1133d, 0x11350, 0x11350, 0x1135d, 0x11361, 0x11380, 0x11389, 0x1138b, 0x1138b,
    0x1138e, 0x1138e, 0x11390, 0x113b5, 0x113b7, 0x113b7, 0x113d1, 0x113d1, 0x113d3, 0x113d3,
    0x11400, 0x11434, 0x11447, 0x1144a, 0x11450, 0x11459, 0x1145f, 0x11461, 0x11480, 0x114af,
    0x114c4, 0x114c5, 0x114c7, 0x114c7, 0x114d0, 0x114d9, 0x11580, 0x115ae, 0x115d8, 0x115db,
    0x11600, 0x1162f, 0x11644, 0x11644, 0x11650, 0x11659, 0x11680, 0x116aa, 0x116b8, 0x116b8,
    0x116c0, 0x116c9, 0x116d0, 0x116e3, 0x11700, 0x1171a, 0x11730, 0x1173b, 0x11740, 0x11746,
    0x11800, 0x1182b, 0x118a0, 0x118f2, 0x118ff, 0x11906, 0x11909, 0x11909, 0x1190c, 0x11913,
    0x11915, 0x11916, 0x11918, 0x1192f, 0x1193f, 0x1193f, 0x11941, 0x11941, 0x11950, 0x11959,
    0x119a0, 0x119a7, 0x119aa, 0x119d0, 0x119e1, 0x119e1, 0x119e3, 0x119e3, 0x11a00, 0x11a00,
    0x11a0b, 0x11a32, 0x11a3a, 0x11a3a, 0x11a50, 0x11a50, 0x11a5c, 0x11a89, 0x11a9d, 0x11a9d,
    0x11ab0, 0x11af8, 0x11bc0, 0x11be0, 0x11bf0, 0x11bf9, 0x11c00, 0x11c08, 0x11c0a, 0x11c2e,
    0x11c40, 0x11c40, 0x11c50, 0x11c6c, 0x11c72, 0x11c8f, 0x11d00, 0x11d06, 0x11d08, 0x11d09,
    0x11d0b, 0x11d30, 0x11d46, 0x11d46, 0x11d50, 0x11d59, 0x11d60, 0x11d65, 0x11d67, 0x11d68,
    0x11d6a, 0x11d89, 0x11d98, 0x11d98, 0x11da0, 0x11da9, 0x11ee0, 0x11ef2, 0x11f02, 0x11f02,
    0x11f04, 0x11f10, 0x11f12, 0x11f33, 0x11f50, 0x11f59, 0x11fb0, 0x11fb0, 0x11fc0, 0x11fd4,
    0x12000, 0x12399, 0x12400, 0x1246e, 0x12480, 0x12543, 0x12f90, 0x12ff0, 0x13000, 0x1342f,
    0x13441, 0x13446, 0x13460, 0x143fa, 0x14400, 0x14646, 0x16100, 0x1611d, 0x16130, 0x16139,
    0x16800, 0x16a38, 0x16a40, 0x16a5e, 0x16a60, 0x16a69, 0x16a70, 0x16abe, 0x16ac0, 0x16ac9,
    0x16ad0, 0x16aed, 0x16b00, 0x16b2f, 0x16b40, 0x16b43, 0x16b50, 0x16b59, 0x16b5b, 0x16b61,
    0x16b63, 0x16b77, 0x16b7d, 0x16b8f, 0x16d40, 0x16d6c, 0x16d70, 0x16d79, 0x16e40, 0x16e96,
    0x16f00, 0x16f4a, 0x16f50, 0x16f50, 0x16f93, 0x16f9f, 0x16fe0, 0x16fe1, 0x16fe3, 0x16fe3,
    0x17000, 0x187f7, 0x18800, 0x18cd5, 0x18cff, 0x18d08, 0x1aff0, 0x1aff3, 0x1aff5, 0x1affb,
    0x1affd, 0x1affe, 0x1b000, 0x1b122, 0x1b132, 0x1b132, 0x1b150, 0x1b152, 0x1b155, 0x1b155,
    0x1b164, 0x1b167, 0x1b170, 0x1b2fb, 0x1bc00, 0x1bc6a, 0x1bc70, 0x1bc7c, 0x1bc80, 0x1bc88,
    0x1bc90, 0x1bc99, 0x1ccf0, 0x1ccf9, 0x1d2c0, 0x1d2d3, 0x1d2e0, 0x1d2f3, 0x1d360, 0x1d378,
    0x1d400, 0x1d454, 0x1d456, 0x1d49c, 0x1d49e, 0x1d49f, 0x1d4a2, 0x1d4a2, 0x1d4a5, 0x1d4a6,
    0x1d4a9, 0x1d4ac, 0x1d4ae, 0x1d4b9, 0x1d4bb, 0x1d4bb, 0x1d4bd, 0x1d4c3, 0x1d4c5, 0x1d505,
    0x1d507, 0x1d50a, 0x1d50d, 0x1d514, 0x1d516, 0x1d51c, 0x1d51e, 0x1d539, 0x1d53b, 0x1d53e,
    0x1d540, 0x1d544, 0x1d546, 0x1d546, 0x1d54a, 0x1d550, 0x1d552, 0x1d6a5, 0x1d6a8, 0x1d6c0,
    0x1d6c2, 0x1d6da, 0x1d6dc, 0x1d6fa, 0x1d6fc, 0x1d714, 0x1d716, 0x1d734, 0x1d736, 0x1d74e,
    0x1d750, 0x1d76e, 0x1d770, 0x1d788, 0x1d78a, 0x1d7a8, 0x1d7aa, 0x1d7c2, 0x1d7c4, 0x1d7cb,
    0x1d7ce, 0x1d7ff, 0x1df00, 0x1df1e, 0x1df25, 0x1df2a, 0x1e030, 0x1e06d, 0x1e100, 0x1e12c,
    0x1e137, 0x1e13d, 0x1e140, 0x1e149, 0x1e14e, 0x1e14e, 0x1e290, 0x1e2ad, 0x1e2c0, 0x1e2eb,
    0x1e2f0, 0x1e2f9, 0x1e4d0, 0x1e4eb, 0x1e4f0, 0x1e4f9, 0x1e5d0, 0x1e5ed, 0x1e5f0, 0x1e5fa,
    0x1e7e0, 0x1e7e6, 0x1e7e8, 0x1e7eb, 0x1e7ed, 0x1e7ee, 0x1e7f0, 0x1e7fe, 0x1e800, 0x1e8c4,
    0x1e8c7, 0x1e8cf, 0x1e900, 0x1e943, 0x1e94b, 0x1e94b, 0x1e950, 0x1e959, 0x1ec71, 0x1ecab,
    0x1ecad, 0x1ecaf, 0x1ecb1, 0x1ecb4, 0x1ed01, 0x1ed2d, 0x1ed2f, 0x1ed3d, 0x1ee00, 0x1ee03,
    0x1ee05, 0x1ee1f, 0x1ee21, 0x1ee22, 0x1ee24, 0x1ee24, 0x1ee27, 0x1ee27, 0x1ee29, 0x1ee32,
    0x1ee34, 0x1ee37, 0x1ee39, 0x1ee39, 0x1ee3b, 0x1ee3b, 0x1ee42, 0x1ee42, 0x1ee47, 0x1ee47,
    0x1ee49, 0x1ee49, 0x1ee4b, 0x1ee4b, 0x1ee4d, 0x1ee4f, 0x1ee51, 0x1ee52, 0x1ee54, 0x1ee54,
    0x1ee57, 0x1ee57, 0x1ee59, 0x1ee59, 0x1ee5b, 0x1ee5b, 0x1ee5d, 0x1ee5d, 0x1ee5f, 0x1ee5f,
    0x1ee61, 0x1ee62, 0x1ee64, 0x1ee64, 0x1ee67, 0x1ee6a, 0x1ee6c, 0x1ee72, 0x1ee74, 0x1ee77,
    0x1ee79, 0x1ee7c, 0x1ee7e, 0x1ee7e, 0x1ee80, 0x1ee89, 0x1ee8b, 0x1ee9b, 0x1eea1, 0x1eea3,
    0x1eea5, 0x1eea9, 0x1eeab, 0x1eebb, 0x1f100, 0x1f10c, 0x1fbf0, 0x1fbf9, 0x20000, 0x2a6df,
    0x2a700, 0x2b739, 0x2b740, 0x2b81d, 0x2b820, 0x2cea1, 0x2ceb0, 0x2ebe0, 0x2ebf0, 0x2ee5d,
    0x2f800, 0x2fa1d, 0x30000, 0x3134a, 0x31350, 0x323af,
];

/// Regex `\w` for `str`.
pub(crate) fn is_word(c: char) -> bool {
    let cp = c as u32;
    let (mut lo, mut hi) = (0, WORD_RANGES.len() / 2);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if WORD_RANGES[2 * mid + 1] < cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo < WORD_RANGES.len() / 2 && WORD_RANGES[2 * lo] <= cp
}

/// `\b` at index `i` of `chars`.
pub(crate) fn at_boundary(chars: &[char], i: usize) -> bool {
    let before = i > 0 && is_word(chars[i - 1]);
    let after = chars.get(i).is_some_and(|&c| is_word(c));
    before != after
}

/// Case-insensitive match of one pattern letter, as `re.I` does for `str`:
/// ASCII case plus the two non-ASCII letters that fold onto `i` and `s`.
fn ci(c: char, lower: char) -> bool {
    c.to_ascii_lowercase() == lower
        || match lower {
            'i' => matches!(c, '\u{130}' | '\u{131}'),
            's' => c == '\u{17f}',
            _ => false,
        }
}

fn ci_literal(chars: &[char], at: usize, literal: &str) -> bool {
    literal
        .chars()
        .enumerate()
        .all(|(k, want)| chars.get(at + k).is_some_and(|&c| ci(c, want)))
}

pub(crate) fn py_strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `str.split()`.
pub(crate) fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(is_space).filter(|w| !w.is_empty())
}

/// `str.splitlines()`.
pub(crate) fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        ) {
            lines.push(&text[start..i]);
            start = i + c.len_utf8();
            if c == '\r' && matches!(iter.peek(), Some(&(_, '\n'))) {
                iter.next();
                start += 1;
            }
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `urllib.parse.quote(s, safe)`: percent-encode everything but ASCII
/// letters, digits, `_.-~` and the `safe` characters.
fn quote(s: &str, safe: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'_' | b'.' | b'-' | b'~')
            || safe.as_bytes().contains(&byte)
        {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------

/// Characters of `[-._;()/:A-Z0-9]` under `re.I`: the four non-ASCII letters
/// are `İ`, `ı`, `ſ` and the Kelvin sign.
fn is_doi_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '.'
                | '_'
                | ';'
                | '('
                | ')'
                | '/'
                | ':'
                | '\u{130}'
                | '\u{131}'
                | '\u{17f}'
                | '\u{212a}'
        )
}

/// End of a match of `\b10\.\d{4,9}/[-._;()/:A-Z0-9]+\b` starting at `i`.
fn doi_match_at(chars: &[char], i: usize) -> Option<usize> {
    if chars[i] != '1' || chars.get(i + 1) != Some(&'0') || chars.get(i + 2) != Some(&'.') {
        return None;
    }
    if i > 0 && is_word(chars[i - 1]) {
        return None;
    }
    let digits_at = i + 3;
    let digits = chars[digits_at.min(chars.len())..]
        .iter()
        .take_while(|&&c| is_decimal(c))
        .count();
    if !(4..=9).contains(&digits) || chars.get(digits_at + digits) != Some(&'/') {
        return None;
    }
    let start = digits_at + digits + 1;
    let run = chars[start.min(chars.len())..]
        .iter()
        .take_while(|&&c| is_doi_char(c))
        .count();
    // Greedy run, then back off until the trailing `\b` holds.
    (start + 1..=start + run)
        .rev()
        .find(|&end| at_boundary(chars, end))
}

/// DOIs in `text`, trailing punctuation stripped, de-duplicated ignoring case.
pub fn extract_dois(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut seen: Vec<String> = Vec::new();
    let mut lowered: HashSet<String> = HashSet::new();
    let mut i = 0;
    while i < chars.len() {
        match doi_match_at(&chars, i) {
            Some(end) => {
                let found: String = chars[i..end].iter().collect();
                let doi = found
                    .trim_end_matches(['.', ',', ';', ':', ')'])
                    .to_string();
                if lowered.insert(doi.to_lowercase()) {
                    seen.push(doi);
                }
                i = end;
            }
            None => i += 1,
        }
    }
    seen
}

/// End of a match of `https?://[^\s<>)\]]+` (case-insensitive) at `i`.
fn url_match_at(chars: &[char], i: usize) -> Option<usize> {
    if !ci_literal(chars, i, "http") {
        return None;
    }
    let mut at = i + 4;
    if chars.get(at).is_some_and(|&c| ci(c, 's')) {
        at += 1;
    }
    if chars.get(at..at + 3)? != &[':', '/', '/'][..] {
        return None;
    }
    let body = at + 3;
    let len = chars[body..]
        .iter()
        .take_while(|&&c| !is_space(c) && !matches!(c, '<' | '>' | ')' | ']'))
        .count();
    (len > 0).then_some(body + len)
}

/// URLs in `text` (DOI resolver links excluded), trailing punctuation
/// stripped, in order of first appearance.
pub fn extract_urls(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut seen: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match url_match_at(&chars, i) {
            Some(end) => {
                let found: String = chars[i..end].iter().collect();
                let url = found
                    .trim_end_matches(['.', ',', ';', ':', ')'])
                    .to_string();
                if !url.contains("doi.org/") && !seen.contains(&url) {
                    seen.push(url);
                }
                i = end;
            }
            None => i += 1,
        }
    }
    seen
}

// ---------------------------------------------------------------------------
// Similarity
// ---------------------------------------------------------------------------

/// `difflib.SequenceMatcher(None, a, b).ratio()`, including the autojunk
/// heuristic: in a `b` of 200+ items, an item occurring more than
/// `len(b) // 100 + 1` times is "popular" and no longer seeds a match (blocks
/// still grow over popular items afterwards).
fn sequence_ratio(a: &[char], b: &[char]) -> f64 {
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, &c) in b.iter().enumerate() {
        b2j.entry(c).or_default().push(j);
    }
    if b.len() >= 200 {
        let popular = b.len() / 100 + 1;
        b2j.retain(|_, positions| positions.len() <= popular);
    }

    let mut matched = 0;
    let mut queue = vec![(0, a.len(), 0, b.len())];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(a, b, &b2j, alo, ahi, blo, bhi);
        if k == 0 {
            continue;
        }
        matched += k;
        if alo < i && blo < j {
            queue.push((alo, i, blo, j));
        }
        if i + k < ahi && j + k < bhi {
            queue.push((i + k, ahi, j + k, bhi));
        }
    }
    let length = a.len() + b.len();
    if length == 0 {
        1.0
    } else {
        2.0 * matched as f64 / length as f64
    }
}

/// `SequenceMatcher.find_longest_match` with no junk function.
fn longest_match(
    a: &[char],
    b: &[char],
    b2j: &HashMap<char, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let (mut best_i, mut best_j, mut best_size) = (alo, blo, 0);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, ch) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut new_j2len = HashMap::new();
        for &j in b2j.get(ch).into_iter().flatten() {
            if j < blo {
                continue;
            }
            if j >= bhi {
                break;
            }
            let k = j
                .checked_sub(1)
                .and_then(|prev| j2len.get(&prev))
                .copied()
                .unwrap_or(0)
                + 1;
            new_j2len.insert(j, k);
            if k > best_size {
                (best_i, best_j, best_size) = (i + 1 - k, j + 1 - k, k);
            }
        }
        j2len = new_j2len;
    }
    // Grow the block over equal neighbours the index skipped (popular items).
    while best_i > alo && best_j > blo && a[best_i - 1] == b[best_j - 1] {
        best_i -= 1;
        best_j -= 1;
        best_size += 1;
    }
    while best_i + best_size < ahi
        && best_j + best_size < bhi
        && a[best_i + best_size] == b[best_j + best_size]
    {
        best_size += 1;
    }
    (best_i, best_j, best_size)
}

fn lowered_chars(s: &str) -> Vec<char> {
    s.to_lowercase().chars().collect()
}

pub fn title_similarity(a: &str, b: &str) -> f64 {
    sequence_ratio(&lowered_chars(a), &lowered_chars(b))
}

const STOPWORDS: [&str; 19] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "into", "is", "of", "on",
    "or", "the", "to", "with",
];

/// Maximal runs of `[a-z0-9]` (plus `'` when `apostrophe`) in lowercased text.
fn word_runs(text: &str, apostrophe: bool) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| {
            !(c.is_ascii_lowercase() || c.is_ascii_digit() || (apostrophe && c == '\''))
        })
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn content_tokens(text: &str) -> HashSet<String> {
    word_runs(text, false)
        .into_iter()
        .filter(|w| w.len() > 1 && !STOPWORDS.contains(&w.as_str()))
        .collect()
}

/// Strip list numbering and a trailing DOI or URL before a Crossref title
/// search.
pub fn reference_query(reference: &str) -> String {
    let chars: Vec<char> = py_strip(reference).chars().collect();
    let mut start = 0;
    // `^\s*(?:\[\d+\]|\d+\.)\s*`
    let mut at = chars.iter().take_while(|&&c| is_space(c)).count();
    let digits_from = |from: usize| chars[from..].iter().take_while(|&&c| is_decimal(c)).count();
    if chars.get(at) == Some(&'[') {
        let n = digits_from(at + 1);
        if n > 0 && chars.get(at + 1 + n) == Some(&']') {
            at += n + 2;
            start = at;
        }
    } else {
        let n = digits_from(at);
        if n > 0 && chars.get(at + n) == Some(&'.') {
            at += n + 1;
            start = at;
        }
    }
    if start > 0 {
        start += chars[start..].iter().take_while(|&&c| is_space(c)).count();
    }
    let mut chars = chars[start..].to_vec();
    // `\s+doi:\s*\S+\s*$`, then `\s+https?://\S+\s*$`
    cut_trailing_token(&mut chars, |rest| {
        ci_literal(rest, 0, "doi:") && single_token(&rest[4..], true)
    });
    cut_trailing_token(&mut chars, |rest| {
        if !ci_literal(rest, 0, "http") {
            return false;
        }
        let after = if rest.get(4).is_some_and(|&c| ci(c, 's')) {
            5
        } else {
            4
        };
        rest.get(after..after + 3) == Some(&[':', '/', '/'][..])
            && single_token(&rest[after + 3..], false)
    });
    let query: String = chars.iter().collect();
    let query = py_strip(&query);
    if query.is_empty() {
        py_strip(reference).to_string()
    } else {
        query.to_string()
    }
}

/// `\s*\S+\s*$` (or `\S+\s*$` without `leading`): exactly one run of
/// non-space characters, optionally padded.
fn single_token(rest: &[char], leading: bool) -> bool {
    let body = if leading {
        let skip = rest.iter().take_while(|&&c| is_space(c)).count();
        &rest[skip..]
    } else {
        rest
    };
    let token = body.iter().take_while(|&&c| !is_space(c)).count();
    token > 0 && body[token..].iter().all(|&c| is_space(c))
}

/// Remove the first whitespace run (and everything after it) whose tail
/// satisfies `tail_matches`, like `re.sub(r"\s+...$", "", text)`.
fn cut_trailing_token(chars: &mut Vec<char>, tail_matches: impl Fn(&[char]) -> bool) {
    let mut i = 0;
    while i < chars.len() {
        if is_space(chars[i]) && (i == 0 || !is_space(chars[i - 1])) {
            let run = chars[i..].iter().take_while(|&&c| is_space(c)).count();
            if tail_matches(&chars[i + run..]) {
                chars.truncate(i);
                return;
            }
            i += run;
        } else {
            i += 1;
        }
    }
}

/// Score a candidate title against a full reference line: the string ratio,
/// or the share of the title's content words found in the line, whichever is
/// higher. A generated entry is `Title. (Year). Venue. URL`, so the plain
/// ratio against the bare title stays low even for an exact match.
pub fn title_match_score(reference: &str, title: &str) -> f64 {
    let base = title_similarity(reference, title);
    let wanted = content_tokens(title);
    if wanted.len() < 2 {
        return base;
    }
    let available = content_tokens(reference);
    base.max(wanted.intersection(&available).count() as f64 / wanted.len() as f64)
}

/// Sentences of at least 12 words, whitespace collapsed.
pub fn sentences(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    // `re.split(r"(?<=[.!?])\s+", text)`
    while i < chars.len() {
        if is_space(chars[i]) && i > 0 && matches!(chars[i - 1], '.' | '!' | '?') {
            let end = i + chars[i..].iter().take_while(|&&c| is_space(c)).count();
            parts.push(chars[start..i].iter().collect());
            start = end;
            i = end;
        } else {
            i += 1;
        }
    }
    parts.push(chars[start..].iter().collect());
    parts
        .into_iter()
        .filter(|p| words(p).count() >= 12)
        .map(|p| words(&p).collect::<Vec<_>>().join(" "))
        .collect()
}

/// Share of `a`'s word n-grams that also occur in `b`.
pub fn ngram_overlap(a: &str, b: &str, n: usize) -> f64 {
    let (aw, bw) = (word_runs(a, true), word_runs(b, true));
    if aw.len() < n || bw.len() < n {
        return 0.0;
    }
    let grams =
        |words: &[String]| -> HashSet<String> { words.windows(n).map(|w| w.join(" ")).collect() };
    let (aset, bset) = (grams(&aw), grams(&bw));
    aset.intersection(&bset).count() as f64 / aset.len().max(1) as f64
}

// ---------------------------------------------------------------------------
// Reference lists and inline citations
// ---------------------------------------------------------------------------

/// `^(?:\[\d+\]|\d+\.)\s`
fn is_marked(chars: &[char]) -> bool {
    let digits = |from: usize| chars[from..].iter().take_while(|&&c| is_decimal(c)).count();
    let end = if chars.first() == Some(&'[') {
        let n = digits(1);
        (n > 0 && chars.get(1 + n) == Some(&']')).then_some(n + 2)
    } else {
        let n = digits(0);
        (n > 0 && chars.get(n) == Some(&'.')).then_some(n + 1)
    };
    end.is_some_and(|end| chars.get(end).is_some_and(|&c| is_space(c)))
}

/// `(?:19|20)\d{2}` at `at`.
fn year_at(chars: &[char], at: usize) -> bool {
    matches!(chars.get(at..at + 2), Some(['1', '9'] | ['2', '0']))
        && chars.get(at + 2).is_some_and(|&c| is_decimal(c))
        && chars.get(at + 3).is_some_and(|&c| is_decimal(c))
}

/// `\b(19|20)\d{2}\b`
fn has_year(chars: &[char]) -> bool {
    (0..chars.len())
        .any(|i| at_boundary(chars, i) && year_at(chars, i) && at_boundary(chars, i + 4))
}

/// `^[A-Z][^.]{2,80}\(?(?:19|20)\d{2}\)?`
fn starts_like_author_year(chars: &[char]) -> bool {
    if !chars.first().is_some_and(char::is_ascii_uppercase) {
        return false;
    }
    for len in 2..=80 {
        match chars.get(len) {
            None => return false,
            Some('.') => return false,
            Some(_) => {}
        }
        let at = 1 + len;
        if year_at(chars, at) || (chars.get(at) == Some(&'(') && year_at(chars, at + 1)) {
            return true;
        }
    }
    false
}

/// Lines of `text` that look like bibliography entries and are not already
/// resolved through one of `dois`. Shared with the Python pipeline's
/// `_reference_lines`.
pub fn reference_lines(text: &str, dois: &[String]) -> Vec<String> {
    let doi_lower: Vec<String> = dois.iter().map(|d| d.to_lowercase()).collect();
    let mut lines = Vec::new();
    for line in splitlines(text) {
        let stripped = line.trim_matches([' ', '-', '*', '\t']);
        let word_count = words(stripped).count();
        if word_count > 60 {
            continue;
        }
        let lower = stripped.to_lowercase();
        // DOI entries are resolved directly by `extract_dois`; treating the
        // same line as a bibliographic query would verify it twice.
        if doi_lower.iter().any(|doi| lower.contains(doi.as_str())) {
            continue;
        }
        let chars: Vec<char> = stripped.chars().collect();
        let marked = is_marked(&chars);
        let year = has_year(&chars);
        let linked = lower.contains("http") || lower.contains("doi");
        // A generated reference list can be undated ("n.d.") when the source
        // row carried no year. A numbered line with a URL is still a
        // reference, even when its title is short enough to fail the prose
        // heuristic.
        if marked && linked && (year || lower.contains("(n.d.)")) {
            lines.push(take_chars(stripped, 300));
            continue;
        }
        if word_count < 8 {
            continue;
        }
        let starts_like_reference = marked || starts_like_author_year(&chars);
        if (linked || starts_like_reference) && year {
            lines.push(take_chars(stripped, 300));
        }
    }
    lines
}

/// The numbers a reference list actually carries: lines of the form
/// `^\s*(\d+)[.)]\s+\S`.
pub fn reference_numbers(text: &str) -> BTreeSet<u64> {
    let mut numbers = BTreeSet::new();
    for line in splitlines(text) {
        let chars: Vec<char> = line.chars().collect();
        let lead = chars.iter().take_while(|&&c| is_space(c)).count();
        let digits: Vec<u32> = chars[lead..]
            .iter()
            .map_while(|&c| decimal_value(c))
            .collect();
        let after = lead + digits.len();
        if digits.is_empty() || !matches!(chars.get(after), Some('.' | ')')) {
            continue;
        }
        let gap = chars[after + 1..]
            .iter()
            .take_while(|&&c| is_space(c))
            .count();
        if gap > 0 && chars.get(after + 1 + gap).is_some() {
            numbers.insert(digits.iter().fold(0u64, |n, &d| {
                n.saturating_mul(10).saturating_add(u64::from(d))
            }));
        }
    }
    numbers
}

/// Inline `[n]` citations with no matching reference entry. Markdown links
/// (`[text](url)`) are not citations and are skipped.
pub fn dangling_citations(text: &str) -> Vec<u32> {
    let entries = reference_numbers(text);
    if entries.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut missing: Vec<u32> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        // `\[(\d{1,3})\]`
        let digits: Vec<u32> = if chars[i] == '[' {
            chars[i + 1..]
                .iter()
                .map_while(|&c| decimal_value(c))
                .collect()
        } else {
            Vec::new()
        };
        if !(1..=3).contains(&digits.len()) || chars.get(i + 1 + digits.len()) != Some(&']') {
            i += 1;
            continue;
        }
        let end = i + digits.len() + 2;
        i = end;
        let number = digits.iter().fold(0, |n, &d| n * 10 + d);
        if entries.contains(&u64::from(number)) || missing.contains(&number) {
            continue;
        }
        // A markdown link follows the bracket; that is not a citation.
        if chars.get(end) == Some(&'(') {
            continue;
        }
        missing.push(number);
    }
    missing
}

// ---------------------------------------------------------------------------
// Minimal HTML text extraction (BeautifulSoup's `html.parser` behaviour for
// the two things verification reads: a page's `<title>` and a search snippet)
// ---------------------------------------------------------------------------

pub(crate) enum Piece {
    Text(String),
    Open(String),
    Close(String),
}

/// What BeautifulSoup makes of `&#N;`: a number below 256 is read as
/// windows-1252 first, anything else (or an undefined byte) as a code point.
fn numeric_reference(code: u32) -> char {
    const CP1252: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    match code {
        0x80..=0x9f => CP1252[(code - 0x80) as usize],
        _ => char::from_u32(code).unwrap_or('\u{fffd}'),
    }
}

fn named_entity(name: &str) -> Option<&'static str> {
    crate::html_entities::lookup(name)
}

/// Decode character and entity references the way `html.parser` hands them
/// to BeautifulSoup: the end of the input ends a reference like any other
/// character, an optional `;` is consumed, and an unknown entity keeps its
/// name without the semicolon. Every named entity BeautifulSoup knows is decoded.
pub(crate) fn decode_entities(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '&' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let rest = &chars[i + 1..];
        if rest.first() == Some(&'#') {
            let hex = matches!(rest.get(1), Some('x' | 'X'));
            let skip = if hex { 2 } else { 1 };
            let digits: String = rest[skip..]
                .iter()
                .take_while(|c| {
                    if hex {
                        c.is_ascii_hexdigit()
                    } else {
                        c.is_ascii_digit()
                    }
                })
                .collect();
            if !digits.is_empty() {
                let code = u32::from_str_radix(&digits, if hex { 16 } else { 10 }).ok();
                out.push(code.map_or('\u{fffd}', numeric_reference));
                let end = i + 1 + skip + digits.len();
                i = end + usize::from(chars.get(end) == Some(&';'));
                continue;
            }
        } else if rest.first().is_some_and(char::is_ascii_alphabetic) {
            let run: String = rest
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
                .collect();
            // The whole run, else its longest known prefix cut at a `-` or `.`.
            let known = std::iter::once(run.len())
                .chain(run.match_indices(['-', '.']).map(|(at, _)| at).rev())
                .find_map(|len| named_entity(&run[..len]).map(|text| (len, text)));
            let (len, text) = known.unwrap_or((run.len(), ""));
            if text.is_empty() {
                out.push('&');
                out.push_str(&run);
            } else {
                out.push_str(text);
            }
            let end = i + 1 + len;
            i = end + usize::from(chars.get(end) == Some(&';'));
            continue;
        }
        out.push('&');
        i += 1;
    }
    out
}

fn flush_text(text: &mut String, pieces: &mut Vec<Piece>) {
    if !text.is_empty() {
        pieces.push(Piece::Text(decode_entities(text)));
        text.clear();
    }
}

pub(crate) fn scan_html(html: &str) -> Vec<Piece> {
    let chars: Vec<char> = html.chars().collect();
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c != '<'
            || !matches!(next, Some(n) if n.is_ascii_alphabetic() || matches!(n, '/' | '!' | '?'))
        {
            text.push(c);
            i += 1;
            continue;
        }
        // Comments, declarations and processing instructions carry no text.
        if next == Some('!') || next == Some('?') {
            let comment = chars.get(i + 2..i + 4) == Some(&['-', '-'][..]);
            let end = if comment {
                (i + 4..chars.len())
                    .find(|&k| chars[k..].starts_with(&['-', '-', '>']))
                    .map(|k| k + 3)
            } else {
                (i..chars.len()).find(|&k| chars[k] == '>').map(|k| k + 1)
            };
            flush_text(&mut text, &mut pieces);
            i = end.unwrap_or(chars.len());
            continue;
        }
        // A tag runs to the first `>` outside quoted attribute values.
        let mut end = i + 1;
        let mut quote = None;
        while end < chars.len() {
            match (quote, chars[end]) {
                (None, '>') => break,
                (None, q @ ('"' | '\''))
                    if chars[..end].iter().rev().find(|c| !c.is_whitespace()) == Some(&'=') =>
                {
                    quote = Some(q)
                }
                (Some(q), c) if c == q => quote = None,
                _ => {}
            }
            end += 1;
        }
        if end >= chars.len() {
            // A tag cut off by the end of the input is dropped, not text.
            break;
        }
        flush_text(&mut text, &mut pieces);
        let closing = next == Some('/');
        let name: String = chars[i + 1 + usize::from(closing)..end]
            .iter()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '/' | '>'))
            .collect::<String>()
            .to_ascii_lowercase();
        i = end + 1;
        if closing {
            pieces.push(Piece::Close(name));
        } else {
            let raw_text = matches!(name.as_str(), "script" | "style" | "title");
            pieces.push(Piece::Open(name.clone()));
            if raw_text {
                // Content up to the matching end tag is text, never markup;
                // script and style text is not page text at all.
                let close: Vec<char> = format!("</{name}").chars().collect();
                let stop = (i..chars.len())
                    .find(|&k| {
                        chars[k..].len() >= close.len()
                            && chars[k..]
                                .iter()
                                .zip(&close)
                                .all(|(a, b)| a.eq_ignore_ascii_case(b))
                    })
                    .unwrap_or(chars.len());
                if name == "title" && stop > i {
                    pieces.push(Piece::Text(decode_entities(
                        &chars[i..stop].iter().collect::<String>(),
                    )));
                }
                i = stop;
            }
        }
    }
    flush_text(&mut text, &mut pieces);
    pieces
}

/// `BeautifulSoup(html, "html.parser").get_text(" ", strip=True)`: the text
/// nodes, each stripped, empty ones dropped, joined with a space.
fn html_text(html: &str) -> String {
    let mut skip = false;
    let mut parts: Vec<&str> = Vec::new();
    let pieces = scan_html(html);
    for piece in &pieces {
        match piece {
            Piece::Open(name) if matches!(name.as_str(), "script" | "style") => skip = true,
            Piece::Close(name) if matches!(name.as_str(), "script" | "style") => skip = false,
            Piece::Text(text) if !skip => {
                let stripped = py_strip(text);
                if !stripped.is_empty() {
                    parts.push(stripped);
                }
            }
            _ => {}
        }
    }
    parts.join(" ")
}

/// `(soup.title.string or "").strip()`: the first `<title>`'s text when it
/// holds exactly one text node.
fn page_title(html: &str) -> String {
    let pieces = scan_html(html);
    let Some(open) = pieces
        .iter()
        .position(|p| matches!(p, Piece::Open(name) if name == "title"))
    else {
        return String::new();
    };
    match (pieces.get(open + 1), pieces.get(open + 2)) {
        (Some(Piece::Text(text)), None) => py_strip(text).to_string(),
        (Some(Piece::Text(text)), Some(Piece::Close(name))) if name == "title" => {
            py_strip(text).to_string()
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex, OnceLock};

    // ----- parity with the Python helpers ---------------------------------
    //
    // verify_cases.json is generated by running the real helpers in
    // utilis/verification.py (see tests/fixtures/verify/gen_cases.py).
    // Floats are stored as IEEE-754 bit patterns so the comparison is exact.

    fn cases() -> &'static Value {
        static CASES: OnceLock<Value> = OnceLock::new();
        CASES.get_or_init(|| {
            serde_json::from_str(include_str!("../tests/fixtures/verify_cases.json")).unwrap()
        })
    }

    fn section(name: &str) -> &'static Vec<Value> {
        cases()[name]
            .as_array()
            .unwrap_or_else(|| panic!("no section {name}"))
    }

    fn bits(v: &Value) -> f64 {
        f64::from_bits(u64::from_str_radix(v.as_str().unwrap(), 16).unwrap())
    }

    fn strings(v: &Value) -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect()
    }

    /// Every code point must agree with Python's class (a full sweep).
    fn assert_class(name: &str, predicate: impl Fn(char) -> bool) {
        let mut want = vec![false; 0x11_0000];
        for range in cases()["classes"][name].as_array().unwrap() {
            let (lo, hi) = (range[0].as_u64().unwrap(), range[1].as_u64().unwrap());
            for cp in lo..=hi {
                want[cp as usize] = true;
            }
        }
        let wrong: Vec<String> = (0..0x11_0000u32)
            .filter_map(char::from_u32)
            .filter(|&c| predicate(c) != want[c as usize])
            .map(|c| format!("U+{:04X}", c as u32))
            .collect();
        assert!(
            wrong.is_empty(),
            "{name}: {} code points differ from Python, first: {:?}",
            wrong.len(),
            &wrong[..wrong.len().min(20)]
        );
    }

    #[test]
    fn character_classes_match_python() {
        assert_class("word", is_word);
        assert_class("digit", is_decimal);
        assert_class("space", is_space);
        assert_class("doi_char", is_doi_char);
        assert_class("ci_i", |c| ci(c, 'i'));
        assert_class("ci_s", |c| ci(c, 's'));
        for pair in cases()["classes"]["digit_values"].as_array().unwrap() {
            let c = char::from_u32(pair[0].as_u64().unwrap() as u32).unwrap();
            assert_eq!(
                decimal_value(c),
                pair[1].as_u64().map(|n| n as u32),
                "{c:?}"
            );
        }
    }

    #[test]
    fn dois_match_python() {
        for case in section("extract_dois") {
            let text = case["in"].as_str().unwrap();
            assert_eq!(extract_dois(text), strings(&case["out"]), "{text:?}");
        }
    }

    #[test]
    fn urls_match_python() {
        for case in section("extract_urls") {
            let text = case["in"].as_str().unwrap();
            assert_eq!(extract_urls(text), strings(&case["out"]), "{text:?}");
        }
    }

    #[test]
    fn title_similarity_matches_difflib() {
        for case in section("title_similarity") {
            let (a, b) = (case["a"].as_str().unwrap(), case["b"].as_str().unwrap());
            let got = title_similarity(a, b);
            let want = bits(&case["out"]);
            assert_eq!(
                got.to_bits(),
                want.to_bits(),
                "{a:?} vs {b:?}: {got} != {want}"
            );
        }
    }

    #[test]
    fn reference_queries_match_python() {
        for case in section("reference_query") {
            let text = case["in"].as_str().unwrap();
            assert_eq!(
                reference_query(text),
                case["out"].as_str().unwrap(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn title_match_scores_match_python() {
        for case in section("title_match_score") {
            let (r, t) = (
                case["reference"].as_str().unwrap(),
                case["title"].as_str().unwrap(),
            );
            assert_eq!(
                title_match_score(r, t).to_bits(),
                bits(&case["out"]).to_bits(),
                "{r:?} vs {t:?}"
            );
        }
    }

    #[test]
    fn sentences_match_python() {
        for case in section("sentences") {
            let text = case["in"].as_str().unwrap();
            assert_eq!(sentences(text), strings(&case["out"]), "{text:?}");
        }
    }

    #[test]
    fn ngram_overlap_matches_python() {
        for case in section("ngram_overlap") {
            let (a, b) = (case["a"].as_str().unwrap(), case["b"].as_str().unwrap());
            let n = case["n"].as_u64().unwrap() as usize;
            assert_eq!(
                ngram_overlap(a, b, n).to_bits(),
                bits(&case["out"]).to_bits(),
                "{a:?} vs {b:?}"
            );
        }
    }

    #[test]
    fn reference_lines_match_python() {
        for case in section("reference_lines") {
            let text = case["in"].as_str().unwrap();
            let dois = strings(&case["dois"]);
            assert_eq!(
                reference_lines(text, &dois),
                strings(&case["out"]),
                "{text:?} with {dois:?}"
            );
        }
    }

    #[test]
    fn reference_numbers_match_python() {
        for case in section("reference_numbers") {
            let text = case["in"].as_str().unwrap();
            let want: Vec<u64> = case["out"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_u64().unwrap())
                .collect();
            assert_eq!(
                reference_numbers(text).into_iter().collect::<Vec<_>>(),
                want,
                "{text:?}"
            );
        }
    }

    #[test]
    fn dangling_citations_match_python() {
        for case in section("dangling_citations") {
            let text = case["in"].as_str().unwrap();
            let want: Vec<u32> = case["out"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_u64().unwrap() as u32)
                .collect();
            assert_eq!(dangling_citations(text), want, "{text:?}");
        }
    }

    #[test]
    fn rounding_matches_python() {
        for case in section("round3") {
            let x = bits(&case["in"]);
            assert_eq!(round3(x).to_bits(), bits(&case["out"]).to_bits(), "{x}");
        }
    }

    #[test]
    fn quoting_matches_python() {
        for case in section("quote") {
            let text = case["in"].as_str().unwrap();
            assert_eq!(quote(text, "/"), case["out"].as_str().unwrap(), "{text:?}");
        }
    }

    #[test]
    fn html_text_matches_beautifulsoup() {
        for case in section("html_text") {
            let html = case["in"].as_str().unwrap();
            assert_eq!(html_text(html), case["out"].as_str().unwrap(), "{html:?}");
        }
    }

    #[test]
    fn page_titles_match_beautifulsoup() {
        for case in section("page_title") {
            let html = case["in"].as_str().unwrap();
            assert_eq!(page_title(html), case["out"].as_str().unwrap(), "{html:?}");
        }
    }

    #[test]
    fn quality_helpers_match_python() {
        for case in section("is_high_impact") {
            assert_eq!(
                is_high_impact(&case["in"]),
                case["out"].as_bool().unwrap(),
                "{}",
                case["in"]
            );
        }
        for case in section("quality") {
            let metrics = (!case["metrics"].is_null()).then(|| case["metrics"].clone());
            assert_eq!(
                quality_block(&case["openalex"], &case["crossref"], metrics.as_ref()),
                case["out"],
                "{case}"
            );
        }
    }

    // ----- a local mock standing in for every index -----------------------

    fn percent_decode(s: &str, plus_is_space: bool) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' if i + 2 < bytes.len()
                    && bytes[i + 1].is_ascii_hexdigit()
                    && bytes[i + 2].is_ascii_hexdigit() =>
                {
                    out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                    i += 3;
                }
                b'+' if plus_is_space => {
                    out.push(b' ');
                    i += 1;
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    type RequestLog = Arc<Mutex<Vec<(String, String)>>>;

    /// Answers canned responses per request path (and query fragments), the
    /// first matching route wins, anything else is a 404. Returns the origin
    /// and a log of (request target, lower-cased header block).
    fn start_mock(routes: Vec<Value>) -> (String, RequestLog) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let log: RequestLog = Arc::default();
        let shared = (Arc::new(routes), log.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (routes, log) = (shared.0.clone(), shared.1.clone());
                std::thread::spawn(move || serve(stream, &routes, &log));
            }
        });
        (origin, log)
    }

    fn serve(mut stream: std::net::TcpStream, routes: &[Value], log: &RequestLog) {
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
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        let (path, query) = (percent_decode(path, false), percent_decode(query, true));
        let found = routes.iter().find(|r| {
            r["path"] == path.as_str()
                && r["query"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|part| query.contains(part.as_str().unwrap()))
        });
        let response = match found {
            None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string(),
            Some(route) => {
                let body = route["body"].as_str().unwrap();
                let mut head = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    route["status"],
                    route["content_type"].as_str().unwrap(),
                    body.len()
                );
                for (name, value) in route["headers"].as_object().unwrap() {
                    head.push_str(&format!("{name}: {}\r\n", value.as_str().unwrap()));
                }
                format!("{head}\r\n{body}")
            }
        };
        let _ = stream.write_all(response.as_bytes());
    }

    fn endpoints(origin: &str) -> Endpoints {
        Endpoints {
            crossref: origin.into(),
            openalex: origin.into(),
            orcid: origin.into(),
            wikidata: origin.into(),
            wikipedia: origin.into(),
        }
    }

    /// An origin nothing listens on: every request is refused at once.
    fn dead_endpoints() -> Endpoints {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        endpoints(&format!("http://{}", listener.local_addr().unwrap()))
    }

    // ----- end to end ------------------------------------------------------
    //
    // e2e.json holds a sample document, the canned index responses and the
    // reports Python's own analyse_document / annotate_references produced for
    // it against the same canned responses (tests/fixtures/verify/gen_e2e.py).
    // {{BASE}} stands for the mock's origin, which differs per run.

    const E2E: &str = include_str!("../tests/fixtures/verify/e2e.json");

    struct Scenario {
        eps: Endpoints,
        log: RequestLog,
        bundle: Value,
    }

    fn scenario() -> Scenario {
        let raw: Value = serde_json::from_str(E2E).unwrap();
        let (origin, log) = start_mock(raw["routes"].as_array().unwrap().clone());
        let bundle = serde_json::from_str(&E2E.replace("{{BASE}}", &origin)).unwrap();
        Scenario {
            eps: endpoints(&origin),
            log,
            bundle,
        }
    }

    #[tokio::test]
    async fn analyse_document_matches_python_against_the_mock() {
        let Scenario { eps, log, bundle } = scenario();
        let report = analyse_document_with(bundle["document"].as_str().unwrap(), &eps).await;
        assert_eq!(report, bundle["analyse"]);

        // The headline verdicts, so a failure above reads at a glance.
        assert_eq!(report["verified_dois"], 1);
        assert_eq!(report["dangling_citations"], json!([3]));
        assert_eq!(report["citations"][0]["status"], "verified");
        assert_eq!(report["citations"][1]["status"], "not_found");
        let statuses: Vec<_> = report["reference_lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["status"].clone())
            .collect();
        assert_eq!(
            statuses,
            [json!("probable"), json!("unverified"), json!("not_found")]
        );
        assert_eq!(report["plagiarism"]["flagged_sentences"], 1);
        assert_eq!(report["plagiarism"]["matches"][0]["web_phrase_found"], true);

        // Every request carries the Python session's User-Agent, and each
        // kind of request its Accept header.
        let log = log.lock().unwrap();
        assert!(!log.is_empty());
        for (target, head) in log.iter() {
            assert!(
                head.contains("user-agent: quilleval/1.0 (open-source citation and plagiarism checks; mailto:eval@example.com)"),
                "{target}: {head}"
            );
            let accept = if target.starts_with("/page")
                || target.starts_with("/old")
                || target.starts_with("/missing")
            {
                "accept: text/html"
            } else {
                "accept: application/json"
            };
            assert!(head.contains(accept), "{target}: {head}");
        }
    }

    #[tokio::test]
    async fn annotate_references_matches_python_against_the_mock() {
        let Scenario { eps, bundle, .. } = scenario();
        let report = annotate_references_with(bundle["document"].as_str().unwrap(), &eps).await;
        assert_eq!(report, bundle["annotate"]);
        assert_eq!(
            report["summary"],
            json!({"total": 5, "verified": 1, "probable": 1, "not_found": 2, "retracted": 1, "high_impact": 1, "dangling_citations": [3]})
        );
    }

    #[tokio::test]
    async fn failed_lookups_are_statuses_not_errors() {
        let document = "See 10.1000/xyz123 and http://127.0.0.1:9/page for details.\n\
            2. Doe, A. (2019). Deep learning for citation checks. Journal of Mock Studies.\n";
        let report = analyse_document_with(document, &dead_endpoints()).await;
        assert_eq!(report["citations"][0]["status"], "not_found");
        assert_eq!(report["reference_lines"][0]["status"], "not_found");
        assert_eq!(report["reference_lines"][0]["reason"], "no Crossref match");
        assert_eq!(report["url_checks"][0]["status"], "unreachable");
        assert_eq!(report["verified_dois"], 0);
        assert_eq!(report["plagiarism"]["flagged_sentences"], 0);
    }

    // ----- the handler -----------------------------------------------------

    #[tokio::test]
    async fn short_text_is_a_validation_error() {
        for text in ["", &"x".repeat(79), &format!("{}short", " ".repeat(200))] {
            let err = verify_response_with(text, &dead_endpoints())
                .await
                .unwrap_err();
            assert!(
                matches!(&err, AppError::Validation(m) if m == "text is too short to verify"),
                "{err:?}"
            );
        }
        let report = verify_response_with(&"x".repeat(80), &dead_endpoints())
            .await
            .unwrap();
        assert_eq!(report["dois"], json!([]));
    }

    #[tokio::test]
    async fn long_text_is_cut_to_forty_thousand_characters() {
        let text = format!(
            "{} 10.1000/early {} 10.1000/late",
            "lorem ".repeat(6_600),
            "ipsum ".repeat(1_000)
        );
        assert!(text.chars().count() > MAX_TEXT_CHARS);
        let report = verify_response_with(&text, &dead_endpoints())
            .await
            .unwrap();
        assert_eq!(report["dois"], json!(["10.1000/early"]));
    }
}
