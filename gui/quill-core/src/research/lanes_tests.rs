//! Research runs that Python has no counterpart for: providers and sites that
//! fail, the scholarly lane, the questionnaire, gap rounds, the store, and the
//! helpers the pipeline calls on a payload.

use serde_json::{json, Value};

use super::mock::*;
use super::parity_tests::{same, BagEmbed};
use super::*;
use crate::llm::tests::{provider, provider_server};

// ---------------------------------------------------------------------------
// Degrading instead of failing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dead_search_providers_degrade_to_a_run_with_no_pages() {
    // Nothing listens on port 1: every provider fails to connect.
    let (provider, _requests) = model(&[
        r#"{"entity": "Port Verdana", "ambiguous": false}"#,
        r#"{"strategies": [{"level": 1, "query": "Port Verdana cranes", "goal": "x"}]}"#,
        r#"{"status": "done", "summary": "Nothing found."}"#,
        r#"{"next_queries": ["Port Verdana quay"]}"#,
        r#"{"next_queries": []}"#,
    ]);
    let options = ResearchOptions {
        dork: Some(true),
        dork_queries: Some(2),
        min_pdf_sources: Some(2),
        search_base: Some("http://127.0.0.1:1".into()),
        ..ResearchOptions::default()
    };
    let embedder = BagEmbed;
    let payload = ResearchEngine::new(&provider, Some(&embedder), options)
        .run("the harbour cranes of Port Verdana", "", "")
        .await
        .expect("a dead provider is not a failed run");
    assert_eq!(payload["pages"], json!([]));
    assert_eq!(payload["corpus"], "");
    assert_eq!(payload["low_research"], true);
    assert_eq!(payload["rescue_rounds"], 2);
    assert_eq!(payload["evidence"]["pdf_sources"], 0);
    assert_eq!(payload["evidence"]["min_pdf_sources"], 2);
    // Scout's own summary only counts when it says done; this one did.
    assert_eq!(payload["summary"], "Nothing found.");
}

#[tokio::test]
async fn a_failing_provider_falls_through_to_the_next_one() {
    let mock = serve(|base, target| {
        if target.starts_with("/duckduckgo/") {
            Reply::status(500)
        } else if target.starts_with("/bing/") {
            Reply::bytes(
                "application/rss+xml",
                format!(
                    "<?xml version=\"1.0\"?><rss><channel><item><title>Port Verdana harbour cranes</title>\
                     <link>{base}/p/one</link><description>The harbour cranes of Port Verdana</description></item>\
                     </channel></rss>"
                )
                .into_bytes(),
            )
        } else if target.starts_with("/p/one") {
            Reply::html("<p>The harbour cranes of Port Verdana.</p>")
        } else if target.starts_with("/openalex") {
            Reply::json(&json!({"results": []}))
        } else {
            Reply::status(404)
        }
    });
    let (provider, _requests) = model(&[
        r#"{"entity": "Port Verdana", "ambiguous": false}"#,
        r#"{"strategies": [{"level": 1, "query": "Port Verdana cranes", "goal": "x"}]}"#,
        r#"{"status": "done", "summary": "ok"}"#,
    ]);
    let options = ResearchOptions {
        max_iterations: 1,
        dork: Some(false),
        min_pdf_sources: Some(0),
        search_base: Some(mock.base.clone()),
        ..ResearchOptions::default()
    };
    let embedder = BagEmbed;
    let mut engine = ResearchEngine::new(&provider, Some(&embedder), options);
    let payload = engine
        .run("the harbour cranes of Port Verdana", "", "")
        .await
        .expect("a run");
    assert_eq!(payload["pages"][0]["url"], format!("{}/p/one", mock.base));
    assert_eq!(
        engine.last_pages[0].text,
        "The harbour cranes of Port Verdana."
    );
}

