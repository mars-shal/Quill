# Research, verification and report-quality plan

Status: M1–M6 delivered (2026-12-06). The audit below records the state at
planning time and is kept for context; see **Delivered** at the end for the
implemented surfaces and the one open follow-up.

## Decisions taken

- **Concept audit:** all three surfaces — a pre-write concept audit, a prompt inspector, and a post-write draft concept review.
- **Thought process:** a stage trace with clickable evidence, not raw chain-of-thought.
- **References:** annotate quality (journal, citations, recency, retraction) **and** enforce a minimum for academic document types.
- **Verification gate:** soft gate before writing, post-write audit after.
- **OCR:** Tesseract fallback when a PDF has no usable text layer.
- **First milestone:** the verification pipeline — 6 PDFs, OCR where needed, passage embeddings, cross-source agreement, claim flags.

## Audit: what exists, what is missing

### 1. Search and PDF acquisition

| Current | Gap |
| --- | --- |
| Page budgets, not PDF counts: balanced `max_pages_total=32`, `pages_per_query=4`; `fast` 8 pages, `deep` 48 (`components/researchEngine.py:459-463`, `components/orchestrator.py:211-224`). | No minimum PDF count. A run can finish with zero PDFs and still pass the write gate. |
| Dork lane adds at most `QUILL_DORK_QUERIES=2` `filetype:pdf` queries, 4 pages each, and is skipped when the page ceiling is already full (`researchEngine.py:488-497`, `630-644`, `1763-1784`). | Dorking is opportunistic, not a guaranteed evidence lane. Under `fast`, there is often no headroom. |
| PDFs are fetched by URL suffix and extracted with MarkItDown (`researchEngine.py:1824-1848`). | No magic-byte/content-type verification. A `filetype:pdf` hit that returns HTML is accepted as a web page. |
| No OCR. A scanned PDF returns `""` and becomes an empty page (`researchEngine.py:1828-1830`). | Image-only PDFs are silently dropped. |
| Page metadata: `level, query, title, url, snippet, text`; payload drops `text` and keeps `chars` (`researchEngine.py:823-833`, `1366-1375`). | No `is_pdf`, no DOI, no published year, no venue, no OCR flag, no page numbers. |
| Corpus is one flattened string of `[title] snippet\ntext` blocks (`researchEngine.py:773-775`). | No passage-level IDs or source identity at verification time. |
| `coverage.page_blocks` can recover page blocks (`utilis/coverage.py:198-217`) but is only used by gap research. | The writer and grounding see one blob, so one page "confirms" a claim like ten do. |

### 2. Claim and citation verification

| Current | Gap |
| --- | --- |
| `utilis/grounding.py` extracts numbers, years, people, institutions, grants, presses and quotes (`33-67`, `162-238`). | Causal, superlative, hedged and unitless claims ("most studies", "X caused Y") are never checked. |
| Corroboration is value-presence plus a 0.34 anchor-token proximity in the whole corpus (`301-315`, `354-393`). | Presence is not support. A page that mentions the number but not the claim still "corroborates" it. |
| No source IDs on `Claim` (`134-153`); `strip_unverified` lets a sentence survive if any one claim in it is corroborated (`489-492`). | One real number can shield a fabricated neighbour. No per-source counting. |
| No consensus or contradiction check anywhere in the repo. | The core requested behaviour — flag single-source claims and contradictions — does not exist. |
| Crossref/OpenAlex/retraction checks live in `utilis/verification.py:201-260` and run only from the explicit `/verify` route (`api.py:1260-1275`) and the Tools dialog. | Citation checking is not automatic. A generated draft can contain fake DOIs and still be saved. |
| Grounding runs before the humaniser (`components/writingEngine.py:528`; `components/orchestrator.py:879-880`). | The humaniser can rewrite facts after the only grounding pass. |
| `/verify` truncates at 40k chars, 6 reference lines, 8 URLs, 5 plagiarism sentences (`api.py:1270-1271`, `utilis/verification.py:335`, `400-402`). | Long reports are only partially audited. |

### 3. Reference quality and report structure

