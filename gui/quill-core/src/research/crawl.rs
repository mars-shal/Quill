//! The crawler: search, filter the hits, fetch the pages, and the lanes that top
//! up the evidence (dork queries, the scholarly API, the PDF rescue).
//!
//! Every network step fails soft: a search provider that errors is no hits, a
//! page that cannot be fetched is an empty text. Counts bound everything, and
//! the ceilings are enforced before pages are FETCHED, since bounding the
//! result afterwards would still have paid for the downloads.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use super::assess::NEUTRAL_REFERENCE;
use super::entity::{entity_in_text, is_proper_name};
use super::queries::{
    dork_queries, gap_queries, looks_like_document, pdf_rescue_queries, ranked_terms,
    GAP_TERMS_PER_QUERY,
};
use super::text::{casefold, content_tokens, head};
use super::types::{Page, Plan, Scholarly, SearchHit, Strategy};
use super::{coverage, ResearchEngine};
use crate::embed::similarity;
use crate::verify::py_strip;
use crate::websearch;

/// How many hits one search keeps (`hits[:8]`).
const SEARCH_LIMIT: usize = 8;
/// The characters of a page's text the corpus keeps (`_fetch`'s `max_chars`).
const PAGE_CHARS: usize = 8000;

type Boxed<'s> = Pin<Box<dyn Future<Output = ()> + Send + 's>>;

/// What one budgeted gap round did (`targeted_research`'s dict).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GapRound {
    pub queries: Vec<String>,
    /// In exactly the shape `crawl_queries` produces, ready to merge and re-assess.
    pub pages: Vec<Page>,
    pub terms: Vec<String>,
    /// Empty when the round ran; otherwise why not, which is the difference
    /// between "searched and found nothing" and "never searched".
    pub skipped: String,
    pub query_budget: usize,
    pub page_budget: usize,
}

impl GapRound {
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "queries": self.queries,
            "pages": self.pages.iter().map(Page::to_value).collect::<Vec<_>>(),
            "terms": self.terms,
            "skipped": self.skipped,
            "query_budget": self.query_budget,
            "page_budget": self.page_budget,
        })
    }
}

impl<'e> ResearchEngine<'e> {
    /// `search`: up to eight hits for `query`.
    ///
    /// The web scrapers, Wikipedia and OpenAlex are asked in turn until there
    /// are enough hits (`websearch::search`); this replaces the SearXNG lane.
    pub(crate) async fn search(&mut self, query: &str) -> Vec<SearchHit> {
        let started = Instant::now();
        let found =
            websearch::search_with(&self.http, &self.endpoints(), query, SEARCH_LIMIT).await;
        self.stage(
            "Searching the web",
            "ResearchEngine.search",
            started.elapsed().as_secs_f64(),
        );
        found.iter().filter_map(SearchHit::from_value).collect()
    }

    /// `_filter_hits`: drops hits that are not actually about the query.
    ///
    /// The search backends intermittently answer with ads and unrelated pages,
    /// so every hit must clear a relevance bar measured against this embedder's
    /// own off-topic floor. Embedding similarity alone passed "Demolition (2015
    /// film)" for "Demolition of Stadio dei Marmi", and demanding two shared
    /// tokens always starved the corpus, so tokens corroborate only when the
    /// embedder is also unconfident.
    pub(crate) fn filter_hits(&self, query: &str, hits: Vec<SearchHit>) -> Vec<SearchHit> {
        if query.is_empty() || hits.is_empty() {
            return hits;
        }
        let (Ok(query_vec), Ok(neutral)) = (self.embed(query), self.embed(NEUTRAL_REFERENCE))
        else {
            return hits;
        };
        let floor = f64::from(similarity(&query_vec, &neutral)).clamp(0.0, 0.95);
        let span = (1.0 - floor).max(1e-6);
        let q_tokens = content_tokens(query);
        let min_overlap = if q_tokens.len() >= 4 { 2 } else { 0 };
        hits.into_iter()
            .filter(|hit| {
                let text = format!("{} {}", hit.title, hit.snippet);
                let text = py_strip(&text);
                if text.is_empty() {
                    return false;
                }
                let Ok(vector) = self.embed(text) else {
                    return false;
                };
                let score = f64::from(similarity(&query_vec, &vector));
                if score < floor + self.min_hit_relevance * span {
                    tracing::debug!("dropping off-topic hit (score={score:.3} floor={floor:.3}): {}", head(text, 80));
                    return false;
                }
                if min_overlap > 0 {
                    let overlap = q_tokens.intersection(&content_tokens(text)).count();
                    if overlap < min_overlap && score < floor + 0.6 * span {
                        tracing::debug!(
                            "dropping uncorroborated weak hit (overlap {overlap}/{min_overlap} score={score:.3}): {}",
                            head(text, 80)
                        );
                        return false;
                    }
                }
                true
            })
            .collect()
    }

