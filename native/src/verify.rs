//! Citations, plagiarism and sources (`VerificationDialog.jsx`): the draft's
//! citations resolved and its sentences searched in Rust (`verify::verify_response`),
//! and its claims checked against the stored research (`audit::audit_document`). The two
//! run side by side and report only; the dialog never edits the document.

use std::sync::atomic::{AtomicU64, Ordering};

use quill_core::chat;
use rune::{El, col, row, text};
use serde_json::Value;

use crate::app::App;
use crate::dialogs::Dialog;
use crate::editor;
use crate::theme::Theme;
use crate::ui;

const MAX_CLAIMS: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    Pending,
    Ready(Value),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    run: u64,
    pub verify: Load,
    pub audit: Load,
}

static RUNS: AtomicU64 = AtomicU64::new(0);

/// "Verify citations & plagiarism…": the draft as Markdown, both checks started at once.
pub fn open(app: &mut App) {
    let Some(id) = app.editor.as_ref().map(|ed| ed.id.clone()) else { return };
    let text = editor::markdown(app);
    let run = RUNS.fetch_add(1, Ordering::Relaxed) + 1;
    app.dialog = Dialog::Verify(Box::new(Check { run, verify: Load::Pending, audit: Load::Pending }));
    app.run(move |ctx| {
        let (outbox, audit_box, audit_text) = (ctx.outbox.clone(), ctx.outbox.clone(), text.clone());
        ctx.rt.spawn(async move {
            let got = chat::verify(&text).await.map_err(|e| e.to_string());
            outbox.post(Box::new(move |app: &mut App| {
                land(app, run, |check| check.verify = got.clone().map_or_else(Load::Failed, Load::Ready));
                if let (Err(e), Some(_)) = (got, open_run(app, run)) {
                    app.toast(e, true);
                }
            }));
        });
        // Independent of the citation check, so a slow or failing audit never delays it. The
        // audit reads the passages the document's last write kept, with no judge, as the
        // pipeline's `/audit` ran it.
        let (pool, embed) = (ctx.pool.clone(), ctx.embed);
        ctx.rt.spawn(async move {
            let got = quill_core::audit::audit_document(&pool, &audit_text, &id, embed, None)
                .await
                .map_err(|e| e.to_string());
            audit_box.post(Box::new(move |app: &mut App| {
                land(app, run, |check| check.audit = got.map_or_else(Load::Failed, Load::Ready))
            }));
        });
        Box::new(|_: &mut App| {})
    });
}

fn open_run(app: &mut App, run: u64) -> Option<&mut Check> {
    match &mut app.dialog {
        Dialog::Verify(check) if check.run == run => Some(check),
        _ => None,
    }
}

/// A result for a dialog that was closed or opened again is dropped.
fn land(app: &mut App, run: u64, f: impl FnOnce(&mut Check)) {
    if let Some(check) = open_run(app, run) {
        f(check);
    }
}

fn num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub verified: usize,
    pub probable: usize,
    pub fake: usize,
    pub flagged: f64,
    pub checked: f64,
    pub reachable: usize,
    pub links: usize,
    pub dangling: Vec<String>,
}

fn checks(result: &Value) -> Vec<&Value> {
    list(&result["citations"]).iter().chain(list(&result["reference_lines"])).collect()
}

pub fn summarize(result: &Value) -> Summary {
    let checks = checks(result);
    let count = |status: &str| checks.iter().filter(|c| c["status"] == status).count();
    let links = list(&result["url_checks"]);
    Summary {
        verified: count("verified"),
        probable: count("probable"),
        fake: count("not_found"),
        flagged: num(&result["plagiarism"]["flagged_sentences"]),
        checked: num(&result["plagiarism"]["checked_sentences"]),
        reachable: links.iter().filter(|l| l["status"] == "reachable").count(),
        links: links.len(),
        dangling: list(&result["dangling_citations"])
            .iter()
            .map(|d| d.as_str().map_or_else(|| d.to_string(), str::to_string))
            .collect(),
    }
}

/// `VERDICT_STATUS`: a claim's verdict on the citation colours.
pub fn verdict_status(verdict: &str) -> &'static str {
    match verdict {
        "consensus" | "supported" => "verified",
        "single_source" | "partial" => "probable",
        "unsupported" | "contradicted" | "not_found" => "not_found",
        _ => "probable",
    }
}

