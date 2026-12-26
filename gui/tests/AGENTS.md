# gui/tests/ - JS test suites (node:test + jsdom)

## OVERVIEW
43 `*.test.mjs` files on Node's built-in runner with `node:assert/strict`; no vitest/jest. Earned this file: score 10 (50 files, own loader/setup harness) + distinct domain (non-standard runner wiring).

## STRUCTURE
```
tests/
  *.test.mjs            # one file per feature
  setup.mjs             # --import target; registers jsx-loader.mjs
  jsx-loader.mjs        # Node module hook: transforms .jsx, stubs .css
  support/dom-harness.mjs   # shared jsdom window, DOCS fixtures, stubbed Tauri IPC (976 LOC)
  support/fake-provider.mjs # fake OpenAI-compatible provider on a real socket (port 0)
  support/app-source.mjs    # appJsx(): joined UI source for source-level guards
  fixtures/export-document.json  # used by scripts/verify-export.mjs
  README.md
```

## WHERE TO LOOK
| Task | Location |
|------|----------|
| Which pass a file runs in | `../scripts/test-js.sh` |
| List-vs-directory guard | `../scripts/check-test-lists.mjs` |
| Mount the real App | `app-render.test.mjs` (framer-motion mocked), `app-render-motion.test.mjs` (real) |
| Tailwind prefix guard | `shadcn-prefix-guard.test.mjs`, `tailwind-bridge.test.mjs` |
| Bundle/render budget | `bundle-shape.test.mjs`, `render-cost.test.mjs` |

## CONVENTIONS
- Three passes, all `--test-concurrency=1`:
  1. unit: plain `node --test` on pure modules;
  2. render (mocked motion): `--experimental-test-module-mocks --import ./tests/setup.mjs`;
  3. render (real motion): same flags, `app-render-motion` + `dialog-keyboard`.
- Node cannot mix flagged and unflagged files in one invocation, hence explicit lists.
- Render suites mount the real `App` through `support/dom-harness.mjs`; Tauri `core` and (pass 2) `framer-motion` replaced via `node:test` `mock.module`.
- Browser API stubs live with the JSDOM instance in the harness/test, not in `setup.mjs` (it runs before the window exists).
- framer-motion mocked to plain elements because jsdom lacks `addEventListener` `signal` support.
- Source-level guards read `appJsx()`, never a single file path, so moving UI between files does not break them.
- Provider tests use `fake-provider.mjs`, never a stubbed `fetch`: it records requests and fails when none was sent (proved by `provider-fixture.test.mjs`).

## ANTI-PATTERNS
- A new `*.test.mjs` not added to a list in `scripts/test-js.sh` never runs; `check-test-lists.mjs` fails the run instead of letting it read as covered. Always register new files.
- Never raise concurrency: suites share one JSDOM window's globals and module mocks; parallel files gave intermittent 9-18 failures.
- Do not move browser stubs into `setup.mjs`.
- Do not fork the harness per suite; it was extracted so the two render suites cannot drift (they differ only in the motion mock).
- `assistant-library.test.mjs` pins `LIBGL_ALWAYS_SOFTWARE` as the dev default; changing `scripts/tauri.sh` behaviour breaks it.

## COMMANDS
```bash
npm test     # from gui/: list check + 3 passes
node --test-force-exit --experimental-test-module-mocks --import ./tests/setup.mjs --test tests/app-render.test.mjs
node --test tests/themes.test.mjs   # single unit suite
```

## HOTSPOTS
`chat-window.test.mjs` 1008, `tailwind-bridge` 583, `motion` 552, `themes` 526, `assistant-library` 506; `support/dom-harness.mjs` changes affect every render suite.
