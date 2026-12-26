# native/src/editor (with ../editor.rs)

## OVERVIEW
The document editing screen: `editor.rs` (3795 lines, ~68 pub items) plus 8 private submodules here that reproduce the web editor's TipTap/ProseMirror keyboard, selection and toolbar behaviour on Rune `TextEdit` runs. Earned its file: score ~12 + distinct domain (largest module, 17 importing files, web-parity rules).

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Editor state, open/save, modes | `../editor.rs` | `Editor`, `Body`, `Mode`, `Picker`, `Inks`, `Ghost`, `MentionPick`, `Target`, `open`, `client_id` |
| Table commands | `../editor.rs` | `TableCommand`, `table_command`; delegates to `crate::doc::table` |
| Submodule declarations, re-exports | `../editor.rs` L20-36 | no `mod.rs` here; `editor.rs` owns `mod` lines and every `pub use` |
| Who calls the editor | `comments.rs`, `updates.rs`, `preview.rs`, `collab/{mod,review}.rs`, `assistant.rs`, `app_tests.rs` | e.g. `add_comment`, `flush`, `merge_remote`, `undo_theirs`, `insert_markdown` |
| Caret across run edges | `arrows.rs` | re-exported as `editor::step_caret`; moves into next run, first cell, or selects a picture/rule/formula block |
| Backspace/Enter at quote, list, code edges | `edges.rs` (617) | `key`, `QuoteChange`, `lift_from_quote`; TipTap keymap held to `qa/edge-key-cases.mjs` |
| Markdown-style input rules | `rules.rs` | `typed(app, spot, tx)`: `#`, `-`, `1.` etc.; held to `qa/input-rule-cases.mjs` |
| Selection across runs / select all | `selection.rs` (700) | `DocSelection`, `Drag` (re-exported); `clip_text`, `copied` build the clipboard; two ends kept here since each run is its own field |
| Menu bar | `menus.rs` | re-exported as `editor::menu_bar`; mirrors web `EditorMenuBar` order and actions on Rune `Menubar` |
| Formatting toolbar | `ribbon.rs` (611) | Word-style Home tab groups; every button has tooltip + shortcut + focus ring |
| Colour pickers | `palette.rs` | `STANDARD`, `HIGHLIGHT`, `theme_grid`, `parse_hex`, `wants_light_ink`, `remember`; defaults `DEFAULT_TEXT` #ff0000, `DEFAULT_HIGHLIGHT` #ffff00, `RECENT` = 10 |
| Change Case | `case.rs` | `Case`, `convert`; char-for-char mapping so length and marks are preserved |

## CONVENTIONS
- Behaviour source of truth is the web editor (TipTap in `gui/`), not native intuition: each submodule's `//!` header names the web behaviour it copies and, where one exists, the `qa/*-cases.mjs` file that pins it.
- Text lines come from `crate::doc::flow` (`Kind`, `Outcome`, `Piece`, `Segment`); edits go back through flow's write API, never by touching yrs elements directly here.
- Each editable run is a separate Rune field; cross-run behaviour (caret, selection, block focus) is coordinated in `arrows.rs`/`selection.rs`.
- Submodules stay private; only the re-exports in `editor.rs` (`step_caret`, `menu_bar`, `DocSelection`, `Drag`, test-only `selection_copied`) are crate API.
- Stored-body writes go through `quill_core::documents`/`ydoc`; update logs compact past `COMPACT_THRESHOLD` (250).

## ANTI-PATTERNS
- Ghost (suggested) text is shown, never written to the body.
- Block selection never goes through a table.
- The draft before an assistant write is always saved as a version first (`editor.rs` ~L3032).
- Do not change edge/input-rule behaviour without regenerating the matching case table and confirming the web does the same.
- Do not make submodules `pub` or import them by path from other modules; add a re-export in `editor.rs` instead.

## HOTSPOTS
`selection.rs` 700, `edges.rs` 617, `ribbon.rs` 611; the real weight is `../editor.rs` (3795 lines, 17 importing files), so signature changes there ripple widely.
