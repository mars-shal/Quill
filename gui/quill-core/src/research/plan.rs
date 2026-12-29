//! The planner: resolve the concept to a named entity, then ask for a nested
//! query plan anchored on it.
//!
//! A run about "the stadium of Rome" once produced the plan query "history
//! Stadium of Rome", no monument named at all, and the corpus came back with
//! stadium demolitions, windmill paintings and a sales platform. Every
//! downstream fabrication followed from that one unresolved anchor, so the
//! entity is confirmed by a search before it anchors anything, and a name the
//! user typed outranks one found in result titles.

use serde_json::Value;

use super::entity::{
    attested_entity, entity_confirmed, entity_in_text, prompt_comparison, shares_subject,
    usable_entity,
};
use super::prompts::{ENTITY_SYSTEM, PLAN_SYSTEM};
use super::queries::{anchor, usable_query};
use super::text::{audit_text, head, parse_json_like};
use super::types::{Plan, Strategy};
use super::{personas, ResearchEngine};
use crate::error::AppResult;
use crate::verify::py_strip;
use crate::workspace;

/// Bump to invalidate every cached entity anchor when confirmation changes.
pub(crate) const ENTITY_CACHE_VERSION: &str = "v3";

/// Python's `bool(value)` for a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `str.rstrip(".,:;|").strip()`.
fn tidy_name(entity: &str) -> String {
    py_strip(py_strip(entity).trim_end_matches(['.', ',', ':', ';', '|'])).to_string()
}

fn py_bool(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}

