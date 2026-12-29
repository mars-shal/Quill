//! Judging the research: how relevant the pages are, whether Scout is
//! satisfied, what Oracle would search next.
//!
//! Similarity between two English passages is never zero, so an absolute
//! threshold would be tied to one model. Scores are normalised against the
//! embedder's own off-topic floor instead: 0.0 for pages no more related than
//! random text, approaching 1.0 for pages squarely on topic.

use serde_json::{json, Value};

use super::personas;
use super::text::{head, round3};
use super::types::{Page, ScoutReport};
use super::{questions, ResearchEngine};
use crate::embed::{embed_one, similarity};
use crate::error::AppResult;
use crate::verify::py_strip;

/// `_NEUTRAL_REFERENCE`: a sentence about nothing in particular, whose
/// similarity to a concept measures this embedder's off-topic baseline.
pub(crate) const NEUTRAL_REFERENCE: &str = "This is a general reference sentence used to estimate the similarity floor between two unrelated English passages written about any subject.";

/// `assess`'s verdict on a page set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Assessment {
    pub quality: f64,
    pub mean: f64,
    pub top: f64,
    pub floor: f64,
    pub relevant_pages: usize,
    pub scored: usize,
    pub breadth: f64,
}

impl Assessment {
    /// The dict `assess` returns.
    pub fn to_value(&self) -> Value {
        json!({
            "quality": self.quality,
            "mean": self.mean,
            "top": self.top,
            "floor": self.floor,
            "relevant_pages": self.relevant_pages,
            "scored": self.scored,
            "breadth": self.breadth,
        })
    }

    /// `_needs_rescue`: whether gathered research is too thin to write from.
    ///
    /// Both conditions are required: the writer blocks on `relevant_pages >= 1`
    /// whatever the quality, so a high-quality run with no relevant page would
    /// still yield an all-placeholder document.
    pub fn needs_rescue(&self, min_quality: f64) -> bool {
        if self.relevant_pages < 1 || self.quality < min_quality {
            return true;
        }
        // A high top-5 score can hide a corpus where most pages are off-topic.
        self.scored >= 8 && (self.relevant_pages as f64) / (self.scored as f64) < 0.20
    }
}

/// What Scout and the coverage measure said about the pages so far.
pub(crate) struct Verdict {
    pub status: String,
    pub coverage: f64,
    pub summary: String,
    pub questionnaire: Vec<String>,
}

/// `_fallback_summary`: a deterministic stand-in so the research artifact is never blank.
fn fallback_summary(concept: &str, pages: &[Page], coverage: f64) -> String {
    if pages.is_empty() {
        return format!(
            "No research pages were retrieved for '{concept}'. Search returned no usable \
             results; see the run log for query and filter decisions."
        );
    }
    let mut lines = vec![
        format!("Research summary for '{concept}' (coverage {coverage:.3})."),
        "Scout did not return a done-state summary; listing retrieved sources.".to_string(),
        String::new(),
    ];
    for page in pages.iter().take(24) {
        lines.push(format!(
            "- [{}] {}\n  {}\n  {}",
            page.level,
            page.title,
            page.url,
            head(&page.snippet, 200)
        ));
    }
    lines.join("\n")
}

