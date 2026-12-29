//! A long-form write, from the reader's request to the written document: the part of
//! `Task._write` that drives the engine (what it passes in, what it reads back).
//!
//! Research, the concept and the open document arrive as plain `serde_json::Value`s shaped as
//! the Python receives them, so the caller can hand over the research payload as it is. The
//! stages `_write` runs around the writer (the gap research round, the humaniser, plagiarism,
//! the claim audit and the citation check) belong to their own modules; [`finalize_document`]
//! covers the two that read the writer's gate: the reference list and the structure check.

use serde_json::{json, Value};

use super::control::Control;
use super::engine::{EngineConfig, OnDraft, Progress, WritingEngine};
use super::plan::{source_plan, template_headings, template_outline_lines};
use super::prompts::{NATURAL_VOICE_STYLE, TEMPLATE_STYLE_RULES};
use super::{num_int, WritingResult};
use crate::chat::ResolvedProvider;
use crate::doctype::{
    default_writing_profile, document_type_style, infer_document_type, kind_to_type,
};
use crate::embed::Embed;
use crate::prose::py_str_or_empty;
use crate::prose::references::{
    append_references, build_references, citation_guide, DEFAULT_LIMIT, LONG_FORM_TYPES,
};
use crate::prose::structure::{ensure_sections, validate};
use crate::research::{evidence_of, research_note};
use crate::verify::py_strip;

/// What a write asks for besides its subject (`Task.Write`'s keyword arguments the engine
/// reads).
#[derive(Debug, Clone, Default)]
pub struct WriteOptions {
    /// The reader's request.
    pub prompt: String,
    /// `auto`, or a document type such as `thesis`, `paper` or `report`.
    pub document_type: String,
    /// A supplied template's heading outline; when present it is the plan.
    pub template_outline: String,
    pub natural_voice: bool,
    /// The reader's writing profile (with the knowledge-bank guidance the caller folded in).
    pub writing_profile: String,
    pub token_saving: bool,
    /// Overrides the per-section relevance floor (`QUILL_MIN_SECTION_SUPPORT`, default 0.4).
    pub min_section_support: Option<f64>,
}

/// A finished first pass: what the writer returned, and the engine that wrote it, which the
/// gap pass (`rewrite_sections`, `splice_document`) needs to continue from.
pub struct WriteRun<'a> {
    pub engine: WritingEngine<'a>,
    pub output: WriteOutput,
}

/// What `Task._write` reads back from the writer.
#[derive(Debug, Clone)]
pub struct WriteOutput {
    /// The document, before the humaniser and the later checks.
    pub markdown: String,
    /// The plan the writer followed.
    pub plan: Value,
    /// The titles of the reader's own headings when the plan came from them (`source_structure`).
    pub source_structure: Vec<String>,
    /// `template`, or the resolved document type (`""` when none applies).
    pub document_type: String,
    /// `WritingEngine.last_gate`.
    pub write_gate: Value,
    /// `WritingEngine.last_sections`, as dicts.
    pub sections: Vec<Value>,
    /// The numbered reference entries the body was told to cite.
    pub reference_entries: Vec<String>,
    /// The evidence numbers the write gate read.
    pub evidence: Value,
    /// The writer's instruction for a thin corpus, or `""`.
    pub research_note: String,
}

/// The style the writer follows: the document type's structure (or the template rules), the
/// natural-voice rules and the writing profile, joined as `_write` joins them.
pub(crate) fn compose_style(
    options: &WriteOptions,
    kind: &str,
    has_template: bool,
) -> (String, String) {
    let type_style = if has_template {
        TEMPLATE_STYLE_RULES
    } else {
        document_type_style(&options.document_type, kind, &options.prompt)
    };
    let mut parts: Vec<String> = Vec::new();
    if !type_style.is_empty() {
        parts.push(type_style.to_string());
    }
    if options.natural_voice {
        parts.push(NATURAL_VOICE_STYLE.to_string());
    }
    let custom = py_strip(&options.writing_profile);
    let profile = if custom.is_empty() {
        default_writing_profile(&options.document_type)
    } else {
        custom
    };
    if !profile.is_empty() {
        // The natural-voice prompt is a default, not a constraint: it asks for 8-12 word
        // sentences, which contradicts the readability profile.
        parts.push(format!(
            "Where the writing profile below conflicts with the rules above, follow the writing profile.\n{profile}"
        ));
    }
    (parts.join("\n"), type_style.to_string())
}

/// `Task._write`'s document type: `template` for a supplied outline, else the explicit type,
/// else what the request names, else what the open document's kind implies.
fn resolve_type(options: &WriteOptions, kind: &str, has_template: bool) -> String {
    if has_template {
        return "template".into();
    }
    let explicit = py_strip(&options.document_type).to_lowercase();
    if explicit.is_empty() || explicit == "auto" {
        let inferred = infer_document_type(&options.prompt);
        if !inferred.is_empty() {
            return inferred.to_string();
        }
        return kind_to_type(&py_strip(kind).to_lowercase())
            .unwrap_or("")
            .to_string();
    }
    explicit
}

