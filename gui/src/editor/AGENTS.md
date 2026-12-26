# gui/src/editor/ - TipTap/ProseMirror editor bound to Yjs

## OVERVIEW
Editor core: extension set, Yjs binding hook, custom marks/nodes, outline and table helpers. UI chrome lives in `../library/Editor.jsx`. Earned this file: score 9 (12 files, >30 symbols, >10 exports) + distinct domain with persisted-format rules.

## WHERE TO LOOK
| Task | Location |
|------|----------|
| Extension list, Yjs binding, load gating | `useCollaborativeDocument.js` (`baseExtensions`, `useCollaborativeDocument`, `fragmentHasContent`, `FRAGMENT`) |
| Code-split view component | `DocumentEditor.jsx` (named + default export) |
| Inline AI completion preview | `ghostText.js` (`GhostText`, `ghostTextKey`) |
| Track-changes style suggestions | `suggestionMode.js` (`SuggestionMark`, `SuggestionMode`) |
| Comment highlight mark | `commentMark.js` (store is `../library/comments/comments.js`) |
| Letter-spacing / line-height | `typography.js` (`TextStyleWithTracking`, `LineHeight`) |
| Sub/superscript | `scripts.js` |
| Outline numbering, active heading | `outline.js` (`collectHeadings`, `sectionNumber`, `pickActiveHeading`) |
| Table size picker | `tableSize.js` (`tableSizes`, `resizeTable`; also used by ChatPanel) |
| `@` mentions | `writerMention.js` (`MentionNode`, `filterMentions`) + `mentionStore.js` external store |
| Markdown normalisation on load | `markdownContent.js` (`normaliseMarkdownContent`) |

## CONVENTIONS
- Body = Yjs XML fragment `FRAGMENT = 'quill-body'`; pinned persisted format shared with `platform/ydoc.js` and Rust `ydoc`.
- Hook is separate from the view so it runs eagerly while the large ProseMirror view is code-split.
- Mount the editor only after Yjs state loads; otherwise ProseMirror seeds an empty paragraph into a non-empty doc.
- Legacy/imported HTML is parsed through the TipTap schema: that parse IS the sanitiser (unknown nodes, scripts, handlers, `javascript:` dropped).
- `FontFamily`/`FontSize` must be registered as their own extensions; the `TextStyle` mark alone leaves `setFontFamily` undefined (pickers silently no-op).
- Markdown export is serialised here via `@tiptap/markdown`, not in Rust (HTML->Markdown loses node identity).
- `mentionStore.js` is a subscribe/snapshot store for `useSyncExternalStore`; publish/hide from the extension, render in `library/interior/MentionMenu.jsx`.
- Style: no semicolons, single quotes.

## ANTI-PATTERNS
- Never seed content from a `content` prop; Collaboration supplies the document.
- Never enable StarterKit `UndoRedo`: Collaboration has its own history; both = conflicting undo.
- Ghost text must never enter the document until Tab accepts it.
- `tableSize.js`: options never smaller than the current table.
- `outline.js`: a null region means "no section"; callers must handle it.
- Never rename `quill-body` or change mark/node names without a migration: stored Yjs updates reference them.

## TESTS
`tests/editor.test.mjs` (schema sanitisation), `markdown.test.mjs`, `ydoc.test.mjs`, `typography.test.mjs`, `outline-appearance.test.mjs`, `editor-ruler.test.mjs`, `chat-mention.test.mjs`.
