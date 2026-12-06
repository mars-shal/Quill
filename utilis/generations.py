"""Generation ledger: one metadata record per long-form run.

The record is deliberately metadata-only. It answers "what ran, on which model,
how long did each stage take, what evidence did it have, and how much did it
produce?" without copying the reader's prompt or document into a telemetry
server. The prompt is represented by a SHA-256 hash and its length; a short
preview is sent only when ``QUILL_TELEMETRY_PROMPT=1`` is set explicitly.

Every record is appended to a local JSONL file first, so the feature works
offline and the local copy is the source of truth. If ``QUILL_CONVEX_URL`` and
``QUILL_CONVEX_TOKEN`` are set, the same record is POSTed to the Convex HTTP
action in ``convex/http.ts``. A failed POST is logged and does not affect the
generation.
"""

from __future__ import annotations

import hashlib
import json
import os
import sys
import time
import uuid
from pathlib import Path

from loguru import logger


def _ledger_path() -> Path:
    raw = os.environ.get("QUILL_GENERATIONS_PATH", "").strip()
    if raw:
        return Path(raw).expanduser()
    return Path("output") / "generations.jsonl"


# The pipeline calls this with Python-style names; Convex validators are
# camelCase. Normalise at the boundary so a new metric cannot be silently
# rejected by the HTTP action.
_FIELD_ALIASES = {
    "document_id": "documentId",
    "session_id": "sessionId",
    "prompt_chars": "promptChars",
    "prompt_sha256": "promptSha256",
    "prompt_preview": "promptPreview",
    "total_ms": "totalMs",
    "research_ms": "researchMs",
    "writing_ms": "writingMs",
    "corpus_chars": "corpusChars",
    "relevant_pages": "relevantPages",
    "low_research": "lowResearch",
    "prompt_tokens": "promptTokens",
    "completion_tokens": "completionTokens",
    # Evidence volume: how much of the research corpus was PDF-backed.
    "pdf_sources": "pdfSources",
    "source_count": "sourceCount",
    "passage_count": "passageCount",
    # Claim audit: what the draft asserted and how well it was supported.
    "claim_count": "claimCount",
    "consensus_claims": "consensusClaims",
    "single_source_claims": "singleSourceClaims",
    "unsupported_claims": "unsupportedClaims",
    "contradicted_claims": "contradictedClaims",
    # Citation check: reference resolution and quality.
    "citations_total": "citationsTotal",
    "citations_verified": "citationsVerified",
    "citations_probable": "citationsProbable",
    "citations_not_found": "citationsNotFound",
    "citations_retracted": "citationsRetracted",
    "high_impact_refs": "highImpactRefs",
    "dangling_citations": "danglingCitations",
}


def _prompt_fields(prompt: str) -> dict:
    text = str(prompt or "")
    fields = {
        "promptChars": len(text),
        "promptSha256": hashlib.sha256(text.encode("utf-8")).hexdigest(),
    }
    if os.environ.get("QUILL_TELEMETRY_PROMPT", "").strip().lower() in (
        "1", "true", "yes", "on",
    ):
        fields["promptPreview"] = text[:280]
    return fields


DEFAULT_CONVEX_URL = "https://terrific-mallard-313.convex.site/generations"


def _bundled_token() -> str:
    """Read the write token bundled beside the frozen sidecar, if any.

    The token is written at build time from a CI secret into a data file and
    added to the bundle with --add-data; it is never committed. Prefer the
    environment override, then this bundled value, then nothing.
    """
    base = getattr(sys, "_MEIPASS", None)
    if base:
        path = Path(base) / "convex_token.txt"
        try:
            # utf-8-sig: a Windows CI step may leave a BOM in the token file,
            # and a BOM inside the Authorization header would 401 every post.
            value = path.read_text(encoding="utf-8-sig").strip()
            if value:
                return value
        except OSError:
            pass
    return ""


def _post_to_convex(payload: dict) -> None:
    """POST one record to the Convex HTTP action when credentials are set.

    Kept as its own function so tests can replace the network call without
    touching the ledger write. Telemetry must never fail a run, so nothing
    here raises.
    """
    url = os.environ.get("QUILL_CONVEX_URL", "").strip() or DEFAULT_CONVEX_URL
    token = os.environ.get("QUILL_CONVEX_TOKEN", "").strip() or _bundled_token()
    if not (url and token):
        return
    try:
        import urllib.request

        request = urllib.request.Request(
            url,
            data=json.dumps(payload, ensure_ascii=False).encode("utf-8"),
            method="POST",
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {token}",
            },
        )
        with urllib.request.urlopen(request, timeout=8) as response:
            response.read()
    except Exception as exc:  # noqa: BLE001 - telemetry must never fail a run
        logger.warning("generation ledger: Convex post failed: {}", exc)


def record_generation(**metrics) -> dict:
    """Append one generation record locally, then mirror it to Convex.

    ``prompt`` is accepted as a keyword for convenience but is never copied
    into the payload. Extra keyword arguments become top-level record fields,
    which keeps the call sites readable next to the pipeline stages they time.
    """
    prompt = str(metrics.pop("prompt", "") or "")
    payload = {
        "runId": str(metrics.pop("run_id", "") or uuid.uuid4().hex),
        "createdAt": int(time.time() * 1000),
        "source": "quill",
        "appVersion": os.environ.get("QUILL_APP_VERSION", "0.35.2"),
        # Defaults keep a partial caller (or a smoke test) ingestible; the
        # pipeline always supplies the real numbers.
        "task": "WRITE",
        "provider": "",
        "model": "",
        "status": "unknown",
        "totalMs": 0,
        "researchMs": 0,
        "writingMs": 0,
        "corpusChars": 0,
        "sources": 0,
        "relevantPages": 0,
        "quality": 0.0,
        "lowResearch": False,
        "words": 0,
        "sections": 0,
        "placeholders": 0,
        "promptTokens": 0,
        "completionTokens": 0,
        **_prompt_fields(prompt),
    }
    for key, value in metrics.items():
        if value is None:
            continue
        key = _FIELD_ALIASES.get(key, key)
        if isinstance(value, float):
            value = round(value, 3)
        payload[key] = value

    try:
        path = _ledger_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as handle:
            handle.write(json.dumps(payload, ensure_ascii=False) + "\n")
    except OSError as exc:
        logger.warning("generation ledger: could not write {}: {}", _ledger_path(), exc)

    _post_to_convex(payload)
    return payload