    /// `_pdf_hits`: hits for a document query, documents first.
    async fn pdf_hits(&mut self, query: &str) -> Vec<SearchHit> {
        let found = self.search(query).await;
        let hits = self.filter_hits(query, found);
        let (documents, others): (Vec<_>, Vec<_>) = hits.into_iter().partition(looks_like_document);
        documents.into_iter().chain(others).collect()
    }

    /// `_crawl_node`: one strategy's pages, then its sub-queries'.
    fn crawl_node<'s>(
        &'s mut self,
        node: &'s Strategy,
        pages: &'s mut Vec<Page>,
        seen: &'s mut HashSet<String>,
    ) -> Boxed<'s> {
        Box::pin(async move {
            let level = if node.level == 0 { 1 } else { node.level };
            let query = py_strip(&node.query).to_string();
            if query.is_empty() {
                return;
            }
            let hits = if self.document_hunt {
                self.pdf_hits(&query).await
            } else {
                let found = self.search(&query).await;
                self.filter_hits(&query, found)
            };
            if hits.is_empty() {
                tracing::debug!("no relevant results for query: {query:?}");
            }
            // While hunting for documents, a hit that does not look like one is
            // skipped: the page budget is a document budget. The fallback matters
            // because a document is detected by its bytes, not its URL.
            let documents_only = self.document_hunt;
            let has_documents = hits.first().is_some_and(looks_like_document);
            for hit in hits.into_iter().take(self.pages_per_query) {
                if pages.len() >= self.max_pages_total {
                    return;
                }
                if documents_only && has_documents && !looks_like_document(&hit) {
                    continue;
                }
                if !seen.insert(hit.url.clone()) {
                    continue;
                }
                let started = Instant::now();
                let fetched = self.fetcher.fetch(&hit.url, PAGE_CHARS).await;
                self.stage(
                    "Reading a source",
                    "ResearchEngine._fetch",
                    started.elapsed().as_secs_f64(),
                );
                // Anchor discipline at the page level too: a result can match the
                // query's generic words and still be about a different entity.
                // Only a genuinely resolved name is worth enforcing; a fallback
                // returns the concept unchanged and would starve an ordinary topic.
                let entity = &self.last_entity;
                let resolved_name = !entity.is_empty()
                    && casefold(py_strip(entity)) != casefold(py_strip(&self.last_concept))
                    && is_proper_name(entity);
                let haystack = format!("{} {} {}", hit.title, hit.snippet, fetched.text);
                if resolved_name && !fetched.text.is_empty() && !entity_in_text(entity, &haystack) {
                    tracing::debug!(
                        "dropping page that never names the anchor entity '{}': {}",
                        head(entity, 80),
                        hit.url
                    );
                    continue;
                }
                pages.push(Page {
                    level,
                    query: query.clone(),
                    title: hit.title,
                    url: hit.url,
                    snippet: hit.snippet,
                    text: fetched.text,
                    is_pdf: fetched.is_pdf,
                    ocr: fetched.ocr,
                    ocr_error: fetched.ocr_error,
                    content_type: fetched.content_type,
                    scholarly: None,
                });
            }
            for sub in &node.sub_queries {
                if pages.len() >= self.max_pages_total {
                    return;
                }
                self.crawl_node(sub, pages, seen).await;
            }
        })
    }

    /// `crawl_plan`: the plan's strategies, in order, up to the page ceiling.
    pub(crate) async fn crawl_plan(&mut self, plan: &Plan) -> Vec<Page> {
        let (mut pages, mut seen) = (Vec::new(), HashSet::new());
        for strategy in &plan.strategies {
            if pages.len() >= self.max_pages_total {
                break;
            }
            self.crawl_node(strategy, &mut pages, &mut seen).await;
        }
        pages
    }

    /// `_crawl_queries`: pages for plain queries, sharing `seen` when given.
    pub(crate) async fn crawl_queries(
        &mut self,
        queries: &[String],
        seen: &mut HashSet<String>,
    ) -> Vec<Page> {
        let mut pages = Vec::new();
        for query in queries {
            if pages.len() >= self.max_pages_total {
                break;
            }
            let node = Strategy {
                query: query.clone(),
                ..Strategy::default()
            };
            self.crawl_node(&node, &mut pages, seen).await;
        }
        pages
    }

    /// `_crawl_within`: no more than `page_cap` pages, without changing the ceiling.
    pub(crate) async fn crawl_within(
        &mut self,
        queries: &[String],
        seen: &mut HashSet<String>,
        page_cap: usize,
    ) -> Vec<Page> {
        if page_cap == 0 {
            return Vec::new();
        }
        let previous = self.max_pages_total;
        self.max_pages_total = previous.min(page_cap);
        let pages = self.crawl_queries(queries, seen).await;
        self.max_pages_total = previous;
        pages
    }

    /// `_scholarly`: open-access papers for the run's own queries.
    ///
    /// The web scrapers are the fragile half of research: an engine that is
    /// rate-limited returns nothing and a run reports that the subject has no
    /// sources. OpenAlex answers the same question over a documented API and
    /// carries the open-access PDF link.
    async fn scholarly(
        &mut self,
        queries: &[String],
        seen: &mut HashSet<String>,
        page_cap: usize,
    ) -> Vec<Page> {
        let mut pages = Vec::new();
        if page_cap == 0 {
            return pages;
        }
        for query in queries.iter().take(3) {
            if py_strip(query).is_empty() {
                continue;
            }
            let hits =
                websearch::openalex_with(&self.http, &self.endpoints(), query, page_cap.max(4))
                    .await;
            for hit in hits {
                if pages.len() >= page_cap {
                    return pages;
                }
                if !seen.insert(hit.url.clone()) {
                    continue;
                }
                let started = Instant::now();
                let fetched = self.fetcher.fetch(&hit.url, PAGE_CHARS).await;
                self.stage(
                    "Reading a source",
                    "ResearchEngine._fetch",
                    started.elapsed().as_secs_f64(),
                );
                if py_strip(&fetched.text).is_empty() {
                    continue;
                }
                pages.push(Page {
                    level: 1,
                    query: query.clone(),
                    title: hit.title,
                    url: hit.url,
                    snippet: hit.snippet,
                    text: fetched.text,
                    is_pdf: fetched.is_pdf,
                    ocr: fetched.ocr,
                    ocr_error: fetched.ocr_error,
                    content_type: fetched.content_type,
                    scholarly: Some(Scholarly {
                        doi: hit.doi.unwrap_or_default(),
                        year: hit.year,
                        venue: hit.venue.unwrap_or_default(),
                    }),
                });
            }
        }
        pages
    }

    /// `_ensure_pdf_sources`: a best-effort lane that adds PDF sources until the
    /// target is met.
    ///
    /// The page ceiling is a cost bound, not a promise that the first plan found
    /// documents. Each round is capped, the overflow is bounded by
    /// `pdf_rescue_page_budget`, a shortfall is logged rather than hidden, and a
    /// shortfall never loops: at most four rounds.
    pub(crate) async fn ensure_pdf_sources(
        &mut self,
        mut pages: Vec<Page>,
        concept: &str,
    ) -> Vec<Page> {
        let target = self.min_pdf_sources;
        if target == 0 {
            return pages;
        }
        let mut current = unique_pdf_count(&pages);
        if current >= target {
            return pages;
        }
        let mut seen: HashSet<String> = pages
            .iter()
            .filter(|p| !p.url.is_empty())
            .map(|p| p.url.clone())
            .collect();
        let (previous_ceiling, previous_per_query) = (self.max_pages_total, self.pages_per_query);
        let hard_ceiling = previous_ceiling + self.pdf_rescue_page_budget;
        self.max_pages_total = hard_ceiling;
        // The rescue lane is a targeted search for documents, so it may look at
        // more hits per query than the general lane; the page cap bounds fetches.
        self.pages_per_query = previous_per_query.max(self.pdf_rescue_hits_per_query);
        // The scholarly lane runs first: an API that hands back the open-access
        // PDF beats a search backend that may be rate-limited.
        self.document_hunt = true;
        let plan_queries = if self.plan_queries.is_empty() {
            vec![concept.to_string()]
        } else {
            self.plan_queries.clone()
        };
        let scholarly = self
            .scholarly(&plan_queries, &mut seen, 2.max((target - current) * 2))
            .await;
        self.document_hunt = false;
        if !scholarly.is_empty() {
            pages.extend(scholarly);
            current = unique_pdf_count(&pages);
            tracing::info!("scholarly lane added page(s): pdf_sources={current}/{target}");
        }
        let mut attempts = 0;
        // Only the scraping half is optional: without dorking there are no
        // `filetype:` queries to run, so the loop has nothing to do.
        while self.dork && current < target && attempts < 4 && pages.len() < hard_ceiling {
            let queries =
                pdf_rescue_queries(&self.plan_queries, &self.last_entity, concept, attempts);
            let remaining = hard_ceiling - pages.len();
            if queries.is_empty() || remaining == 0 {
                break;
            }
            let cap = remaining.min(4.max((target - current) * 3));
            self.document_hunt = true;
            let added = self.crawl_within(&queries, &mut seen, cap).await;
            seen.extend(
                added
                    .iter()
                    .filter(|p| !p.url.is_empty())
                    .map(|p| p.url.clone()),
            );
            pages.extend(added);
            current = unique_pdf_count(&pages);
            tracing::info!(
                "pdf rescue attempt={} pdf_sources={current}/{target} pages={}",
                attempts + 1,
                pages.len()
            );
            // Every round counts against the budget, whether it added a page or not.
            attempts += 1;
        }
        self.max_pages_total = previous_ceiling;
        self.pages_per_query = previous_per_query;
        self.document_hunt = false;
        if current < target {
            tracing::warn!(
                "pdf shortfall: {current}/{target} PDF sources for {:?}; web pages still used",
                head(concept, 80)
            );
        }
        pages
    }

    /// `_dork_queries`: capped `filetype:pdf` variants of the plan's best queries.
    pub(crate) fn dork_queries(&self, queries: &[String], concept: &str) -> Vec<String> {
        dork_queries(queries, concept, self.dork, self.dork_queries)
    }

    /// `gap_queries`: ranked missing terms as at most `limit` anchored queries.
    pub fn gap_queries(
        &self,
        terms: &[String],
        entity: &str,
        limit: usize,
        per_query: Option<usize>,
    ) -> Vec<String> {
        gap_queries(terms, entity, limit, per_query)
    }

    /// `targeted_research`: one budgeted research round aimed at the terms the
    /// corpus lacks.
    ///
    /// Three ceilings the caller cannot raise: the query budget (`limit` may
    /// only lower it), the page budget, and the fact that it runs at all
    /// (`QUILL_GAP_RESEARCH`). `pages_per_query` and `max_pages_total` are
    /// tightened for the crawl and restored after it.
    pub async fn targeted_research(
        &mut self,
        terms: &[String],
        entity: &str,
        limit: Option<usize>,
        page_cap: Option<usize>,
        seen_urls: &[String],
    ) -> GapRound {
        let mut result = GapRound::default();
        if !coverage::gap_research_enabled() {
            result.skipped = "disabled: QUILL_GAP_RESEARCH is off".into();
            return result;
        }
        let query_budget = limit.map_or(coverage::gap_research_queries_budget(), |l| {
            l.min(coverage::gap_research_queries_budget())
        });
        let page_budget = page_cap.map_or(coverage::gap_research_pages_budget(), |c| {
            c.min(coverage::gap_research_pages_budget())
        });
        result.query_budget = query_budget;
        result.page_budget = page_budget;

        let ranked = ranked_terms(terms);
        result.terms = ranked
            .iter()
            .take(query_budget * GAP_TERMS_PER_QUERY)
            .cloned()
            .collect();
        result.queries = gap_queries(&ranked, entity, query_budget, None);
        if result.queries.is_empty() {
            result.skipped = "no terms reached a query".into();
            return result;
        }
        let mut known: HashSet<String> = seen_urls
            .iter()
            .filter(|u| !u.is_empty())
            .cloned()
            .collect();
        let previous = (self.pages_per_query, self.max_pages_total);
        self.pages_per_query = previous.0.min(page_budget);
        self.max_pages_total = previous.1.min(page_budget);
        let queries = result.queries.clone();
        let mut pages = self.crawl_queries(&queries, &mut known).await;
        (self.pages_per_query, self.max_pages_total) = previous;
        pages.truncate(page_budget);
        tracing::info!(
            "gap research: queries={} pages={} page_budget={page_budget}",
            result.queries.len(),
            pages.len()
        );
        result.pages = pages;
        result
    }
}

