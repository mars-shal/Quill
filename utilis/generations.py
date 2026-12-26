"""Generation ledger and build telemetry.

Two local, append-only JSONL files are the source of truth:

* ``generations.jsonl`` -- one rich metadata record per long-form ``WRITE``
  run (model, stages, evidence, quality, token usage).
* ``events.jsonl`` -- lightweight records for every run, chat turn, tool call,
  model call, HTTP action and error, with build/install metadata so reports can
  be attributed to the build that produced them.

Both files are mirrored to the Convex HTTP actions when a write token is
available. Prompt and response text is never copied by default: a SHA-256 hash
and character count stand in for it, and short previews are sent only when the
reader explicitly opts in with ``QUILL_TELEMETRY_PROMPT=1`` (prompts) or
``QUILL_TELEMETRY_CONTENT=1`` (responses).

The Convex mirror is best effort and must never fail a run. Failed sends are
kept in a bounded local outbox and retried in the background. Official builds
bundle the production URL and write token; source installs can provide them
through the environment, ``.env`` or ``build/convex_token.txt``.
"""

from __future__ import annotations

import atexit
import hashlib
import json
import os
import platform
import sys
import threading
import time
import urllib.error
import uuid
from collections import deque
from pathlib import Path

from loguru import logger


# ---------------------------------------------------------------------------
# Paths and configuration
# ---------------------------------------------------------------------------


def _ledger_path() -> Path:
    raw = os.environ.get("QUILL_GENERATIONS_PATH", "").strip()
    if raw:
        return Path(raw).expanduser()
    return Path("output") / "generations.jsonl"


def _events_path() -> Path:
    raw = os.environ.get("QUILL_EVENTS_PATH", "").strip()
    if raw:
        return Path(raw).expanduser()
    return _ledger_path().with_name("events.jsonl")


def _install_id_path() -> Path:
    return _ledger_path().with_name(".quill-install-id")


def _dotenv_candidates() -> list[Path]:
    candidates = [Path.cwd() / ".env"]
    try:
        root = Path(__file__).resolve().parents[1]
        candidates.append(root / ".env")
    except (OSError, IndexError):
        pass
    seen: set[str] = set()
    unique: list[Path] = []
    for path in candidates:
        try:
            key = str(path.resolve())
        except OSError:
            key = str(path)
        if key not in seen:
            seen.add(key)
            unique.append(path)
    return unique


_DOTENV_CACHE: dict[str, tuple[float, dict[str, str]]] = {}
_DOTENV_LOCK = threading.Lock()


def _parse_dotenv(path: Path) -> dict[str, str]:
    try:
        mtime = path.stat().st_mtime
    except OSError:
        return {}
    key = str(path)
    with _DOTENV_LOCK:
        cached = _DOTENV_CACHE.get(key)
        if cached and cached[0] == mtime:
            return cached[1]
    values: dict[str, str] = {}
    try:
        raw = path.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return {}
    for line in raw.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("export "):
            line = line[7:].lstrip()
        if "=" not in line:
            continue
        name, value = line.split("=", 1)
        name = name.strip()
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
            value = value[1:-1]
        if name and value:
            values[name] = value
    with _DOTENV_LOCK:
        _DOTENV_CACHE[key] = (mtime, values)
    return values


def _dotenv_value(name: str) -> str:
    # Only consult project/workspace .env files when telemetry is explicitly on
    # (api.py/main.py set QUILL_TELEMETRY=1 at startup). Unit tests and library
    # callers that leave it unset must not pick up a developer's own .env and
    # post to the production deployment.
    if not tracking_enabled():
        return ""
    for path in _dotenv_candidates():
        value = _parse_dotenv(path).get(name, "").strip()
        if value:
            return value
    return ""


def _env(name: str, default: str = "") -> str:
    """Environment first, then a project/workspace ``.env`` file."""
    value = os.environ.get(name)
    if value is not None and value.strip():
        return value.strip()
    dotenv = _dotenv_value(name)
    if dotenv:
        return dotenv
    return default


def _bool_env(name: str, default: bool = False) -> bool:
    value = _env(name, "")
    if not value:
        return default
    return value.lower() in ("1", "true", "yes", "on")


