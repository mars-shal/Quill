# gui/src/ - React frontend

## OVERVIEW
Vite entry `main.jsx` (app shell, view state, theme application) plus the platform seam, global CSS and feature subtrees. Earned this file: 134 files, 6 subdirs, entry module, `platform/store.js` has ~22 importers; score 16.

## STRUCTURE
```
src/
  main.jsx            # app shell, 1203 LOC; mounts <ErrorBoundary>; imports tailwind.css, styles.css, katex css
  OnboardingFlow.jsx  # first run (637 LOC); reuses SettingsPage + PROVIDER_PRESETS
  platform/           # Tauri/browser seam: store.js, ydoc.js, a11y.js, capabilities.js, cn.js
  library/            # feature components + domain helpers (see library/AGENTS.md)
  editor/             # TipTap/Yjs editor core (see editor/AGENTS.md)
  lib/syntax.js       # lowlight code highlighting
  assets/icons/       # ph/ (Phosphor), tabler/, logos/ SVGs
  *.css               # styles.css 4490 LOC, tokens.css, tailwind.css, fonts.css, base.css
```

## WHERE TO LOOK
| Task | Location |
|------|----------|
| Any Rust call (docs, settings, secrets, providers, chat, pipeline) | `platform/store.js` (1503 LOC) |
| Yjs persistence (batching, compaction, retry) | `platform/ydoc.js` (`LocalYDoc`) |
| Focus trap for dialogs | `platform/a11y.js` `useFocusTrap`, `focusableWithin` |
| GPU / software-render hints | `platform/capabilities.js` |
| Tailwind class merge helper | `platform/cn.js` (shadcn `utils` alias) |
| Theme application, layout classes | `main.jsx` (~436-470 custom theme paint, ~1151 layout classes) |
| Shared inline SVG icons | `Icon.jsx` `Icon({name,size,className})` |
| Modal backdrop | `ModalLayer.jsx` |
| Theme tokens | `tokens.css`, `data-theme` blocks in `styles.css` |

## CONVENTIONS
- `store.js` detects Tauri via `window.__TAURI_INTERNALS__`; lazily imports `@tauri-apps/api/core` so the browser build never evaluates it. Browser path = localStorage fallback for `npm run dev` only.
- Every new privileged operation: add the Rust command, then a wrapper in `store.js`; components import the wrapper, never `invoke`.
- Relative imports with explicit extension (`'./Icon.jsx'`). The `@/` alias exists only for shadcn CLI output.
- Components PascalCase `.jsx`, flat; no React import needed (esbuild `jsx: 'automatic'`).
- Theming = `data-theme` + `data-mode` attributes on shell and `body`; built-in themes are CSS blocks, custom themes painted inline from settings.
- Tailwind v4 classes carry the `tw:` prefix once at chain head; rules in `library/ui/README.md`.

## ANTI-PATTERNS
- `styles.css` ~line 80: listed tokens are deliberately NOT themed; DO NOT add them to `data-theme` blocks.
- Do not import `@tauri-apps/api` in new UI code; only `platform/` and the legacy `library/connectors/*` (lazy `import()`) do. A top-level import breaks the browser fallback and the render tests' IPC stub.
- `styles.css` is one 4.5k-line sheet: grep the selector before adding a rule; duplicates silently override.
- `EffectBoundary` (ErrorBoundary.jsx) and `ExportDialog` had no importer found by the scanners; check before assuming dead.

## HOTSPOTS
- `main.jsx`, `styles.css`, `platform/store.js`, `OnboardingFlow.jsx` (all >500 LOC).
- `store.js` changes ripple to ~22 UI files and to `tests/support/dom-harness.mjs` IPC stubs.
