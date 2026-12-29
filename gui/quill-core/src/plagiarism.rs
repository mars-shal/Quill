//! Plagiarism and mechanical review of a written document: `components/PlagiarismEngine.py`.
//!
//! | here                          | Python                                  |
//! |-------------------------------|-----------------------------------------|
//! | [`Plagiarism::run`]           | `PlagiarismEngine.run`                  |
//! | [`Plagiarism::check`]         | `PlagiarismEngine.check`                |
//! | [`Plagiarism::correct`]       | `PlagiarismEngine.correct`/`_rewrite`   |
//! | [`Plagiarism::document_check`]| `PlagiarismEngine.document_check`       |
//!
//! Two checks per passage against the source material: the normalised 8-gram Jaccard overlap
//! (copied phrasing) and the embedding similarity to a 400-word window of a source (reworded
//! copies). A 0-100 originality score follows; when anything is flagged the Oracle persona
//! writes the verdict, and when the score is under 60 the flagged passages are paraphrased
//! through the writing persona and re-scored. The record also carries `document_check`, the
//! mechanical review of the assembled draft (repeated headings, near-duplicate paragraphs,
//! doubled words, meta-commentary, mixed numbering, per-section coherence) and the natural-voice
//! report of `utilis/style.py`'s `analyse`.
//!
//! Everything comes back as a `serde_json::Value`, the dict the write payload keeps under
//! `plagiarism`. Unlike the Python, nothing is stored: `run` wrote its report to
//! `written:{unique_id}` of the sidecar's own store, where `_write` overwrote it with the full
//! payload a moment later, and a chat turn deleted it with the rest of its scratch.
//!
//! Where it differs from the Python:
//! * Each model call is preceded by a checkpoint on the run's [`Control`], so a paused turn
//!   holds before the call and a stopped one ends; a failed call fails the review (the
//!   writer's hold-and-resume applies to the writer's own calls).
//! * `analyse` raises a `TypeError` in the Python (`len(long)` on an int) when most sentences
//!   run past 35 words, which would fail the whole turn. The port applies the penalty and the
//!   finding that branch was written for and carries on, as `style::profile` does.

use std::collections::{BTreeSet, HashSet};
use std::time::Instant;

use regex::Regex;
use serde_json::{json, Value};

use crate::chat::ResolvedProvider;
use crate::embed::{embed_one, embed_texts, similarity, Embed};
use crate::error::AppError;
use crate::llm::{complete, Call};
use crate::prose::coherence::score_text;
use crate::research::text::{head, is_py_space, is_word, re, round3};
use crate::verify::py_strip;
use crate::writing::{filler_hits, meta_hits, Control, WritingError, WritingResult, RULES_TEXT};

/// `_NGRAM`: the length of the word runs compared.
const NGRAM: usize = 8;
/// `_FLAG_DIRECT`: 8-gram overlap at or above this flags a passage.
const FLAG_DIRECT: f64 = 0.35;
/// `_FLAG_SEMANTIC`: embedding similarity at or above this flags a passage.
const FLAG_SEMANTIC: f64 = 0.85;
/// `_SEM_FLOOR`: the semantic risk starts only above this similarity.
const SEM_FLOOR: f64 = 0.80;
/// `_HIGH_PLAGIARISM`: an originality score below this is corrected.
const HIGH_PLAGIARISM: i64 = 60;
/// `_SOURCE_WINDOW`: words per source window.
const SOURCE_WINDOW: usize = 400;
/// `_DUP_PARAGRAPH`: paragraph-to-paragraph similarity that makes a near duplicate.
const DUP_PARAGRAPH: f64 = 0.85;

/// The stage label of the whole review (`_STAGE_LABELS`: `PlagiarismEngine.check`).
pub const STAGE: &str = "Checking for plagiarism";

/// Where review events go: `stage` once the check has run.
pub type Progress<'p> = &'p mut (dyn FnMut(&str, Value) + Send);

/// One review over a provider, an embedder and the run's control.
pub struct Plagiarism<'a> {
    provider: &'a ResolvedProvider,
    embedder: &'a dyn Embed,
    control: &'a Control,
}