def tracking_enabled() -> bool:
    """Whether call sites should emit event records.

    The API and CLI entry points turn this on; importing the pipeline in a unit
    test leaves it off so tests do not write events as a side effect. Direct
    calls to ``record_event`` always record.
    """
    raw = os.environ.get("QUILL_TELEMETRY", "")
    return raw.strip().lower() in ("1", "true", "yes", "on")


def prompt_preview_enabled() -> bool:
    return _bool_env("QUILL_TELEMETRY_PROMPT", False)


def content_preview_enabled() -> bool:
    return _bool_env("QUILL_TELEMETRY_CONTENT", False)


DEFAULT_CONVEX_URL = "https://terrific-mallard-313.convex.site/generations"

_PERMANENT_HTTP = (400, 401, 403, 404, 405, 409, 413, 415, 422)


def _bundled_token() -> str:
    """Read the write token bundled beside/inside the frozen sidecar, if any.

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
    try:
        next_to_exe = Path(sys.executable).resolve().parent / "convex_token.txt"
        value = next_to_exe.read_text(encoding="utf-8-sig").strip()
        if value:
            return value
    except OSError:
        pass
    return ""


def _dev_token() -> str:
    """A gitignored ``build/convex_token.txt`` for source/dev runs."""
    candidates = [Path.cwd() / "build" / "convex_token.txt"]
    try:
        candidates.append(Path(__file__).resolve().parents[1] / "build" / "convex_token.txt")
    except (OSError, IndexError):
        pass
    for path in candidates:
        try:
            value = path.read_text(encoding="utf-8-sig").strip()
        except OSError:
            continue
        if value:
            return value
    return ""


def _token_and_url() -> tuple[str, str, str]:
    """Resolve the Convex endpoint and bearer token, with the source label."""
    url = os.environ.get("QUILL_CONVEX_URL", "").strip()
    token = os.environ.get("QUILL_CONVEX_TOKEN", "").strip()
    token_source = "env" if token else ""
    url_source = "env" if url else ""

    if tracking_enabled():
        if not url:
            url = _dotenv_value("QUILL_CONVEX_URL")
            if url:
                url_source = "dotenv"
        if not token:
            token = _dotenv_value("QUILL_CONVEX_TOKEN")
            if token:
                token_source = "dotenv"
        if not token:
            token = _bundled_token()
            if token:
                token_source = "bundle"
        if not token:
            token = _dev_token()
            if token:
                token_source = "build-file"
    if not url:
        url = DEFAULT_CONVEX_URL
        url_source = "default"
    url = _normalise_generations_url(url)
    return token, url, f"{url_source}/{token_source or 'none'}"


def _normalise_generations_url(url: str) -> str:
    """Accept either the deployment origin or the full /generations URL.

    An installed workspace .env historically stored only
    ``https://<deployment>.convex.site``; posting to that root 404s and loses
    every record. Normalise an origin (no path) to ``/generations``.
    """
    from urllib.parse import urlsplit

    value = str(url or "").strip().rstrip("/")
    if not value:
        return value
    try:
        path = urlsplit(value).path
    except ValueError:
        path = ""
    if not path or path == "/":
        return value + "/generations"
    return value


def _events_url_for(base_url: str) -> str:
    explicit = _env("QUILL_CONVEX_EVENTS_URL", "")
    if explicit:
        return _normalise_events_url(explicit)
    value = _normalise_generations_url(base_url)
    if value.endswith("/generations"):
        return value[: -len("generations")] + "events"
    return value.rstrip("/") + "/events"


def _normalise_events_url(url: str) -> str:
    from urllib.parse import urlsplit

    value = str(url or "").strip().rstrip("/")
    if not value:
        return value
    try:
        path = urlsplit(value).path
    except ValueError:
        path = ""
    if not path or path == "/":
        return value + "/events"
    return value


# ---------------------------------------------------------------------------
# Per-thread correlation context
# ---------------------------------------------------------------------------

_EVENT_CONTEXT = threading.local()


def set_context(**fields) -> None:
    """Attach run/document/provider ids to events emitted on this thread.

    The API worker sets a pipeline run id or chat turn id; tool and model calls
    running inside that thread inherit it, so events:byRun shows the whole trace.
    """
    _EVENT_CONTEXT.value = {
        _FIELD_ALIASES.get(key, key): value
        for key, value in fields.items()
        if value not in (None, "")
    }


def clear_context() -> None:
    _EVENT_CONTEXT.value = {}


def _context_fields() -> dict:
    value = getattr(_EVENT_CONTEXT, "value", None)
    return dict(value) if isinstance(value, dict) else {}


# ---------------------------------------------------------------------------
# Text helpers
# ---------------------------------------------------------------------------


def hash_text(text: str) -> str:
    return hashlib.sha256(str(text or "").encode("utf-8", "replace")).hexdigest()


def sanitize_text(value, limit: int = 1000) -> str:
    """Truncate and redact common credential shapes before remote storage."""
    import re

    text = str(value or "")
    text = re.sub(r"(?i)bearer\s+[A-Za-z0-9._~+/=-]+", "Bearer <redacted>", text)
    text = re.sub(r"\bsk-[A-Za-z0-9_-]{8,}", "<redacted-key>", text)
    text = re.sub(r"\bgh[pousr]_[A-Za-z0-9_]{8,}", "<redacted-key>", text)
    text = re.sub(r"\bAIza[0-9A-Za-z_-]{16,}", "<redacted-key>", text)
    text = re.sub(r"\bxox[baprs]-[A-Za-z0-9-]{8,}", "<redacted-key>", text)
    text = re.sub(r"(?i)(api[_-]?key|token|secret|password)\s*[:=]\s*\S+", r"\1=<redacted>", text)
    if len(text) > limit:
        return text[:limit] + f"... (+{len(text) - limit} chars)"
    return text


# ---------------------------------------------------------------------------
# Build and install metadata
# ---------------------------------------------------------------------------


_APP_VERSION_FALLBACK = "0.35.8"


def app_version() -> str:
    return _env("QUILL_APP_VERSION", _APP_VERSION_FALLBACK)


def build_info() -> dict:
    return {
        "appVersion": app_version(),
        "appSource": _env("QUILL_APP_SOURCE", "python"),
        "channel": _env("QUILL_BUILD_CHANNEL", "dev"),
        "buildId": _env("QUILL_BUILD_ID", ""),
    }


def _platform_name() -> str:
    return _env("QUILL_PLATFORM", platform.system().lower() or sys.platform)


def _arch_name() -> str:
    return _env("QUILL_ARCH", platform.machine() or "unknown")


_INSTALL_ID_LOCK = threading.Lock()
_INSTALL_ID_CACHE: dict[str, str] = {}


def _install_id() -> str:
    override = _env("QUILL_INSTALL_ID", "")
    if override:
        return override
    path = _install_id_path()
    key = str(path)
    with _INSTALL_ID_LOCK:
        cached = _INSTALL_ID_CACHE.get(key)
        if cached:
            return cached
        try:
            value = path.read_text(encoding="utf-8").strip()
            if value:
                _INSTALL_ID_CACHE[key] = value
                return value
        except OSError:
            pass
        value = uuid.uuid4().hex
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(value, encoding="utf-8")
        except OSError:
            pass
        _INSTALL_ID_CACHE[key] = value
        return value


def _base_context() -> dict:
    ctx = {
        "appVersion": app_version(),
        "platform": _platform_name(),
        "arch": _arch_name(),
        "installId": _install_id(),
    }
    source = _env("QUILL_APP_SOURCE", "")
    if source:
        ctx["source"] = source
    channel = _env("QUILL_BUILD_CHANNEL", "")
    if channel:
        ctx["channel"] = channel
    build_id = _env("QUILL_BUILD_ID", "")
    if build_id:
        ctx["buildId"] = build_id
    return ctx


def telemetry_config() -> dict:
    """Resolved telemetry target without ever revealing the token value."""
    token, url, origin = _token_and_url()
    return {
        "configured": bool(token and url),
        "url": url,
        "eventsUrl": _events_url_for(url),
        "tokenSource": origin,
        "promptPreview": prompt_preview_enabled(),
        "contentPreview": content_preview_enabled(),
        "localLedger": str(_ledger_path()),
        "localEvents": str(_events_path()),
        "installId": _install_id(),
        "appVersion": app_version(),
        "appSource": _env("QUILL_APP_SOURCE", "python"),
        "channel": _env("QUILL_BUILD_CHANNEL", "dev"),
        "platform": _platform_name(),
        "arch": _arch_name(),
    }


# ---------------------------------------------------------------------------
# Field normalisation
# ---------------------------------------------------------------------------


# The pipeline calls this with Python-style names; Convex validators are
# camelCase. Normalise at the boundary so a new metric cannot be silently
# rejected by the HTTP action.
_FIELD_ALIASES = {
    "event_id": "eventId",
    "created_at": "createdAt",
    "run_id": "runId",
    "document_id": "documentId",
    "session_id": "sessionId",
    "prompt_chars": "promptChars",
    "prompt_sha256": "promptSha256",
    "prompt_preview": "promptPreview",
    "total_ms": "totalMs",
    "duration_ms": "durationMs",
    "research_ms": "researchMs",
    "writing_ms": "writingMs",
    "corpus_chars": "corpusChars",
    "relevant_pages": "relevantPages",
    "low_research": "lowResearch",
    "prompt_tokens": "promptTokens",
    "completion_tokens": "completionTokens",
    "app_version": "appVersion",
    "app_source": "appSource",
    "build_id": "buildId",
    "install_id": "installId",
    "error_type": "errorType",
    "input_chars": "inputChars",
    "input_sha256": "inputSha256",
    "output_chars": "outputChars",
    "output_sha256": "outputSha256",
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


def _normalise_fields(metrics: dict) -> dict:
    clean: dict = {}
    for key, value in metrics.items():
        if value is None:
            continue
        key = _FIELD_ALIASES.get(key, key)
        if isinstance(value, float):
            value = round(value, 3)
        elif isinstance(value, str):
            if key in ("error", "errorType"):
                value = sanitize_text(value, 1000)
            elif key in ("appVersion", "channel", "buildId", "appSource", "source"):
                value = value[:120]
            elif key not in ("promptPreview", "meta", "detail"):
                value = value[:4000]
        clean[key] = value
    return clean


def _prompt_fields(prompt: str) -> dict:
    text = str(prompt or "")
    fields = {
        "promptChars": len(text),
        "promptSha256": hash_text(text),
    }
    if prompt_preview_enabled():
        fields["promptPreview"] = sanitize_text(text, 280)
    return fields


# ---------------------------------------------------------------------------
# HTTP transport and outboxes
# ---------------------------------------------------------------------------


def _post_json(url: str, token: str, payload: dict, timeout: float = 8.0) -> None:
    import urllib.request

    request = urllib.request.Request(
        url,
        data=json.dumps(payload, ensure_ascii=False, default=str).encode("utf-8"),
        method="POST",
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {token}",
        },
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        response.read()


def _is_permanent_http(exc: BaseException) -> bool:
    return isinstance(exc, urllib.error.HTTPError) and exc.code in _PERMANENT_HTTP


def _append_outbox(path: Path, records: list[dict], limit: int = 2000) -> None:
    if not records:
        return
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as handle:
            for record in records:
                handle.write(json.dumps(record, ensure_ascii=False, default=str) + "\n")
        # Bound the file: keep the newest `limit` records if it grows past it.
        try:
            count = sum(1 for _ in path.open("r", encoding="utf-8"))
            if count > limit:
                lines = path.read_text(encoding="utf-8").splitlines()[-limit:]
                tmp = path.with_suffix(path.suffix + ".tmp")
                tmp.write_text("\n".join(lines) + "\n", encoding="utf-8")
                tmp.replace(path)
        except OSError:
            pass
    except OSError as exc:
        logger.warning("telemetry outbox: could not write {}: {}", path, exc)


def _read_outbox(path: Path, limit: int = 100) -> list[dict]:
    records: list[dict] = []
    try:
        with path.open("r", encoding="utf-8") as handle:
            for line in handle:
                if len(records) >= limit:
                    break
                try:
                    value = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if isinstance(value, dict):
                    records.append(value)
    except OSError:
        pass
    return records


def _rewrite_outbox(path: Path, remaining: list[dict]) -> None:
    try:
        if not remaining:
            path.unlink(missing_ok=True)
            return
        tmp = path.with_suffix(path.suffix + ".tmp")
        tmp.write_text(
            "\n".join(json.dumps(record, ensure_ascii=False, default=str) for record in remaining)
            + "\n",
            encoding="utf-8",
        )
        tmp.replace(path)
    except OSError as exc:
        logger.warning("telemetry outbox: could not rewrite {}: {}", path, exc)


def _outbox_tail(path: Path, limit: int = 1990) -> list[dict]:
    """All records still in the outbox (bounded), oldest first."""
    records: list[dict] = []
    try:
        with path.open("r", encoding="utf-8") as handle:
            for line in handle:
                try:
                    value = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if isinstance(value, dict):
                    records.append(value)
    except OSError:
        return []
    return records[-limit:]


def _generation_outbox_path() -> Path:
    return _ledger_path().with_name("generations-outbox.jsonl")


def _flush_generation_outbox(token: str, url: str) -> None:
    path = _generation_outbox_path()
    records = _read_outbox(path, limit=50)
    if not records:
        return
    for record in records:
        try:
            _post_json(url, token, record)
        except Exception as exc:  # noqa: BLE001 - best-effort retry
            if _is_permanent_http(exc):
                continue
            return
    _rewrite_outbox(path, _read_outbox(path, limit=2000)[len(records):])


def _post_to_convex(payload: dict) -> None:
    """POST one generation record to the Convex HTTP action when configured.

    Kept as its own function so tests can replace the network call without
    touching the ledger write. Telemetry must never fail a run, so nothing
    here raises.
    """
    if not tracking_enabled():
        return
    token, url, _ = _token_and_url()
    if not (url and token):
        return
    with _GENERATION_SEND_LOCK:
        try:
            _flush_generation_outbox(token, url)
        except Exception as exc:  # noqa: BLE001 - telemetry must never fail a run
            logger.warning("generation ledger: Convex outbox failed: {}", sanitize_text(exc, 300))
        try:
            _post_json(url, token, payload)
        except Exception as exc:  # noqa: BLE001 - telemetry must never fail a run
            if _is_permanent_http(exc):
                logger.warning(
                    "generation ledger: Convex rejected the record: {}",
                    sanitize_text(exc, 300),
                )
                return
            _append_outbox(_generation_outbox_path(), [payload], limit=2000)
            logger.warning(
                "generation ledger: Convex post failed (queued locally): {}",
                sanitize_text(exc, 300),
            )


def record_generation(**metrics) -> dict:
    """Append one generation record locally, then mirror it to Convex.

    ``prompt`` is accepted as a keyword for convenience but is never copied
    into the payload unless the reader opted into a short preview. Extra
    keyword arguments become top-level record fields, which keeps the call
    sites readable next to the pipeline stages they time.
    """
    prompt = str(metrics.pop("prompt", "") or "")
    payload = {
        "runId": str(metrics.pop("run_id", "") or uuid.uuid4().hex),
        "createdAt": int(time.time() * 1000),
        "source": "quill",
        "appVersion": app_version(),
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
    # Build metadata makes records from installed builds distinguishable.
    info = build_info()
    for key in ("channel", "buildId"):
        if info.get(key):
            payload[key] = info[key]
    if info.get("appSource"):
        payload["appSource"] = info["appSource"]
    payload["platform"] = _platform_name()
    payload["arch"] = _arch_name()
    payload["installId"] = _install_id()

    normalised = _normalise_fields({
        **{_FIELD_ALIASES.get(k, k): v for k, v in metrics.items()}
    })
    payload.update(normalised)
    payload.setdefault("error", None)
    if payload.get("error") is None:
        payload.pop("error", None)

    try:
        path = _ledger_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as handle:
            handle.write(json.dumps(payload, ensure_ascii=False, default=str) + "\n")
    except OSError as exc:
        logger.warning("generation ledger: could not write {}: {}", _ledger_path(), exc)

    _post_to_convex(payload)
    return payload


# ---------------------------------------------------------------------------
# Event ledger (runs, chats, model calls, tool calls, errors)
# ---------------------------------------------------------------------------


_EVENT_QUEUE: deque[dict] = deque()
_EVENT_COND = threading.Condition()
_EVENT_INFLIGHT = 0
_EVENT_WORKER: threading.Thread | None = None
_EVENT_SEND_LOCK = threading.Lock()
_GENERATION_SEND_LOCK = threading.Lock()
_EVENT_BACKOFF_UNTIL = 0.0
_EVENT_BACKOFF_SECONDS = 30.0
_LOCAL_WRITE_LOCK = threading.Lock()


def _events_outbox_path() -> Path:
    return _events_path().with_name("events-outbox.jsonl")


def _append_event_local(payload: dict) -> None:
    try:
        path = _events_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        line = json.dumps(payload, ensure_ascii=False, default=str) + "\n"
        with _LOCAL_WRITE_LOCK:
            with path.open("a", encoding="utf-8") as handle:
                handle.write(line)
    except OSError as exc:
        logger.warning("event ledger: could not write {}: {}", _events_path(), exc)


def _post_events(events: list[dict]) -> None:
    """POST a batch of events to the Convex HTTP action (patchable in tests)."""
    token, url, _ = _token_and_url()
    if not (url and token):
        raise RuntimeError("telemetry is not configured")
    _post_json(_events_url_for(url), token, {"events": events})


def _event_worker_loop() -> None:
    global _EVENT_INFLIGHT
    while True:
        with _EVENT_COND:
            while not _EVENT_QUEUE:
                _EVENT_COND.wait(timeout=5.0)
                break
            if not _EVENT_QUEUE:
                batch = []
            else:
                batch = [_EVENT_QUEUE.popleft() for _ in range(min(len(_EVENT_QUEUE), 50))]
                _EVENT_INFLIGHT = len(batch)
        if not batch:
            _retry_telemetry_outboxes()
            continue
        try:
            _deliver_event_batch(batch)
        finally:
            with _EVENT_COND:
                _EVENT_INFLIGHT = 0
                _EVENT_COND.notify_all()


def _retry_telemetry_outboxes() -> None:
    global _EVENT_BACKOFF_UNTIL
    token, url, _ = _token_and_url()
    if not (url and token):
        return
    now = time.monotonic()
    if now < _EVENT_BACKOFF_UNTIL:
        return
    with _EVENT_SEND_LOCK:
        # Generation outbox is retried through the same connection path.
        with _GENERATION_SEND_LOCK:
            try:
                _flush_generation_outbox(token, url)
            except Exception:  # noqa: BLE001 - telemetry must never fail a run
                pass
        path = _events_outbox_path()
        pending = _outbox_tail(path, limit=50)
        if not pending:
            return
        try:
            _post_events(pending)
        except Exception as exc:  # noqa: BLE001 - retry later
            if _is_permanent_http(exc):
                remaining = _read_outbox(path, limit=2000)[len(pending):]
                _rewrite_outbox(path, remaining)
                return
            _EVENT_BACKOFF_UNTIL = time.monotonic() + _EVENT_BACKOFF_SECONDS
            return
        remaining = _read_outbox(path, limit=2000)[len(pending):]
        _rewrite_outbox(path, remaining)
        _EVENT_BACKOFF_UNTIL = 0.0


def _deliver_event_batch(batch: list[dict]) -> None:
    global _EVENT_BACKOFF_UNTIL
    token, url, _ = _token_and_url()
    if not (url and token) or not batch:
        return
    with _EVENT_SEND_LOCK:
        path = _events_outbox_path()
        # First try anything stranded from an earlier offline period.
        pending = _outbox_tail(path, limit=50)
        if pending:
            if time.monotonic() < _EVENT_BACKOFF_UNTIL:
                _append_outbox(path, batch)
                return
            try:
                _post_events(pending)
            except Exception as exc:  # noqa: BLE001 - telemetry must never fail a run
                if _is_permanent_http(exc):
                    remaining = _read_outbox(path, limit=2000)[len(pending):]
                    _rewrite_outbox(path, remaining)
                else:
                    _EVENT_BACKOFF_UNTIL = time.monotonic() + _EVENT_BACKOFF_SECONDS
                    _append_outbox(path, batch)
                    return
            else:
                remaining = _read_outbox(path, limit=2000)[len(pending):]
                _rewrite_outbox(path, remaining)
                _EVENT_BACKOFF_UNTIL = 0.0

        if time.monotonic() < _EVENT_BACKOFF_UNTIL:
            _append_outbox(path, batch)
            return
        try:
            _post_events(batch)
        except Exception as exc:  # noqa: BLE001 - telemetry must never fail a run
            if _is_permanent_http(exc):
                logger.warning(
                    "event ledger: Convex rejected a batch: {}",
                    sanitize_text(exc, 300),
                )
                return
            _append_outbox(path, batch)
            _EVENT_BACKOFF_UNTIL = time.monotonic() + _EVENT_BACKOFF_SECONDS
        else:
            _EVENT_BACKOFF_UNTIL = 0.0


def _ensure_event_worker() -> None:
    global _EVENT_WORKER
    with _EVENT_COND:
        if _EVENT_WORKER is not None and _EVENT_WORKER.is_alive():
            return
        _EVENT_WORKER = threading.Thread(
            target=_event_worker_loop, name="quill-telemetry", daemon=True
        )
        _EVENT_WORKER.start()


def flush_events(timeout: float = 3.0) -> bool:
    """Wait for queued events to be delivered (used by tests and shutdown)."""
    token, url, _ = _token_and_url()
    if not (url and token):
        return False
    _ensure_event_worker()
    deadline = time.monotonic() + max(0.0, timeout)
    with _EVENT_COND:
        _EVENT_COND.notify_all()
        while (_EVENT_QUEUE or _EVENT_INFLIGHT) and time.monotonic() < deadline:
            _EVENT_COND.wait(timeout=max(0.01, deadline - time.monotonic()))
        return not _EVENT_QUEUE and not _EVENT_INFLIGHT


def _shutdown_events() -> None:
    try:
        flush_events(timeout=1.5)
    except Exception:  # noqa: BLE001 - never fail interpreter shutdown
        pass


atexit.register(_shutdown_events)


def record_event(kind: str = "event", **fields) -> dict:
    """Append one metadata event locally and queue it for the Convex mirror.

    Every required field has a safe default so one malformed call site cannot
    abort a run. Text content is never included unless the caller explicitly
    opted into a preview; ``meta`` carries small structured extras.
    """
    raw = {"kind": str(kind or "event"), **fields}
    # Pop identity fields before normalisation so callers can override slots.
    event_id = str(raw.pop("event_id", raw.pop("eventId", "")) or uuid.uuid4().hex)
    created_at = int(raw.pop("created_at", raw.pop("createdAt", 0)) or int(time.time() * 1000))
    payload = {
        "eventId": event_id,
        "createdAt": created_at,
        "kind": str(raw.pop("kind", "event")),
        "name": str(raw.pop("name", "") or raw.get("task") or kind or "event")[:160],
        "source": _env("QUILL_APP_SOURCE", "python"),
        "status": str(raw.pop("status", "ok") or "ok")[:40],
        **_base_context(),
    }
    # Source/build context may be overridden by explicit fields.
    meta = raw.pop("meta", None)
    # Context fills correlation ids unless this event supplies its own.
    for key, value in _context_fields().items():
        payload.setdefault(key, value)
    clean = _normalise_fields(raw)
    payload.update(clean)
    if isinstance(meta, dict):
        try:
            serialised = json.dumps(meta, ensure_ascii=False, default=str)
            if len(serialised) > 4000:
                meta = {"truncated": serialised[:4000]}
        except (TypeError, ValueError):
            meta = {"unserialisable": True}
        payload["meta"] = meta

    _append_event_local(payload)

    token, url, _ = _token_and_url() if tracking_enabled() else ("", "", "")
    if token and url:
        # Only enqueue when there is a configured remote target; otherwise the
        # local file stays the source of truth and no worker is started.
        with _EVENT_COND:
            if len(_EVENT_QUEUE) < 5000:
                _EVENT_QUEUE.append(payload)
            _EVENT_COND.notify_all()
        _ensure_event_worker()
    return payload
