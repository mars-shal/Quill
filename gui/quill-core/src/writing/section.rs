//! One section of the document: the evidence gate, the relevance gate, the verified write with
//! its retries, and the prompt (`WritingEngine._render_section`, `_write_verified`,
//! `_write_body`, `_build_body_prompt` and the log lines the sidecar turned into events).
//!
//! The gates live here, rather than in `writer`, so that a second pass over a subset of the
//! sections runs the same code: a forked copy would be a second opinion about when a section
//! may be written.

use std::time::Instant;

use serde_json::{json, Value};

use super::engine::{
    Outcome, Progress, Status, WritingEngine, MAX_RUN_RETRIES, MIN_CORPUS_CHARS,
    MIN_RELEVANT_PAGES, MIN_RESEARCH_QUALITY, RETRY_TEMPERATURES, SECTION_RETRIES,
};
use super::plan::Node;
use super::prompts::RULES_TEXT;
use super::text::{clean, enforce_length, head, strip_heading_echo};
use super::WritingResult;
use crate::prose::coherence::score_text;
use crate::prose::{py_float, py_str_or_empty};
use crate::research::{extract_claims, strip_unverified, verify, Claim, Profile, GROUNDING_RULES};
use crate::verify::{py_strip, truthy};

/// `_placeholder`: what stands in a section that was not written.
pub fn placeholder_text(
    corpus_chars: i64,
    relevant_pages: i64,
    quality: f64,
    reason: &str,
) -> String {
    let detail = if reason.is_empty() {
        format!(
            "corpus {corpus_chars} chars, {relevant_pages} relevant pages, quality {quality:.2}"
        )
    } else {
        reason.to_string()
    };
    format!(
        "> **⚠ INSUFFICIENT EVIDENCE — NOT GENERATED CONTENT.**\n> This section was skipped rather than invented: {detail}.\n> No claim is made here."
    )
}

/// `_as_block`: the heading plus the body.
fn as_block(heading: &str, body: &str) -> String {
    if heading.is_empty() {
        body.to_string()
    } else {
        format!("{heading}\n\n{body}")
    }
}

/// `_evidence_ok`: thin research is treated as hard as absent. A rewrite's evidence is the
/// document being rewritten, not a web corpus, so the web gates do not apply to it.
pub fn evidence_ok(
    corpus_chars: i64,
    relevant_pages: i64,
    quality: f64,
    source_grounded: bool,
) -> bool {
    if source_grounded {
        return corpus_chars > 0;
    }
    corpus_chars >= MIN_CORPUS_CHARS
        && relevant_pages >= MIN_RELEVANT_PAGES
        && quality >= MIN_RESEARCH_QUALITY
}

/// The prompt of one section, around the research already selected for it.
#[allow(clippy::too_many_arguments)]
pub fn assemble_prompt(
    words_per_section: usize,
    max_words_per_section: usize,
    style: &str,
    citations: &str,
    title: &str,
    claim: &str,
    digests: &[String],
    research_note: &str,
    context: &str,
) -> String {
    let claim = py_strip(claim);
    let mut prompt = String::from(
        "Write ONE section of an academic document.\nOutput prose only: no headings, no bullet points, no numbering, no markdown.\n\n",
    );
    if !title.is_empty() {
        prompt.push_str(&format!("SECTION TITLE: {title}\n"));
    }
    if !claim.is_empty() {
        prompt.push_str(&format!("THIS SECTION MUST ESTABLISH: {claim}\n"));
    }
    prompt.push_str(&format!(
        "\nLENGTH: about {words_per_section} words. Never exceed {max_words_per_section}.\n"
    ));
    prompt.push_str(RULES_TEXT);
    if !style.is_empty() {
        prompt.push_str(&format!("\n{style}\n"));
    }
    prompt.push_str(GROUNDING_RULES);
    if !citations.is_empty() {
        prompt.push_str(
            "\nCITATIONS: cite the numbered sources below in square brackets, e.g. [3]. Use only the numbers listed here, always close the bracket, and never write a source name in parentheses at all -- no '(Toronto bylaw)', no '(Chicago report)'. The number is the citation; a name in brackets is not.\n",
        );
        prompt.push_str(citations);
        prompt.push('\n');
    }
    if !digests.is_empty() {
        let recent = &digests[digests.len().saturating_sub(6)..];
        let listed = recent
            .iter()
            .map(|d| format!("  - {d}"))
            .collect::<Vec<_>>()
            .join("\n");
        prompt.push_str(&format!(
            "\nThese points were ALREADY made in earlier sections. Do not repeat or rephrase them; add something new:\n{listed}\n"
        ));
    }
    if !research_note.is_empty() {
        prompt.push_str(&format!("\n{research_note}\n"));
    }
    format!("{prompt}\nResearch and context to draw on:\n{context}")
}

