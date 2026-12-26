# native/src/doc

## OVERVIEW
Native reader/editor of the web editor's stored document body: the Yjs fragment `quill-body` (y-prosemirror encoding) via `yrs`, bridged to ProseMirror JSON, HTML and Markdown. Earned its file: score ~14 + distinct domain (module boundary `mod.rs`, >30 pub symbols, `doc::as_stored` used 34 times outside).

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Load/save/undo a body | `mod.rs` `QuillDoc` | `from_state(&ydoc::YdocState)`, `load`, `take_update`, `apply_remote`, `undo`/`redo`, `undo_theirs`, `snapshot` |
| Normalise PM JSON for comparison/storage | `mod.rs` `as_stored` | drops null attrs and empty `attrs`; most-used symbol, change with care |
| Editable text lines over the tree | `flow.rs` (1679) | `project` (~L258-576) builds `Line`/`Segment`/`Piece`; edits via `to_edit`, `write_back`, `set_kind`, `set_text_style`, `insert_atom` |
| Tables | `table.rs` | `new_table`, `insert_node`, `resize`, `grid`, `ensure_trailing_paragraph`, `SIZE_MAX` |
| HTML in (paste, import) | `html.rs` | `to_prosemirror`, `for_paste` |
| HTML mirror out | `mirror.rs` `to_html` | kept in step with every stored body |
| Markdown out | `markdown.rs` `to_markdown` | used by the MCP server too |
| Yrs <-> PM JSON | `pm.rs`, `json.rs` (`pub(crate)`) | `element_to_json`, `fragment_to_json`, `json_to_any`/`any_to_json` |
| Cross-module tests | `tests.rs` | declared from `mod.rs`; loads `fixtures/web-body.{json,bin}` |

## CONVENTIONS
- Encoding mirrors y-prosemirror exactly: one `XmlElement` per PM node named by type, non-null attrs as element attrs, each text run one `XmlText` whose format keys are mark names (`--hash` suffix for overlapping marks).
- `FRAGMENT = "quill-body"` is pinned by the web editor (`useCollaborativeDocument.js`); never rename.
- All offsets are UTF-16 units (`flow::utf16`), as in Yjs and ProseMirror, never byte or char indices.
- Remote updates are applied under the `"remote"` origin; local undo groups within 500 ms like y-prosemirror's undo plugin; `theirs` is a separate undo manager for other writers' changes.
- Atom pills use `ATOM = "quill:atom"` (`MATH_PILL`, `MENTION_PILL`).
- Parity tests are JSON case tables (`*_cases.json`, ~40k lines: edge_key, table, cross_select, paste, markdown, seed, insert, block_key, mirror, input_rule) loaded with `include_str!`.

## ANTI-PATTERNS
- Never write atom run attrs back to Yjs: they are read-only projections (`flow.rs` ~L35).
- History starts after load/seed: loaded or seeded content must never be undoable (`mod.rs` ~L94).
- A table must always be followed by an empty paragraph; call `table::ensure_trailing_paragraph` after table edits.
- Table containers hold only rows/cells, never a paragraph (`html.rs` ~L236).
- Never hand-edit `*_cases.json` or `fixtures/web-body.*`: they are generated from the web app (`native/qa/*-cases.mjs`); a failing case means native diverged from the web.