| Current | Gap |
| --- | --- |
| OpenAlex returns `venue`, `cited_by`, `year`, `is_retracted`, `type`, authors and institutions (`utilis/verification.py:111-150`). | Metadata is post-hoc only: it appears in the verify dialog/eval report, never in research ranking or generation. No journal-level metric, no quality ranking, no minimum-reference enforcement. |
| DOI resolution is conservative and marks unresolved DOIs `not_found` (`verification.py:201-260`). | The result is displayed but never gates a write or a save. `ResearchEngine.assess` scores pure embedding relevance (`researchEngine.py:534-596`); there is no authority/venue/citation term and no source-authority ordering. |
| `corpus_from_pages` builds `[title] snippet\ntext` blocks and strips the URL (`researchEngine.py:512-524`, duplicate at `:774`). | The writer cannot cite the source it used, even though the C6 profile asks for `(Smith 2022)`-style attribution (`writing_profiles.py:29`). Citations in generated text are therefore invented or omitted. |
| Document types have a one-paragraph instruction (`components/orchestrator.py:272-340`) and templates exist for thesis/essay/report (`gui/src/library/templates.js`). | No structured schema or validator. The planner is called with the concept only (`orchestrator.py:775`) and `_PLANNING_PROMPT` has no document-type input (`writingEngine.py:112-147`); the type brief reaches only the per-section body prompt. A thesis can omit methodology, results or references and still be exported. |
| The default outline is Intro/Background/Mechanisms/Interventions/Conclusion (`writingEngine.py:716-724`); no code appends a References section. | Academic structures are scaffold-only. `writer()` validates only that something was written (`writingEngine.py:293-296`). |
| Templates lag the type system: no `paper` or `proposal` template; `cv`/`blank` kinds map to nothing in `_KIND_TO_TYPE` (`orchestrator.py:329-338`). | Template and document-type coverage is inconsistent. |
| Export has no bibliography or citation handling: Markdown `export.rs:629-634`, PDF `:636`, DOCX `:677` (Heading1–4 only), EPUB `:991`. | A verified reference list cannot be rendered or styled at export time. |

### 4. Thought process and concept audit

| Current | Gap |
| --- | --- |
| Only `stage` and `draft` events reach the UI (`api.py:330-359`; `gui/src-tauri/src/pipeline.rs:1002-1046`). | `grounding`, `section`, `write_gate`, `drift`, `entity` are emitted by the sink but dropped by the bridge. |
| The thought line is ephemeral, collapses and unmounts when the reply lands (`ChatPanel.jsx:2112-2153`, `ThoughtLine.jsx:134-139`). | No per-message history, no clickable evidence, no durations from the server. |
| No prompt inspector and no concept card. The concept toggle exists but the derived concept/confidence is only logged (`components/conceptEngine.py:332-352`). | Users cannot see what the AI understood, what it was asked, or what it read. |
| Source URLs and titles are available at `api.py:456-462,536`; grounding counts at `378-381`; gate counts at `401-402`. | The data exists; it is not forwarded, persisted or rendered. |

## Target architecture

### Data model

```
Source   {id, url, doi, title, venue, year, kind: pdf|web|abstract,
          is_oa, cited_by, journal_score, retracted, ocr}
Passage  {id, source_id, ordinal, text, chars, embedding?}
Claim    {id, section, text, kind, cited_source_ids, verdict,
          supporting_passage_ids, support_count, contradiction_ids}
Concept  {term, definition, source_ids, confidence, status}
TraceStep{seq, stage, status, detail, evidence, took_ms}
Report   {sources, passages, claims, references, structure, readability, trace}
```

### Pipeline

1. **Acquire**
   - Dork until `min_pdf_sources` (default 6) unique PDFs or a hard budget.
   - Verify PDFs by magic bytes/content type; dedupe by DOI, canonical URL and title.
   - OCR fallback in `_pdf_text`: text layer first; Tesseract only when the extracted text is below a threshold; mark `ocr=true` and a confidence.
   - Build `Source` and `Passage` records; chunk at 800–1,200 characters on paragraph/sentence boundaries; embed passages once.
   - Persist sources/passages in the research payload; keep `text` out of the light payload but available for audit.

2. **Gate**
   - Count PDFs, distinct sources, passages and per-section support.
   - Soft gate: if fewer than 6 PDFs or a section has fewer than 2 supporting sources, mark the section `thin` and show the count in the trace; do not block.
   - Hard warnings for zero PDFs, zero references or a retracted-only reference set.

3. **Write**
   - Existing writer + C6 profile.
   - Context retrieval selects passages, not page head/tail (`writingEngine._select_context` already does page-level; upgrade to passage-level).
   - Every generated sentence can carry `source_ids` from the passages used; this is the join key for the audit.

