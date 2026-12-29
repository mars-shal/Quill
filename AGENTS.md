# PROJECT KNOWLEDGE BASE

**Generated:** 2026-12-26
**Commit:** 62d1746
**Branch:** main

## OVERVIEW
kahku (code name Quill): local-first desktop editor for long-form writing with an in-document AI assistant. Two desktop apps (Tauri 2 + React in `gui/`, native Rust on the Rune toolkit in `native/`) share one Rust backend (`gui/quill-core`). The native app runs the whole assistant pipeline in Rust; the Tauri app still uses the Python pipeline sidecar (`api.py`).

## STRUCTURE
```
./
├── native/            # Rune desktop app `quill-native` (Rust 2024), see native/AGENTS.md
│   ├── src/           # flat module map, see native/src/AGENTS.md (+ doc/, editor/, mcp/)
│   ├── qa/            # web-parity generators + Xvfb window QA, see native/qa/AGENTS.md
│   ├── scripts/       # vendor-rune.sh, build-tools.sh, bundle.sh
│   └── vendor/rune/   # vendored Rune (git-ignored, fetched), own AGENTS.md
├── gui/               # Tauri app, see gui/AGENTS.md
│   ├── quill-core/    # shared Rust crate for BOTH apps, see gui/quill-core/AGENTS.md
│   ├── src-tauri/     # Tauri shell + SQL migrations, see gui/src-tauri/AGENTS.md
│   ├── src/           # React frontend, see gui/src/AGENTS.md (+ editor/, library/)
│   └── tests/         # node:test + jsdom suites, see gui/tests/AGENTS.md
├── components/        # pipeline engines, see components/AGENTS.md
├── utilis/            # pipeline infra (spelled utilis), see utilis/AGENTS.md
├── tests/             # offline Python script suites + tests/eval, see tests/AGENTS.md
├── web/               # marketing site (Vue 3), not the app UI, see web/AGENTS.md
├── convex/            # telemetry backend; functions in convex/convex/
├── backend/pocketbase # optional remote replica; local SQLite is canonical
├── scripts/           # live manual checks; scripts/searxng/settings.yml
├── api.py             # sidecar HTTP server (stdlib ThreadingHTTPServer, SSE progress)
└── main.py            # pipeline CLI
```

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Persistence, documents, settings, secrets, export | `gui/quill-core/src/` | change affects both apps: run both check sets |
| DB schema | `gui/src-tauri/migrations/` | embedded by `quill-core/src/db.rs` via `sqlx::migrate!("../src-tauri/migrations")` |
| Native UI | `native/src/` | Rune pin, patches and build.rs in `native/AGENTS.md` |
| Web UI | `gui/src/` | every Tauri `invoke` goes through `gui/src/platform/store.js` |
| Doc model shared by both editors | `native/src/doc/`, `gui/src/editor/` | Yjs fragment `quill-body`, y-prosemirror, UTF-16 offsets |
| Sidecar routes | `api.py` (`Handler` ~L1282, `_execute` ~L1209) | |
| Packaging native | `.github/workflows/native.yml`, `native/scripts/{build-tools,bundle}.sh` | build-tools.sh stages the embedding and OCR models into `native/target/tools` (no Python), bundle.sh bundles them; no sidecar. Tauri packages its sidecar via `gui/scripts/build-sidecar.py` and npm |
| Native vs Tauri feature gaps | `native/docs/parity.md` | unsupported content opens read-only, never lossy |
| MCP server / update signing | `native/src/mcp/`, `native/tools/quill-release` | quill-release is a separate cargo workspace |
| Interface languages (native) | `native/locales/` | CONTRIBUTING.md "Add an interface language" |
| CI | `.github/workflows/{native,linux,windows}.yml` | native.yml is paths-filtered |

## CODE MAP
| Symbol | Type | Location | Refs | Role |
|--------|------|----------|------|------|
| `AppError`/`AppResult` | type | gui/quill-core/src/error.rs | ~27 files | shared error type |
| `documents` | module | gui/quill-core/src/documents.rs | ~22 files | document CRUD for both apps |
| `workspace` | module | gui/quill-core/src/workspace.rs | ~20 files | workspace/library |
| `app::App` | struct | native/src/app.rs | ~45 importers | native app state |
| `doc::QuillDoc` | struct | native/src/doc/mod.rs | 34 refs | Yjs doc wrapper |
| `ui` / `theme::Theme` | module / struct | native/src/ui.rs, theme.rs | 41 / 34 files | native widget kit + palette |
| `backend::{Ctx, Apply}` | types | native/src/backend.rs | 14 files | native background work (`App::run`) |
| `mcp::Kahku` | struct | native/src/mcp/mod.rs | entry | MCP server (`quill-native mcp`) |
| store.js exports | module | gui/src/platform/store.js | ~22 importers | Tauri invoke seam + localStorage fallback |
| `TaskRouter` | class | components/orchestrator.py:1935 | main, api, ~12 tests | routes request to a `Task` verb |
| `Agent` | class | utilis/model.py:420 | 16 importers | LLM provider client |
| `Handler` | class | api.py:1282 | - | sidecar HTTP routes |