#[tokio::test]
async fn fetching_fails_soft_and_reads_documents() {
    let report = report_pdf();
    let mock = serve(move |_, target| match target {
        "/ok.html" => Reply::html("<html><body><nav>skip</nav><p>Readable text.</p></body></html>"),
        "/report.pdf" => Reply::bytes("application/pdf", report.clone()),
        // A PDF at an address with no extension, and a page served at a .pdf address.
        "/download?id=7" => Reply::bytes("application/pdf", report.clone()),
        "/fake.pdf" => Reply::html("<p>Not really a PDF.</p>"),
        "/scan.pdf" => Reply::bytes("application/pdf", {
            let mut thin = report.clone();
            thin.truncate(0);
            thin.extend_from_slice(b"%PDF-1.4\n%%EOF\n");
            thin
        }),
        "/boom" => Reply::status(500),
        _ => Reply::status(404),
    });
    let fetcher = fetch::Fetcher::new();
    let get = |path: &str| {
        let url = format!("{}{path}", mock.base);
        let fetcher = &fetcher;
        async move { fetcher.fetch(&url, 8000).await }
    };

    let page = get("/ok.html").await;
    assert_eq!(
        (page.text.as_str(), page.is_pdf, page.content_type.as_str()),
        ("Readable text.", false, "text/html")
    );

    let pdf = get("/report.pdf").await;
    assert!(
        pdf.is_pdf && pdf.content_type == "application/pdf" && pdf.ocr_error.is_empty(),
        "{pdf:?}"
    );
    assert!(
        pdf.text.contains("Port Verdana") && pdf.text.chars().count() >= 200,
        "{}",
        pdf.text
    );
    let limited = fetcher
        .fetch(&format!("{}/report.pdf", mock.base), 50)
        .await;
    assert_eq!(limited.text.chars().count(), 50);

    let sniffed = get("/download?id=7").await;
    assert!(
        sniffed.is_pdf && sniffed.text.contains("Port Verdana"),
        "{sniffed:?}"
    );

    let fake = get("/fake.pdf").await;
    assert_eq!(
        (fake.text.as_str(), fake.is_pdf, fake.content_type.as_str()),
        ("Not really a PDF.", false, "text/html")
    );

    let scan = get("/scan.pdf").await;
    assert!(
        scan.is_pdf && scan.text.is_empty() && scan.ocr_error == "ocr_unavailable",
        "{scan:?}"
    );

    for path in ["/boom", "/missing"] {
        let failed = get(path).await;
        assert_eq!((failed.text.as_str(), failed.is_pdf), ("", false), "{path}");
    }
    // A blocked host is refused before any request is made.
    let blocked = fetcher.fetch("https://www.pornhub.com/page", 8000).await;
    assert_eq!(blocked, fetch::Fetched::default());
    let unusable = fetcher.fetch("ftp://example.org/file", 8000).await;
    assert_eq!(unusable, fetch::Fetched::default());
    // And a refused connection is an empty page, not an error.
    assert_eq!(fetcher.fetch("http://127.0.0.1:1/x", 8000).await.text, "");
}

// ---------------------------------------------------------------------------
// Lanes and rounds
// ---------------------------------------------------------------------------

fn paper(base: &str, n: u32, doi: &str, year: i64) -> Value {
    json!({
        "doi": format!("https://doi.org/{doi}"),
        "title": format!("Crane study {n}"),
        "publication_year": year,
        "primary_location": {"landing_page_url": "", "pdf_url": format!("{base}/docs/{n}.pdf"),
                              "source": {"display_name": format!("Journal {n}")}},
        "best_oa_location": {"pdf_url": format!("{base}/docs/{n}.pdf")},
    })
}

