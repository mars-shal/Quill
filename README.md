<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/assets/brand/kahku-horizontal-inverse.svg">
    <img src="gui/public/brand/kahku-horizontal-color.svg" alt="kahku" width="260">
  </picture>
</p>

<p align="center">
  A desktop editor for long-form writing, with the AI assistant inside the text instead of in a separate chat window.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-1A1A1A"></a>
  <a href="https://github.com/mars-shal/Quill/actions/workflows/native.yml"><img alt="Native build" src="https://github.com/mars-shal/Quill/actions/workflows/native.yml/badge.svg"></a>
  <a href="https://github.com/mars-shal/Quill/actions/workflows/linux.yml"><img alt="Linux build" src="https://github.com/mars-shal/Quill/actions/workflows/linux.yml/badge.svg"></a>
  <a href="https://github.com/mars-shal/Quill/actions/workflows/windows.yml"><img alt="Windows build" src="https://github.com/mars-shal/Quill/actions/workflows/windows.yml/badge.svg"></a>
  <img alt="Platforms: Linux, macOS, Windows" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-1A1A1A">
</p>

<p align="center">
  <img src="docs/media/editor-light.png" alt="The kahku editor open on a draft called Field Notes on Tidal Light, with the section outline on the left and the assistant on the right" width="900">
</p>

## Why kahku

Most writing tools keep the page and the assistant in two places. You copy a
paragraph out, paste an answer back and lose your place. kahku puts the
assistant next to the draft it is helping with: it reads the document you have
open, and you decide what goes back into the page.

Your documents stay on your machine, and the editor works fine offline when no
model is connected. You choose the model: a local one such as Ollama, or a
hosted provider with your own key.

## Features

- **Library.** Documents sit in a shelf with labels, status filters, search, grid and list views. Every page that starts empty says what it is for and offers its one next step.
- **Editor.** Headings, lists, quotes, tables, images, formulas, a document outline, and Editing, Suggesting and Viewing modes with icon-only controls, with a toolbar grouped like Word's: font colour and highlight palettes, superscript and subscript, change case, alignment, line spacing, indent and a format painter, centred when it fits and scrollable when narrow.
- **Markdown.** Edit any document as Markdown, or keep it in step with a `.md` file on disk.
- **Boards and mind maps.** Each document has a board of cards with notes, links, colours and pictures, and mind maps lay ideas out around a central thought.
- **Links and knowledge.** Save references and notes, sources and quotes, per document or shared, and the assistant draws on them as it writes.
- **Assistant.** Per-document conversations that see the current draft, accept attachments and voice notes, write in your own writing style and can write back into the page. Replies render Markdown, suggest edits through a word-level RewriteDiff review with accept, reject and undo, show sources as a collapsible SourceStack, offer smart insert that compares the draft and adds only missing blocks, and show dimmed GhostComplete suggestions inline next to the caret in both the editor and composer. While a turn runs, Send morphs into Stop.
- **Agents and collaboration.** A built-in MCP server lets outside agents read and edit your library. When one edits the open document you see its cursor, its changes as they land, and a word-by-word review to keep or undo them.
- **Any provider.** Local CLIs and servers such as Ollama, or hosted keys for OpenAI, Groq, OpenRouter, Puter, DeepSeek and Mistral, each set up step by step. Keys are kept in the operating system's credential store.
- **Connectors.** Zotero, ORCID and Dropbox.
- **Version history, comments and suggestions.**
- **Local-first storage.** SQLite and Yjs, with export to PDF, EPUB, DOCX, HTML and Markdown, and whole-library backups you can restore.
- **Long-form generation.** A research and writing pipeline searches the web, reads sources (scanned PDFs too), plans sections, writes a draft and audits its claims and citations. The native app runs it in Rust; the Tauri app runs the Python version.
- **Themes.** Light, dark or system, with curated presets (Paper, Sepia, Nord, Dracula, Catppuccin, Rose Pine and more) and your own themes, made with a live preview.

The native app adds five interface languages, including right-to-left Arabic, and works down to a 600-point window.

<p align="center">
  <img src="docs/media/library-light.png" alt="The kahku library showing six documents as cards" width="440">
  <img src="docs/media/settings-appearance-dark.png" alt="Settings, Appearance page in dark mode with the dark theme list" width="440">
</p>

<p align="center">
  <img src="docs/media/board-light.png" alt="A document's board with Ideas, Research and Drafting columns of cards with pictures, notes and links" width="440">
  <img src="docs/media/mind-map-light.png" alt="A mind map with a central idea, coloured branches and ideas with pictures" width="440">
</p>

<p align="center">
  <img src="docs/media/editor-colours-light.png" alt="The editor's font colour palette open over the toolbar, with theme colours, standard colours and a hex field" width="440">
  <img src="docs/media/provider-setup-light.png" alt="The guided setup for Groq, on its Connect step, with a link to the key page and a field for the key" width="440">
</p>

## Download