/// Writes the document: plans it (or takes the reader's own headings, or a template's), makes
/// the plan carry the sections the genre requires, builds the reference guide the body cites,
/// and runs the section writer.
///
/// * `document` is the open document (`title`, `kind`, `sections` with their `blocks`),
/// * `concept` is the concept dict (`{"concept": ...}`),
/// * `research` is the research payload (`corpus`, `pages`, `quality`, `relevant_pages`,
///   `low_research`, `sources`, `passages`, `evidence`).
///
/// The run stops with [`WritingError::Cancelled`](super::WritingError::Cancelled) when the
/// reader stops it through `control`; a failed model call holds the run there (see
/// [`Control::interrupt`]) unless the control is unattended.
#[allow(clippy::too_many_arguments)]
pub async fn write_document<'a>(
    provider: &'a ResolvedProvider,
    control: &'a Control,
    embedder: &'a dyn Embed,
    document: &Value,
    concept: &Value,
    research: &Value,
    options: &WriteOptions,
    on_draft: OnDraft<'_>,
    progress: Progress<'_>,
) -> WritingResult<WriteRun<'a>> {
    let kind = py_str_or_empty(document.get("kind"));
    let topic = py_str_or_empty(concept.get("concept"));
    let template_outline = template_outline_lines(&options.template_outline).join("\n");
    let has_template = !template_outline.is_empty();

    let (style, type_style) = compose_style(options, &kind, has_template);
    let mut engine = WritingEngine::new(
        provider,
        control,
        embedder,
        EngineConfig {
            style,
            plan_requirements: type_style,
            token_saving: options.token_saving,
            min_section_support: options.min_section_support,
            ..Default::default()
        },
    );
    let resolved_type = resolve_type(options, &kind, has_template);

    let (mut plan, source) = if has_template {
        // The attached document's heading outline is the required plan; the planner does not
        // invent another structure.
        let titles = template_headings(&template_outline);
        (
            json!({ "plan": template_outline }),
            json!({ "sections": titles.iter().map(|t| json!({ "title": t, "claim": "" })).collect::<Vec<_>>() }),
        )
    } else {
        let planned = engine.planner(&topic, progress).await?;
        // The reader's own headings win over the planner's invented ones.
        let source = source_plan(document, &options.prompt);
        let plan = if source.as_object().is_some_and(|m| !m.is_empty()) {
            source.clone()
        } else {
            planned
        };
        (plan, source)
    };
    if LONG_FORM_TYPES.contains(&resolved_type.as_str()) {
        plan = ensure_sections(&plan, &resolved_type, &topic);
    }

    let corpus = py_str_or_empty(research.get("corpus"));
    let context = if corpus.is_empty() {
        topic.clone()
    } else {
        format!("{topic}\n\nRESEARCH:\n{corpus}")
    };
    let note = research_note(research);
    let evidence = evidence_of(research);

    // The reference list is built BEFORE the write, so the body cites the numbers the
    // bibliography carries.
    let sources: Vec<Value> = research
        .get("sources")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut reference_entries: Vec<String> = Vec::new();
    if LONG_FORM_TYPES.contains(&resolved_type.as_str()) {
        reference_entries = build_references(&sources, DEFAULT_LIMIT);
        engine.citations = citation_guide(&reference_entries);
    }

    let passages: Vec<Value> = research
        .get("passages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let markdown = engine
        .writer(
            &plan, &context, &note, &evidence, on_draft, &passages, progress,
        )
        .await?;

    let output = WriteOutput {
        markdown,
        plan,
        source_structure: source
            .get("sections")
            .and_then(Value::as_array)
            .map(|sections| {
                sections
                    .iter()
                    .map(|s| py_str_or_empty(s.get("title")))
                    .collect()
            })
            .unwrap_or_default(),
        document_type: resolved_type,
        write_gate: engine.last_gate().clone(),
        sections: engine
            .last_sections()
            .iter()
            .map(|s| s.to_value())
            .collect(),
        reference_entries,
        evidence,
        research_note: note,
    };
    Ok(WriteRun { engine, output })
}

/// The reference list and the structure gate `_write` runs on the finished document, after the
/// humaniser: appends the References section a long-form genre expects and records, in the
/// write gate, whether the required sections are present. Returns the document, the reference
/// report and the structure verdict (`None` for a genre without required sections).
///
/// A missing section is reported, never filled with invented prose.
pub fn finalize_document(
    output: &mut WriteOutput,
    written: &str,
    sources: &[Value],
) -> (String, Option<Value>, Option<Value>) {
    let long_form = LONG_FORM_TYPES.contains(&output.document_type.as_str());
    if !long_form || py_strip(written).is_empty() {
        return (written.to_string(), None, None);
    }
    let (document, references) = append_references(
        written,
        sources,
        &output.document_type,
        DEFAULT_LIMIT,
        Some(&output.reference_entries),
    );
    let Ok(mut structure) = validate(&document, &output.document_type) else {
        return (document, Some(references), None);
    };
    let missing = structure["missing"].clone();
    let references_missing = missing
        .as_array()
        .is_some_and(|m| m.iter().any(|s| s == "References"));
    structure["references_missing"] = json!(references_missing);
    if let Some(gate) = output.write_gate.as_object_mut() {
        gate.insert("structure_ok".into(), structure["ok"].clone());
        gate.insert("structure_missing".into(), missing);
        gate.insert(
            "references_appended".into(),
            json!(num_int(references.get("appended"))),
        );
    }
    (document, Some(references), Some(structure))
}
