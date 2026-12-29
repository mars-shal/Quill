//! Parity with `utilis/knowledgeGraph.py` (networkx included): `tests/fixtures/knowledge_graph/`
//! holds what the real Python made of the inputs listed in `gen_cases.py`, with the MiniLM
//! vectors it embedded concepts and questions with. The extraction and answer calls go to a
//! mock OpenAI-compatible server that replays the Python's replies in order.

use serde_json::json;

use super::*;
use crate::concepts::tests::{assert_calls, mock_provider, replay, same, temp_pool, FixtureEmbed};

const VECTORS: &str = include_str!("../../tests/fixtures/knowledge_graph/vectors.json");

fn fixture(json: &str) -> Vec<Value> {
    serde_json::from_str::<Value>(json)
        .expect("a valid fixture")
        .as_array()
        .expect("a list")
        .clone()
}

fn list(value: &Value) -> Vec<Value> {
    value.as_array().expect("a list").clone()
}

fn strings(value: &Value) -> Vec<String> {
    list(value)
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn texts_are_chunked_as_the_python_does_before_it_stops_looping() {
    let cases = fixture(include_str!(
        "../../tests/fixtures/knowledge_graph/chunks.json"
    ));
    assert_eq!(cases.len(), 16);
    for case in cases {
        let got = chunk(case["text"].as_str().unwrap());
        assert_eq!(got, strings(&case["expect"]), "{}", case["name"]);
    }
}

#[test]
fn a_reply_that_is_not_the_extraction_shape_is_an_empty_extraction() {
    let ok = parse_extraction(
        r#"{"concepts": ["a", "b"], "relations": [{"source": "a", "target": "b"}]}"#,
    );
    assert_eq!(ok.concepts, ["a", "b"]);
    assert_eq!(ok.relations, [("a".into(), "b".into(), String::new())]);
    for reply in [
        "",
        "prose",
        "[1]",
        r#"{"concepts": [1, 2]}"#,
        r#"{"concepts": null}"#,
        r#"{"concepts": ["a"], "relations": ["x"]}"#,
        r#"{"concepts": ["a"], "relations": [{"source": 5}]}"#,
        r#"{"concepts": ["a"], "relations": {"source": "a"}}"#,
    ] {
        assert_eq!(parse_extraction(reply), Extraction::default(), "{reply:?}");
    }
}

/// A node's embedding is the fixture vector of its name, as a float32 widened to the double
/// that JSON carries; the summary then says only whether there is one.
fn check_embeddings(embed: &FixtureEmbed, summary: &mut Value) {
    for node in summary["nodes"].as_array_mut().unwrap() {
        let name = node["name"].as_str().unwrap().to_string();
        let got = node["embedding"].take();
        if got.is_null() {
            node["embedding"] = json!(false);
            continue;
        }
        let want: Vec<f64> = embed
            .get(&name)
            .unwrap_or_else(|| panic!("no vector for {name:?}"))
            .iter()
            .map(|x| f64::from(*x))
            .collect();
        let got: Vec<f64> = list(&got).iter().map(|x| x.as_f64().unwrap()).collect();
        assert_eq!(got, want, "embedding of {name:?}");
        node["embedding"] = json!(true);
    }
}

#[tokio::test]
async fn built_graphs_match_the_python() {
    let embed = FixtureEmbed::new(VECTORS);
    let cases = fixture(include_str!(
        "../../tests/fixtures/knowledge_graph/builds.json"
    ));
    assert_eq!(cases.len(), 8);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let (pool, _dir) = temp_pool().await;
        let (provider, requests) = replay(&case["calls"]);
        let mut graph = KnowledgeGraph::new(&provider, &embed);
        let mut summary = Value::Null;
        for corpus in case["corpora"].as_array().unwrap() {
            summary = graph
                .build(corpus.as_str().unwrap(), Some((&pool, "doc-1")))
                .await
                .unwrap();
        }
        assert_calls(name, &requests, &case["calls"]);
        check_embeddings(&embed, &mut summary);
        same(name, &summary, &case["expect"], &[]);
        same(
            name,
            &json!({"nodes": graph.nodes_count(), "edges": graph.edges_count()}),
            &case["sizes"],
            &[],
        );
        for top_k in [10, 3, 1] {
            let got: Vec<Value> = graph
                .central_nodes(top_k)
                .into_iter()
                .map(|(name, score)| json!([name, score]))
                .collect();
            same(name, &json!(got), &case["central"][top_k.to_string()], &[]);
        }
        same(
            &format!("{name}: communities"),
            &json!(graph.communities()),
            &case["communities"],
            &[],
        );
        assert_eq!(case["stored"], json!(["graph:doc-1"]), "{name}");

        for query in list(&case["queries"]) {
            let label = format!("{name}: {}", query["question"]);
            let (answerer, requests) = replay(&query["calls"]);
            let mut stored = KnowledgeGraph::new(&answerer, &embed);
            stored.load(&pool, "doc-1").await.unwrap();
            let mut got = stored
                .query(
                    query["question"].as_str().unwrap(),
                    query["top_k"].as_u64().unwrap() as usize,
                )
                .await
                .unwrap();
            got["edges"]
                .as_array_mut()
                .unwrap()
                .sort_by_key(|e| (e["source"].to_string(), e["target"].to_string()));
            same(&label, &got, &query["expect"], &[]);
            assert_calls(&label, &requests, &query["calls"]);
        }
    }
}

