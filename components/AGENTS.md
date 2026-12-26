# components/ - Python writing pipeline engines

## OVERVIEW
Pipeline stages driven by `TaskRouter`: routing, research, concept distillation, section writing, audits. 14 flat modules, ~8.7k LOC. Earned its file: score 13 (106 top-level symbols, 38 public, imported by api.py, main.py and ~20 test files), distinct domain from `utilis/` infra.

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Classify a chat turn / request type | `orchestrator.py` 52-210 | `is_format_request`, `is_document_edit_request`, `is_document_question`, `looks_like_question`; `normalize_task_type` ~1885 |
| Route a task | `orchestrator.py` `TaskRouter` ~1935 | `route_task()`; one instance per provider block |
| Task verbs | `orchestrator.py` `Task` 499-1885 | `Write`, `Format`, `TemplateRewrite`, `ReWrite`, `Research`, `Critique`, `Search`, `SmallTalk`, `Explain`, session helpers |
| Document type inference | `orchestrator.py` `infer_document_type` ~414, `document_type_style` | thesis/paper trigger citation check |
| Web research | `researchEngine.py` `ResearchEngine` ~461 | planner -> crawl -> validate loop; `run`, `gap_queries`, `targeted_research` |
| Search providers | `researchEngine.py` `_searxng` ~1821, `_bing`, `_ddg`, `_http_get` ~1923 | all share `_http_get`; providers fail soft |
| Section writer | `writingEngine.py` `WritingEngine` 74 | planner -> per-section writer with running digest + word budget -> dedup |
| Master concept from source doc | `conceptEngine.py` `ConceptEngine` | embed-first; Sage LLM only for sections below cosine threshold |
| Claim audit | `claimAudit.py` `audit`, `extract_claims` | deterministic; LLM judge is a pluggable callback |
| Search inside the open draft | `documentSearch.py` | not web research; whole-document, deterministic |
| Bibliography from used sources | `references.py` `citation_guide` | never touches a draft that already has references |
| Required-section check | `structure.py` `validate` | heading normalisation, alias-aware |
| Readability / humanize / concept card | `readability.py`, `humanizer.py` `Humanizer`, `conceptAudit.py` `concept_map` | |
| Plagiarism review | `PlagiarismEngine.py` `PlagiarismEngine` | imported by orchestrator |
| Named sessions | `sessionManager.py` `SessionManager`, `slugify` | persisted via `utilis.store.SqliteDatabase` |
| Writing voice defaults | `writing_profiles.py` `default_writing_profile`; `writingEngine.NATURAL_VOICE_STYLE` | |

## CONVENTIONS
- Module names are mixed case on purpose (`researchEngine`, `PlagiarismEngine`, `writing_profiles`). Import by the exact filename; never rename to PEP 8 (api.py, main.py and tests import these paths).
- No `__init__.py`: namespace package, imported as `components.<module>` from repo root.
- Underscore helpers (`_env_flag`, `_merge_gap_research`, `_entity_confirmed`, `_usable_query`, `_is_informative`, `_format_chunks`) are imported directly by tests. Treat their signatures as public.
- Feature flags are read via `orchestrator._env_flag("QUILL_*")` (e.g. `QUILL_CLAIM_JUDGE`, `QUILL_CITATION_CHECK`, `QUILL_GAP_RESEARCH`, `QUILL_HUMANIZE`).
- Audits return evidence, not edits: `claimAudit`, `documentSearch`, `structure` never rewrite the draft.
- Long stages are wrapped with `utilis.timing.timed`; writer checks `utilis.generationControl` gates before each model call/section (pause/resume).
- api.py imports `writing_profiles`, `conceptAudit`, `claimAudit`, `humanizer` lazily inside handlers.

## ANTI-PATTERNS
- A chat turn must not read or write the reader's own document (`tests/test_chat_routing.py` guards it).
- Never route a template request through the task classifier (`test_template_format.py`).
- Never let search junk become the document subject (`test_safety.py`); entity must be confirmed (`_entity_confirmed`).
- `_searxng`: no doubled trailing slash, missing `content` must not raise, never raise on provider failure.
- A PDF shortfall must not loop forever (`test_pdf_evidence.py`).
- `humanizer.py`: never open a sentence with "This/These/It is/There is/We"; never merge paragraphs; a failed batch must not fail the run; discard a rewrite with worse AI-risk.
- `conceptAudit.py`: never add facts, examples, numbers or sources; the card must never block the write behind it.
- `PlagiarismEngine.py` review prompt: never pause to ask the user; always decide `done`.
- Changing `_http_get` signature: re-run `tests/test_searxng.py` (pins its three callers `_ddg`, `_bing`, `_fetch`).

## HOTSPOTS
`researchEngine.py` 2540, `orchestrator.py` 1990 (`Task` is a ~1400-line class), `writingEngine.py` 1181, `conceptEngine.py` 507. `conceptEngine.py:32,396` comments cite measurements on `theisus.md`, not the `theisus(1).md` main.py loads.