impl ResearchEngine<'_> {
    /// Reports one resolver decision, as the `entity resolution:` log line the
    /// sidecar's tap turned into an `entity` event.
    fn entity_decision(&mut self, message: &str) {
        tracing::info!("entity resolution: {message}");
        self.emit(
            "entity",
            serde_json::json!({
                "step": format!("Resolved {}", head(message, 80)),
                "detail": head(message, 200),
            }),
        );
    }

    /// `_resolve_entity`: a vague concept resolved to a canonical named entity,
    /// or the concept itself when nothing confirms a name.
    pub(crate) async fn resolve_entity(
        &mut self,
        concept: &str,
        prompt: &str,
    ) -> AppResult<String> {
        // The cache is versioned: a hit short-circuits every confirmation below.
        let key = py_strip(concept).to_lowercase();
        if let Some(pool) = self.store {
            let cached = workspace::research_entity(pool, ENTITY_CACHE_VERSION, &key).await?;
            if let Some(cached) = cached.filter(|c| !c.trim().is_empty()) {
                tracing::info!(
                    "entity provenance: origin=cache-hit (not re-verified this run) entity='{}' concept='{}'",
                    head(py_strip(&cached), 120),
                    audit_text(concept, 80)
                );
                return Ok(py_strip(&cached).to_string());
            }
        }

        let parsed = personas::model(self.provider, concept, ENTITY_SYSTEM)
            .await
            .ok()
            .and_then(|reply| parse_json_like(&reply));
        let mut entity = parsed
            .as_ref()
            .and_then(|map| map.get("entity"))
            .filter(|v| truthy(Some(v)))
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            .map(|s| py_strip(&s).to_string())
            .unwrap_or_default();
        if entity.is_empty() {
            entity = py_strip(concept).to_string();
        }
        entity = head(&entity, 120);

        // Confirm before anchoring: the model alone resolved "demolition of a
        // stadium in Rome" to a marble stadium by the Olympic Stadium, and one
        // confirming search catches that class of confident misidentification.
        let ambiguous = parsed
            .as_ref()
            .is_some_and(|map| truthy(map.get("ambiguous")));
        let hits = if entity.is_empty() {
            Vec::new()
        } else {
            self.search(&format!("{entity} {concept}")).await
        };
        if hits.is_empty() {
            self.entity_decision(&format!(
                "{} -> FALLBACK (no search results; keeping concept)",
                head(concept, 80)
            ));
            return Ok(py_strip(concept).to_string());
        }

        let mut attested = attested_entity(&hits);
        if !attested.is_empty() && !shares_subject(&attested, &[&entity, concept, prompt]) {
            self.entity_decision(&format!(
                "rejecting title phrase '{}' for {:?} (shares no subject with the request)",
                audit_text(&attested, 80),
                head(concept, 80)
            ));
            attested.clear();
        }
        if !attested.is_empty() && !usable_entity(&attested) {
            self.entity_decision(&format!(
                "rejecting generic title phrase '{}' (not an entity)",
                audit_text(&attested, 80)
            ));
            attested.clear();
        }
        let confirmed = entity_confirmed(&entity, &hits);

        // Prompt-vs-anchor comparison: puts both texts and the anchor on one
        // line, so "the user never said this" is answerable from the log alone.
        let compared = tidy_name(&entity);
        let comparison = prompt_comparison(&compared, concept, prompt);
        tracing::info!(
            "entity prompt comparison: prompt='{}' concept='{}' entity='{}' in_prompt={} in_concept={} verdict={}",
            if prompt.trim().is_empty() { "<none supplied>".to_string() } else { audit_text(prompt, 240) },
            audit_text(concept, 120),
            audit_text(&compared, 120),
            comparison["in_prompt"].as_str().unwrap_or_default(),
            comparison["in_concept"].as_str().unwrap_or_default(),
            comparison["verdict"].as_str().unwrap_or_default(),
        );

        // With no name in the titles there is nothing to anchor to, so keep the
        // concept instead of trusting a model paraphrase.
        if ambiguous && attested.is_empty() {
            self.entity_decision(&format!(
                "{} -> FALLBACK (ambiguous, no attested entity in titles; keeping concept unchanged)",
                head(concept, 80)
            ));
            return Ok(py_strip(concept).to_string());
        }

        let mut from_titles = false;
        if !attested.is_empty() && (ambiguous || !confirmed) {
            // A name the user typed outranks a phrase found in result titles.
            if !ambiguous && !prompt.trim().is_empty() && entity_in_text(&entity, prompt) {
                self.entity_decision(&format!(
                    "keeping user-named '{}' over title phrase '{}'",
                    audit_text(&entity, 80),
                    audit_text(&attested, 80)
                ));
            } else {
                entity = attested.clone();
                from_titles = true;
            }
        } else if !confirmed {
            let top = if hits[0].title.is_empty() {
                "nothing"
            } else {
                &hits[0].title
            };
            self.entity_decision(&format!(
                "{} -> FALLBACK (no result names it; top was '{}')",
                head(concept, 80),
                head(top, 80)
            ));
            return Ok(py_strip(concept).to_string());
        } else if !prompt.trim().is_empty()
            && !entity_in_text(&entity, prompt)
            && !entity_in_text(&entity, concept)
        {
            // An invented name has its own Wikipedia page, so a search
            // "confirms" it; only the user's own words can catch that.
            self.entity_decision(&format!(
                "{} -> FALLBACK (anchor '{}' occurs in NEITHER the user prompt NOR the concept; keeping concept unchanged)",
                head(concept, 80),
                audit_text(&entity, 80)
            ));
            return Ok(py_strip(concept).to_string());
        }

        let titles = hits
            .iter()
            .take(4)
            .map(|hit| hit.title.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        // Headline punctuation ("Failure at Fidenae:") is pasted verbatim into
        // every plan prompt and query otherwise.
        entity = tidy_name(&entity);
        let origin = if from_titles {
            "result-titles (attested in 2+ hit titles, not from the model or the concept)"
        } else if entity_in_text(&entity, concept) {
            "user-supplied (the entity string occurs in the concept/user text)"
        } else {
            "model-generated (INVENTED: the entity string does NOT occur in the concept/user text)"
        };
        tracing::info!(
            "entity provenance: origin={origin} entity='{}' concept='{}' confirmed_by='{}' ambiguous={}",
            audit_text(&entity, 120),
            audit_text(concept, 80),
            audit_text(&titles, 150),
            py_bool(ambiguous)
        );
        if ambiguous {
            tracing::info!(
                "entity anchor risk: ambiguous=true, downstream planner queries will be anchored on '{}' (titles admitting other referents: '{}')",
                audit_text(&entity, 120),
                audit_text(&titles, 150)
            );
        }
        self.entity_decision(&format!(
            "{} -> {entity} confirmed by '{}' ambiguous={}{}",
            head(concept, 80),
            head(&titles, 150),
            py_bool(ambiguous),
            if !attested.is_empty() && ambiguous {
                " (resolved from result titles)"
            } else {
                ""
            }
        ));
        if let Some(pool) = self.store {
            workspace::save_research_entity(pool, ENTITY_CACHE_VERSION, &key, &entity).await?;
        }
        Ok(entity)
    }

    /// `planner`: the nested query plan for `concept`, every query anchored on
    /// the resolved entity and template text pruned.
    pub async fn planner(&mut self, concept: &str, prompt: &str) -> AppResult<Plan> {
        let entity = self.resolve_entity(concept, prompt).await?;
        self.last_entity.clone_from(&entity);
        let mut request = format!("{concept}\n\nThe subject is: {entity}");
        if !prompt.trim().is_empty() {
            // The distilled concept can drop a scope the reader actually named;
            // the planner sees the original request too.
            request.push_str(&format!("\n\nOriginal request:\n{}", py_strip(prompt)));
        }
        let reply = personas::model(self.provider, &request, PLAN_SYSTEM).await?;
        let main_search = || Plan {
            strategies: vec![Strategy {
                query: anchor(concept, &entity),
                goal: "Main search".into(),
                ..Strategy::default()
            }],
        };
        let Some(mut plan) = parse_json_like(&reply).and_then(|map| Plan::from_reply(&map)) else {
            return Ok(main_search());
        };

        fn anchor_all(strategies: &mut [Strategy], entity: &str) {
            for strategy in strategies {
                strategy.query = anchor(&strategy.query, entity);
                anchor_all(&mut strategy.sub_queries, entity);
            }
        }
        fn prune(strategies: Vec<Strategy>) -> Vec<Strategy> {
            strategies
                .into_iter()
                .filter(|strategy| usable_query(&strategy.query))
                .map(|mut strategy| {
                    strategy.sub_queries = prune(std::mem::take(&mut strategy.sub_queries));
                    strategy
                })
                .collect()
        }
        anchor_all(&mut plan.strategies, &entity);
        plan.strategies = prune(plan.strategies);
        if plan.strategies.is_empty() {
            tracing::warn!(
                "research planner: every model query was template text; using the anchored query"
            );
            return Ok(main_search());
        }
        tracing::info!(
            "anchored plan for {entity}: {:?}",
            plan.strategies
                .iter()
                .take(4)
                .map(|s| s.query.as_str())
                .collect::<Vec<_>>()
        );
        Ok(plan)
    }
}