## CONVENTIONS
- Naming split: product/UI text says **kahku** (lowercase); crates, env vars (`QUILL_*`), identifier `app.quill.workspace`, `quill.db`, `quill-body`, release assets say Quill. Never rename persisted Quill names.
- Toolchains: native app Rust 1.99.1 via `RUSTUP_TOOLCHAIN=1.99.1` on every cargo call; Tauri app Rust 1.88+; Python 3.14 via uv (pyproject name `quill-new`).
- `native/Cargo.toml` has `quill-core = { path = "../gui/quill-core" }`; quill-core stays UI-free, `tauri` is an optional feature.
- Cross-tree coupling: `native/build.rs` reads `gui/public/fonts`; `native/qa/*.mjs` import from `gui/node_modules` and `gui/src/editor/useCollaborativeDocument.js`.
- Version 0.35.8 duplicated in gui/package.json, tauri.conf.json, and both Cargo.toml files: bump together.
- Python config via `QUILL_*` env; `.env` loaded in `utilis/model.py`.
- CI releases are numbered by run (`native-build-N`, `linux-build-N`); only pushes to main release.

## ANTI-PATTERNS (THIS PROJECT)
- NEVER edit `native/vendor/`: patch via `native/patches/*.patch`, re-fetch with `native/scripts/vendor-rune.sh`.
- NEVER move the Rune pin past `4cb7c47f` without tests: child `6240e0fd` panics.
- NEVER let MCP mode (`quill-native mcp`) write to stdout; MCP HTTP binds 127.0.0.1 only, with a bearer token.
- NEVER move or edit applied migrations in `gui/src-tauri/migrations/`: both apps run them.
- NEVER expose `api.py`'s port beyond a private network: no auth by design, one POST spends LLM quota.
- NEVER send prompt/document text in telemetry; a failed Convex POST never fails a run.
- NEVER hand-edit generated files: `native/**/*_cases.json`, `convex/convex/_generated/*`.
- SearXNG `settings.yml`: `search.formats` must include `json` (else 403, silently "no results").
- Clippy runs with `-D warnings` in both Rust apps.

## UNIQUE STYLES
- Web/native parity is enforced by generated case tables, not by review: change both editors and regenerate.
- Python tests are standalone scripts (`chk()` + `main()` + `SystemExit`), not pytest; tests import `_private` helpers, so treat their signatures as public.
- Mixed camelCase/PascalCase/snake_case Python module names are load-bearing imports; keep them.

## COMMANDS
```bash
uv sync                                                        # root Python env (sidecar), once
for f in tests/test_*.py; do uv run --frozen python "$f"; done # Python tests, as CI
bash native/scripts/vendor-rune.sh                             # once before first native build
(cd native && QUILL_DATA_DIR=/tmp/kahku RUSTUP_TOOLCHAIN=1.99.1 cargo run -- --seed-demo)  # native app, throwaway demo library; checks in native/AGENTS.md
gui/scripts/dev-sidecar.sh                                     # dev sidecar + SearXNG (uses scripts/searxng/settings.yml)
(cd gui && npm install && npm run tauri:dev)                   # Tauri app; checks in gui/AGENTS.md
# native packaging (embedding/OCR models + rune bundle) runs in .github/workflows/native.yml
docker compose up --build                                      # headless sidecar + SearXNG (cp .env.example .env)
```

## NOTES
- gui/README.md is stale (says React/TypeScript and MIT; code is plain JSX, license Apache-2.0).
- Search: the native app queries DuckDuckGo, Bing, Wikipedia and OpenAlex directly (`quill_core::websearch`). The Tauri app uses `127.0.0.1:8080` if something answers, else starts bundled `quill-searxng`, else Docker, else DDG/Bing scrapers.
- `main.py` loads `utilis/test/testDocuments/theisus(1).md`, which differs from `theisus.md` cited in comments.
- `tests/eval` needs network + Ollama; CI skips it.
- Native tests use local mock providers (`fake_services`, `fake_pipeline` in `native/src/app_tests.rs`) and `QUILL_WEBSEARCH_BASE`, `QUILL_VERIFY_BASE`, `QUILL_EMBED_MODEL_DIR`, `QUILL_OCR_MODEL_DIR`; native never starts a sidecar and sends no Convex telemetry. Never test against a real library.
