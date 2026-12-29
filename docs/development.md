# Development guide

Setup, commands and operating notes for both desktop apps and the Python
pipeline. For the short version, see the [README](../README.md). For the
workflow of sending a change, see [CONTRIBUTING.md](../CONTRIBUTING.md).

Internal identifiers (crate names, data folders, `QUILL_*` environment
variables) still say quill. The product is kahku.

## Requirements

- Node.js 20+ and npm
- Rust 1.88+ for the Tauri app ([rustup](https://rustup.rs)), Rust 1.99.1 for
  the native app
- [uv](https://docs.astral.sh/uv/) for the Python pipeline sidecar
- Linux, Tauri app: `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`,
  `librsvg2-dev`
- Linux, native app: `libxkbcommon`, `libwayland-client` and `libdbus-1`
  development files, plus a Vulkan driver (Mesa's lavapipe works without a GPU)

macOS and Windows need nothing extra for the Tauri app. If `cargo --version` is
not found after installing rustup, add
`[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"` to your shell profile.

## Tauri app (`gui/`)

Run `uv sync` at the repository root once. It creates the Python 3.14
environment the sidecar uses.

```bash
cd gui
npm install
npm run tauri:dev
```

This starts Vite on `http://localhost:1420`, compiles the Rust core and opens
the window. The first build takes a few minutes; later starts take seconds.

```bash
npm run dev              # browser only, no Rust core (localStorage fallback)
npm run build            # production frontend build
npm run sidecar:build    # package the Python pipeline as a sidecar binary
npm run build:desktop    # frontend + sidecar + search backend, the packaged-build path
npm test                 # unit, mocked-render and real-motion JS suites
npm run check:contrast   # theme and cover contrast gate
npm run check:rust       # rustfmt, clippy -D warnings and cargo tests
npm run check            # contrast, JS tests and Rust checks together
npm run verify           # persistence, legacy-import and export integration
npm run tauri:build      # platform installers, sidecar included
npm run tauri:build:fast # compile the binary only, skip installer packaging
npm run icon             # regenerate app icons from the brand mark
```

`npm run tauri:*` goes through `gui/scripts/tauri.sh`, which puts the rustup
toolchain on `PATH` first, so the commands work from IDE terminals and CI
runners that don't load your shell profile.

Where documents live:

- Linux: `~/.local/share/app.quill.workspace/quill.db`
- macOS: `~/Library/Application Support/app.quill.workspace/quill.db`
- Windows: `%APPDATA%\app.quill.workspace\quill.db`

Delete that folder to start from scratch. [`gui/README.md`](../gui/README.md)
describes the Tauri app's architecture, export pipeline and data model in full.

## Native app (`native/`)

Fetch Rune once, then build:

```bash
bash native/scripts/vendor-rune.sh   # into native/vendor/rune (ignored by git)
cd native
RUSTUP_TOOLCHAIN=1.99.1 cargo run
```

`QUILL_DATA_DIR=/tmp/quill-try cargo run -- --seed-demo` opens a throwaway
library with sample documents. [`native/README.md`](../native/README.md) covers
flags, headless screenshots, light mode, languages and the release and update
flow. [`native/docs/parity.md`](../native/docs/parity.md) tracks what the
native app has and what it lacks compared with the Tauri app.

## The native app's pipeline

The native app (`native/`) needs no Python, no sidecar and no SearXNG. The
assistant, research, long-form writing, the claim audit and attachment conversion
run in Rust in `gui/quill-core` (`pipeline`, `research`, `writing`, `concepts`,
`audit`, `assist`, `convert`, `websearch`), ported from the Python modules below
and checked against fixtures generated from them (`gui/quill-core/tests/fixtures`).
It calls the provider directly, searches DuckDuckGo, Bing, Wikipedia and OpenAlex,
and runs the same all-MiniLM-L6-v2 embedding model and PaddleOCR models through
ONNX Runtime. `native/scripts/build-tools.sh` stages those models into
`native/target/tools`, and `native/scripts/bundle.sh` bundles them.

## The Python sidecar (Tauri app)

In the Tauri app, the assistant and the long-form pipeline run behind `api.py`.
Packaged builds carry it as a PyInstaller sidecar (`quill-sidecar-<target-triple>`) through
Tauri's `externalBin`. The Rust supervisor starts it with the app's data
directory as its workspace, and chat starts it on first use if it isn't already
answering. Embeddings run locally through `fastembed` and ONNX with the
`all-MiniLM-L6-v2` model, which is fetched once into the app-data `fastembed`
cache. After that, inference stays on the machine.

`npm run sidecar:build` writes `gui/src-tauri/binaries/quill-sidecar-<target-triple>`.
`sidecar.rs` looks for it beside the app executable, then falls back to the
project `.venv` for development.

OCR for scanned PDFs lives in the optional `ocr` extra:

```bash
uv sync --extra ocr      # rapidocr, pypdfium2, pytesseract
```

The OCR tests skip themselves when no backend is installed.

Run the offline Python tests the way CI does:

```bash
for f in tests/test_*.py; do uv run --frozen python "$f"; done
```

`tests/eval` needs network access and models, so that folder is left out.

## Running on another machine

This section is about the Tauri app. The native app's bundle carries only the app
and its two model folders, and needs nothing else on the machine.

Only the app, the sidecar and the SearXNG server travel inside the AppImage.
Documents, settings and keys live in the per-user app-data directory.

1. Open the app. The Rust supervisor starts the bundled sidecar on a loopback
   port and waits for `/health`.
2. Connect a provider in onboarding, or enter an API key in
   **Settings > Assistant**. A local model or a CLI tool needs no key.
3. Search needs no setup. If nothing answers on `127.0.0.1:8080`, the app
   starts its bundled SearXNG (`quill-searxng`, an unmodified upstream build)
   and points the pipeline at it.
4. **Settings > System** reports the writing service, the search backend and
   the generation ledger separately, and offers the one action that fixes each.
5. Official builds report generation metrics and events to Convex. Development
   runs can set `QUILL_CONVEX_URL` and `QUILL_CONVEX_TOKEN`; without them,
   every run is still recorded locally to `generations.jsonl` / `events.jsonl`.

A machine without the bundled search binary but with Docker gets a
`quill-searxng` container, started on demand. With neither, research falls back
to the DuckDuckGo and Bing scrapers and the rest of the app is unaffected.

For a shared or headless install, the Compose stack runs the sidecar and
SearXNG together with restart policies. The desktop app can drive it through
`QUILL_API_URL`:

```bash
cp .env.example .env        # provider key + optional telemetry
docker compose up --build
```

## Generation metrics

Every long-form `WRITE` records one metadata row in
`output-api/generations.jsonl`: what ran, on which model, how long each stage
took, what evidence it had and how much it produced. The prompt is never
copied. The record stores its SHA-256 hash and length, and includes a
280-character preview only when `QUILL_TELEMETRY_PROMPT=1`.

Alongside that ledger, `events.jsonl` records every run lifecycle, chat turn,
timed tool call, model/provider attempt, HTTP action and error. Each event
carries the app version/source (Tauri or native), build channel, platform,
architecture and a per-install id, so installed copies are attributable to the
build that produced them. Model and chat events use SHA-256 hashes and lengths
instead of text; `QUILL_TELEMETRY_PROMPT=1` and `QUILL_TELEMETRY_CONTENT=1`
opt into short previews.

Both ledgers are posted to the Convex HTTP actions in
[`convex/convex/http.ts`](../convex/convex/http.ts) (`POST /generations`,
`POST /events`). Official Tauri and native build workflows carry the production
URL and bundle a write token injected from the `QUILL_CONVEX_TOKEN` CI secret
into the PyInstaller sidecar. Development runs fall back to
`build/convex_token.txt` (gitignored), `.env`, or the two environment
variables. See [`convex/README.md`](../convex/README.md). Failed posts go to a
bounded local outbox and retry in the background; telemetry never fails a run.

A real run (2026-11-23, a distributed student-records book):

| Metric | Value |
| --- | --- |
| Research | 15m 27s |
| Writing (10 sections) | 2m 33s |
| End to end | 26m 48s |
| Corpus | 103,378 chars |
| Sources | 32 retrieved, 21 relevant |
| Research quality | 0.599 |
| Output | 2,527 words, 17,237 chars |
| Writing model | `opencode-go/gpt-5.6-luna` |

The first pass used `opencode/big-pickle`, which took about 2m49s for the first
217-word section. With a 32-section plan that was roughly 90 minutes, so it was
stopped and its finished research corpus was reused for the 10-section run. The
end-to-end figure includes the aborted pass and the model switch.

## Verification of long-form runs

These checks run after, and partly during, generation. They are advisory: a
doubtful claim or citation is flagged, never silently rewritten or dropped.

- **Claim audit.** Each sentence-level claim is matched against the research
  corpus and labelled `consensus`, `single-source`, `unsupported` or
  `contradicted`. The report keeps the original prose and shows the verdicts
  beside it. `QUILL_CLAIM_JUDGE=1` adds a model pass on top of the lexical
  match.
- **Citation and reference quality.** Report, thesis and paper drafts get a
  References section built from the deduplicated research sources, preferring
  DOI-bearing and full-text sources. The body cites the same numbered list, and
  citations that point at a missing number are reported. DOI entries are
  resolved through Crossref and OpenAlex; URL-only entries are matched by title
  and reported as probable. Both carry the OpenAlex retraction flag and the
  journal's `2yr_mean_citedness`. `QUILL_CITATION_CHECK=1` enables the check
  for every report type; thesis and paper runs always run it.
- **Process visibility.** The library shows a thought-process trace, a prompt
  inspector for the exact prompt sent to each stage, and a concept card
  summarising how the run understood the brief.
- **Structure validation.** The planned report skeleton is validated before
  writing (required sections present, ordering and depth sane), and the draft
  is checked against the same schema afterwards. A missing section is recorded
  in the write gate and shown in the trace, never filled with invented prose.
- **Research floor.** `QUILL_MIN_PDF_SOURCES` (default `6`) sets how many PDF
  sources research tries to fetch. `QUILL_DORK=0` turns off the dork-style
  query expansion used to reach primary documents.
- **Natural-voice review.** The originality report includes a craft signal for
  flat rhythm, repeated openings, stock transitions and uniform paragraphs. It
  is a readability report, not an authorship probability. Pipeline runs write it
  beside the draft as `output/<session>.style.md`.

## Third-party licenses

Packaged builds also carry [SearXNG](https://github.com/searxng/searxng), the
search backend, under AGPL-3.0-or-later. It is bundled unmodified: the app only
starts it and writes its settings file. The exact upstream commit and the
SHA-256 of the source archive are pinned in
[`gui/scripts/build-searxng.py`](../gui/scripts/build-searxng.py), which is the
corresponding-source reference for any binary built from it. The settings
written at run time are in `gui/src-tauri/src/search.rs`.
