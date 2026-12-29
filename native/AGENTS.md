# native/ (crate `quill-native`)

## OVERVIEW
Native desktop build of the app ("kahku" to users, "Quill" in code) drawn with the Rune UI toolkit; sits beside the Tauri/web app and shares its backend crate and data. Earned its file: score ~18 (12 subdirs, own Cargo workspace and config, ~65 modules, distinct stack).

## STRUCTURE
```
native/
├── src/            # the one binary crate, flat modules (see src/AGENTS.md)
├── qa/             # web-parity case generators + real-window QA (see qa/AGENTS.md)
├── locales/        # rune-i18n catalogs: locales.json + app/{en,fr,es,de,ar}.json
├── patches/        # rune-*.patch applied on top of the pinned Rune rev
├── scripts/        # vendor-rune.sh, build-tools.sh (stages embedding + OCR models), bundle.sh
├── tools/quill-release/  # standalone workspace: keygen, pack, manifest for signed updates
├── assets/         # brands/ (third-party SVGs + licences), icon/ (kahku.*)
├── docs/           # parity.md, ui-audit.md, ui-inventory.md
├── out/            # screenshots (gitignored)
├── vendor/rune/    # fetched + patched Rune checkout (gitignored, generated)
└── build.rs        # woff2 -> TTF from ../gui/public/fonts; rune-i18n codegen
```

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Bump or patch Rune | `Cargo.toml` `[patch]`, `patches/`, `scripts/vendor-rune.sh` | re-run vendor-rune.sh after any patch change |
| Fonts | `build.rs` | reads the web app's own woff2 faces; both apps draw identical files |
| UI strings | `locales/app/<id>.json` | `en.json` is source of truth; covers Settings only so far |
| Signed updates | `tools/quill-release/src/main.rs`, `src/updates.rs` | wraps `rune-update` (`packaging` feature) |
| Packaging | `../.github/workflows/native.yml` Bundle step | `scripts/build-tools.sh` stages the MiniLM and PaddleOCR ONNX model folders into `target/tools` (no Python), `scripts/bundle.sh` bundles them with `rune bundle`; no sidecar; formats app,dmg / appimage,deb / win-dir,win-zip |
| Parity notes | `docs/parity.md` | one row per feature: status Done / Partial / Read-only / Not started / N/A, citing test names and `out/native-NN-*.png` |
| Web UI reference, design audit | `docs/ui-inventory.md`, `docs/ui-audit.md` | inventory of the React app the port copies; hand-run scored audit vs `gui/src/tokens.css` |

## CONVENTIONS
- Toolchain pinned per command: `RUSTUP_TOOLCHAIN=1.99.1`; edition 2024, rust-version 1.99.
- `rustfmt.toml`: `max_width = 120`, `use_small_heuristics = "Max"`.
- `[workspace] exclude = ["vendor", "tools"]`; `tools/quill-release` has its own lockfile and its own `[patch]` pointing at the same vendored Rune.
- Cross-subtree deps: `quill-core` is `../gui/quill-core` (path dep); fonts come from `../gui/public/fonts`.
- Dev profile: `debug = "line-tables-only"`, deps at opt-level 1, no dep debug info.
- Linux/BSD force vendored `libdbus-sys` so keyring builds without dbus dev files.
- Locales: a key missing from `en.json` fails the build; other languages fall back to English; a test checks every catalog shares keys and placeholders. Edit all five together (ar has extra plural forms).
- Runtime: `QUILL_DATA_DIR` picks the library; CLI modes `--seed-demo`, `--script <json>`, `--snap <png> --size WxH`, `mcp`/`--mcp`.

## ANTI-PATTERNS
- NEVER hand-edit `vendor/`; Rune changes go in `patches/rune-*.patch`.
- Do not move the Rune pin past `4cb7c47f` without running the tests; child `6240e0fd` panics in rune-text's ASCII punctuation audit.
- No `[patch.crates-io]` table: Rune builds from its own crates.
- Never test against a real library: use `QUILL_DATA_DIR=/tmp/...` with `--seed-demo`.
- Content the native editor cannot represent opens read-only with a notice, never silently lossy; update the `parity.md` row with the change.
- Keep `assets/brands/LICENSE` and `SIMPLE-ICONS-LICENSE.md` beside the SVGs (Lobe Icons MIT, simple-icons CC0).

## COMMANDS
```bash
bash native/scripts/vendor-rune.sh            # once, before any build
cd native && QUILL_DATA_DIR=/tmp/quill-try RUSTUP_TOOLCHAIN=1.99.1 cargo run -- --seed-demo
cargo fmt --check && cargo clippy --all-targets -- -D warnings
xvfb-run -a cargo test -- --test-threads=3    # CI form; also: cargo test -p quill-core
cargo run --release --manifest-path native/tools/quill-release/Cargo.toml -- keygen
```
CI: `.github/workflows/native.yml` (plus linux.yml, windows.yml); also builds `rune-cli` from `vendor/rune` and quill-release with `--locked`.
