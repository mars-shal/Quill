# kahku, native (Rune)

A second kahku desktop app drawn with [Rune](https://github.com/anomalyco/rune)
instead of a WebView, beside the Tauri app in `gui/`. Both share one backend,
`gui/quill-core`, and one data folder, so a document written in either opens in
the other. What is done and what is not is tracked in
[docs/parity.md](docs/parity.md).

## Run

Rust 1.99.1 (the version Rune pins). On Linux the build needs
`libxkbcommon`, `libwayland-client` and `libdbus-1` development files; a window
needs a Vulkan driver (Mesa's lavapipe works without a GPU).

Rune is built from its official repository at the pinned revision with the native
app's three patches applied (`patches/`). Fetch it once, before the first build:

```bash
bash native/scripts/vendor-rune.sh                     # into native/vendor/rune (ignored by git)
cd native
RUSTUP_TOOLCHAIN=1.99.1 cargo run                      # opens your real kahku library
QUILL_DATA_DIR=/tmp/quill-try cargo run -- --seed-demo # a throwaway library with sample documents
```

- `QUILL_DATA_DIR` or `--data-dir DIR` picks the folder holding `quill.db`.
  Without it the app opens the Tauri app's own folder
  (`~/.local/share/app.quill.workspace` on Linux).
- `--seed-demo` adds synthetic documents to an **empty** library only.
- `--open DOCUMENT_ID` opens a document at launch.

Running both apps on the same document at the same time is not supported:
each loads the body when it opens it, and neither sees the other's live edits
until it reopens the document.

## Check

```bash
RUSTUP_TOOLCHAIN=1.99.1 cargo fmt --check
RUSTUP_TOOLCHAIN=1.99.1 cargo clippy --all-targets -- -D warnings
RUSTUP_TOOLCHAIN=1.99.1 cargo test                     # native: model, round trip, UI flow
RUSTUP_TOOLCHAIN=1.99.1 cargo test -p quill-core       # the shared backend's own suite
```

Headless frames come from the real entry point:

```bash
QUILL_DATA_DIR=/tmp/q ./target/debug/quill-native --seed-demo --snap out/library.png --size 1280x840
QUILL_DATA_DIR=/tmp/q ./target/debug/quill-native --script qa/scripts/create-edit-save.json
```

`qa/window-session.sh` runs the app in Xvfb, drives it through XTest
(`qa/x11.py`, needs python-xlib) and captures the screen.
`qa/yjs-interop.mjs` checks the body encoding against the web app's own Yjs
(`bun native/qa/yjs-interop.mjs read path/to/quill.db`).

## MCP

kahku is a [Model Context Protocol](https://modelcontextprotocol.io) server, so an outside agent
(Claude Code, Claude Desktop, Cursor) can read and write the library while kahku itself holds no AI
keys. `quill-native mcp` (or `--mcp`) serves MCP on stdin and stdout against the same library as the
window, opens no window, and exits when stdin closes. It honours `QUILL_DATA_DIR` and `--data-dir`.
Logs go to stderr only.

Point a client at the binary. In Claude Desktop's `claude_desktop_config.json`, or a project's
`.mcp.json` for Claude Code (`claude mcp add kahku -- /path/to/quill-native mcp` does the same):

```json
{
  "mcpServers": {
    "kahku": {
      "command": "/path/to/quill-native",
      "args": ["mcp"],
      "env": { "QUILL_DATA_DIR": "/path/to/library" }
    }
  }
}
```

Leave `env` out to use the default library. `mcp::client_config_json` produces this snippet.

The same tools are served over streamable HTTP by `mcp::start_http`, on `127.0.0.1` only, at
`http://127.0.0.1:PORT/mcp` (`mcp::http_url`). Every request needs `Authorization: Bearer TOKEN`, and
anything else is answered with 401. Treat the token like a password: anyone holding it can change the
library.

Writes go through the same path as the editor: Markdown is converted to the editor's body and stored as a
Yjs update, the HTML mirror in `documents.content` is kept in step, and the text before a change is kept
as a version.
`write_document` refuses Markdown the editor cannot store without losing part of it.

`edit_document` replaces one exact passage of plain text (`find`, which must occur once and sit within one
paragraph) with `replace` inside the text node that holds it, as a single small Yjs update, so the formatting
around the change is kept; agents should prefer it to `write_document` for small changes. Each update is stored
under the client id `mcp:<client name>`, taken from the MCP handshake (`mcp:agent` when the client gives none),
and the three writing tools also record presence for the document. A window showing the same document follows
an agent live: it applies the agent's updates as they land and shows the agent's name, status and cursor at the
passage it is working on.

Tools:

- Documents: `list_documents`, `get_document`, `create_document`, `update_document`, `write_document`,
  `append_to_document`, `edit_document`, `trash_document`.
- Presence: `set_presence` (what the agent is doing and a passage of the document it is at) and
  `leave_document`.
- Tags: `list_tags`, `set_tag_color`, `rename_tag` (merges into an existing tag), `delete_tag`.
- Links: `list_links`, `save_link`, `delete_link`.
- Boards: `get_board`, `add_card`, `move_card`, `remove_card`, `rename_column`, `add_column`.
- Knowledge: `search_knowledge`, `add_knowledge`, `update_knowledge`, `share_knowledge`,
  `delete_knowledge`, `knowledge_context`.
- Mind maps: `list_maps`, `get_map`, `create_map`, `add_idea`, `remove_idea`, `rename_idea`.
- Writing styles: `list_styles`, `get_style`, `create_style`, `update_style`, `copy_style`,
  `activate_style`, `delete_style`, and `analyze_style_samples`, which measures samples locally with no
  AI and returns a profile.

Resources: every document as Markdown at `kahku://documents/{id}`, and the active writing style's
instructions at `kahku://styles/active`.

## Light mode

Settings > Appearance offers Light, Dark or System. Light mode paints one of the light
themes (Light, Paper and the five light presets, or one you make); dark mode keeps the dark
theme the Tauri app also paints. The Tauri app is dark-only, so light mode and light themes
exist in the native app alone and leave the Tauri app as it was.

## Languages

The interface comes in English, French, Spanish, German and Arabic (right to left), chosen in
Settings > Language or, by default, from the system's preferred languages. Messages live in
`locales/app/<id>.json` under keys; `build.rs` compiles them in with `rune-i18n`, and the
code reads them with `t!("key")`, `t!("key", name = value)` for `{{name}}` placeholders, and
`tp!("base", count)` for plurals. A key missing from English fails the build; a message missing
from another language reads in English, and a test checks every language has every message
with the same placeholders.

To add a language, add it to `locales/locales.json` (with `"rtl": true` for a right-to-left
one) and add `locales/app/<id>.json`. So far the catalog covers Settings; the rest of the app
still reads in English.

## Releases and updates

`.github/workflows/native.yml` builds the app on Linux, macOS and Windows for
every pull request and push that touches it, after the format, lint and test
gate. Each build packages the embedding and OCR models with the app and bundles it
with `rune bundle`: an AppImage and a
`.deb` on Linux, a `.app` and `.dmg` on macOS (Apple Silicon), a folder and
`.zip` on Windows.

The same two steps build a standalone bundle locally, with no Tauri app needed:

```bash
RUSTUP_TOOLCHAIN=1.99.1 native/scripts/build-tools.sh   # the embedding and OCR models, into native/target/tools
RUSTUP_TOOLCHAIN=1.99.1 native/scripts/bundle.sh appimage,deb   # app,dmg on macOS; win-dir,win-zip on Windows
```

The app starts no other program: no pipeline sidecar and no search server. Every
assistant turn and helper runs in Rust and calls the provider directly
(`quill_core::pipeline`, `assist`, `llm`, `doctype`, `style`, `verify`, `audit`,
`convert`), research searches the web itself (`quill_core::websearch`), and the
embedding and OCR models are read from the bundle's own resources. Slide,
spreadsheet and e-book attachments are the one thing the old pipeline read that
the app does not: they are refused with a message saying so. Token usage is
recorded per day and model in the library (`quill_core::usage`) and read by
Settings > Usage; Settings > System checks the web search, the two models and
where the generation ledger is kept, when the panel opens or **Check again** is
pressed.

A push to `main` publishes `native-build-<run>` and refreshes `native-latest`,
whose `quill-native.json` is the update manifest. Installed copies check it
shortly after launch and then periodically, download a newer release in the
background, verify it against the key compiled into the app, and offer
**Restart to update** in Settings > System. The AppImage, the `.app` and the
Windows folder update themselves; a `.deb` install is updated by its package
manager and says so. Native releases never become the repository's "latest"
release, which the Tauri app's updater reads.

Setting up signing, once:

```bash
cargo run --release --manifest-path native/tools/quill-release/Cargo.toml -- keygen
```

Store the printed `QUILL_UPDATE_PUBLIC_KEY` as a repository **variable** and
`QUILL_UPDATE_SIGNING_KEY` as a repository **secret**. Until both exist, the
workflow still builds and uploads every artifact, but the app's updater stays
off and nothing is published. On macOS, updates also need a Developer ID
signature (`APPLE_SIGN_IDENTITY` secret and a signing certificate on the
runner); ad-hoc builds install by hand.

A local build has no feed or key, so it never checks for updates; neither do
headless runs (`--snap`, `--script`).

## How it fits together

- `src/doc`: the document body. Reads the Yjs fragment `quill-body` the web
  editor binds to, splits it into editable runs (one Rune `TextEdit` each) and
  read-only nodes, and writes each edit back as the smallest Yjs change, keeping
  every mark and attribute the editor does not display.
- `src/editor.rs`: the editor view, autosave through `quill_core::ydoc`, the
  HTML mirror in `documents.content`, compaction.
- `src/library.rs`, `src/assistant.rs`: the library and the assistant pane.
- `src/backend.rs`: one worker thread with a Tokio runtime for every database,
  keyring and network call; results come back to the UI through Rune's waker.
- `src/updates.rs`: automatic updates through `rune-update`;
  `tools/quill-release` packs and signs the release workflow's update payloads.

Rune is pinned to `4cb7c47f` on its `dev` branch (`Cargo.toml`), with the native
app's patches for numbered-list starts, paragraph alignment and paragraph spacing in
`patches/` until they are upstream.