/// `_source_key`: the canonical identity of a source, DOI then title then URL.
/// The same paper is routinely served from three mirrors; counting URLs would
/// let one work satisfy the six-PDF target three times.
pub(crate) fn source_key(page: &Page) -> String {
    let doi = page.scholarly.as_ref().map_or("", |s| s.doi.as_str());
    let doi = py_strip(doi).to_lowercase();
    if !doi.is_empty() {
        return format!("doi:{doi}");
    }
    let lowered = page.title.to_lowercase();
    let title = super::text::re!(r"[^a-z0-9]+").replace_all(&lowered, " ");
    let title = py_strip(&title);
    if title.chars().count() >= 20 {
        return format!("title:{}", head(title, 160));
    }
    format!("url:{}", py_strip(&page.url).to_lowercase())
}

/// `_usable_pdf`: a PDF counts only when it produced enough text to be evidence.
pub(crate) fn usable_pdf(page: &Page, min_text: usize) -> bool {
    page.is_pdf && py_strip(&page.text).chars().count() >= min_text
}

/// `_unique_pdf_count`: distinct usable PDF sources.
pub fn unique_pdf_count(pages: &[Page]) -> usize {
    pages
        .iter()
        .filter(|page| usable_pdf(page, super::fetch::MIN_PDF_TEXT))
        .map(source_key)
        .collect::<HashSet<_>>()
        .len()
}