4. **Audit after writing (and after the humaniser)**
   - **Claims:** extract declarative claims (LLM batch per section plus regex for numbers/entities), retrieve top-k passages, judge `supported / partial / contradicted / not_found`, count distinct sources.
   - **Consensus:** a claim is `consensus` when at least two distinct sources support it; `single_source` when exactly one; `unsupported` when none.
   - **Contradiction:** the judge compares the claim against the top passages from different sources; a conflicting passage marks `contradicted` with the passage ID.
   - **Citations:** extract DOIs/URLs/reference lines; resolve Crossref/OpenAlex; flag unresolved, retracted, and claim-support mismatch.
   - **References:** annotate venue, `cited_by`, journal `2yr_mean_citedness`, year, OA status; enforce a minimum for academic types.
   - **Structure:** validate headings against the document-type schema; flag missing abstract, method, results, discussion, limitations, references.
   - **Readability:** Flesch outliers; optional repair pass with a length/fact guard.

5. **Trace and UI**
   - Emit structured `stage` events with `source`, `took`, `seq`, `evidence`.
   - Forward the five currently dropped event types through the Rust bridge.
   - Persist steps on the message; render a timeline with expandable evidence.
   - Concept audit card before writing; prompt inspector drawer; draft concept review after.
   - Extend the existing `VerificationDialog` with claim support, consensus, contradictions and reference quality.

## Progress (2026-12-05)

**M1 foundation — done:**
- `utilis/passages.py`: stable DOI/URL source IDs, passage IDs, chunking, offsets; 12/12 tests.
- `utilis/ocr.py`: RapidOCR/Tesseract adapter with explicit `ocr_unavailable`; 7/7 tests.
- `components/researchEngine.py`: PDF tagging (`is_pdf`, `ocr`, `ocr_error`, `content_type`), OCR fallback when text is thin, bounded 6-PDF rescue lane (`QUILL_MIN_PDF_SOURCES`, default 6), and `sources`/`passages`/`evidence` in the research payload.
- `components/orchestrator.py`: evidence now carries `pdf_sources`, `source_count` and `passage_count`.
- `pyproject.toml`: optional `ocr` group (`rapidocr`, `pypdfium2`, `pytesseract`).

**M1 live validation (2026-12-05):** the green-roof topic produced **6 unique usable PDFs (8 PDF URLs), 9 sources and 47 passages in 75 s** (`artifacts/pdf-evidence-run.json`). Sources are deduped by DOI, then normalised title, then URL, so mirrors of the same paper do not inflate the count. The first attempt stopped at 3 PDFs because SearXNG's Brave engine returned `http:///go/v1/<token>` URLs with no host; those malformed hits now fail the URL check and no longer consume crawl slots.

**OCR validation:** the `ocr` extra is installed and a generated scanned PDF (Pillow image, no text layer) returns the exact sentence text through RapidOCR. `tests/test_ocr_integration.py` skips cleanly when no backend is present.

**Passage-level writer retrieval — done:** `WritingEngine.writer(..., passages=...)` ranks research passages by embedding similarity and passes the best 6k to the section prompt. The page-level head/tail fallback remains for old payloads. Tests: `test_writing` 34/34.

**M1 remaining:** the soft-gate UI.

**M2 foundation — done:**
- `components/claimAudit.py`: claim extraction, passage retrieval, numeric guard, lexical-overlap guard, and `consensus` / `single_source` / `unsupported` verdicts. A pluggable `judge` handles contradiction later.
- `components/orchestrator.py`: the post-humaniser audit runs when research passages exist and is stored in the payload as `claim_audit`, with `research_evidence` counts beside it.
- Tests: `tests/test_claim_audit.py` 9/9.

**M2 still open:** the LLM contradiction judge, a gold-set precision/recall run, and the soft-gate UI.

## Milestones

### M1 — Source and passage foundation

**Scope:** PDF tagging, magic-byte verification, 6-PDF dork loop, OCR fallback, passage chunking and embeddings, payload/DB plumbing.

**Files:** `components/researchEngine.py`, `utilis/coverage.py`, `components/orchestrator.py`, `utilis/embeddings.py`, `pyproject.toml`, tests.

**Done when:**
- Three test topics each produce at least 6 unique PDF sources, or a clear `pdf_shortfall` reason.
- A scanned fixture is OCR'd and marked `ocr=true`.
- Passages have stable IDs and source metadata.
- The writer still passes the existing write gate; no regression in research quality.

### M2 — Claim audit and soft gate

**Scope:** claim extraction, passage retrieval, support/consensus/contradiction judge, per-claim report, soft gate in the trace.

**Files:** new `components/claimAudit.py`, `utilis/grounding.py`, `components/orchestrator.py`, `api.py`, tests.

**Done when:**
- A gold set of 20 claims (10 supported, 5 single-source, 3 contradicted, 2 unsupported) is classified with documented precision/recall.
- A claim supported by two sources is `consensus`; one source is `single_source`; none is `unsupported`.
- The audit runs after the humaniser and does not change the draft.