fn verdict_of(score: &Value) -> &str {
    score.get("verdict").and_then(Value::as_str).unwrap_or("")
}

impl WritingEngine<'_> {
    /// `_build_body_prompt`: the prompt of one section, with the research ranked for it.
    pub fn build_body_prompt(
        &mut self,
        context: &str,
        title: &str,
        claim: &str,
        digests: &[String],
        research_note: &str,
    ) -> String {
        let claim = py_strip(claim).to_string();
        let selected = self.select_context(context, title, &claim);
        assemble_prompt(
            self.config.words_per_section,
            self.config.max_words_per_section,
            &self.config.style,
            &self.citations,
            title,
            &claim,
            digests,
            research_note,
            &selected,
        )
    }

    /// `_log_attempt`: the paired research-quality and coherence record of one attempt, as the
    /// `section` event (and the `Writing "title"` stage) the sidecar derived from its log.
    fn log_attempt(
        &mut self,
        progress: Progress<'_>,
        title: &str,
        verdict: &str,
        attempt: usize,
        score: Option<&Value>,
    ) {
        let section = head(title, 80).to_string();
        let words = score
            .and_then(|s| s.get("words"))
            .cloned()
            .unwrap_or(Value::Null);
        let step = if section.is_empty() {
            "Reviewed a section".to_string()
        } else {
            format!("Reviewed \u{201c}{section}\u{201d}")
        };
        Self::evidence(
            progress,
            "section",
            &step,
            json!({ "section": section, "attempt": attempt, "verdict": verdict, "words": words }),
        );
        if !section.is_empty() {
            let writing = format!("Writing \u{201c}{section}\u{201d}");
            self.log_stage(progress, &writing, "COHERENCE");
        }
    }

    /// `_log_grounding`: the `grounding` event of one attempt.
    fn log_grounding(progress: Progress<'_>, title: &str, grounding: &Value) {
        let section = head(title, 80).to_string();
        let step = if section.is_empty() {
            "Checked the draft against its sources".to_string()
        } else {
            format!("Checked \u{201c}{section}\u{201d} against its sources")
        };
        Self::evidence(
            progress,
            "grounding",
            &step,
            json!({
                "section": section,
                "claims": grounding["total"],
                "corroborated": grounding["corroborated"],
                "unverified": grounding["unverified"],
                "authority_suspects": grounding["authority_suspects"],
            }),
        );
    }

    /// `_write_body`: one drafted body, cleaned and held to the word ceiling.
    async fn write_body(
        &mut self,
        context: &str,
        title: &str,
        claim: &str,
        digests: &[String],
        research_note: &str,
        temperature: Option<f32>,
        progress: Progress<'_>,
    ) -> WritingResult<String> {
        let started = Instant::now();
        let prompt = self.build_body_prompt(context, title, claim, digests, research_note);
        let reply = self.model.quill(&prompt, temperature).await?;
        let body = clean(&strip_heading_echo(&reply));
        let body = enforce_length(&body, self.config.max_words_per_section);
        self.stage(
            progress,
            "Drafting a section",
            "WritingEngine._write_body",
            started,
        );
        Ok(body)
    }

    /// `_unverified`: the claims of `body` the corpus does not back.
    fn unverified(body: &str, profile: &Profile, corpus: &str) -> Vec<Claim> {
        let mut claims = extract_claims(body, profile);
        if !claims.is_empty() {
            verify(&mut claims, corpus, profile);
        }
        claims
            .into_iter()
            .filter(|c| c.signal != "corroborated")
            .collect()
    }

    /// `_write_verified`: drafts a section, scores it for coherence and checks its claims
    /// against the corpus, retrying a rejected draft at a higher temperature. Returns the body
    /// and its score; an empty body when every attempt failed.
    async fn write_verified(
        &mut self,
        context: &str,
        node: &Node,
        digests: &[String],
        research_note: &str,
        evidence: &Value,
        progress: Progress<'_>,
    ) -> WritingResult<(String, Value)> {
        let (title, claim) = (node.title.as_str(), node.claim.as_str());
        let mut score = Value::Null;
        let corpus = context
            .split_once("\n\nRESEARCH:")
            .map_or(context, |(_, rest)| rest);
        let concept = py_str_or_empty(evidence.get("concept"));
        let profile =
            Profile::from_env(Some(Profile::detect(&concept, &format!("{title} {claim}"))));

        for attempt in 0..=SECTION_RETRIES {
            let mut temperature = None;
            if attempt > 0 {
                if self.run_retries >= MAX_RUN_RETRIES {
                    break;
                }
                self.run_retries += 1;
                temperature =
                    Some(RETRY_TEMPERATURES[(attempt - 1).min(RETRY_TEMPERATURES.len() - 1)]);
            }
            let mut body = self
                .write_body(
                    context,
                    title,
                    claim,
                    digests,
                    research_note,
                    temperature,
                    progress,
                )
                .await?;
            score = score_text(&body, RULES_TEXT);
            let mut claims = extract_claims(&body, &profile);
            let grounding = verify(&mut claims, corpus, &profile);
            Self::log_grounding(progress, title, &grounding);
            if verdict_of(&score) == "coherent" {
                let strip = truthy(&grounding["escalate"])
                    || grounding["unverified"].as_u64().unwrap_or(0) > 0;
                if strip {
                    // Authority clusters are the highest-risk fabrication and never pass
                    // un-escalated; any other unverified claim loses its sentence.
                    let unverified = Self::unverified(&body, &profile, corpus);
                    let (stripped, dropped) = strip_unverified(&body, &unverified);
                    tracing::info!(
                        "GROUNDING section={} dropped {dropped} sentence(s)",
                        head(title, 40)
                    );
                    body = stripped;
                }
                self.log_attempt(
                    progress,
                    title,
                    verdict_of(&score).to_string().as_str(),
                    attempt,
                    Some(&score),
                );
                if py_strip(&body).is_empty() {
                    continue;
                }
                // Re-score the body as it will be published: grounding can delete nearly
                // every sentence, and a remnant below the minimum is not a section.
                let finished = score_text(&body, RULES_TEXT);
                if verdict_of(&finished) == "coherent" {
                    return Ok((body, finished));
                }
                let words = finished.get("words").map_or(0, |w| w.as_u64().unwrap_or(0));
                self.log_attempt(
                    progress,
                    title,
                    &format!("stripped_to_{words}_words"),
                    attempt,
                    Some(&finished),
                );
            }
            let verdict = verdict_of(&score).to_string();
            self.log_attempt(progress, title, &verdict, attempt, Some(&score));
        }
        // Retries exhausted with no acceptable body: an empty body, not the last attempt's
        // remnant, so the caller writes an honest placeholder.
        let score = if score.is_null() {
            json!({ "verdict": "incoherent", "reasons": ["no output"] })
        } else {
            score
        };
        Ok((String::new(), score))
    }

    /// `_render_section`: renders one section to its final block and reports what happened:
    /// `(block, body, outcome)`. `body` is the generated prose alone (empty for a placeholder);
    /// the block keeps the exact first-pass text for a later splice.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn render_section(
        &mut self,
        node: &Node,
        context: &str,
        digests: &[String],
        research_note: &str,
        evidence: &Value,
        counts: (i64, i64, f64),
        progress: Progress<'_>,
    ) -> WritingResult<(String, String, Outcome)> {
        let (corpus_chars, relevant_pages, quality) = counts;
        let heading = if node.title.is_empty() {
            String::new()
        } else {
            format!("{} {}", "#".repeat(node.level), node.title)
        };
        let mut outcome = Outcome {
            level: node.level,
            title: node.title.clone(),
            claim: node.claim.clone(),
            status: Status::Placeholder,
            body: String::new(),
            reason: String::new(),
            heading: heading.clone(),
            block: String::new(),
        };
        let stand_in = |reason: &str| {
            as_block(
                &heading,
                &placeholder_text(corpus_chars, relevant_pages, quality, reason),
            )
        };

        let source_grounded = evidence.get("source_grounded").is_some_and(truthy);
        if !evidence_ok(corpus_chars, relevant_pages, quality, source_grounded) {
            self.log_attempt(progress, &node.title, "evidence_blocked", 0, None);
            outcome.reason = "evidence_blocked".into();
            outcome.block = stand_in("");
            return Ok((outcome.block.clone(), String::new(), outcome));
        }

        if let Some(support) = self.section_support(&node.title, &node.claim, context) {
            if support < self.min_section_support {
                self.log_attempt(
                    progress,
                    &node.title,
                    "no_matching_source",
                    0,
                    Some(&json!({ "ttr": 0.0, "top_share": 0.0, "echo": 0.0, "chrome": 0.0, "support": support })),
                );
                outcome.reason = format!(
                    "no research source is close to this section (relevance {support:.3} < {})",
                    py_float(self.min_section_support)
                );
                outcome.block = stand_in(&outcome.reason);
                return Ok((outcome.block.clone(), String::new(), outcome));
            }
        }

        let (body, score) = self
            .write_verified(context, node, digests, research_note, evidence, progress)
            .await?;
        if !py_strip(&body).is_empty() && verdict_of(&score) == "coherent" {
            outcome.status = Status::Written;
            outcome.body = body.clone();
            outcome.block = as_block(&heading, &body);
            return Ok((outcome.block.clone(), body, outcome));
        }

        let reasons: Vec<&str> = score
            .get("reasons")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        outcome.reason = if reasons.is_empty() {
            "incoherent output".to_string()
        } else {
            reasons.join("; ")
        };
        outcome.block = stand_in(&outcome.reason);
        Ok((outcome.block.clone(), String::new(), outcome))
    }
}
