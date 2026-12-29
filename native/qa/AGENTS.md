# native/qa

## OVERVIEW
Parity and real-window QA for the native app: JS generators that run the web app's own TipTap/Yjs code and write the `*_cases.json` tables native tests load, plus Xvfb/XTest window drivers and JSON UI replay scripts. Earned its file: score ~9 + distinct domain (22 files, three languages, no cargo involvement).

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Regenerate a parity table | `<name>-cases.mjs` | header comment names the output file and run command (`node native/qa/<name>-cases.mjs`) |
| Doc-model tables | `edge-key`, `block-key`, `cross-select`, `input-rule`, `insert`, `paste`, `table`, `seed`, `markdown`, `mirror` | write `native/src/doc/*_cases.json` |
| Other module tables | `import`, `import-html`, `katex`, `contrast`, `orb`, `attachment` | write `native/src/*_cases.json` beside the module |
| See how TipTap parses HTML | `tiptap-parse.mjs` | `bun native/qa/tiptap-parse.mjs '<h2>x</h2>'` prints PM JSON |
| Yjs encoding cross-check | `yjs-interop.mjs` | `read <quill.db> [id]` (JS reads native's writes), `write <fixture.json> <out.bin>` (JS writes for native); uses `bun:sqlite` |
| Real-window session | `window-session.sh OUT_DIR` | Xvfb :93, seeded temp library, types via XTest, captures screen |
| Window position/size persistence | `window-state.sh` | Xvfb :94, move/resize/close/reopen; checks `window_state.rs` |
| X11 driver | `x11.py` | `windows`, `shot`, `click`, `type`, `key`, `focus`, `geometry`, `place`, `close`; needs python-xlib |
| UI replay scripts | `scripts/*.json` | `{"events":[{"t":sec,"type":"tap|type|key|mark",...}]}`; run with `quill-native --script` |

## CONVENTIONS
- Generators import straight from `../../gui/node_modules` (jsdom, `@tiptap/*`, `yjs`) and `../../gui/src/editor/` (`baseExtensions` from `useCollaborativeDocument.js`, `tableSize.js`): `gui/` deps must be installed, and a web editor change means regenerating here.
- jsdom globals are installed on `globalThis` before importing TipTap; `localStorage` is stubbed.
- Window scripts take `PY=/path/to/python-with-xlib`, run `../target/debug/quill-native` (build first), use a `mktemp -d` library, and invoke Python with `-I`.
- Replay scripts tap widgets by key (`new-doc`, `seg-0`, `back-to-library`); `key` events use `cmd:true`; `mark` names a screenshot point.

## ANTI-PATTERNS
- The native app has no sidecar, but keep the window scripts' `QUILL_SIDECAR_BIN=/bin/false` and `QUILL_API_URL=http://127.0.0.1:9` exports: they keep QA from reaching a real provider or the repository's Python sidecar by accident.
- Never point QA at a real library; always a temp `QUILL_DATA_DIR`.
- Never fix a parity failure by editing the generated JSON; fix native code or regenerate from the web.

## COMMANDS
```bash
node native/qa/table-cases.mjs                      # any <name>-cases.mjs, then cargo test in native/
QUILL_DATA_DIR=/tmp/q native/target/debug/quill-native --script native/qa/scripts/create-edit-save.json
PY=/path/to/python-with-xlib native/qa/window-session.sh /tmp/qa-out
bun native/qa/yjs-interop.mjs read /tmp/q/quill.db
```
