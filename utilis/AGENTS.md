# utilis/ - shared infra for the Python pipeline

## OVERVIEW
LLM client, rate limiting, storage, embeddings, parsing, grounding/verification, telemetry. 20 flat modules, ~6.9k LOC. Earned its file: score 14 (most-referenced code in the repo: `Agent` 16 importers, `timed` 12, `SqliteDatabase` 9, `Embedder` 6), distinct infra domain under `components/`.

## STRUCTURE
```
utilis/
├── *.py                  # flat modules, no __init__.py
└── test/                 # manual scripts (agents.py, inspect_tree.py), NOT unit tests
    └── testDocuments/    # theisus.md, theisus(1).md, theisus.docx fixtures
```

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| LLM calls, provider config | `model.py` `Agent` ~420 | persona methods `Nous`, `Oracle`, `atlas`, `Sage`, `MergeConcepts`, `Scout`, `Quill`, `Warden`; `_complete_cli` (`protocol: "cli"`): `base_url` is a command prefix (`opencode run`, `codex exec`, `claude -p`, `llm`), prompt is last argv |
| Credit / output-cap / missing-model errors | `model.py` 38-110 | `_is_credit_error`, `_credit_message` (tests import them) |
| Retry, RPM/TPM/TPD budget | `ratelimit.py` `run_with_retry`, `TokenBudget`, `LIMITER`, `RateLimitError`, `DailyQuotaExceeded` | env `QUILL_RPM`, `QUILL_TPM`, `QUILL_TPD`, `QUILL_RETRIES` |
| Structured LLM outputs | `pydanticModels.py` | `SageConcept`, `OracleDecision`, `ResearchPlan`, `ScoutReport`, `NousResponse`, `ConceptExtraction` |
| KV store | `store.py` `SqliteDatabase`, `open_store` | same interface as legacy `database.JsonDatabase`; path `QUILL_DB_PATH` (app-data in desktop) else `database/quill.db` |
| Call tracing / logs | `timing.py` `timed`, `logged`, `log_block`, `report`, `current_log_path` | writes timestamped files under `logs/` |
| Pause / resume / cancel | `generationControl.py` `checkpoint`, `use_control`, `GenerationCancelled` | gate checked at safe boundaries only |
| Generation ledger | `generations.py` `record_generation` | local JSONL first, optional POST to Convex |
| Import documents | `documentparser.py` `DocumentParser` | markitdown-based; heading tree |
| OCR for scanned PDFs | `ocr.py` `extract_pdf_text`, `OCRUnavailable` | RapidOCR primary, pytesseract optional (`ocr` extra) |
| Embeddings | `embeddings.py` `Embedder` | fastembed ONNX all-MiniLM-L6-v2; `EMBEDDING_MODEL`, `FASTEMBED_CACHE_DIR` |
| Source -> passage -> claim keys | `passages.py` `Source`, `build_passages`, `source_id` | DOI preferred, then canonical URL |
| Grounding of drafts | `grounding.py` `extract_claims`, `verify`, `strip_unverified` | |
| Citation / plagiarism / OSINT checks | `verification.py` `analyse_document`, `verify_citation`, `extract_dois` | Crossref, OpenAlex, ORCID, Wikidata, Wikipedia; backs `/verify` route |
| URL safety gate | `safety.py` `is_blocked_url`, `filter_urls` | registrable-host suffix match |
| Other signals | `coherence.py` `score_text`, `drift.py` `detect_drift`, `aidetect.py` `detect`, `style.py` `profile`, `coverage.py`, `knowledgeGraph.py`, `attachments.py` | |

## CONVENTIONS
- Module naming is mixed (`documentparser`, `generationControl`, `pydanticModels`, `knowledgeGraph`). Import exact names; never rename.
- `model.py` calls `load_dotenv()` before importing `ratelimit`, which builds its budget at import time. Keep that order.
- `Agent` reads provider config once in `__init__` from the GUI-resolved `config` block; env fallback exists only for standalone sidecar runs. Never capture `LLM_MODEL` as a default argument (the bug this class fixed).
- Underscore helpers imported by tests (`_reasoning_kwargs`, `_quota_message`, `_result_texts`, `_reference_lines`, `_credit_message`, `_is_credit_error`) are de-facto public.
- Telemetry is metadata only: prompt as SHA-256 + length; preview only with `QUILL_TELEMETRY_PROMPT=1`. Official builds default to the production `.convex.site` URL with a bundled token read from `build/convex_token.txt`.

## ANTI-PATTERNS
- Never copy prompt or document text into `record_generation` payloads; a failed Convex POST must be logged, never fail the run.
- `safety.py`: never substring-match whole URLs (`example.com/pornhub-news` must pass, `es.pornhub.com/...` must block).
- `coherence.py`: dictionary coverage is deliberately NOT a signal (measured useless).
- `drift.py:50`: a spread of years never fires the drift check; only a dominant period does. Keep threshold semantics.
- `generationControl`: never pause mid-HTTP-request; resume retries the same call so finished sections are never regenerated.
- `model.py` prompt text ("ALWAYS REMOVE"/"ALWAYS KEEP" ~133-140, "NEVER ask for a fact research can establish" ~1055) is prompt content; edit as prose, not code rules.
- `utilis/test/testDocuments/theisus(1).md`: main.py's `SOURCE_DOCUMENT` depends on this exact filename (parentheses included). Never rename or dedupe it against `theisus.md`; the two differ.

## HOTSPOTS
`documentparser.py` 1185, `model.py` 1108, `verification.py` 665, `drift.py` 509, `grounding.py` 508. api.py (repo root, 2147 lines) is the main consumer.
