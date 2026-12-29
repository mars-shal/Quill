# gui/quill-core/ - shared Rust core (crate `quill_core`)

## OVERVIEW
UI-free library for persistence (SQLite/sqlx), keyring secrets, export, import, providers, the Rust assistant pipeline (used by native), sidecar supervision (used by Tauri) and connectors. Consumed by BOTH `gui/src-tauri` (feature `tauri`) and `native/` (`quill-core = { path = "../gui/quill-core" }`). Earned this file: 33 files, own Cargo.toml, `error` referenced from 27 files; score 17.

## STRUCTURE
```
quill-core/
  src/lib.rs            # declares every module `pub mod`; flat one-file-per-domain
  src/providers/tests.rs  # 1048-line unit tests for providers.rs
  src/style/            # text.rs (pub(super) tally helpers) + tests.rs for style.rs
  tests/sidecar_start.rs  # integration test; own binary on purpose
```

## WHERE TO LOOK
| Task | Location |
|------|----------|
| Error type crossing IPC | `error.rs` `AppError`/`AppResult` (serialises as plain string) |
| DB pool, path, migrations | `db.rs` (`init_pool`, `apply_migrations`; WAL, synchronous FULL, FKs) |
| Documents CRUD + soft delete | `documents.rs` |
| Yjs update log, snapshots, compaction | `ydoc.rs` |
| Settings load/patch/normalise theme | `settings.rs` (1599) |
| Tags, links, boards, knowledge, mind maps, styles | `workspace.rs` (1510, ~20 referencing files) |
| HTML/PDF/DOCX/EPUB export, atomic writes | `export.rs` (1842; `export()` at ~1123) |
| Chat/sidecar HTTP wrappers (36 pub fns; Tauri only, native does not call the sidecar) | `chat.rs` |
| Assistant turns and routing (write, survey, rewrite, critique, research, explain, search, format, small talk) | `pipeline/` |
| Research, writing, concepts, claim audit, knowledge graph, prose | `research/`, `writing/`, `concepts.rs`, `audit.rs`, `knowledge_graph.rs`, `prose/` |
| Completion, questionnaire, concept card, transcription | `assist.rs` |
| Provider call | `llm.rs` |
| Prompt inspector, writing profile, citation check | `doctype.rs`, `style/`, `verify.rs` |
| Web search (DuckDuckGo, Bing, Wikipedia, OpenAlex) | `websearch.rs` (the older SearXNG client for Tauri is `search.rs`) |
| Attachment conversion (text, Markdown, HTML, DOCX, PDF, CSV, JSON, PPTX, XLSX, EPUB, ODT/ODS/ODP; legacy .doc/.ppt/.xls refused) | `convert.rs` |
| Token usage per day and model (`usage_daily`, native only) | `usage.rs` |
| Embeddings and OCR traits (ONNX impls live in `native/src/embed.rs`, `ocr.rs`) | `embed.rs`, `ocr.rs` |
| Provider registry, env seeding | `providers.rs`, `model_catalog.rs`, `openrouter.rs` |
| Keyring | `secrets.rs` |
| Python sidecar process (Tauri only) | `sidecar.rs` (`Supervisor`, `ensure_started`, `bundled_binary`) |
| Legacy `database.json` import | `legacy.rs` (`scan`, `run`, `summarise`) |
| Zip backup/restore (`"kahku-backup"` v1) | `backup.rs` |
| Dropbox/ORCID/Zotero | `connectors_*.rs` |
| Optional remote replica | `pocketbase.rs` |

## CONVENTIONS
- Free async functions, `pool: &SqlitePool` first, return `AppResult<T>`; entity-grouped names `list_x`/`save_x`/`delete_x`. No service structs.
- Migrations are NOT here: `sqlx::migrate!("../src-tauri/migrations")` embeds `gui/src-tauri/migrations/*.sql` at compile time. Moving that dir breaks this crate and `native/`.
- `tauri` is an optional feature (only adds `From<tauri::Error>`); native builds without it, so no WebKitGTK. Never import tauri outside that cfg.
- Pure-Rust deps only (rustls, printpdf, docx-rs, zip deflate) so all desktop targets share one lockfile.
- Yjs updates append-only, id = hash of (document_id, bytes), `ON CONFLICT DO NOTHING`; order by `rowid`, not `created_at` (second resolution ties).
- `AppError::Offline` = expected local-first state (sync server down, or sidecar down in the Tauri app), never a dialog-worthy error.
- Tests inline `#[cfg(test)]` per module; bigger suites in `<mod>/tests.rs`.
- Known drift: `export::export` and `chat::convert_document` return `Result<_, String>`, not `AppResult`.

## ANTI-PATTERNS
- Keys/passwords are never returned, logged or sent to the UI (`secrets`, `search`, `model_catalog`, `connectors_zotero`); PocketBase password used once for a token, never stored.
- Sync must never block local-first operation; offline status is never cached.
- `backup::restore` never replaces `quill.db` and never touches keychain/secret files.
- An interrupted export must never destroy the existing file (temp file in same dir, fsync, rename); unknown marks keep their text.
- `tests/sidecar_start.rs` uses a shell stand-in serving `/health`, never the real `api.py`; supervisor reads process-wide env.
- Connectors repeat status/connect/disconnect/test with no shared trait; copy the nearest one rather than inventing a fourth shape.

## COMMANDS
```bash
cargo test -p quill-core -- --test-threads=3     # CI (native.yml)
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```