impl ResearchEngine<'_> {
    /// The vector for `text`, or why there is none (no embedder, or it failed).
    pub(crate) fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        embed_one(self.embedder.ok_or("no embedder")?, text)
    }

    /// `assess`: how relevant the gathered pages are, relative to the embedder floor.
    ///
    /// Without an embedder nothing can be scored and the result is all zeros.
    pub fn assess(&self, concept: &str, pages: &[Page]) -> Assessment {
        let mut result = Assessment::default();
        if concept.trim().is_empty() {
            return result;
        }
        let Ok(concept_vec) = self.embed(concept) else {
            return result;
        };
        let floor = self
            .embed(NEUTRAL_REFERENCE)
            .map(|neutral| f64::from(similarity(&concept_vec, &neutral)))
            .unwrap_or(0.0)
            .clamp(0.0, 0.95);
        result.floor = round3(floor);

        let scores: Vec<f64> = pages
            .iter()
            .filter_map(|page| {
                let text = format!("{} {}", page.title, page.text);
                let text = py_strip(&text);
                if text.is_empty() {
                    return None;
                }
                self.embed(text)
                    .ok()
                    .map(|vector| f64::from(similarity(&concept_vec, &vector)))
            })
            .collect();
        if scores.is_empty() {
            return result;
        }
        let span = (1.0 - floor).max(1e-6);
        let mut ranked = scores.clone();
        ranked.sort_by(|a, b| b.total_cmp(a));
        ranked.truncate(5);
        let top_mean = ranked.iter().sum::<f64>() / ranked.len() as f64;
        let mean = scores.iter().sum::<f64>() / scores.len() as f64;
        // A page counts as relevant only if it clears the SAME bar the whole
        // corpus must clear (`min_research_quality`).
        let relevant = scores
            .iter()
            .filter(|s| **s > floor + self.min_research_quality * span)
            .count();
        result.quality = round3(((top_mean - floor) / span).clamp(0.0, 1.0));
        result.mean = round3(((mean - floor) / span).clamp(0.0, 1.0));
        result.top = round3(ranked[0]);
        result.relevant_pages = relevant;
        result.scored = scores.len();
        // Breadth tells "five good pages and twenty-seven off-topic ones" from a
        // corpus that is relevant throughout; top-5 quality cannot see that.
        result.breadth = round3(relevant as f64 / scores.len() as f64);
        result
    }

    /// `validate`: embedding coverage, and Scout's verdict on whether to go on.
    pub(crate) async fn validate(&mut self, concept: &str, pages: &[Page]) -> AppResult<Verdict> {
        let corpus = pages
            .iter()
            .filter(|page| !page.text.is_empty())
            .map(|page| page.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let measured = if corpus.is_empty() {
            None
        } else {
            self.embed(concept)
                .and_then(|c| self.embed(&corpus).map(|k| f64::from(similarity(&c, &k))))
                .ok()
        };
        let coverage = round3(measured.unwrap_or(0.0));

        let brief = pages
            .iter()
            .take(24)
            .map(|p| format!("- [{}] {}: {}", p.level, p.title, head(&p.snippet, 140)))
            .collect::<Vec<_>>()
            .join("\n");
        let ScoutReport {
            mut status,
            summary,
            questionnaire,
        } = personas::scout(self.provider, concept, &brief).await?;

        let mut summary = if status == "done" {
            py_strip(&summary).to_string()
        } else {
            String::new()
        };
        if summary.is_empty() {
            // Never leave the artifact empty.
            summary = fallback_summary(concept, pages, coverage);
        }
        let questionnaire = questions::clean_questions(&questionnaire, 3);
        if status == "needs_user_input" && questionnaire.is_empty() {
            status = "continue".into(); // no usable questions: let Oracle drive
        }
        // Low coverage but Scout happy: push deeper. Unmeasured coverage proves nothing.
        if status == "done" && measured.is_some() && coverage < 0.3 {
            status = "continue".into();
        }
        Ok(Verdict {
            status,
            coverage,
            summary,
            questionnaire,
        })
    }

    /// `_think`: Oracle decides whether research is complete or what to search next.
    pub(crate) async fn think(
        &self,
        concept: &str,
        pages: &[Page],
        extra_instruction: &str,
    ) -> AppResult<Vec<String>> {
        let brief = pages[pages.len().saturating_sub(16)..]
            .iter()
            .map(|p| {
                format!(
                    "- [{}] {} ({}): {}",
                    p.level,
                    p.title,
                    p.url,
                    head(&p.snippet, 100)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut prompt = format!(
            "CONCEPT:\n{concept}\n\nRESEARCH GATHERED SO FAR ({} pages):\n{brief}\n\n\
             Decide whether research is complete or what to search next.",
            pages.len()
        );
        if !extra_instruction.is_empty() {
            prompt.push_str(&format!("\n\n{extra_instruction}"));
        }
        Ok(personas::oracle(self.provider, &prompt).await?.next_queries)
    }

    /// `_refined_queries`: up to three focused queries from the reader's answers.
    pub(crate) async fn refined_queries(
        &self,
        concept: &str,
        answers: &[(String, String)],
    ) -> AppResult<Vec<String>> {
        let joined = answers
            .iter()
            .map(|(question, answer)| format!("- {question}: {answer}"))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = format!(
            "CONCEPT:\n{concept}\n\nUSER CLARIFICATIONS:\n{joined}\n\nGenerate 3 new focused \
             research queries covering the clarified areas."
        );
        let mut queries = personas::oracle(self.provider, &prompt).await?.next_queries;
        if !queries.is_empty() {
            queries.truncate(3);
            return Ok(queries);
        }
        let mut lines: Vec<String> = joined
            .lines()
            .map(|line| py_strip(line).to_string())
            .filter(|line| !line.is_empty())
            .collect();
        lines.truncate(3);
        Ok(if lines.is_empty() {
            vec![py_strip(concept).to_string()]
        } else {
            lines
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assessment(relevant: usize, scored: usize, quality: f64) -> Assessment {
        Assessment {
            quality,
            relevant_pages: relevant,
            scored,
            ..Assessment::default()
        }
    }

    #[test]
    fn thin_research_needs_a_rescue() {
        assert!(
            assessment(0, 10, 0.9).needs_rescue(0.35),
            "no relevant page"
        );
        assert!(assessment(3, 10, 0.2).needs_rescue(0.35), "low quality");
        assert!(
            assessment(1, 10, 0.9).needs_rescue(0.35),
            "a broad corpus that is mostly off-topic"
        );
        assert!(!assessment(2, 10, 0.9).needs_rescue(0.35));
        assert!(
            !assessment(1, 7, 0.9).needs_rescue(0.35),
            "too few pages for the ratio to mean anything"
        );
    }

    #[test]
    fn the_fallback_summary_lists_what_was_found() {
        assert!(fallback_summary("x", &[], 0.0).starts_with("No research pages"));
        let page = Page {
            level: 1,
            title: "T".into(),
            url: "u".into(),
            snippet: "s".into(),
            ..Page::default()
        };
        let text = fallback_summary("x", &[page], 0.5);
        assert!(text.contains("(coverage 0.500)") && text.ends_with("- [1] T\n  u\n  s"));
    }
}
