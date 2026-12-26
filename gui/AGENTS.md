# gui/ - kahku/Quill desktop app (Tauri 2)

## OVERVIEW
Tauri v2 desktop editor: React JSX frontend (Vite, Tailwind v4, TipTap + Yjs) over a Rust core (`quill-core`) with a Python sidecar for AI. Earned this file: own toolchain (package.json, vite, Cargo), 6 subtrees, score 19.

## STRUCTURE
```
gui/
  src/          # React UI; entry main.jsx (see src/AGENTS.md)
  src-tauri/    # thin Tauri shell + SQL migrations + capabilities (see src-tauri/AGENTS.md)
  quill-core/   # shared Rust lib: persistence, keyring, export, providers (see quill-core/AGENTS.md)
  tests/        # node:test suites, jsdom render harness (see tests/AGENTS.md)
  scripts/      # test-js.sh, tauri.sh, check-rust.sh, check-contrast.mjs, build-sidecar.py, verify-*.mjs
  public/       # static assets: brand/ (kahku logos + brand.json), fonts/, textures/
  TODO.md       # 1181-line phased backlog; the real "not yet done" list
```

## WHERE TO LOOK
| Task | Location |
|------|----------|
| npm scripts / deps | `package.json` |
| Dev server, alias, build target, /api proxy | `vite.config.js` |
| Window, CSP, externalBin, updater | `src-tauri/tauri.conf.json` |
| JS test pass membership | `scripts/test-js.sh` + `scripts/check-test-lists.mjs` |
| Rust gate (fmt, clippy -D warnings, test) | `scripts/check-rust.sh` |
| WCAG token gate | `scripts/check-contrast.mjs` (uses `src/library/contrast.js`, `themes.js`) |
| Sidecar / SearXNG binaries | `scripts/build-sidecar.py`, `scripts/build-searxng.py` -> `src-tauri/binaries/` |
| shadcn generator config | `components.json` (style new-york, JSX, prefix `tw`) |

## CONVENTIONS
- Plain JS/JSX, NO TypeScript (`jsconfig.json` only). README's "React/TypeScript" is stale.
- Naming drift: package/product/window = `kahku`; crate, env vars (`QUILL_*`), data dir `app.quill.workspace/quill.db`, Yjs fragment `quill-body` = Quill. Never rename persisted Quill identifiers.
- Version `0.35.8` repeated in `package.json`, `src-tauri/tauri.conf.json`, both Cargo.toml files: bump together.
- Dev: `tauri.conf.json` `beforeDevCommand` = `search:ensure && dev`; build runs `build:desktop` (vite + sidecar + searxng).
- Vite dev port 1420 `strictPort`; `/api` proxied to `QUILL_API_URL` or `127.0.0.1:8000` (sidecar).
- Build target safari13 (chrome105 on Windows).
- Python sidecar comes from the repo root (`uv sync` there first); built with `uv run --frozen` + PyInstaller.

## ANTI-PATTERNS
- React layer must never touch SQLite, filesystem or provider credentials: go through `src/platform/store.js` -> Rust commands.
- Do not widen `src-tauri/capabilities/default.json` (no shell/fs/sql plugins in the webview).
- Do not set `chunkSizeWarningLimit` in vite.config.js (a raised limit is "the absence of a warning").
- `README.md` partly stale: export renderer now lives in `quill-core/src/export.rs`, not `src-tauri/src/`; license there says MIT, package says Apache-2.0.

## COMMANDS
```bash
npm run dev               # browser only, localStorage fallback, no Rust
npm run tauri:dev         # Vite :1420 + Rust core (via scripts/tauri.sh)
npm test                  # scripts/test-js.sh (list check + 3 serial passes)
npm run check             # check:contrast && test && check:rust
npm run verify            # verify-persistence, verify-legacy-import, verify-export
npm run tauri:build       # installers; tauri:build:fast = --no-bundle
npm run icon              # make-icon.py then tauri icon
```

## NOTES
- `scripts/tauri.sh` puts rustup on PATH and sets `LIBGL_ALWAYS_SOFTWARE=1` only where no GPU.
- Updater endpoint: GitHub releases `mars-shal/Quill`; `createUpdaterArtifacts: true`.
- Stray non-source files at gui root (png/mp4/sketch.json, `*.artifact.json`, `motion-design-skill.md`) are not app code.
