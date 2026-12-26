# gui/src/library/ - feature components and domain helpers

## OVERVIEW
Every screen beyond the shell: library grid, editor chrome, chat assistant, settings, dialogs, plus pure helpers (themes, contrast, import, covers). Earned this file: 68 files, ~17k LOC, the two largest frontend modules; score 12 + distinct domain.

## STRUCTURE
```
library/
  *.jsx         # screens/dialogs: SettingsPage 2714, ChatPanel 2534, Editor 792, Library 633, ThemePicker 452
  *.js          # pure helpers, unit-tested in tests/*.test.mjs
  ui/           # shadcn (lowercase) + custom primitives (PascalCase .jsx + .css); read ui/README.md first
  interior/     # small reused widgets: MorphTip, MentionMenu, SegmentedControl, CopyButton, ValueFlash
  connectors/   # dropbox.js, orcid.js, zotero.js: JS side of Rust connector_* commands
  comments/     # comments.js: localStorage comment store
```

## WHERE TO LOOK
| Task | Location |
|------|----------|
| Settings tabs, provider setup, `DetailsDialog`, `PROVIDER_PRESETS` | `SettingsPage.jsx` (also used by `OnboardingFlow.jsx`) |
| Chat assistant, `FormatToolbar`, `HIGHLIGHT_TAGS` | `ChatPanel.jsx` (consumed by `Editor.jsx`) |
| Editor screen (`useCollaborativeDocument` + `DocumentEditor`, outline, ghost text) | `Editor.jsx` |
| Built-in themes, required tokens, `resolveTheme` | `themes.js` (6 importers) |
| WCAG contrast math, `checkTokens`, `REQUIRED_PAIRS` | `contrast.js` (9 importers + `scripts/check-contrast.mjs`) |
| Markdown/HTML import + sanitising | `importFile.js` (`sanitizeHtml`, `markdownToHtml`, `fileToDocument`) |
| Background images/washes | `backgrounds.js`, `image-metrics.js`, `BackgroundPicker.jsx` |
| Chat sessions persistence | `chatSessions.js` (`quill:<name>:v1` keys) |
| Attachment budgeting for prompts | `attachments.js` (`budgetAttachments`, `MAX_TOTAL_ATTACHMENT_CHARS`) |
| Voice input | `audioRecorder.js` (`startWavRecording`, `encodeWav`) |
| Toasts | `toast.js` (`notify`, `subscribeToasts`) + `ToastHost.jsx` |
| Document templates | `templates.js` (`DOCUMENT_TEMPLATES`, `templateById`) |

## CONVENTIONS
- Large modules export via a trailing `export { ... }`; small ones inline `export function`. Default vs named export is not uniform: check the file before importing.
- Heavy chat visuals (MetalFx, ThinkingOrb, BorderBeam, Liquid...) are `React.lazy` in `chat-effects.js` to keep a ~306 kB chunk out of the main bundle. Keep new heavy effects there.
- `ui/AsciiRevealSafe.jsx` wraps a fragile effect so a layout-effect throw cannot take down the UI; follow that pattern for risky visuals.
- `comments.js`: key `quill:comments:<docId|draft>`, newest first, quote trimmed to 280 chars, storage errors swallowed on purpose (local-only).
- Connector files have three different shapes (flat module object in zotero, `ORCID_CONNECTOR` + helpers in orcid, `createDropboxApi(invoke)` factory in dropbox) and mixed quote/semicolon styles. Match the file you edit; no shared base exists.
- Secrets never reach JS: connectors pass credentials once to Rust; status objects carry no keys.

## ANTI-PATTERNS
- `contrast.js`: undefined tokens must not resolve to a fallback; the check exists to catch them.
- Do not add a theme without every `REQUIRED_TOKENS` entry; `npm run check:contrast` and `tests/themes.test.mjs` fail.
- `importFile.js` is a security boundary (hand-rolled markdown + sanitiser): never bypass `sanitizeHtml` for imported content.
- `ui/` classes: unprefixed, `tw-`, `tw::`, or per-segment `tw:` generate no CSS (guarded by `tests/shadcn-prefix-guard.test.mjs`).

## HOTSPOTS
- `SettingsPage.jsx` and `ChatPanel.jsx` (>2.5k LOC each): edits affect onboarding and the editor too; covered by render suites `settings-*`, `chat-window`, `onboarding-first-run`.
- `ui/PromptBar.jsx` 718 + css 516; no relative importer found, may be unused or alias-imported.
- `ThemePicker.jsx` named exports `KNOBS`, `toHex` have no importer.
