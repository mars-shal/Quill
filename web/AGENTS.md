# web/ - kahku marketing site (Vue 3 + Vite, Vercel)

## OVERVIEW
Static two-page marketing + download site for the desktop app, package `kahku-marketing-web`. Separate npm project, unrelated to the app frontend in `gui/`. Earned its file: score 11 (52 src files, >5 subdirs, own package.json/vite/vercel config, two HTML entry points), distinct stack.

## STRUCTURE
```
web/
├── index.html -> src/main.js -> App.vue           # home page
├── download.html -> src/download.js -> components/DownloadPage.vue
├── src/components/   # 14 SFCs: Hero*, AgentStrip, GetKahkuDialog, SiteHeader/Footer, SiteIcon ...
├── src/lib/          # releases.js, dialog.js, icons.js, analytics-route.js
├── src/icons/        # vendored SVGs (mingcute-*, simple-icons-*)
├── src/styles.css    # single 2559-line stylesheet for both pages
├── public/assets/    # brand/, fonts/, images/, video/
└── scripts/          # verify.mjs, fetch-icons.mjs
```

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Latest release downloads | `src/lib/releases.js` | `fetchLatestReleases`, `pickLatestReleases`, `normalizeRelease`; hard-coded `snapshotReleases` fallback (`snapshotSavedOn` 2026-12-18) |
| "Get kahku" dialog state | `src/lib/dialog.js` | `getDialogOpen` ref, `openGetDialog`, `closeGetDialog` |
| Icons | `src/lib/icons.js` `iconSvg(name)` + `SiteIcon.vue` | `import.meta.glob('../icons/*.svg', {query:'?raw'})`; name = filename without `.svg` |
| Analytics | `src/lib/analytics-route.js` `provideAnalyticsRoute(app)` | fake reactive route for `@vercel/analytics/vue`; one explicit pageview |
| Multi-page build, `/download` rewrite | `vite.config.js` | inputs `main` + `download`; plugin `kahku-clean-download-route` |
| Site checks | `scripts/verify.mjs` | required-file list + content checks; rerun after `npm run build` to check `dist/` |
| Product film / stills behaviour | `src/components/HeroProduct.vue`, `ProductMedia.vue`; spec in `README.md` | |
| Integration strip | `src/components/AgentStrip.vue` | mirrors tools detected in `gui/src-tauri/src/cli_tools.rs` |

## CONVENTIONS
- No client router: `vue-router` is a dependency only so `routeLocationKey` can be provided for analytics.
- Dev `0.0.0.0:5173`, preview `0.0.0.0:4173`. Vercel: `cleanUrls: true`, output `dist`.
- Add an icon with `npm run icon:add -- <set>:<name>` (allsvgicons.com registry); the SVG is vendored into `src/icons/` so builds never hit the network.
- Visible copy says **kahku**; GitHub repo, release tags and asset names stay `mars-shal/Quill` / `Quill_...`. The download page strips the `Quill ` prefix from titles for display.
- New files the site depends on go into `verify.mjs`'s `required` list.

## ANTI-PATTERNS
- README rules: no CSS gradients, no fake UI previews, no unverified compatibility claims. Media must be real captures from `gui/`; never stage AI output or export completion.
- Never embed the hero film twice; `ProductMedia.vue` holds the stills only.
- Motion: respect `prefers-reduced-motion` and Save-Data (film stays paused on poster, marquee becomes static). Transform-only transitions, fine-pointer-only hover.
- Never hot-link icons from the registry at runtime.

## COMMANDS
```bash
cd web && npm run dev | npm run build | npm run preview | npm run verify
```