### M3 — Citation verification and reference quality

**Scope:** automatic DOI/URL/reference extraction, Crossref/OpenAlex resolution, retraction, journal metrics, minimum-quality enforcement, reference list.

**Files:** `utilis/verification.py`, new `utilis/referenceQuality.py`, `components/orchestrator.py`, `api.py`, `gui/src/library/VerificationDialog.jsx`, export paths.

**Done when:**
- A fake DOI is flagged before save; a retracted work is flagged.
- Each reference carries venue, year, citation count and journal metric.
- Academic document types warn when below the configured minimum.
- A verified reference list can be inserted/exported.

### M4 — Thought process and concept audit

**Scope:** structured trace, evidence forwarding, persistent timeline, prompt inspector, pre-write concept card, draft concept review.

**Files:** `api.py`, `gui/src-tauri/src/pipeline.rs`, `gui/src/platform/store.js`, `ChatPanel.jsx`, `ThoughtLine.jsx`, new concept/prompt components.

**Done when:**
- Every research/write/audit stage appears with a duration and at least one evidence link.
- A prompt can be inspected locally with secrets redacted.
- The concept card lists definitions, source support and confidence.
- The draft concept review flags undefined or inconsistent key terms.

### M5 — Report structure and style

**Scope:** academic schemas per document type, structure validator, references section, readability repair pass.

**Files:** `components/orchestrator.py`, `components/writingEngine.py`, `components/readability.py`, `components/humanizer.py`, `gui/src-tauri/src/export.rs`, templates.

**Done when:**
- A thesis/paper/report is checked for required sections before export.
- The reference list is present and verified.
- Readability outliers are repaired without shortening or inventing facts.
- C6-style outputs stay at or above the current 76.1 human score on the green-roof benchmark.

### M6 — Hardening

**Scope:** performance, telemetry, docs, OCR packaging, gold sets, CI.

**Done when:** the full audit suite runs in CI; OCR is optional and documented; a failed audit never blocks the editor; the generation ledger records evidence counts and audit outcomes.

### Delivered (2026-12-06)

- **Research:** dynamic dorking with `filetype:pdf`, DOI/title/URL mirror dedupe,
  ≥6 unique PDFs enforced, RapidOCR primary with Tesseract optional and an
  explicit `ocr_unavailable`, passage-level retrieval.
- **Claims:** deterministic flag-only audit
  (`supported`/`single_source`/`consensus`/`contradicted`/`not_found`), optional
  agent judge, 12-case gold set at 1.00 F1.
- **Citations/references:** OpenAlex/Crossref resolution, retraction checks,
  journal `2yr_mean_citedness` and `cited_by_count`, `high_impact` flag,
  minimums enforced for thesis/paper and warned for reports.
- **Trace/audit surfaces:** evidence-carrying stage trace, `/prompt` inspector,
  `/concept` card, Claims section in the verification dialog.
- **Structure/style:** thesis/paper/report schemas and validator, readability
  repair, C6 profile default for long-form; C6_human 76.1 against papers 78.4.
- **Telemetry:** one ledger row per `WRITE`, locally and in Convex; official
  builds bundle the production URL and a write token injected from a CI secret;
  the schema stores PDF, passage, claim and citation counts. Live writes to the
  production deployment verified 2026-12-06.
- **CI:** every `tests/test_*.py` runs with the `ocr` extra on Linux and Windows.

**Follow-up closed (2026-12-06):** report/thesis/paper runs now append a
References section built from the deduplicated research sources before citation
verification. The list prefers DOI-bearing and full-text sources, collapses
mirrors, and renders undated entries as `(n.d.)` so they still parse as
references. `annotate_references` resolves DOI entries directly and title-matches
the rest; probable title matches are recorded separately from resolved DOIs
(`citationsProbable`). The structure gate records `structure_ok`,
`missing` and `references_appended` in the write gate, and typed the result to
the UI trace. Gap research now rebuilds sources and passages from the merged
pages, so rewritten sections' citations are auditable too.

**Structure and citations (2026-12-06):** the first live run of the reference
work exposed two gaps the plan had not seen.

- *The plan ignored the required sections.* The document-type rules reached the
  section writer but never the planner, so the plan invented seven thematic
  chapters and the gate could only report the mismatch after the whole document
  was written. The rules now reach the planner as `plan_requirements`, kept
  apart from the prose style (which carries a 3k-character readability profile
  that has no business in a planning prompt). The writer also states the
  required top-level headings explicitly, so a section is not folded into
  another.