#[tokio::test]
async fn the_scholarly_lane_meets_the_pdf_floor_when_the_web_gives_none() {
    let report = report_pdf();
    let mock = serve(move |base, target| {
        if target.starts_with("/duckduckgo/") {
            // Eight hits fill the search, so no other provider is asked for the plan queries.
            let hits: Vec<Value> = (1..=8)
                .map(|n| json!({"title": format!("Port Verdana page {n}"), "path": format!("/p/{n}"), "snippet": "Port Verdana cranes"}))
                .collect();
            Reply::html(&ddg_html(base, &hits))
        } else if target.starts_with("/openalex") {
            Reply::json(
                &json!({"results": [paper(base, 1, "10.1/a", 2020), paper(base, 2, "10.1/B", 2021)]}),
            )
        } else if target.starts_with("/docs/") {
            Reply::bytes("application/pdf", report.clone())
        } else if target.starts_with("/p/") {
            Reply::html("<p>Port Verdana cranes in brief.</p>")
        } else {
            Reply::status(404)
        }
    });
    let (provider, _requests) = model(&[
        r#"{"entity": "Port Verdana", "ambiguous": false}"#,
        r#"{"strategies": [{"level": 1, "query": "Port Verdana cranes", "goal": "x"}]}"#,
        r#"{"status": "done", "summary": "ok"}"#,
    ]);
    let options = ResearchOptions {
        max_iterations: 1,
        pages_per_query: 1,
        dork: Some(false),
        min_pdf_sources: Some(2),
        search_base: Some(mock.base.clone()),
        ..ResearchOptions::default()
    };
    let embedder = BagEmbed;
    let mut engine = ResearchEngine::new(&provider, Some(&embedder), options);
    let payload = engine
        .run("the harbour cranes of Port Verdana", "", "")
        .await
        .expect("a run");
    assert_eq!(
        payload["evidence"]["pdf_sources"], 2,
        "{}",
        payload["evidence"]
    );
    let papers: Vec<&Page> = engine
        .last_pages
        .iter()
        .filter(|p| p.scholarly.is_some())
        .collect();
    assert_eq!(papers.len(), 2);
    assert_eq!(papers[0].scholarly.as_ref().unwrap().doi, "10.1/a");
    assert_eq!(papers[1].scholarly.as_ref().unwrap().year, Some(2021));
    // The DOI, year and venue reach the source rows the claim audit reads.
    let sources = payload["sources"].as_array().unwrap();
    let source = sources
        .iter()
        .find(|s| s["doi"] == "10.1/B")
        .expect("the second paper is a source");
    assert_eq!(
        (
            source["venue"].as_str(),
            source["year"].as_i64(),
            source["is_pdf"].as_bool()
        ),
        (Some("Journal 2"), Some(2021), Some(true))
    );
    assert_eq!(source["id"], source_id("", "10.1/B").unwrap());
}