Builds are published on [GitHub Releases](https://github.com/mars-shal/Quill/releases)
by the CI workflows on every push to `main`. They are numbered by CI run, not
versioned, and there is no stable release yet.

| App | Release tags | Packages |
| --- | --- | --- |
| Native (Rune) | `native-build-<run>`, `native-latest` | Linux AppImage and `.deb`; macOS (Apple Silicon) `.dmg`; Windows `.zip` |
| Tauri | `linux-build-<run>`, `windows-build-<run>` | Linux AppImage, `.deb` and `.rpm`; Windows `.msi` and `.exe` installer |

The Tauri app has no macOS build in CI. Automatic updates in the native app
turn on only when the maintainers have configured the signing keys described in
[`native/README.md`](native/README.md). Local builds never check for updates.

To build from source, follow the next section.

## Quick start

You need Node.js 20+, [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/).
Linux also needs a few system libraries, listed in [`docs/development.md`](docs/development.md).

**Tauri app** (React frontend, Rust 1.88+):

```bash
uv sync                  # Python 3.14 and the pipeline dependencies
cd gui
npm install
npm run tauri:dev
```

**Native app** (drawn with Rune, Rust 1.99.1):

```bash
bash native/scripts/vendor-rune.sh                      # fetch Rune once
cd native
QUILL_DATA_DIR=/tmp/quill-try RUSTUP_TOOLCHAIN=1.99.1 cargo run -- --seed-demo
```

The second command opens a throwaway library with sample documents. Leave out
`QUILL_DATA_DIR` and `--seed-demo` to open your real library.

**The pipeline.** The native app runs the assistant and the long-form pipeline
in Rust (`gui/quill-core`), with its embedding and OCR models staged by
`native/scripts/build-tools.sh`, and needs no Python. The Tauri app runs the
Python version behind `api.py` as a bundled sidecar; to build it yourself, run
`npm run sidecar:build` in `gui/`.

[`docs/development.md`](docs/development.md) has every command, the sidecar and
search setup, Docker, generation metrics and the verification checks.

## Architecture

Two desktop apps share one Rust backend and one SQLite database, so a document
written in either opens in the other.

| Layer | Technology |
| --- | --- |
| Tauri app | Tauri 2, React 18, Vite, Tailwind |
| Native app | [Rune](https://github.com/anomalyco/rune), pinned and patched by `native/scripts/vendor-rune.sh` |
| Editor | Tiptap 3 and ProseMirror, bound to a Yjs document |
| Storage | SQLite through `gui/quill-core`, with an append-only Yjs update log |
| Export | A Rust renderer for PDF, EPUB, DOCX and HTML; Markdown through Tiptap |
| Long-form pipeline | Rust in `gui/quill-core` for the native app, with MiniLM embeddings and PaddleOCR through ONNX Runtime; Python 3.14 behind `api.py`, packaged with PyInstaller, for the Tauri app |
| Search | DuckDuckGo, Bing, Wikipedia and OpenAlex queried directly (native app); a bundled [SearXNG](https://github.com/searxng/searxng) (Tauri app) |
| Marketing site | Vue 3 and Vite |

```text
gui/                 Tauri app
  src/               React frontend: library, editor, assistant, settings, themes
  src-tauri/         Tauri commands and SQLite migrations
  quill-core/        Rust backend shared by both desktop apps
  tests/             JS suites
native/              Native app drawn with Rune, with signed auto-updates
  locales/           Interface languages
web/                 Marketing site
components/          Python long-form generation pipeline
api.py               HTTP and SSE wrapper around the pipeline
main.py              CLI entry point for a generated thesis run
convex/              Telemetry (generations + events) endpoint
brand/               Brand book, logo kit and mockups
docs/                Developer docs and launch media
```

[`gui/README.md`](gui/README.md) covers the Tauri app's export pipeline and data
model. [`native/docs/parity.md`](native/docs/parity.md) tracks the native app
against it.

## Tests and benchmarks

Offline verification run (2026-12-26); benchmark artifacts are from 2026-12-25
([`REPORT.md`](artifacts/benchmarks/2026-12-25/REPORT.md),
[`results.json`](artifacts/benchmarks/2026-12-25/results.json)).

### Tests

| Suite | Result |
| --- | --- |
| Python offline tests (`tests/test_*.py`, 33 files) | **1029 / 1029 checks passed**, all exit 0 |
| Native Rune tests (`cargo test --bin quill-native`) | **247 passed, 1 ignored, 0 failed** |
| Total passing checks/tests | **1276** |

### Pipeline benchmark

Offline local run on 12 logical CPUs (pinned to CPUs 8–11), bundled ONNX
MiniLM embedder, no network or remote LLM calls. Best-of-runs wall time is
listed first, with median in parentheses.

| Stage | Workload | Time |
| --- | --- | ---: |
| Embedding cold load | ONNX model load + first embed | **1208 ms** |
| Embedding batch 1 | 1 text | **8.5 ms** (11.2 ms) |
| Embedding batch 32 | 32 texts | **212.5 ms** (271.6 ms) |
| Embedding batch 64 | 64 texts | **444.5 ms** (481.7 ms) |
| Sequential embedding | 32 calls to `embed_one` | **348.9 ms** (382.4 ms) |
| One batched call | 32 texts, batch 32 | **212.5 ms** (271.6 ms) |
| Passage chunking | 20 sources · 68,540 chars → 20 passages | **46.3 ms** (50.2 ms) |
| Deterministic parser | 17 KB Markdown → 13 sections | **41.5 ms** (42.1 ms) |
| Claim audit | 8 claims · 8 passages · warm embedder | **346.2 ms** (347.9 ms) |
| Plagiarism document check | 14 paragraphs · warm embedder | **404.7 ms** (476.6 ms) |
| Writing planner | 6 sections, stubbed model | **0.13 ms** (0.17 ms) |
| Writing writer | 6 sections, stubbed LLM, warm embedder | **708.8 ms** (941.7 ms) |

Batching 32 embedding calls is **1.64× faster** than embedding one-by-one
(348.9 ms → 212.5 ms) and reaches **~150 texts/sec** at batch 32.

### Native speed comparison

| Metric | Release binary | Debug binary | Installed AppImage |
| --- | ---: | ---: | ---: |
| `--version` startup, median | **16.0 ms** | **19.3 ms** | **120.4 ms** |
| `--version` startup, best | 12.4 ms | 16.1 ms | 114.3 ms |
| Binary / bundle size | 122.7 MB | 189.8 MB | 327.3 MB |
| Headless render + startup (`--snap 1280×840`) | — | **2555 ms** median (1880 ms best) | — |

Headless `--snap` is a debug-tooling feature; the release binary ships the app
UI without those devtools flags. The AppImage adds ~100 ms of mount/extraction
startup and bundles the embedding and OCR models.

<p align="center">
  <img src="artifacts/benchmarks/2026-12-25/pipeline_stage_latency.png" alt="Local pipeline stage timings by median wall time" width="620">
  <img src="artifacts/benchmarks/2026-12-25/embedding_batch_scaling.png" alt="Embedding latency and throughput by batch size" width="720">
</p>
<p align="center">
  <img src="artifacts/benchmarks/2026-12-25/native_speed_comparison.png" alt="Native kahku CLI startup, headless render and package size comparison" width="720">
  <img src="artifacts/benchmarks/2026-12-25/test_suite_results.png" alt="Python offline test suite check counts by file" width="520">
</p>

Reproduce:

```bash
# Tests
for f in tests/test_*.py; do uv run --frozen python "$f"; done
(cd native && RUSTUP_TOOLCHAIN=1.99.1 cargo test --bin quill-native)

# Benchmarks and graphs
taskset -c 8-11 .venv/bin/python scripts/benchmark_pipeline.py
python3 scripts/plot_benchmarks.py
```

The benchmark host was shared and heavily loaded (load average ~17–19), so
absolute wall times vary; raw runs are in `results.json` and the comparison
measurements were interleaved. Claim audit and plagiarism currently call
`embed_one` sequentially per passage/claim, so batching those stages is the
clearest next optimization.

## Roadmap

Open work for the Tauri app is tracked in [`gui/TODO.md`](gui/TODO.md), and the
native app's gaps are in [`native/docs/parity.md`](native/docs/parity.md).
Feature ideas go in [issues](https://github.com/mars-shal/Quill/issues).

## Contributing

Bug reports, fixes and new interface languages are welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) for setup, checks and the pull request
checklist, and follow the [code of conduct](CODE_OF_CONDUCT.md).

## Community and support

Questions and bug reports go to [GitHub Issues](https://github.com/mars-shal/Quill/issues).
[SUPPORT.md](SUPPORT.md) says which place fits which question.

## Security

Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).
Please don't open a public issue for them.

## License

[Apache-2.0](LICENSE), copyright 2026 kahku contributors. kahku began as a fork
of Quill, whose code stays under its [MIT licence](LICENSE-MIT); [`NOTICE`](NOTICE)
has the details. Packaged Tauri builds also bundle SearXNG under AGPL-3.0-or-later
(native builds do not); see
[`docs/development.md`](docs/development.md#third-party-licenses).

## Acknowledgements

kahku stands on a lot of open-source work, including
[Tauri](https://tauri.app), [Rune](https://github.com/anomalyco/rune),
[Tiptap](https://tiptap.dev) and [ProseMirror](https://prosemirror.net),
[Yjs](https://yjs.dev), [React](https://react.dev), [Vite](https://vitejs.dev),
[SQLite](https://sqlite.org), [SearXNG](https://github.com/searxng/searxng),
[fastembed](https://github.com/qdrant/fastembed) and
[PyInstaller](https://pyinstaller.org). The interface uses
[Inter](https://rsms.me/inter/), [DM Mono](https://fonts.google.com/specimen/DM+Mono)
and [Funnel Display](https://fonts.google.com/specimen/Funnel+Display).
