# native/src/mcp

## OVERVIEW
kahku as a Model Context Protocol server (`rmcp` 3.17) so outside agents (Claude Code/Desktop, Cursor) read and write the library while the app holds no AI keys. Earned its file: score ~11 + distinct domain (14 files, module boundary `mod.rs`, own transport and protocol rules).

## WHERE TO LOOK
| Task | Location | Notes |
|------|----------|-------|
| Server struct, tool router, agent instructions | `mod.rs` | `Kahku { pool, data_dir, tool_router }`; `INSTRUCTIONS` string sent to agents; `Failure(String)` |
| stdio entry | `mod.rs` `handle_cli` | `quill-native mcp` / `--mcp`: no window, exits when stdin closes; called from `main.rs` before the UI |
| HTTP entry | `http.rs` `start_http` | streamable HTTP on axum, `127.0.0.1` only, bearer token; `http_url(port)` = `http://127.0.0.1:{port}/mcp` |
| Client config snippet | `mod.rs` `client_config_json` | `mcpServers.kahku` running `<binary> mcp` with `QUILL_DATA_DIR` |
| Document tools | `docs.rs` (275, largest) | list, read, create, retitle/relabel, write, append, edit, presence, trash |
| Body as Markdown in/out | `body.rs` | `markdown_of`, `Mode`; writes append a Yjs update, keep the HTML mirror in step, save prior draft as a version |
| Targeted in-place edit | `edit.rs` (`pub(crate)`) | `replace_once(&QuillDoc, find, replace)` edits inside one text node |
| Boards, maps, tags, styles, knowledge | `boards.rs`, `maps.rs`, `tags.rs`, `styles.rs`, `knowledge.rs` | one tool group per file; `Kahku::new` sums `document_tools() + tag_tools() + link_tools() + board_tools() + knowledge_tools() + map_tools() + style_tools()` |
| Resources | `resources.rs` | `kahku://documents/{id}` (Markdown), `kahku://styles/active` |
| Tests | `tests/mod.rs`, `collab.rs`, `workspace.rs` | real SDK client over an in-memory pipe against a temp library (`quill_core::db::init_pool_at`); run in the main binary's `cargo test` |
| rmcp features | `../../Cargo.toml` | `server`, `macros`, `transport-io`, `transport-streamable-http-server`; `client` only in dev-deps |

## CONVENTIONS
- Every tool goes through `quill_core` (documents, Yjs updates, workspace store) so agent and window see one library; reuse `crate::doc` for body conversion.
- Agent writes are stored under the writing agent's Yjs client id so the window attributes them (see `collab/`).
- New tool group: new file with a `*_tools()` router, then add it to the sum in `Kahku::new`.
- Tests bound every wait with `BOUND` (30 s, `tokio::time::timeout`) so a hung server fails rather than stalls; drive through `rmcp` client, not handler calls.
- Try it by hand: `RUSTUP_TOOLCHAIN=1.99.1 cargo run -- mcp` from `native/` with `QUILL_DATA_DIR=/tmp/...`.

## ANTI-PATTERNS
- The protocol owns stdout: never `println!` in this module or anything it calls during `mcp` mode; diagnostics go to stderr.
- Never bind HTTP beyond `127.0.0.1` or serve without the bearer token.
- Never bypass `body.rs` to write a body: skipping the version, the mirror, or the update log breaks history and the web app's merge.
- Prefer `edit_document` semantics (one exact passage) for small changes; whole-body rewrites lose the writer's ability to follow the change.