#[tokio::test]
async fn questions_reach_the_answerer_and_its_answers_refine_the_research() {
    let mock = serve(|base, target| {
        if target.starts_with("/duckduckgo/") {
            let hits = [
                json!({"title": "Cape Marlow lighthouse", "path": "/p/1", "snippet": "Cape Marlow lighthouse"}),
            ];
            Reply::html(&ddg_html(base, &hits))
        } else if target.starts_with("/p/") {
            Reply::html("<p>The Cape Marlow lighthouse stands on the cape.</p>")
        } else if target.starts_with("/openalex") {
            Reply::json(&json!({"results": []}))
        } else {
            Reply::status(404)
        }
    });
    let (provider, requests) = model(&[
        r#"{"entity": "Cape Marlow", "ambiguous": false}"#,
        r#"{"strategies": [{"level": 1, "query": "Cape Marlow lighthouse", "goal": "x"}]}"#,
        r#"{"status": "needs_user_input", "questionnaire": ["Which lighthouse do you mean, the old one or the new one?", "idk?"]}"#,
        r#"{"next_queries": ["Cape Marlow old lighthouse"]}"#,
        r#"{"status": "done", "summary": "ok"}"#,
        r#"{"next_queries": []}"#,
        r#"{"next_queries": []}"#,
    ]);
    let options = ResearchOptions {
        max_iterations: 2,
        pages_per_query: 2,
        dork: Some(false),
        min_pdf_sources: Some(0),
        search_base: Some(mock.base.clone()),
        ..ResearchOptions::default()
    };
    let mut asked: Vec<String> = Vec::new();
    let mut answerer = |questions: &[String]| {
        asked.extend(questions.iter().cloned());
        questions
            .iter()
            .map(|_| Some("the old one".to_string()))
            .collect()
    };
    let embedder = BagEmbed;
    let payload = ResearchEngine::new(&provider, Some(&embedder), options)
        .with_answerer(&mut answerer)
        .run("the lighthouse of Cape Marlow", "", "")
        .await
        .expect("a run");
    assert_eq!(
        asked,
        ["Which lighthouse do you mean, the old one or the new one?"]
    );
    let prompts: Vec<String> = requests
        .try_iter()
        .map(|body| {
            body["messages"][1]["content"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert!(
        prompts[3].contains("USER CLARIFICATIONS:\n- Which lighthouse do you mean, the old one or the new one?: the old one"),
        "{}",
        prompts[3]
    );
    assert_eq!(payload["status"], "done");
    assert_eq!(payload["iterations"], 2);
    assert!(events(&mock).contains(&json!(["search", "Cape Marlow old lighthouse"])));
}

#[tokio::test]
async fn a_gap_round_is_budgeted_anchored_and_never_refetches() {
    let mock = serve(|base, target| {
        if target.starts_with("/duckduckgo/") {
            let hits: Vec<Value> = (1..=6)
                .map(|n| json!({"title": format!("Port Verdana source {n}"), "path": format!("/p/{n}"), "snippet": "Port Verdana"}))
                .collect();
            Reply::html(&ddg_html(base, &hits))
        } else if target.starts_with("/p/") {
            Reply::html("<p>Port Verdana crane maintenance records.</p>")
        } else {
            Reply::status(404)
        }
    });
    let (provider, _requests) = model(&[]);
    let options = ResearchOptions {
        pages_per_query: 4,
        max_pages_total: 30,
        search_base: Some(mock.base.clone()),
        ..ResearchOptions::default()
    };
    let embedder = BagEmbed;
    let mut engine = ResearchEngine::new(&provider, Some(&embedder), options);
    engine.last_entity = "Port Verdana".into();
    engine.last_concept = "the harbour cranes of Port Verdana".into();
    let terms: Vec<String> = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta"]
        .map(String::from)
        .to_vec();
    let known = vec![format!("{}/p/1", mock.base), format!("{}/p/2", mock.base)];
    let round = engine
        .targeted_research(&terms, "Port Verdana", Some(2), Some(3), &known)
        .await;
    assert_eq!(round.skipped, "");
    assert_eq!(
        round.queries,
        [
            "alpha beta gamma Port Verdana",
            "delta epsilon zeta Port Verdana"
        ]
    );
    assert_eq!(
        round.terms,
        ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]
    );
    assert_eq!((round.query_budget, round.page_budget), (2, 3));
    assert!(round.pages.len() <= 3, "{}", round.pages.len());
    assert!(
        round.pages.iter().all(|p| !known.contains(&p.url)),
        "an already known page was fetched again"
    );
    // The engine's own ceilings come back.
    assert_eq!((engine.pages_per_query, engine.max_pages_total), (4, 30));
    // Terms that never reach a query are why nothing was searched.
    let none = engine
        .targeted_research(&[], "Port Verdana", None, None, &[])
        .await;
    assert_eq!(none.skipped, "no terms reached a query");
    // The ceilings are the caller's to lower, never to raise.
    let raised = engine
        .targeted_research(&terms, "x", Some(99), Some(99), &[])
        .await;
    assert_eq!(
        (raised.query_budget, raised.page_budget),
        (
            coverage::gap_research_queries_budget(),
            coverage::gap_research_pages_budget()
        )
    );
}

#[tokio::test]
async fn payloads_and_resolved_entities_are_kept_per_document() {
    let mock = serve(|base, target| {
        if target.starts_with("/duckduckgo/") {
            let hits = [
                json!({"title": "Port Verdana harbour cranes", "path": "/p/1", "snippet": "The harbour cranes of Port Verdana"}),
                json!({"title": "Port Verdana harbour history", "path": "/p/2", "snippet": "Port Verdana history"}),
            ];
            Reply::html(&ddg_html(base, &hits))
        } else if target.starts_with("/p/") {
            Reply::html("<p>The harbour cranes of Port Verdana.</p>")
        } else {
            Reply::json(&json!({"results": []}))
        }
    });
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = crate::db::init_pool_at(&dir.path().join("quill.db"))
        .await
        .expect("pool");
    crate::workspace::ensure_schema(&pool)
        .await
        .expect("schema");
    let options = || ResearchOptions {
        max_iterations: 1,
        dork: Some(false),
        min_pdf_sources: Some(0),
        search_base: Some(mock.base.clone()),
        ..ResearchOptions::default()
    };
    let concept = "the harbour cranes of Port Verdana";
    let embedder = BagEmbed;

    let (provider, first) = model(&[
        r#"{"entity": "Port Verdana", "ambiguous": false}"#,
        r#"{"strategies": [{"level": 1, "query": "Port Verdana cranes", "goal": "x"}]}"#,
        r#"{"status": "done", "summary": "ok"}"#,
    ]);
    let payload = ResearchEngine::new(&provider, Some(&embedder), options())
        .with_store(&pool)
        .run(concept, "doc-1", concept)
        .await
        .expect("a run");
    assert_eq!(first.try_iter().count(), 3);
    let saved = crate::workspace::load_research(&pool, "doc-1")
        .await
        .unwrap()
        .expect("a saved payload");
    same("saved payload", &saved, &payload);
    assert_eq!(
        crate::workspace::load_research(&pool, "doc-2")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        crate::workspace::load_written(&pool, "doc-1")
            .await
            .unwrap(),
        None
    );

    // The second run for the same concept skips the entity resolver: its first
    // request is the planner's.
    let (provider, second) = model(&[
        r#"{"strategies": [{"level": 1, "query": "Port Verdana cranes", "goal": "x"}]}"#,
        r#"{"status": "done", "summary": "ok"}"#,
    ]);
    ResearchEngine::new(&provider, Some(&embedder), options())
        .with_store(&pool)
        .run(concept, "doc-1", concept)
        .await
        .expect("a second run");
    let sent: Vec<Value> = second.try_iter().collect();
    assert_eq!(sent.len(), 2);
    assert!(sent[0]["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("research planner"));
    assert!(sent[0]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("The subject is: Port Verdana"));

    crate::workspace::save_written(&pool, "doc-1", &json!({"markdown": "# Done"}))
        .await
        .unwrap();
    assert_eq!(
        crate::workspace::load_written(&pool, "doc-1")
            .await
            .unwrap(),
        Some(json!({"markdown": "# Done"}))
    );
    assert!(crate::workspace::save_research(&pool, "  ", &json!({}))
        .await
        .is_err());
}

#[tokio::test]
async fn a_provider_failure_in_the_planner_fails_the_run() {
    let refusal = (401, r#"{"error": {"message": "bad key"}}"#.to_string());
    let (base, _seen) = provider_server(vec![refusal; 6]);
    let provider = provider(&base, "openai_chat");
    let options = ResearchOptions {
        search_base: Some("http://127.0.0.1:1".into()),
        dork: Some(false),
        min_pdf_sources: Some(0),
        ..ResearchOptions::default()
    };
    let err = ResearchEngine::new(&provider, None, options)
        .run("anything at all", "", "")
        .await
        .expect_err("the planner needs the model");
    assert!(!err.to_string().is_empty());
}

#[tokio::test]
async fn without_an_embedder_relevance_is_unmeasured_but_the_run_completes() {
    let mock = serve(|base, target| {
        if target.starts_with("/duckduckgo/") {
            Reply::html(&ddg_html(
                base,
                &[json!({"title": "Any page", "path": "/p/1", "snippet": "anything"})],
            ))
        } else if target.starts_with("/p/") {
            Reply::html("<p>Some text.</p>")
        } else {
            Reply::status(404)
        }
    });
    let (provider, _requests) = model(&[
        r#"{"entity": "x", "ambiguous": false}"#,
        r#"{"strategies": [{"level": 1, "query": "anything", "goal": "x"}]}"#,
        r#"{"status": "done", "summary": "Fine."}"#,
        r#"{"next_queries": []}"#,
        r#"{"next_queries": []}"#,
    ]);
    let options = ResearchOptions {
        max_iterations: 1,
        dork: Some(false),
        min_pdf_sources: Some(0),
        search_base: Some(mock.base.clone()),
        ..ResearchOptions::default()
    };
    let payload = ResearchEngine::new(&provider, None, options)
        .run("anything", "", "")
        .await
        .expect("a run");
    assert_eq!(
        payload["status"], "done",
        "an unmeasured coverage must not overrule Scout"
    );
    assert_eq!(
        (
            payload["quality"].as_f64(),
            payload["relevant_pages"].as_i64()
        ),
        (Some(0.0), Some(0))
    );
    assert_eq!(payload["pages"][0]["chars"], 10);
}

#[tokio::test]
async fn section_needs_become_anchored_queries() {
    let (provider, requests) = model(&[r#"```json
        {"needs": [{"section": "The bid", "must_establish": ["the 1962 bid", " ", "the planning decision"]},
                   {"section": "Empty", "must_establish": []}, "junk", {"section": "Dup", "must_establish": ["the 1962 bid"]}]}
        ```"#]);
    let sections = [
        json!({"title": "The bid", "claim": "Establish the bid."}),
        json!({"title": "Empty"}),
    ];
    let needs = section_research_needs(&provider, &sections, "Rome 1962")
        .await
        .expect("needs");
    assert_eq!(
        needs["queries"],
        json!(["the 1962 bid Rome 1962", "the planning decision Rome 1962"])
    );
    assert_eq!(
        needs["needs"][0],
        json!({"section": "The bid", "must_establish": ["the 1962 bid", "the planning decision"]})
    );
    assert_eq!(needs["needs"].as_array().unwrap().len(), 2);
    let prompt = requests.recv().unwrap()["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        prompt.starts_with("SUBJECT: Rome 1962\n\nThese sections of a thesis could not be written"),
        "{prompt}"
    );
    assert!(prompt.contains("1. TITLE: The bid\n   THIS SECTION MUST ESTABLISH: Establish the bid.\n2. TITLE: Empty\n   THIS SECTION MUST ESTABLISH: (none recorded)\n"), "{prompt}");
    assert!(prompt.ends_with(
        r#"{"needs": [{"section": "<title>", "must_establish": ["<fact>", "<fact>"]}]}"#
    ));
    let none = section_research_needs(&provider, &[], "x").await.unwrap();
    assert_eq!(none, json!({"queries": [], "needs": []}));
}

#[test]
fn the_pipeline_helpers_read_the_payload_the_way_the_python_does() {
    let assessment = Assessment {
        quality: 0.5,
        relevant_pages: 3,
        scored: 4,
        ..Assessment::default()
    };
    let page = |title: &str, url: &str, scholarly: Option<Scholarly>, text: &str| Page {
        title: title.into(),
        url: url.into(),
        text: text.into(),
        is_pdf: scholarly.is_some(),
        scholarly,
        ..Page::default()
    };
    let pages = [
        page("A", "https://a.example/x", None, "alpha"),
        page(
            "B paper",
            "https://b.example/p.pdf",
            Some(Scholarly {
                doi: "10.1/b".into(),
                year: Some(2020),
                venue: "J".into(),
            }),
            &"b".repeat(300),
        ),
    ];
    let before = json!({"concept": "c", "low_research": true, "quality": 0.1, "keep": 1});
    let merged = merge_gap_research(&before, &pages, "the corpus", &assessment, 0.35, 6);
    assert_eq!(merged["keep"], 1);
    assert_eq!(merged["low_research"], false);
    assert_eq!(merged["pages"][1]["doi"], "10.1/b");
    assert_eq!(
        merged["pages"][0],
        json!({"level": 0, "query": "", "title": "A", "url": "https://a.example/x", "snippet": "", "chars": 5,
                                          "doi": "", "year": null, "venue": "", "is_pdf": false, "ocr": false})
    );
    assert_eq!(
        merged["evidence"],
        json!({"pdf_sources": 1, "pdf_pages": 1, "source_count": 2, "passage_count": 2, "min_pdf_sources": 6})
    );
    assert_eq!(
        evidence_of(&merged),
        json!({
            "corpus_chars": 10, "relevant_pages": 3, "quality": 0.5, "page_titles": ["A", "B paper"],
            "pdf_sources": 1, "source_count": 2, "passage_count": 2,
        })
    );
    assert_eq!(research_note(&merged), "");
    let thin = research_note(&json!({"low_research": true, "quality": 0.12}));
    assert!(
        thin.starts_with(
            "RESEARCH WARNING: the gathered sources were off-topic or too thin (quality 0.12)."
        ),
        "{thin}"
    );
    assert_eq!(corpus_from_pages(&pages[..1]), "[A] \nalpha");
    assert_eq!(ResearchOptions::for_variant("FAST").max_pages_total, 8);
    assert_eq!(ResearchOptions::for_variant("deep").max_iterations, 4);
    assert_eq!(ResearchOptions::for_variant("").max_pages_total, 32);
}