#[derive(Debug, PartialEq)]
pub struct ClaimRow {
    pub text: String,
    pub status: &'static str,
    pub line: String,
    pub snippet: String,
}

/// The first 40 claims as the dialog lists them.
pub fn claim_rows(audit: &Value) -> Vec<ClaimRow> {
    list(&audit["claims"])
        .iter()
        .take(MAX_CLAIMS)
        .map(|claim| {
            let top = &claim["support"][0];
            let verdict = claim["verdict"].as_str().filter(|v| !v.is_empty()).unwrap_or("unsupported");
            let sources = num(&claim["source_count"]);
            let mut line =
                format!("{} · {sources} source{}", verdict.replace('_', " "), if sources == 1.0 { "" } else { "s" });
            if !s(&top["title"]).is_empty() {
                line.push_str(&format!(" · {}", s(&top["title"])));
            }
            let snippet = s(&top["text"]);
            let snippet = if snippet.chars().count() > 160 {
                format!("{}…", snippet.chars().take(160).collect::<String>())
            } else {
                snippet.to_string()
            };
            ClaimRow { text: s(&claim["text"]).to_string(), status: verdict_status(verdict), line, snippet }
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub struct CitationRow {
    pub input: String,
    pub status: String,
    pub work: String,
    pub osint: String,
}

pub fn citation_rows(result: &Value) -> Vec<CitationRow> {
    checks(result)
        .into_iter()
        .map(|item| {
            let base = [&item["openalex"], &item["crossref"], &item["best_match"]]
                .into_iter()
                .find(|b| b.is_object())
                .cloned()
                .unwrap_or(Value::Null);
            let osint = &item["osint"];
            let mut extra = Vec::new();
            let institutions: Vec<&str> = list(&osint["institutions"]).iter().take(2).map(s).collect();
            if !institutions.is_empty() {
                extra.push(institutions.join("; "));
            }
            if osint["is_retracted"].as_bool() == Some(true) {
                extra.push("Retracted".into());
            }
            if !osint["cited_by"].is_null() && osint.get("cited_by").is_some() {
                extra.push(format!("Cited by {}", osint["cited_by"]));
            }
            let title = s(&base["title"]);
            let mut work = if title.is_empty() { "No title".to_string() } else { title.to_string() };
            if !base["year"].is_null() && base.get("year").is_some() {
                work.push_str(&format!(" · {}", base["year"]));
            }
            CitationRow {
                input: s(&item["input"]).to_string(),
                status: s(&item["status"]).to_string(),
                work,
                osint: if extra.is_empty() { "None".into() } else { extra.join(" · ") },
            }
        })
        .collect()
}

fn status_color(t: &Theme, status: &str) -> rune::Color {
    match status {
        "verified" | "reachable" => t.publish,
        "not_found" => t.danger,
        _ => t.highlight_ink,
    }
}

fn note(t: &Theme, key: &str, words: String) -> El {
    text(words).key(key.to_string()).font(ui::SMALL).color(t.text3).wrap()
}

fn heading(t: &Theme, words: &str) -> El {
    text(words.to_string()).font(ui::LABEL).color(t.text1).pt(8.0)
}

fn tile(t: &Theme, key: &str, label: &str, value: String, bad: bool) -> El {
    col()
        .key(key.to_string())
        .grow(1.0)
        .gap(2.0)
        .padding(8.0)
        .radius(4.0)
        .border(1.0, t.border)
        .child(text(label.to_string()).font(ui::SMALL).color(t.text3))
        .child(text(value).font(ui::LABEL).color(if bad { t.danger } else { t.text1 }))
}

pub fn view(t: &Theme, check: &Check) -> El {
    let mut body = col().key("verify-body").w_full().gap(8.0);
    match &check.verify {
        Load::Pending => {
            return body.child(
                col()
                    .key("verify-loading")
                    .role("status")
                    .gap(4.0)
                    .child(text("Checking sources…").font(ui::LABEL).color(t.text1))
                    .child(note(
                        t,
                        "verify-loading-note",
                        "Searching Crossref, OpenAlex, ORCID, Wikidata and Wikipedia. This can take a minute.".into(),
                    )),
            );
        }
        Load::Failed(reason) => {
            return body.child(
                col()
                    .key("verify-error")
                    .role("alert")
                    .gap(4.0)
                    .child(text("Could not verify this draft.").font(ui::LABEL).color(t.danger))
                    .child(text(reason.clone()).font(ui::SMALL).color(t.text2).wrap()),
            );
        }
        Load::Ready(_) => {}
    }
    let Load::Ready(result) = &check.verify else { return body };
    let sum = summarize(result);
    let resolved = if sum.probable > 0 {
        format!("{} + {} by title", sum.verified, sum.probable)
    } else {
        sum.verified.to_string()
    };
    body = body.child(
        row()
            .key("verify-summary")
            .w_full()
            .gap(8.0)
            .child(tile(t, "verify-resolved", "DOIs resolved", resolved, false))
            .child(tile(t, "verify-fake", "Not found", sum.fake.to_string(), sum.fake > 0))
            .child(tile(
                t,
                "verify-flagged",
                "Passages flagged",
                format!("{} / {}", sum.flagged, sum.checked),
                sum.flagged > 0.0,
            ))
            .child(tile(t, "verify-links", "Links reachable", format!("{} / {}", sum.reachable, sum.links), false)),
    );
    if !sum.dangling.is_empty() {
        let n = sum.dangling.len();
        body = body.child(note(
            t,
            "verify-dangling",
            format!(
                "{}: {}.",
                if n == 1 {
                    "1 inline citation refers to a number missing from the reference list".to_string()
                } else {
                    format!("{n} inline citations refer to numbers missing from the reference list")
                },
                sum.dangling.join(", ")
            ),
        ));
    }

    body = body.child(heading(t, "Claims"));
    body = match &check.audit {
        Load::Pending => {
            body.child(note(t, "verify-audit-pending", "Checking claims against the stored sources…".into()))
        }
        Load::Failed(_) => {
            body.child(note(t, "verify-audit-error", "Could not check the claims in this draft.".into()))
        }
        Load::Ready(audit) if num(&audit["summary"]["claims"]) == 0.0 => {
            body.child(note(t, "verify-no-claims", "No claims could be checked.".into()))
        }
        Load::Ready(audit) => {
            for (i, claim) in claim_rows(audit).into_iter().enumerate() {
                let mut c = col()
                    .key(format!("verify-claim-{i}"))
                    .gap(2.0)
                    .child(text(claim.text).font(ui::BODY).color(t.text1).wrap())
                    .child(text(claim.line).font(ui::SMALL).color(status_color(t, claim.status)).wrap());
                if !claim.snippet.is_empty() {
                    c = c.child(text(claim.snippet).font(ui::SMALL).color(t.text3).wrap());
                }
                body = body.child(c);
            }
            let total = list(&audit["claims"]).len();
            if total > MAX_CLAIMS {
                body = body.child(note(
                    t,
                    "verify-claims-more",
                    format!("Showing the first {MAX_CLAIMS} of {total} claims."),
                ));
            }
            body
        }
    };

    body = body.child(heading(t, "Citations"));
    let rows = citation_rows(result);
    if rows.is_empty() {
        body = body.child(note(t, "verify-no-citations", "No DOIs or references found in this draft.".into()));
    }
    for (i, c) in rows.into_iter().enumerate() {
        body = body.child(
            row()
                .key(format!("verify-citation-{i}"))
                .role("row")
                .w_full()
                .gap(8.0)
                .py(4.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
                .child(col().grow(0.3).min_w(0.0).child(text(c.input).font(ui::SMALL).color(t.text2).truncate()))
                .child(text(c.status.replace('_', " ")).font(ui::SMALL).color(status_color(t, &c.status)))
                .child(col().grow(0.4).min_w(0.0).child(text(c.work).font(ui::SMALL).color(t.text1).wrap()))
                .child(col().grow(0.3).min_w(0.0).child(text(c.osint).font(ui::SMALL).color(t.text3).wrap())),
        );
    }

    let links = list(&result["url_checks"]);
    if !links.is_empty() {
        body = body.child(heading(t, "Links"));
        for (i, link) in links.iter().enumerate() {
            let status = s(&link["status"]);
            let label = if s(&link["title"]).is_empty() { s(&link["url"]) } else { s(&link["title"]) };
            body = body.child(
                row()
                    .key(format!("verify-link-{i}"))
                    .gap(8.0)
                    .child(text(status.to_string()).font(ui::SMALL).color(status_color(t, status)))
                    .child(
                        text(format!("{label} · {}", s(&link["url"])))
                            .font(ui::SMALL)
                            .color(t.text2)
                            .truncate()
                            .selectable(true),
                    ),
            );
        }
    }

    body = body.child(heading(t, "Copied passages"));
    if sum.checked == 0.0 {
        body = body.child(note(t, "verify-no-passages", "No sentences were long enough to search.".into()));
    }
    for (i, m) in list(&result["plagiarism"]["matches"]).iter().enumerate().filter(|_| sum.checked > 0.0) {
        let flagged = m["flagged"].as_bool() == Some(true);
        let mut line = format!(
            "{} · {}% overlap with published work",
            if flagged { "Flagged" } else { "Clear" },
            (num(&m["best_similarity"]) * 100.0).round()
        );
        if !s(&m["best_title"]).is_empty() {
            line.push_str(&format!(" · {}", s(&m["best_title"])));
        }
        let mut c = col()
            .key(format!("verify-passage-{i}"))
            .gap(2.0)
            .child(text(format!("“{}”", s(&m["sentence"]))).font(ui::BODY).color(t.text1).wrap())
            .child(text(line).font(ui::SMALL).color(if flagged { t.danger } else { t.text3 }));
        for hit in list(&m["web"]).iter().take(2) {
            c = c.child(
                text(format!("{} · {}", s(&hit["title"]), s(&hit["url"])))
                    .font(ui::SMALL)
                    .color(t.text2)
                    .truncate()
                    .selectable(true),
            );
        }
        if m["web_phrase_found"].as_bool() == Some(true) {
            c = c.child(text("Exact phrase found on a web page.").font(ui::SMALL).color(t.danger));
        }
        body = body.child(c);
    }
    body.child(note(
        t,
        "verify-footnote",
        "A flag or a missing DOI is not proof of misconduct. A clear result means nothing matched in OpenAlex or Wikipedia, which cover different sources.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn result() -> Value {
        json!({
            "citations": [
                {"input": "10.1000/tides", "status": "verified", "openalex": {"title": "Tidal bands", "year": 2021}, "osint": {"institutions": ["Uni A", "Uni B", "Uni C"], "cited_by": 12}},
                {"input": "10.1000/ghost", "status": "not_found"}
            ],
            "reference_lines": [{"input": "Smith (2020) Shore notes", "status": "probable", "best_match": {"title": "Shore notes"}, "osint": {"is_retracted": true}}],
            "url_checks": [{"url": "https://example.org/a", "status": "reachable"}, {"url": "https://example.org/b", "status": "unreachable"}],
            "plagiarism": {"flagged_sentences": 1, "checked_sentences": 4, "matches": []},
            "dangling_citations": ["[7]"]
        })
    }

    #[test]
    fn the_summary_counts_as_the_web_dialog_does() {
        assert_eq!(
            summarize(&result()),
            Summary {
                verified: 1,
                probable: 1,
                fake: 1,
                flagged: 1.0,
                checked: 4.0,
                reachable: 1,
                links: 2,
                dangling: vec!["[7]".into()]
            }
        );
        assert_eq!(summarize(&json!({})), Summary::default());
    }

    #[test]
    fn citation_rows_name_the_work_and_what_is_known_about_it() {
        let rows = citation_rows(&result());
        assert_eq!(
            rows[0],
            CitationRow {
                input: "10.1000/tides".into(),
                status: "verified".into(),
                work: "Tidal bands · 2021".into(),
                osint: "Uni A; Uni B · Cited by 12".into()
            }
        );
        assert_eq!(rows[1].work, "No title");
        assert_eq!(rows[1].osint, "None");
        assert_eq!(rows[2].osint, "Retracted");
    }

    #[test]
    fn claims_read_their_verdict_sources_and_best_support() {
        let long = "x".repeat(170);
        let audit = json!({"summary": {"claims": 2}, "claims": [
            {"text": "Bands follow the water.", "verdict": "single_source", "source_count": 1, "support": [{"title": "Survey", "text": long}]},
            {"text": "Terns nest at night.", "verdict": "", "source_count": 0}
        ]});
        let rows = claim_rows(&audit);
        assert_eq!(rows[0].line, "single source · 1 source · Survey");
        assert_eq!(rows[0].status, "probable");
        assert_eq!(rows[0].snippet.chars().count(), 161);
        assert_eq!(rows[1].line, "unsupported · 0 sources");
        assert_eq!(rows[1].status, "not_found");
        assert_eq!(verdict_status("consensus"), "verified");
        assert_eq!(verdict_status("novel"), "probable");
    }
}
