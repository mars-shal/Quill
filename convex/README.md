# Quill generation ledger (Convex)

The Python pipeline appends one metadata record per long-form `WRITE` to
`output-api/generations.jsonl`. When the app is configured with a Convex HTTP
Actions URL and token, the same record is POSTed to `/generations` and becomes
queryable in the Convex dashboard.

The record contains **no document text**. It includes the run/session ids, the
provider and model, status, stage timings, corpus size, source/relevance counts,
research quality, word/section counts and token usage. When the audit ran, it
also carries the evidence volume (PDFs, sources, passages), claim verdict
counts, and citation outcomes (resolved DOIs, probable title matches, missing
and retracted references). The prompt is represented by a SHA-256 hash and its
length; a short preview is sent only when `QUILL_TELEMETRY_PROMPT=1`.

This mirror is optional and configured per installation. Without
`QUILL_CONVEX_URL` and `QUILL_CONVEX_TOKEN`, Quill still appends every record to
its local `generations.jsonl`; a failed post is logged and never fails the run.
**Settings → System** shows which of the two targets is active.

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
(`--deployment <name>` targets one explicitly).

Official builds need no per-install configuration: `utilis/generations.py`
defaults to the production `.convex.site` URL, and CI writes the token from the
`QUILL_CONVEX_TOKEN` GitHub Actions secret to a gitignored
`build/convex_token.txt`, which PyInstaller bundles. For a local build, write
the same token to that file, or set both variables in Quill's `.env` (and in
`~/.local/share/app.quill.workspace/.env` for an installed AppImage):

```bash
QUILL_CONVEX_URL=https://<deployment>.convex.site/generations
QUILL_CONVEX_TOKEN=<the token set above>
```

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
# or, from the dashboard:
# https://dashboard.convex.dev/t/ietorobong/quill/terrific-mallard-313
```

`generations:recent` returns the newest records first. The Python sidecar also
serves the last 100 local records at `GET /generations`.

## Files

- `convex/schema.ts` — table, indexes and validators
- `convex/generations.ts` — idempotent `record` mutation and `recent` query
- `convex/http.ts` — `POST /generations` with a bearer-token check
- `convex/validators.ts` — the shared argument validator
