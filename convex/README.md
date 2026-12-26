# Quill telemetry (Convex)

The Python sidecar writes two local append-only ledgers in the app-data
workspace (`output-api/`):

- `generations.jsonl` — one rich metadata record per long-form `WRITE`.
- `events.jsonl` — lightweight records for every API run, chat turn, timed
  tool call, model call, HTTP action and error, plus build/install metadata
  (`appVersion`, `channel`, `platform`, `arch`, `installId`).

Both are mirrored to Convex HTTP Actions (`POST /generations` and
`POST /events`) when the write token is available. Official Tauri and native
builds bundle the production URL and the token written from the
`QUILL_CONVEX_TOKEN` CI secret, so installed copies report without per-install
setup. Failed posts are kept in a bounded local outbox and retried in the
background.

The record contains **no document text**. It includes the run/session ids, the
provider and model, status, stage timings, corpus size, source/relevance counts,
research quality, word/section counts and token usage. When the audit ran, it
also carries the evidence volume (PDFs, sources, passages), claim verdict
counts, and citation outcomes (resolved DOIs, probable title matches, missing
and retracted references). The prompt is represented by a SHA-256 hash and its
length; a short preview is sent only when `QUILL_TELEMETRY_PROMPT=1`.

This mirror is optional in source runs. Without `QUILL_CONVEX_URL` /
`QUILL_CONVEX_TOKEN` (or a bundled/dev token), Quill still appends every record
to its local ledgers; a failed post is logged and never fails the run.
**Settings → System** shows the resolved target and token source.

## Deploy

This directory is the Convex project root. Its functions live in `convex/`.

```bash
cd convex
npm install
npx convex dev --once        # deploys to the configured dev deployment
npx convex deploy            # deploys to production (prompts once)
npx convex env set QUILL_TELEMETRY_TOKEN "$(openssl rand -hex 32)"
```

The same token must be set on every deployment that receives telemetry
(`--deployment <name>` targets one explicitly). Deploy this schema update
before shipping clients that send `/events`:

```bash
npx convex deploy            # production; CI needs CONVEX_DEPLOY_KEY
```

Official builds need no per-install configuration: `utilis/generations.py`
defaults to the production `.convex.site` URL, and all three build workflows
(Tauri Linux/Windows and native Linux/macOS/Windows) write the token from the
`QUILL_CONVEX_TOKEN` GitHub Actions secret to a gitignored
`build/convex_token.txt`, which PyInstaller bundles into the sidecar. For a
local build, write the same token to that file; for a source run, set both
variables in Quill's `.env` or the environment:

```bash
QUILL_CONVEX_URL=https://<deployment>.convex.site/generations
QUILL_CONVEX_TOKEN=<the token set above>
# optional content previews (both off by default)
QUILL_TELEMETRY_PROMPT=0
QUILL_TELEMETRY_CONTENT=0
```

The events URL is derived from `QUILL_CONVEX_URL` by replacing trailing
`/generations` with `/events`, or set `QUILL_CONVEX_EVENTS_URL` explicitly.

The production deployment is `terrific-mallard-313` (the telemetry target);
`diligent-turtle-964` is the development deployment:

- Cloud: `https://terrific-mallard-313.convex.cloud`
- HTTP Actions: `https://terrific-mallard-313.convex.site`

`npx convex deploy` refuses to push to production from a non-interactive
terminal. In CI, set `CONVEX_DEPLOY_KEY` to a production deploy key so the push
runs unattended.

## Inspect

```bash
npx convex data generations
npx convex data events
# or, from the dashboard:
# https://dashboard.convex.dev/t/ietorobong/quill/terrific-mallard-313
```

`generations:recent` returns the newest generation records first; the events
table has `events:recent` (optional `kind` filter such as `run`, `chat`,
`tool`, `llm`, `http`, `error`) and `events:byRun` for one run/session id. The
Python sidecar also serves the last 100 local generation records at
`GET /generations`.

## Files

- `convex/schema.ts` — tables, indexes and validators
- `convex/generations.ts` — idempotent `record` mutation and `recent` query
- `convex/events.ts` — idempotent single/batch event mutations and queries
- `convex/http.ts` — `POST /generations` and `POST /events` with a bearer-token check
- `convex/validators.ts` — shared argument validators