#[test]
fn loaded_graphs_have_the_pythons_degrees_centrality_and_communities() {
    let cases = fixture(include_str!(
        "../../tests/fixtures/knowledge_graph/graphs.json"
    ));
    assert_eq!(cases.len(), 88);
    let (provider, embed) = (
        mock_provider("http://unused.test"),
        FixtureEmbed::new(VECTORS),
    );
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let mut graph = KnowledgeGraph::new(&provider, &embed);
        graph.load_json(&case["summary"]).unwrap();
        same(
            name,
            &json!({"nodes": graph.nodes_count(), "edges": graph.edges_count()}),
            &case["sizes"],
            &[],
        );
        let degrees: serde_json::Map<String, Value> = graph
            .graph
            .names()
            .iter()
            .enumerate()
            .map(|(at, node)| (node.clone(), json!(graph.graph.degree(at))))
            .collect();
        same(name, &Value::Object(degrees), &case["degrees"], &[]);
        if !case["central"].is_null() {
            for top_k in [10, 3] {
                let got: Vec<Value> = graph
                    .central_nodes(top_k)
                    .into_iter()
                    .map(|(name, score)| json!([name, score]))
                    .collect();
                same(name, &json!(got), &case["central"][top_k.to_string()], &[]);
            }
        }
        same(
            &format!("{name}: communities"),
            &json!(graph.communities()),
            &case["communities"],
            &[],
        );
    }
}

/// Embeds every text as its length, and counts the calls.
struct Lengths(std::sync::atomic::AtomicUsize);

impl Embed for Lengths {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(texts.iter().map(|t| vec![t.len() as f32, 1.0]).collect())
    }
}

#[test]
fn a_blank_concept_gets_no_vector_and_shifts_no_other() {
    let provider = mock_provider("http://unused.test");
    let embed = Lengths(Default::default());
    let mut graph = KnowledgeGraph::new(&provider, &embed);
    let summary = json!({"nodes": [{"name": "ab"}, {"name": "  "}, {"name": "abcd"}], "edges": []});
    graph.load_json(&summary).unwrap();
    let out = graph.to_json().unwrap();
    assert_eq!(out["nodes"][0]["embedding"], json!([2.0, 1.0]));
    assert_eq!(out["nodes"][1]["embedding"], Value::Null);
    assert_eq!(out["nodes"][2]["embedding"], json!([4.0, 1.0]));
    // The vectors are kept: a second summary does not embed again.
    graph.to_json().unwrap();
    assert_eq!(embed.0.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_graph_without_edges_has_no_central_node_to_divide_by() {
    let provider = mock_provider("http://unused.test");
    let embed = FixtureEmbed::new(VECTORS);
    let mut graph = KnowledgeGraph::new(&provider, &embed);
    assert!(graph.central_nodes(10).is_empty());
    graph
        .load_json(&json!({"nodes": [{"name": "a"}, {"name": "b"}], "edges": []}))
        .unwrap();
    assert_eq!(
        graph.central_nodes(10),
        [("a".to_string(), 0.0), ("b".to_string(), 0.0)]
    );
    assert_eq!(graph.communities(), Vec::<Vec<String>>::new());
}

#[test]
fn a_stored_edge_needs_its_ends() {
    let provider = mock_provider("http://unused.test");
    let embed = FixtureEmbed::new(VECTORS);
    let mut graph = KnowledgeGraph::new(&provider, &embed);
    let error = graph
        .load_json(&json!({"nodes": [], "edges": [{"target": "b"}]}))
        .unwrap_err();
    assert!(error.to_string().contains("no source"), "{error}");
}

#[tokio::test]
async fn nothing_stored_leaves_the_graph_as_it_was() {
    let provider = mock_provider("http://unused.test");
    let embed = FixtureEmbed::new(VECTORS);
    let (pool, _dir) = temp_pool().await;
    let mut graph = KnowledgeGraph::new(&provider, &embed);
    graph
        .load_json(&json!({"nodes": [{"name": "kept"}], "edges": []}))
        .unwrap();
    graph.load(&pool, "missing").await.unwrap();
    assert_eq!(graph.nodes_count(), 1);
}

#[tokio::test]
async fn an_empty_graph_says_so_without_a_model_call() {
    let provider = mock_provider("http://unused.test");
    let embed = FixtureEmbed::new(VECTORS);
    let mut graph = KnowledgeGraph::new(&provider, &embed);
    let got = graph.query("anything", 3).await.unwrap();
    assert_eq!(
        got,
        json!({"answer": "No knowledge has been graphed yet.", "concepts": [], "edges": []})
    );
}