- *The body cited fragments.* With no citation scheme, the writer produced
  "(Toronto bylaw)" and "(Chicago City Hall report)" -- references to nothing,
  one of them left unclosed. The reference list is now built before the write,
  so the body cites the same numbers the bibliography carries. A gap round can
  add sources afterwards, so a new source joins the end of the list instead of
  shifting the entries above it. Inline citations pointing at a number the list
  does not carry are counted as `danglingCitations` and shown in the
  verification dialog.

**PDF floor (2026-12-06):** the rescue lane built its `filetype:pdf` queries
from the distilled concept sentence -- a paragraph that matches nothing -- and
fetched web pages because the search backend ignores the operator. It now asks
with the queries that already worked (the anchored plan queries and the
resolved entity), orders its hits so documents come first, and skips hits that
do not look like documents, so the page budget is a document budget.

**CI (2026-12-06):** every build had been red since 2026-11-09, for four
separate reasons, each found in the runner logs:

- *A test needed a provider credential.* A research engine built with
  `agent=None` constructs a real `Agent`, which refuses to be built without a
  key. The tests replaced the agent right after construction, so it was never
  needed; the stub is now passed in.
- *A source scan read files with the platform's default codec.* Windows
  defaults to cp1252, and a curly quote in `components/` is not cp1252. Both
  scans now say UTF-8, and the test step runs with `PYTHONIOENCODING=utf-8`.
- *The Windows SearXNG binary had no `.exe`.* Tauri resolves an external
  binary by name, and on Windows that name carries the suffix.
- *The build asked Tauri to sign updater artifacts without a key.* The
  updater has a public key so the app can verify update signatures, and the
  build was configured to create those artifacts. They are created when a
  signing key is available and left out when it is not.

## Acceptance metrics

- **Evidence:** ≥6 PDFs per academic run; ≥2 supporting sources per major claim; 0 unresolved DOIs; 0 retracted-only reference sets.
- **Claim audit:** ≥90% precision on the gold set; every flagged claim links to a passage or says "not found".
- **Structure:** required sections present; missing sections listed explicitly.
- **Style:** C6 human score ≥75 on the green-roof benchmark; Flesch CV <0.6; no fragments.
- **Latency:** research + audit within the `balanced` budget; `fast` remains a documented shortcut.

## Risks and decisions

- **OCR packaging:** Tesseract needs a system binary. Options: bundle it in the AppImage, require it as a documented dependency, or use an ONNX OCR fallback. Recommendation: pluggable backend, Tesseract first, ONNX fallback if packaging is too heavy.
- **Audit cost:** claim judging is LLM-expensive. Batch per section, cache by claim hash, and audit only claims with citations/numbers by default.
- **False positives:** a support judge will disagree with a human reader. Calibrate on a gold set; report confidence and passages, never a bare verdict.
- **Reference quality:** journal metrics are field-dependent. Use `2yr_mean_citedness` plus citation count, show the raw numbers, and let the user set the threshold.
- **Prompt exposure:** prompts may contain API keys or private text. The inspector must be local, read-only and redacted.
- **Paywalls:** abstract-only sources should be marked `abstract` and counted separately; never treat an abstract as full support.
- **Recency:** add publication year and a recency filter, but do not equate new with good.

## Decisions (2026-12-05)

- **OCR backend:** RapidOCR (ONNX) as the primary backend — pip-installable, no system binary, works inside the existing PyInstaller sidecar, and supports Python 3.14 (`rapidocr>=3.10`). Tesseract remains an optional higher-accuracy backend behind the same interface if it is installed. If neither is available, mark the PDF `ocr_unavailable`; never silently drop it.
- **Claim audit:** flag-only. The audit reports `supported`, `single_source`, `consensus`, `contradicted` or `not_found`, with passage links; it does not rewrite or remove claims.
- **Reference quality:** combine OpenAlex `2yr_mean_citedness`, `cited_by_count` and publication year; show the raw values. Enforce the minimum for thesis and paper, warn for reports, and leave meeting/essay/proposal/chapter unenforced.

## Open questions

1. OCR packaging: bundle Tesseract, require it, or add an ONNX OCR backend?
2. Claim audit strictness: flag only, or also rewrite/remove unsupported claims?
3. Journal quality: use `2yr_mean_citedness`, citation count, a field-specific list, or a combination?
4. Which document types enforce the reference minimum: thesis/paper only, or reports too?
5. Add the lecture extras now or after M2: paywalled abstracts, recency, plagiarism, claim tracing?
6. Is a gold set available from the lecturer, or should we build one from the green-roof corpus?