fn embed_failure(message: String) -> WritingError {
    WritingError::Failed(AppError::Other(message))
}

/// Python's `round(x)`: half to even.
fn round_half_even(x: f64) -> i64 {
    if (x - x.trunc()).abs() == 0.5 {
        (2.0 * (x / 2.0).round()) as i64
    } else {
        x.round() as i64
    }
}

fn tokens(text: &str) -> Vec<String> {
    re!(r"[a-z0-9]+")
        .find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

fn ngram_set(tokens: &[String]) -> HashSet<&[String]> {
    if tokens.len() < NGRAM {
        return HashSet::new();
    }
    tokens.windows(NGRAM).collect()
}

fn jaccard(a: &HashSet<&[String]>, b: &HashSet<&[String]>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

/// `_split`: the blank-line separated passages.
fn split_passages(text: &str) -> Vec<String> {
    let parts: Vec<String> = re!(r"\n\s*\n")
        .split(text)
        .map(|p| py_strip(p).to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if !parts.is_empty() {
        return parts;
    }
    let whole = py_strip(text);
    if whole.is_empty() {
        Vec::new()
    } else {
        vec![whole.to_string()]
    }
}

/// `_windows`: 400-word windows of a source, 80 words apart (400 for a long source), at most 120.
fn windows(text: &str) -> Vec<String> {
    let words: Vec<&str> = text.split(is_py_space).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let step = SOURCE_WINDOW / 5;
    let stride = if words.len() / step <= 120 {
        step
    } else {
        SOURCE_WINDOW
    };
    (0..words.len())
        .step_by(stride)
        .take(120)
        .map(|i| words[i..(i + SOURCE_WINDOW).min(words.len())].join(" "))
        .filter(|w| !w.is_empty())
        .collect()
}

/// `_sem_risk`: semantic risk ramps from 0 to 1 only once similarity passes the floor.
fn semantic_risk(similarity: f64) -> f64 {
    if similarity <= SEM_FLOOR {
        0.0
    } else {
        (similarity - SEM_FLOOR) / (1.0 - SEM_FLOOR)
    }
}

/// `_judgment_prompt`.
fn judgment_prompt(score: i64, flagged: &[Value]) -> String {
    let lines: Vec<String> = flagged
        .iter()
        .take(8)
        .map(|f| {
            format!(
                "- direct={} semantic={} :: {}",
                crate::prose::py_float(f["direct"].as_f64().unwrap_or(0.0)),
                crate::prose::py_float(f["semantic"].as_f64().unwrap_or(0.0)),
                head(f["passage"].as_str().unwrap_or(""), 160)
            )
        })
        .collect();
    format!(
        "TASK: You are reviewing a generated document for plagiarism and originality. This is an informational review only.\nOriginality score: {score}/100 (100 = fully original).\nFlagged passages (direct = verbatim n-gram overlap, semantic = embedding similarity to a source):\n{}\n\nINSTRUCTIONS:\n1. Judge ONLY this document. Do not ask the reader anything, do not suggest talking to the user, and do not discuss unrelated next steps.\n2. State which flagged passages are genuine reuse of a source versus incidental phrase overlap.\n3. Give one concrete corrective action if score < 85, else say the draft is original enough.\n4. Always set decision to 'done'. Set 'ask_user' or 'continue_research' only if work is genuinely blocked.\nAnswer in 2-4 sentences.",
        lines.join("\n")
    )
}

impl<'a> Plagiarism<'a> {
    pub fn new(
        provider: &'a ResolvedProvider,
        embedder: &'a dyn Embed,
        control: &'a Control,
    ) -> Self {
        Self {
            provider,
            embedder,
            control,
        }
    }

    /// `PlagiarismEngine.run`: check, score, judge; correct the flagged passages when the
    /// score is high; then the mechanical review of the (corrected) draft.
    ///
    /// A `stage` event ("Checking for plagiarism") goes to `progress` once the check is done.
    pub async fn run(
        &self,
        document: &str,
        sources: &[String],
        progress: Progress<'_>,
    ) -> WritingResult<Value> {
        let started = Instant::now();
        let mut report = self.check(document, sources, true).await?;
        progress(
            "stage",
            json!({
                "step": STAGE,
                "source": "PlagiarismEngine.check",
                "took": (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
            }),
        );
        if report["score"].as_i64().unwrap_or(100) < HIGH_PLAGIARISM {
            let corrected = self.correct(document, &report).await?;
            let rescored = self.check(&corrected, sources, false).await?;
            report["original_score"] = report["score"].clone();
            report["corrected_score"] = rescored["score"].clone();
            report["corrected_text"] = json!(corrected);
        }
        if report.get("corrected_text").is_none() {
            report["corrected_text"] = json!(document);
        }
        let reviewed = match report["corrected_text"].as_str().filter(|t| !t.is_empty()) {
            Some(text) => text.to_string(),
            None => document.to_string(),
        };
        report["document_check"] = self.document_check(&reviewed);
        report["natural_voice"] = report["document_check"]["natural_voice"].clone();
        Ok(report)
    }

    /// `PlagiarismEngine.check`: the originality score and, when something is flagged, the
    /// Oracle's judgment (`judge`).
    pub async fn check(
        &self,
        document: &str,
        sources: &[String],
        judge: bool,
    ) -> WritingResult<Value> {
        let passages = split_passages(document);
        let source_windows: Vec<String> = sources.iter().flat_map(|s| windows(s)).collect();
        let source_vecs = if source_windows.is_empty() {
            Vec::new()
        } else {
            embed_texts(self.embedder, &source_windows).map_err(embed_failure)?
        };
        let source_tokens: Vec<Vec<String>> = sources.iter().map(|s| tokens(s)).collect();
        let source_grams: Vec<HashSet<&[String]>> =
            source_tokens.iter().map(|t| ngram_set(t)).collect();

        let mut flagged: Vec<Value> = Vec::new();
        let mut risks: Vec<(f64, usize)> = Vec::new();
        for passage in &passages {
            let passage_tokens = tokens(passage);
            let grams = ngram_set(&passage_tokens);
            let direct = source_grams
                .iter()
                .map(|source| jaccard(&grams, source))
                .fold(0.0, f64::max);
            let mut semantic = 0.0;
            if !source_vecs.is_empty() && !py_strip(passage).is_empty() {
                let vector = embed_one(self.embedder, passage).map_err(embed_failure)?;
                semantic = source_vecs
                    .iter()
                    .map(|sv| f64::from(similarity(&vector, sv)))
                    .fold(0.0, f64::max);
            }
            let risk = direct.max(semantic_risk(semantic));
            risks.push((risk, passage.chars().count()));
            if direct >= FLAG_DIRECT || semantic >= FLAG_SEMANTIC {
                flagged.push(json!({
                    "passage": passage,
                    "direct": round3(direct),
                    "semantic": round3(semantic),
                    "risk": round3(risk),
                }));
            }
        }

        let total_len = risks.iter().map(|(_, n)| *n).sum::<usize>().max(1) as f64;
        let overall = risks.iter().map(|(r, n)| r * *n as f64).sum::<f64>() / total_len;
        let score = round_half_even(100.0 * (1.0 - overall));

        let mut decision = "done".to_string();
        let judgment = if flagged.is_empty() {
            // No passages, no call: an empty prompt yields a generic non-sequitur.
            format!("Originality {score}/100: no passages exceeded the direct or semantic similarity thresholds, so nothing was flagged for review.")
        } else if judge {
            self.control.checkpoint().await?;
            let verdict =
                crate::research::oracle(self.provider, &judgment_prompt(score, &flagged)).await?;
            if matches!(verdict.decision.as_str(), "continue_research" | "done") {
                decision = verdict.decision.clone();
            }
            py_strip(&verdict.thoughts).to_string()
        } else {
            String::new()
        };
        let verdict = if score < HIGH_PLAGIARISM {
            "high"
        } else if score < 85 {
            "moderate"
        } else {
            "clean"
        };
        Ok(json!({
            "score": score,
            "verdict": verdict,
            "decision": decision,
            "judgment": if judgment.is_empty() { "No flagged passages.".to_string() } else { judgment },
            "flagged": flagged,
            "flagged_count": flagged.len(),
        }))
    }

    /// `PlagiarismEngine.correct`: the flagged passages paraphrased in place.
    pub async fn correct(&self, document: &str, report: &Value) -> WritingResult<String> {
        let flagged: Vec<&Value> = report["flagged"]
            .as_array()
            .map(|f| f.iter().collect())
            .unwrap_or_default();
        let mut rebuilt: Vec<String> = Vec::new();
        for passage in split_passages(document) {
            let flag = flagged
                .iter()
                .rev()
                .find(|f| f["passage"].as_str() == Some(passage.as_str()));
            let flagged_now = flag.is_some_and(|f| {
                f["direct"].as_f64().unwrap_or(0.0) >= FLAG_DIRECT
                    || f["semantic"].as_f64().unwrap_or(0.0) >= FLAG_SEMANTIC
            });
            rebuilt.push(if flagged_now {
                self.rewrite(&passage).await?
            } else {
                passage
            });
        }
        Ok(rebuilt
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"))
    }

    /// `_rewrite`: `Agent.Quill(prompt, skill="Paraphrase: keep every fact and number intact.")`.
    async fn rewrite(&self, passage: &str) -> WritingResult<String> {
        self.control.checkpoint().await?;
        let prompt = format!(
            "Rewrite the following passage to express the same meaning with substantially different wording and sentence structure, so it does not read as copied text:\n\n{passage}"
        );
        let system = "You are a writing agent. Your job is to produce high-quality, effective writing\n        even when running on a low-tier model.\n\n        Paraphrase: keep every fact and number intact.\n        ";
        let rewritten = complete(
            self.provider,
            Call {
                prompt: &prompt,
                system,
                model: Some(&self.provider.writing_model),
                ..Call::default()
            },
        )
        .await?;
        let rewritten = py_strip(&rewritten);
        Ok(if rewritten.is_empty() {
            passage.to_string()
        } else {
            rewritten.to_string()
        })
    }

    /// `PlagiarismEngine.document_check`: the mechanical quality checks on the assembled draft.
    pub fn document_check(&self, document: &str) -> Value {
        let heading = re!(r"^#{1,6}\s+");
        let blocks: Vec<&str> = document
            .split("\n\n")
            .map(py_strip)
            .filter(|b| !b.is_empty())
            .collect();
        let headings: Vec<&str> = blocks
            .iter()
            .copied()
            .filter(|b| heading.is_match(b))
            .collect();
        let heading_titles: Vec<String> = headings
            .iter()
            .map(|h| py_strip(&heading.replace(h, "")).to_string())
            .collect();
        let normalised: Vec<String> = heading_titles
            .iter()
            .map(|t| py_strip(&re!(r"[^a-z0-9 ]").replace_all(&t.to_lowercase(), " ")).to_string())
            .collect();
        let duplicate_headings: BTreeSet<&String> = normalised
            .iter()
            .filter(|t| !t.is_empty() && normalised.iter().filter(|o| o == t).count() > 1)
            .collect();

        let paragraphs: Vec<&str> = blocks
            .iter()
            .copied()
            .filter(|b| !heading.is_match(b))
            .collect();
        let mut near_duplicates: Vec<Value> = Vec::new();
        let mut vectors: Vec<(usize, Vec<f32>)> = Vec::new();
        for (idx, para) in paragraphs.iter().enumerate() {
            if para.split(is_py_space).filter(|w| !w.is_empty()).count() < 8 {
                continue;
            }
            // A text the embedder refuses is skipped, as in the sidecar.
            let Ok(vector) = embed_one(self.embedder, para) else {
                continue;
            };
            for (other, other_vector) in &vectors {
                let sim = f64::from(similarity(&vector, other_vector));
                if sim >= DUP_PARAGRAPH {
                    near_duplicates.push(json!({
                        "paragraphs": [other, idx],
                        "similarity": (sim * 1000.0).round() / 1000.0,
                        "preview": head(para, 120),
                    }));
                    break;
                }
            }
            vectors.push((idx, vector));
        }

        let mut doubled = doubled_words(document, true);
        doubled.extend(doubled_words(document, false));
        doubled.retain(|d| {
            let first = d.split(is_py_space).find(|w| !w.is_empty()).unwrap_or("");
            !matches!(first.to_lowercase().as_str(), "had" | "that")
        });
        let meta = meta_hits(document);
        let filler = filler_hits(document);

        let scheme = re!(r"(?i)^(chapter|section|phase|part)\b");
        let mut schemes: BTreeSet<String> = BTreeSet::new();
        let mut numbering: BTreeSet<String> = BTreeSet::new();
        for title in &heading_titles {
            if let Some(m) = scheme.captures(title) {
                schemes.insert(m[1].to_lowercase());
            }
        }
        for title in &heading_titles {
            if re!(r"^\d+(\.\d+)*\b").is_match(title) {
                numbering.insert("numeric".into());
            } else if scheme.is_match(title) {
                numbering.insert("named".into());
            }
        }
        let words = re!(r"[A-Za-z0-9']+").find_iter(document).count();

        let mut issues: Vec<String> = Vec::new();
        if !duplicate_headings.is_empty() {
            issues.push(format!(
                "{} heading(s) appear more than once.",
                duplicate_headings.len()
            ));
        }
        if !near_duplicates.is_empty() {
            issues.push(format!(
                "{} near-duplicate paragraph pair(s).",
                near_duplicates.len()
            ));
        }
        if !doubled.is_empty() {
            issues.push(format!(
                "{} doubled word(s), e.g. '{}'.",
                doubled.len(),
                doubled[0]
            ));
        }
        if !meta.is_empty() {
            issues.push(format!("{} meta-commentary sentence(s).", meta.len()));
        }
        if schemes.len() > 1 || numbering.len() > 1 {
            issues.push("Mixed section numbering schemes.".into());
        }

        let coherence = coherence(&paragraphs);
        let voice = natural_voice(document);
        let mut all_issues = issues;
        all_issues.extend(
            coherence["issues"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| i.as_str().map(str::to_string)),
        );
        all_issues.extend(
            voice["issues"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| i.as_str())
                .map(|label| format!("Natural voice: {}.", label.to_lowercase())),
        );
        let unique_doubled: BTreeSet<&String> = doubled.iter().collect();
        json!({
            "word_count": words,
            "paragraph_count": paragraphs.len(),
            "heading_count": headings.len(),
            "duplicate_headings": duplicate_headings,
            "near_duplicates": near_duplicates,
            "doubled_words": unique_doubled.into_iter().take(20).collect::<Vec<_>>(),
            "meta_phrases": meta.iter().take(20).collect::<Vec<_>>(),
            "meta_count": meta.len(),
            "filler_phrases": filler,
            "numbering_schemes": schemes.union(&numbering).collect::<Vec<_>>(),
            "coherence": coherence["verdict"],
            "coherence_score": coherence["score"],
            "incoherent_sections": coherence["failing"],
            "refusals": coherence["refusals"],
            "coherence_detail": coherence["detail"],
            "natural_voice": voice,
            "issues": all_issues,
        })
    }
}

/// `re.finditer(r"\b(\w+)\s+and\s+\1\b", ...)` (`with_and`) or `r"\b(\w+)\s+\1\b"`, both
/// case-insensitive: a word, white space, optionally "and" and white space, and the same word
/// again. The regex crate has no back-references, so the scan is by word.
fn doubled_words(text: &str, with_and: bool) -> Vec<String> {
    let words: Vec<(usize, usize)> = {
        let mut spans = Vec::new();
        let mut start: Option<usize> = None;
        for (i, c) in text.char_indices() {
            match (is_word(c), start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    spans.push((s, i));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            spans.push((s, text.len()));
        }
        spans
    };
    let spaced = |from: usize, to: usize| {
        let gap = &text[from..to];
        !gap.is_empty() && gap.chars().all(is_py_space)
    };
    let same = |a: (usize, usize), b: (usize, usize)| {
        text[a.0..a.1].to_lowercase() == text[b.0..b.1].to_lowercase()
    };
    let (mut found, mut i) = (Vec::new(), 0);
    while i < words.len() {
        let span = if with_and {
            (i + 2 < words.len()
                && spaced(words[i].1, words[i + 1].0)
                && text[words[i + 1].0..words[i + 1].1].eq_ignore_ascii_case("and")
                && spaced(words[i + 1].1, words[i + 2].0)
                && same(words[i], words[i + 2]))
            .then(|| (words[i].0, words[i + 2].1, 3))
        } else {
            (i + 1 < words.len()
                && spaced(words[i].1, words[i + 1].0)
                && same(words[i], words[i + 1]))
            .then(|| (words[i].0, words[i + 1].1, 2))
        };
        match span {
            Some((from, to, used)) => {
                found.push(text[from..to].to_string());
                i += used;
            }
            None => i += 1,
        }
    }
    found
}

/// `PlagiarismEngine._coherence`: a coherence signal per prose block, attributed to the nearest
/// heading above it, so a bad section cannot hide behind an overall word count.
fn coherence(paragraphs: &[&str]) -> Value {
    let mut detail: Vec<Value> = Vec::new();
    let mut failing: Vec<Value> = Vec::new();
    let mut refusals: Vec<String> = Vec::new();
    let mut current = "(preamble)".to_string();
    for para in paragraphs {
        if para.starts_with('#') {
            current = py_strip(&re!(r"^#{1,6}\s+").replace(para, "")).to_string();
            continue;
        }
        let score = score_text(para, RULES_TEXT);
        let words = score["words"].as_i64().unwrap_or(0);
        let mut entry = json!({
            "section": head(&current, 80),
            "verdict": score["verdict"],
            "words": score["words"],
            "reasons": score["reasons"],
        });
        for key in ["ttr", "top_share", "top_word", "refusal", "echo", "chrome"] {
            if score.get(key).is_some() {
                entry[key] = score[key].clone();
            }
        }
        detail.push(entry);
        if words >= 12 && score["verdict"] != json!("coherent") {
            failing.push(json!({"section": head(&current, 80), "reasons": score["reasons"]}));
        }
        if crate::verify::truthy(&score["refusal"]) {
            refusals.push(format!("{}: {}", head(&current, 60), head(para, 120)));
        }
    }
    let scored: Vec<&Value> = detail
        .iter()
        .filter(|d| d["words"].as_i64().unwrap_or(0) >= 12)
        .collect();
    let short = detail.len() - scored.len();
    if scored.is_empty() {
        return json!({
            "verdict": "unknown", "score": 0.0, "failing": failing,
            "refusals": refusals, "detail": detail, "issues": [],
        });
    }
    let coherent = scored
        .iter()
        .filter(|d| d["verdict"] == json!("coherent"))
        .count();
    let ratio = coherent as f64 / scored.len() as f64;
    let mut issues: Vec<String> = Vec::new();
    if !refusals.is_empty() {
        issues.push(format!(
            "{} section(s) contain refusal or non-answer text.",
            refusals.len()
        ));
    }
    if !failing.is_empty() {
        let suffix = if short > 0 {
            format!(" ({short} further block(s) too short to score)")
        } else {
            String::new()
        };
        issues.push(format!(
            "{} of {} scored section(s) are incoherent (repetition, echo, or off-register vocabulary).{suffix}",
            failing.len(),
            scored.len()
        ));
    }
    let verdict = if ratio == 1.0 {
        "coherent"
    } else if ratio >= 0.5 {
        "degraded"
    } else {
        "incoherent"
    };
    json!({
        "verdict": verdict,
        "score": round3(ratio),
        "failing": failing,
        "refusals": refusals,
        "detail": detail,
        "issues": issues,
    })
}

// ---------------------------------------------------------------------------
// The natural-voice report (`utilis/style.py` `analyse`)
// ---------------------------------------------------------------------------

/// `_STOCK`: stock transitions and model-flavoured phrases.
const STOCK: [&str; 21] = [
    "furthermore",
    "moreover",
    "in addition",
    "additionally",
    "in conclusion",
    "it is important to note",
    "it is worth noting",
    "plays a crucial role",
    "plays a vital role",
    "in today's world",
    "in the realm of",
    "the landscape of",
    "a testament to",
    "delve into",
    "delves into",
    "navigate the",
    "multifaceted",
    "underscores the importance",
    "seamless integration",
    "robust framework",
    "pivotal role",
];

fn word_list(text: &str) -> Vec<String> {
    re!(r"[A-Za-z0-9']+")
        .find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

fn voice_sentences(text: &str) -> Vec<String> {
    let cleaned = Regex::new(r"(?s)```.*?```")
        .expect("a valid pattern")
        .replace_all(text, " ")
        .into_owned();
    let cleaned = re!(r"`[^`]*`").replace_all(&cleaned, " ").into_owned();
    let cleaned = re!(r"(?m)^#{1,6}\s+.*$")
        .replace_all(&cleaned, "")
        .into_owned();
    re!(r#"[^.!?]+[.!?]+(?:["'\u{201d}\u{2019})\]]+)?"#)
        .find_iter(&cleaned)
        .map(|m| m.as_str())
        .filter(|s| re!(r"[A-Za-z0-9']+").find_iter(s).count() >= 3)
        .map(|s| py_strip(s).to_string())
        .collect()
}

fn voice_paragraphs(text: &str) -> Vec<String> {
    re!(r"\n\s*\n")
        .split(text)
        .map(|b| py_strip(b).to_string())
        .filter(|b| !b.is_empty())
        .filter(|b| !re!(r"^#{1,6}\s+").is_match(b) && !b.starts_with('>'))
        .collect()
}

/// `_coefficient_of_variation`: population standard deviation over the mean.
fn variation(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    if mean <= 0.0 {
        return 0.0;
    }
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64;
    variance.sqrt() / mean
}

fn percent(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

/// `utilis.style.analyse`: the craft report on a draft's rhythm, openings and stock phrases.
pub fn natural_voice(text: &str) -> Value {
    let sentences = voice_sentences(text);
    let paragraphs = voice_paragraphs(text);
    let words = word_list(text);
    let lengths: Vec<f64> = sentences
        .iter()
        .map(|s| word_list(s).len() as f64)
        .collect();
    let para_lengths: Vec<f64> = paragraphs
        .iter()
        .map(|p| word_list(p).len() as f64)
        .collect();

    let mut openings: Vec<(String, usize)> = Vec::new();
    for sentence in &sentences {
        if let Some(first) = word_list(sentence).into_iter().next() {
            match openings.iter_mut().find(|(w, _)| *w == first) {
                Some((_, n)) => *n += 1,
                None => openings.push((first, 1)),
            }
        }
    }
    let total = sentences.len().max(1) as f64;
    let mut repeated: Vec<(String, usize, f64)> = openings
        .into_iter()
        .filter(|(_, n)| *n >= 3 && *n as f64 / total >= 0.2)
        .map(|(w, n)| (w, n, round3(n as f64 / total)))
        .collect();
    repeated.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    repeated.truncate(5);

    let lowered = text.to_lowercase();
    let stock: Vec<&str> = STOCK
        .iter()
        .copied()
        .filter(|p| lowered.contains(p))
        .collect();
    let short = lengths.iter().filter(|n| **n <= 10.0).count();
    let long = lengths.iter().filter(|n| **n >= 35.0).count();
    let word_count = words.len();
    let stock_share = ((stock.len() as f64 * 100.0 / (word_count as f64 / 100.0).max(1.0)) * 100.0)
        .round()
        / 100.0;
    let mean_sentence = if lengths.is_empty() {
        0.0
    } else {
        lengths.iter().sum::<f64>() / lengths.len() as f64
    };

    let mut findings: Vec<Value> = Vec::new();
    let mut score: i64 = 100;
    let sentence_cv = variation(&lengths);
    if sentence_cv < 0.25 && lengths.len() >= 8 {
        score -= 20;
        findings.push(json!({
            "key": "sentence_rhythm",
            "label": "Sentence rhythm is flat",
            "detail": format!("Length varies by only {} around the mean ({:.0} words).", percent(sentence_cv), mean_sentence),
            "advice": "Mix one short sentence into a run of longer ones, and let a paragraph end on a shorter claim.",
        }));
    } else if sentence_cv < 0.38 && lengths.len() >= 8 {
        score -= 8;
        findings.push(json!({
            "key": "sentence_rhythm",
            "label": "Sentence rhythm is a little even",
            "detail": format!("Length variation is {}.", percent(sentence_cv)),
            "advice": "Vary sentence length where the argument changes direction.",
        }));
    }
    let paragraph_cv = variation(&para_lengths);
    if paragraph_cv < 0.22 && para_lengths.len() >= 4 {
        score -= 10;
        findings.push(json!({
            "key": "paragraph_shape",
            "label": "Paragraphs are uniformly sized",
            "detail": "Paragraph lengths are nearly identical.",
            "advice": "Let one paragraph carry a single sharp point; let another develop an example.",
        }));
    }
    if let Some((opening, count, share)) = repeated.first() {
        score -= if *share >= 0.35 { 20 } else { 10 };
        findings.push(json!({
            "key": "repeated_openings",
            "label": "Repeated sentence openings",
            "detail": format!("\"{opening}\" opens {count} of {} sentences ({}).", sentences.len(), percent(*share)),
            "advice": "Reorder the sentence or lead with the subject, date or evidence instead of the same connective.",
        }));
    }
    if !stock.is_empty() {
        score -= (5 * stock.len() as i64).min(30);
        findings.push(json!({
            "key": "stock_phrases",
            "label": "Stock transitions and model phrases",
            "detail": stock.iter().take(8).copied().collect::<Vec<_>>().join(", "),
            "advice": "Cut the phrase and let the next sentence do the linking; replace abstractions with the concrete subject.",
        }));
    }
    if word_count > 0 && long as f64 / total >= 0.55 {
        score -= 8;
        findings.push(json!({
            "key": "long_sentences",
            "label": "Most sentences are long",
            "detail": format!("{long} of {} sentences run 35+ words.", sentences.len()),
            "advice": "Split the sentence at its second idea; keep the evidence in the shorter half.",
        }));
    }
    if stock.len() >= 4 {
        score = score.min(55);
    } else if stock.len() >= 2 {
        score = score.min(75);
    }
    if repeated.first().is_some_and(|(_, _, share)| *share >= 0.35) {
        score = score.min(70);
    }
    let score = score.clamp(0, 100);
    let verdict = if score >= 80 {
        "natural"
    } else if score >= 60 {
        "mixed"
    } else {
        "robotic"
    };
    let issues: Vec<Value> = findings.iter().map(|f| f["label"].clone()).collect();
    json!({
        "score": score,
        "verdict": verdict,
        "metrics": {
            "words": word_count,
            "sentences": sentences.len(),
            "paragraphs": paragraphs.len(),
            "mean_sentence_words": if lengths.is_empty() { json!(0) } else { json!((mean_sentence * 10.0).round() / 10.0) },
            "sentence_length_cv": round3(sentence_cv),
            "short_sentence_share": round3(short as f64 / total),
            "long_sentence_share": round3(long as f64 / total),
            "paragraph_length_cv": round3(paragraph_cv),
            "stock_phrase_count": stock.len(),
            "stock_phrase_share_per_100_words": stock_share,
        },
        "repeated_openings": repeated
            .iter()
            .map(|(w, n, share)| json!({"opening": w, "count": n, "share": share}))
            .collect::<Vec<_>>(),
        "stock_phrases": stock,
        "findings": findings,
        "issues": issues,
        "note": "A craft signal, not an authorship probability. Detector scores are not evidence of who wrote a text and are not optimised here.",
    })
}

#[cfg(test)]
mod tests;
