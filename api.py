"""HTTP API for the Quill pipeline, for the Tauri GUI to drive over the network.

    uv run python api.py                    # 0.0.0.0:8000
    uv run python api.py --port 9000

Why SSE rather than polling: a run takes 400-1400s. Polling for twenty minutes
is wasted requests and a stale progress bar, and the engine already emits one
structured record per section, so the progress a user wants is already being
produced and simply is not being forwarded.

Why the pipeline is not modified: events come from a loguru sink that parses the
JSON records the engine already writes (COHERENCE {...}, GROUNDING {...},
write gate result: ...). An event bus inside the pipeline would make every CLI
run pay for a feature only the GUI needs.

Intended deployment is a private compose network with the Tauri backend calling
in, so there is deliberately no authentication here. Do not expose this port to a
network you do not control: a single POST starts a run that spends LLM quota.
"""

from __future__ import annotations

import argparse
import os
import json
import platform
import re
import shutil
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from datetime import datetime, timezone
from functools import wraps
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from loguru import logger

from components.orchestrator import (
    TaskRouter, document_type_style, infer_document_type, is_document_question,
    is_document_transform_request, is_new_work_request, normalize_task_type,
)
from components.sessionManager import SessionManager
from utilis.attachments import (
    extract_attachment_outline, is_template_request, strip_attachments,
)
from utilis.generationControl import GenerationCancelled, GenerationControl, use_control
from utilis import generations as telemetry

# ---------------------------------------------------------------------------
# run registry
# ---------------------------------------------------------------------------


class Run:
    """One pipeline run: status snapshot plus an append-only event log."""

    def __init__(self, run_id: str, prompt: str, document_id: str,
                 session_name: str, concept_mode: str,
                 provider: dict | None = None) -> None:
        self.id = run_id
        self.prompt = prompt
        self.document_id = document_id
        self.session_name = session_name
        self.concept_mode = concept_mode
        # Resolved by the GUI from the provider registry and the credential
        # store. Present on every request the current client makes; optional only
        # so an older GUI still reaches the pipeline's own configuration.
        self.provider = provider or {}
        self.status = "queued"          # queued|running|done|failed|cancelled
        self.created = datetime.now(timezone.utc).isoformat(timespec="seconds")
        self.started_at: float | None = None
        self.finished_at: float | None = None
        self.events: list[dict] = []
        self.result: dict | None = None
        self.error: str = ""
        self.cancelled = False
        self._seq = 0
        self._cv = threading.Condition()

    def emit(self, event: str, **data) -> None:
        with self._cv:
            self._seq += 1
            self.events.append({"seq": self._seq, "event": event,
                                "t": round(time.time() - (self.started_at or time.time()), 2),
                                **data})
            self._cv.notify_all()

    def snapshot(self) -> dict:
        return {
            "id": self.id,
            "status": self.status,
            "prompt": self.prompt,
            "document_id": self.document_id,
            "concept_mode": self.concept_mode,
            "created": self.created,
            "elapsed": round((self.finished_at or time.time()) - (self.started_at or time.time()), 1)
            if self.started_at else 0.0,
            "error": self.error,
            "written": (self.result or {}).get("written"),
            "placeholders": (self.result or {}).get("placeholder"),
            "session_name": (self.result or {}).get("session_name"),
            "event_count": len(self.events),
        }

    def since(self, seq: int, timeout: float):
        """Yield events newer than ``seq``, blocking until one arrives or timeout."""
        cursor = seq
        deadline = time.time() + timeout
        while True:
            with self._cv:
                pending = [e for e in self.events if e["seq"] > cursor]
                if not pending and self.status in ("done", "failed", "cancelled"):
                    return
                if not pending:
                    remaining = deadline - time.time()
                    if remaining <= 0:
                        return
                    self._cv.wait(min(remaining, 1.0))
                    continue
            for event in pending:
                cursor = event["seq"]
                yield event


class ChatTurn:
    """One chat turn's live stage feed.

    A chat turn has no run object: it is classified, dispatched once, and
    answered once. It still *does* things on the way there -- classifies, works
    out the subject, searches, writes -- and the timing wrapper already records
    every one of them. They went to the terminal and nowhere else, because the
    only thing wired to the sink was `Run`.

    `emit` deliberately matches `Run.emit`, so the same sink can feed both and a
    stage is just an event carrying a label a reader can read.
    """

    def __init__(self) -> None:
        self.id = uuid.uuid4().hex
        self.events: list[dict] = []
        self.done = False
        self.cancelled = False
        self.reply: dict | None = None
        self.error = ""
        # The last label emitted. The timing wrapper fires once per call, and a
        # retry re-enters the same engine, so without this the panel would list
        # "Searching the web" four times in a row.
        self.last_stage = ""
        self._seq = 0
        self._started = time.time()
        self._cv = threading.Condition()
        self.control = GenerationControl(self._control_event)

    def _control_event(self, payload: dict) -> None:
        self.emit("control", **payload)

    def emit(self, event: str, **data) -> None:
        with self._cv:
            self._seq += 1
            self.events.append({
                "seq": self._seq,
                "event": event,
                "t": round(time.time() - self._started, 2),
                **data,
            })
            self._cv.notify_all()

    def finish(self) -> None:
        with self._cv:
            self.done = True
            self._cv.notify_all()

    def pause(self) -> dict:
        return self.control.pause()

    def resume(self) -> dict:
        return self.control.resume()

    def cancel(self) -> None:
        with self._cv:
            self.cancelled = True
            self.done = True
            self._cv.notify_all()
        self.control.cancel(notify=False)

    def stream(self):
        """Yield events as they arrive, returning once the turn is over."""
        cursor = 0
        while True:
            with self._cv:
                pending = [e for e in self.events if e["seq"] > cursor]
                if not pending and self.done:
                    return
                if not pending:
                    self._cv.wait(0.5)
                    continue
            for event in pending:
                cursor = event["seq"]
                yield event


RUNS: dict[str, Run] = {}
CHAT_TURNS: dict[str, ChatTurn] = {}
_CHAT_LOCK = threading.Lock()
_RUNS_LOCK = threading.Lock()
_CURRENT = threading.local()


# ---------------------------------------------------------------------------
# request / error telemetry
# ---------------------------------------------------------------------------


def _note_http(code: int, error: str = "") -> None:
    """Remember the response status for the request wrapper's event."""
    ctx = getattr(_CURRENT, "http", None)
    if not isinstance(ctx, dict):
        return
    try:
        ctx["status"] = int(code)
    except (TypeError, ValueError):
        ctx["status"] = 500
    if error:
        ctx["error"] = telemetry.sanitize_text(error, 1000)


def _http_telemetry(verb: str, log_success: bool = True):
    """Record one HTTP action (and every failed request) without breaking it."""
    def decorate(func):
        @wraps(func)
        def wrapper(self, *args, **kwargs):
            if not telemetry.tracking_enabled():
                return func(self, *args, **kwargs)
            started = time.monotonic()
            route = str(getattr(self, "path", "") or "").split("?", 1)[0] or "/"
            ctx = {"verb": verb, "route": route, "started": started, "status": 0, "error": ""}
            previous = getattr(_CURRENT, "http", None)
            _CURRENT.http = ctx
            raised: BaseException | None = None
            try:
                return func(self, *args, **kwargs)
            except BaseException as exc:
                raised = exc
                ctx["status"] = 500
                ctx["error"] = f"{type(exc).__name__}: {exc}"
                raise
            finally:
                _CURRENT.http = previous
                status = int(ctx.get("status") or (500 if raised else 0))
                error = str(ctx.get("error") or "")
                if raised is not None and not error:
                    error = f"{type(raised).__name__}: {raised}"
                if log_success or status >= 400 or status == 0:
                    if status == 0:
                        error = error or "the handler returned no response"
                    meta = {"verb": verb, "route": route}
                    if status:
                        meta["httpStatus"] = status
                    try:
                        telemetry.record_event(
                            "http",
                            name=f"{verb} {route}",
                            status="ok" if 0 < status < 400 else "error",
                            durationMs=round((time.monotonic() - started) * 1000, 1),
                            error=error or None,
                            errorType=type(raised).__name__ if raised is not None else None,
                            meta=meta,
                        )
                    except Exception:  # noqa: BLE001 - telemetry must never fail a request
                        pass
        return wrapper
    return decorate


_ERROR_SINK_ID = None


def _telemetry_error_sink(message) -> None:
    """Forward ERROR/CRITICAL log records as error events.

    Guards against re-entering itself when the telemetry layer logs a warning
    or error of its own, and skips its own logger namespace.
    """
    record = message.record
    if getattr(_CURRENT, "in_telemetry", False):
        return
    name = str(record.get("name") or "")
    if name.startswith("utilis.generations"):
        return
    previous = getattr(_CURRENT, "in_telemetry", False)
    _CURRENT.in_telemetry = True
    try:
        text = str(record.get("message") or "")
        exc = record.get("exception")
        if exc is not None:
            try:
                text = f"{text} | {exc[0].__name__}: {exc[1]}"
            except Exception:
                pass
        telemetry.record_event(
            "error",
            name=f"{name}.{record.get('function', '')}",
            status="error",
            error=text,
            errorType=str(record.get("level").name if record.get("level") else "ERROR"),
            meta={
                "logger": name[:160],
                "line": int(record.get("line") or 0),
            },
        )
    except Exception:  # noqa: BLE001 - a log sink must never raise
        pass
    finally:
        _CURRENT.in_telemetry = previous


def _install_error_sink() -> None:
    global _ERROR_SINK_ID
    if not telemetry.tracking_enabled():
        return
    if _ERROR_SINK_ID is not None:
        try:
            logger.remove(_ERROR_SINK_ID)
        except ValueError:
            pass
    _ERROR_SINK_ID = logger.add(
        _telemetry_error_sink, level="ERROR", catch=True, format="{message}",
    )


def _install_uncaught_hooks() -> None:
    if not telemetry.tracking_enabled():
        return
    previous_sys = sys.excepthook

    def _sys_hook(exc_type, exc, tb):
        try:
            telemetry.record_event(
                "error",
                name="uncaught",
                status="error",
                error=f"{exc_type.__name__}: {exc}",
                errorType=exc_type.__name__,
            )
        except Exception:
            pass
        previous_sys(exc_type, exc, tb)

    sys.excepthook = _sys_hook
    previous_thread = threading.excepthook

    def _thread_hook(args):
        try:
            telemetry.record_event(
                "error",
                name="uncaught.thread",
                status="error",
                error=f"{args.exc_type.__name__}: {args.exc_value}",
                errorType=args.exc_type.__name__,
            )
        except Exception:
            pass
        previous_thread(args)

    threading.excepthook = _thread_hook


# ---------------------------------------------------------------------------
# loguru tap -> run events
# ---------------------------------------------------------------------------

_COHERENCE = re.compile(r"COHERENCE (\{.*\})")
_GROUNDING = re.compile(r"GROUNDING (\{.*\})")
_STRUCTURE = re.compile(r"STRUCTURE (\{.*\})")
_WRITE_GATE = re.compile(r"write gate result: written=(\d+) placeholder=(\d+)")
_DRIFT = re.compile(r"research gate: DRIFT \((\w+)\)")
_ENTITY = re.compile(r"entity resolution: (.+)")
_EMBED_STAGE = re.compile(r"^EMBEDDING_(DOWNLOAD|READY)\b")

# `utilis.timing`'s own line: "DocumentParser.parse_text took 0.001s (call #1, ...)".
_TIMING = re.compile(r"^([A-Za-z_][\w.]*) took ([\d.]+)s")

# A search call's CALL line carries the query, and the query is the part a
# reader recognises: `Searching: what dogs perceive against domestication
# theories` reads as the work, while the completion line can only say that a
# search happened.
_CALL_QUERY = re.compile(r"^CALL\s+([A-Za-z_][\w.]*)\s+query=(.*)$")

# The handler id of the last sink registration. `logger.add` returns a new id
# every call, so re-installing without holding this would stack handlers.
_SINK_ID: int | None = None

# The engine's call names, as the sentence a reader should see.
#
# This table is the whole point of the streaming endpoint: the panel is not
# meant to print "SqliteDatabase.get took 0.000s". Only calls a reader would
# recognise as progress are listed, the first match wins, and anything else is
# dropped -- a missing entry means "not worth showing", not "show it raw".
_STAGE_LABELS = (
    (re.compile(r"^DocumentParser\."), "Reading the document"),
    (re.compile(r"^ConceptEngine\._prompt_concept"), "Working out the subject"),
    (re.compile(r"^ResearchEngine\.search"), "Searching the web"),
    (re.compile(r"^ResearchEngine\._searxng"), "Searching the web"),
    (re.compile(r"^ResearchEngine\._(ddg|bing)"), "Searching the web"),
    (re.compile(r"^ResearchEngine\._fetch"), "Reading a source"),
        (re.compile(r"^Agent\.Nous"), "Reading the question"),
    (re.compile(r"^Agent\.Sage"), "Thinking it through"),
    # The writer's class is `WritingEngine`. These entries named `Writer` and
    # `SectionWriter`, which no module defines, so the writing half of every
    # write turn was dropped as noise -- "Thinking" was the last thing the
    # panel ever heard before the document appeared.
    (re.compile(r"^WritingEngine\.planner"), "Planning the document"),
    (re.compile(r"^WritingEngine\._write_body"), "Drafting a section"),
    (re.compile(r"^WritingEngine\.writer"), "Drafting the document"),
    (re.compile(r"^WritingEngine\._outline"), "Planning the sections"),
            (re.compile(r"^WritingEngine\.dedupe"), "Tidying up the draft"),
        (re.compile(r"^PlagiarismEngine\.(check|document_check|run)"), "Checking for plagiarism"),
)


def _human_stage(name: str) -> str:
    """The readable sentence for one engine call, or empty if it is noise."""
    for pattern, label in _STAGE_LABELS:
        if pattern.match(name):
            return label
    return ""


# The open document's `kind` names a form the type rules also know. Kept here
# rather than imported from orchestrator's private table so the prompt inspector
# can name the resolved type without reaching into another module's internals.
_KIND_TO_TYPE = {
    "thesis": "thesis",
    "paper": "paper",
    "report": "report",
    "notes": "meeting",
    "meeting": "meeting",
    "essay": "essay",
    "proposal": "proposal",
    "chapter": "chapter",
}


def _prompt_strings(prompt: str, document_type: str = "auto", kind: str = "",
                    writing_profile: str = "") -> dict:
    """Assemble the three read-only strings the prompt inspector shows.

    Kept out of the HTTP handler so it can be tested without a socket, and so
    there is exactly one place that decides which type and profile a request
    resolves to. It never reads a provider, an API key or a raw system prompt.
    """
    prompt = str(prompt or "").strip()
    document_type = str(document_type or "auto").strip() or "auto"
    kind = str(kind or "").strip().lower()
    custom = str(writing_profile or "").strip()

    from components.writing_profiles import default_writing_profile

    inferred = infer_document_type(prompt)
    resolved = document_type.lower()
    if resolved in ("", "auto"):
        resolved = inferred or _KIND_TO_TYPE.get(kind, kind) or "auto"
    rule = document_type_style(document_type, kind, prompt)
    built = default_writing_profile(resolved, kind)
    profile = custom or built
    return {
        "document_type": resolved,
        "inferred_type": inferred,
        "type_rule": rule,
        "writing_profile": profile,
        "profile_source": "custom" if custom else ("default" if built else "none"),
    }


def _emit_evidence(run, event: str, step: str = "", **data) -> None:
    """Publish one structured verdict as a stage-like event, with its JSON.

    Long-form runs already forward every event to the GUI, so the typed event is
    the record. A chat turn only renders `stage`; pipeline.rs maps these typed
    events onto the same channel. Carrying a readable `step` alongside the JSON
    means a client does not have to invent the sentence, and `data` keeps the
    numbers together so the panel can show `3 claims · 2 corroborated` under the
    row. The payload is duplicated inside `data` so an older client that reads
    only the top-level keys still sees them.
    """
    payload = {key: value for key, value in data.items()}
    run.emit(event, step=step, **payload, data=payload)


def _install_sink() -> None:
    """Register the log tap so it survives timing's own handler reset.

    utilis.timing._configure() calls logger.remove() before adding its file and
    console handlers, and it runs lazily on the first @timed call - that is, the
    instant a run starts. A sink registered at startup is therefore removed
    moments later and no events ever reach the GUI. Registering from inside the
    worker, after timing has configured itself, is the only point at which the
    handler set is stable.

    The previous registration is dropped first. This is called per chat turn as
    well as per run, and `logger.add` returns a new handler every time: without
    the removal, a session with twenty questions would carry twenty sinks and
    every stage would be emitted twenty times.
    """
    global _SINK_ID
    from utilis import timing
    timing._configure()
    if _SINK_ID is not None:
        try:
            logger.remove(_SINK_ID)
        except ValueError:
            # timing._configure() already removed it, which is its privilege.
            pass
    _SINK_ID = logger.add(_sink, level="INFO")
    _install_error_sink()


def _parse_json_object(text: str, prefix: str) -> dict | None:
    """Pull a JSON object out of a log line, tolerating a truncated tail.

    The engine's records are long - a GROUNDING line runs to several hundred
    characters - and loguru's own formatting clips them on some sinks, so the
    tail can be missing mid-object. json.loads would then raise and the event
    would be dropped silently. raw_decode reads as far as it can and yields the
    keys that did arrive, which is exactly what a progress stream needs: a
    partial verdict beats no verdict.
    """
    start = text.find("{")
    if start == -1:
        return None
    decoder = json.JSONDecoder()
    try:
        obj, _ = decoder.raw_decode(text[start:])
        return obj if isinstance(obj, dict) else None
    except json.JSONDecodeError:
        # Truncated: close the last incomplete value and retry once.
        for cut in range(len(text) - 1, start, -1):
            if text[cut] not in ",{":
                continue
            try:
                obj, _ = decoder.raw_decode(text[start:cut] + "}")
                return obj if isinstance(obj, dict) else None
            except json.JSONDecodeError:
                continue
    return None


def _sink(message) -> None:
    """Forward engine records onto the current run's, or chat turn's, log.

    A loguru sink is global and every run logs to the same place, so the active
    consumer is tracked per-thread: the pipeline is synchronous inside its own
    thread, so thread-local attribution is exact and needs no run id in the log
    line itself. A chat turn publishes the same thread-local under `turn`.
    """
    run = getattr(_CURRENT, "run", None) or getattr(_CURRENT, "turn", None)
    if run is None:
        return
    text = message.record["message"]

    if isinstance(run, ChatTurn) and (m := _EMBED_STAGE.match(text)):
        stage = "Downloading resources" if m.group(1) == "DOWNLOAD" else "Loading the local model"
        if stage != run.last_stage:
            run.last_stage = stage
            run.emit("stage", step=stage, source="EMBED", took=0.0)
        return

    # The timing wrapper's line, which is what a chat turn shows as progress.
    # Only a turn takes these: a run already reports by section, and a per-call
    # list would be noise on top of that -- and `stage` is not one of the run
    # events the panel knows how to read, so forwarding it there would leak an
    # unknown event type into a channel with its own vocabulary.
    if (m := _TIMING.match(text)):
        if not isinstance(run, ChatTurn):
            return
        stage = _human_stage(m.group(1))
        if not stage or stage == run.last_stage:
            return
        # A generic "Searching the web" straight after a query row is the same search
        # arriving twice -- once from its CALL line (which carries the query)
        # and once from its completion. The query row is the better half.
        if stage == "Searching the web" and run.last_stage.startswith("Searching:"):
            return
        run.last_stage = stage
        run.emit("stage", step=stage, source=m.group(1), took=float(m.group(2)))
        return

    # The search half of the pair above: the CALL line, with its query.
    if isinstance(run, ChatTurn) and (m := _CALL_QUERY.match(text)):
        query = " ".join(m.group(2).split())[:80]
        stage = f"Searching: {query}"
        if stage != run.last_stage:
            run.last_stage = stage
            run.emit("stage", step=stage, source=m.group(1), took=0.0)
        return

    if _GROUNDING.search(text):
        d = _parse_json_object(text, "GROUNDING")
        if d is None:
            return
        # `unverified` was a list in the first grounding record and is a count
        # in the writer's newer log line. Treating it as a list raised inside
        # the loguru sink, which printed a logging traceback instead of a
        # progress event and left the panel without that step.
        unverified = d.get("unverified")
        if isinstance(unverified, (list, tuple, set, dict)):
            unverified = len(unverified)
        else:
            try:
                unverified = int(unverified or 0)
            except (TypeError, ValueError):
                unverified = 0
        grounding_section = str(d.get("section") or "")[:80]
        _emit_evidence(
            run, "grounding",
            step=(
                f"Checked \u201c{grounding_section}\u201d against its sources"
                if grounding_section else "Checked the draft against its sources"
            ),
            section=grounding_section,
            claims=d.get("claims"), corroborated=d.get("corroborated"),
            unverified=unverified,
            authority_suspects=d.get("authority_suspects"),
        )
        return
    if _COHERENCE.search(text):
        d = _parse_json_object(text, "COHERENCE")
        if d is None:
            return
        section = str(d.get("section") or "")[:80]
        _emit_evidence(
            run, "section",
            step=(f"Reviewed \u201c{section}\u201d" if section else "Reviewed a section"),
            section=section, attempt=d.get("attempt"),
            verdict=d.get("verdict"), words=d.get("words"),
        )
        # A write is the one task long enough that its sections *are* the
        # progress: the body is produced section by section, and each section
        # takes minutes. Without this the panel shows one unchanging line for
        # the whole write, because the only other per-section signal is a
        # timing line that names the call and not the section.
        if isinstance(run, ChatTurn) and section:
            step = f"Writing \u201c{section}\u201d"
            if step != run.last_stage:
                run.last_stage = step
                run.emit("stage", step=step, source="COHERENCE", took=0.0)
        return
    if _STRUCTURE.search(text):
        d = _parse_json_object(text, "STRUCTURE")
        if d is None:
            return
        missing = [str(item) for item in (d.get("missing") or [])]
        _emit_evidence(
            run, "structure",
            step=(
                "Checked the document structure"
                if d.get("ok")
                else f"Structure incomplete: {', '.join(missing)}"
            ),
            ok=bool(d.get("ok")),
            missing=missing,
            document_type=str(d.get("document_type") or ""),
            references_missing=bool(d.get("references_missing")),
        )
        return
    if (m := _WRITE_GATE.search(text)):
        _emit_evidence(
            run, "write_gate",
            step="Checked the draft for placeholders",
            written=int(m.group(1)), placeholder=int(m.group(2)),
        )
        return
    if (m := _DRIFT.search(text)):
        _emit_evidence(run, "drift", step=f"Research drift: {m.group(1)}",
                       signal=m.group(1))
        return
    if (m := _ENTITY.search(text)):
        _emit_evidence(run, "entity", step=f"Resolved {m.group(1)[:80]}",
                       detail=m.group(1)[:200])


# ---------------------------------------------------------------------------
# worker
# ---------------------------------------------------------------------------


# Every request shape the client knows how to speak. An unknown one is refused
# by name rather than silently defaulted: defaulting is how a provider ends up
# "working" while quietly talking to an endpoint it does not support, and the
# only symptom is output that is subtly wrong.
# `cli` is not a request shape but a transport: the turn is handed to a CLI
# agent's one-shot invocation (`opencode run --format json`, `codex exec
# --json`, ...) and answered on stdout. It lives in this tuple because it is
# still a provider protocol as far as every caller is concerned.
PROTOCOLS = ("openai_chat", "openai_responses", "anthropic_messages", "google_generative", "cli")


# Task types whose engines read an existing document. They are handed the
# ephemeral draft's id; everything else runs against the prompt alone.
_DOCUMENT_TASKS = ("WRITE", "REWRITE", "CRITIQUE", "FORMAT")

# The prefix the chat's throwaway document is stored under. Every key a task
# derives from a document id (`written:{id}`, `research:{id}`, ...) inherits it,
# so one prefix scan removes the whole turn's scratch and nothing of the user's.
_CHAT_DOC_PREFIX = "chat:"


def _chat_task_blocked(result) -> bool:
    """Whether a prerequisite task stopped before producing a document.

    Chat's REWRITE and CRITIQUE turns write the draft first. That write can be
    refused by the relevance gate, and the turn used to continue into a rewrite
    of nothing -- which the write gate reported as `written=0 placeholder=21`
    instead of the real refusal. A blocked write ends the turn.
    """
    return isinstance(result, dict) and bool(result.get("blocked") or result.get("error"))


def _emit_draft(markdown: str, task: str = "") -> None:
    """Publish a partial document to the streaming turn, if there is one."""
    turn = getattr(_CURRENT, "turn", None)
    if turn is None or not str(markdown or "").strip():
        return
    turn.emit("draft", markdown=str(markdown), task=task)


def _chat_sources(research: dict) -> list:
    """The pages a research payload grounded an answer in, as chat sources."""
    return [
        {"title": str(p.get("title") or ""), "url": str(p.get("url") or "")}
        for p in (research.get("pages") or [])
        if p.get("url")
    ]


def _normalise_chat_answer(task_type: str, result) -> dict:
    """Turns any task result into the one shape the chat panel renders.

    The six task types return six different shapes -- a bare string, a markdown
    document, a research payload, a critique. The panel needs one shape, so the
    whole point of this function is that it never lets a raw shape through: a
    result it cannot read is an error, not an empty answer.
    """
    if isinstance(result, str):
        text = result.strip()
        if not text:
            raise RuntimeError(f"{task_type} returned nothing")
        # Only SMALLTALK answers in prose. A bare string from any other type is
        # not an answer -- it is a routing failure (`Unknown task type: ...`) --
        # and rendering it as the reply is exactly how a broken turn reads as a
        # completed one.
        if task_type != "SMALLTALK":
            raise RuntimeError(text)
        return {"reply": text, "task": task_type, "sources": []}

    if not isinstance(result, dict):
        raise RuntimeError(f"{task_type} returned {type(result).__name__}, not a result")

    # The pipeline asked a question instead of writing. This is not an error and
    # not a document: the panel renders the card and the answers come back as
    # the next turn.
    needs_input = result.get("needs_input")
    if isinstance(needs_input, dict) and needs_input.get("questions"):
        return {
            "reply": (
                "I couldn't find usable sources for that subject. "
                "A few choices will change the result."
            ),
            "task": task_type,
            "sources": [],
            "questions": needs_input.get("questions") or [],
            "needs_input": needs_input,
            "wrote_document": False,
        }

    if result.get("blocked"):
        raise RuntimeError(str(result.get("error") or result["blocked"]))
    if result.get("error"):
        raise RuntimeError(str(result["error"]))

    if task_type in ("WRITE", "REWRITE", "FORMAT"):
        markdown = str(result.get("markdown") or "").strip()
        if not markdown:
            raise RuntimeError(f"{task_type} produced no document")
        # A provider failure must never be stored as prose. The sidebar error
        # belongs in the bubble; writing it into the page replaces the reader's
        # document with a stack of provider JSON.
        if re.match(r"^(?:still failing after|Error code: \d+|OpenRouter needs)", markdown):
            raise RuntimeError(markdown)
        # A blocked write still returns markdown -- the writer emits a
        # "Generation Halted" notice where the sections would have gone, because
        # a reader deserves to know why nothing was written. That notice is not
        # a document, so the gate's own count decides whether the panel may put
        # it in the editor or must keep it in the bubble.
        gate = result.get("write_gate") or {}
        produced = gate.get("written") if isinstance(gate, dict) else None
        # A halt stub is not the reader's document. Treating it as one is how a
        # failed rewrite replaced 44k characters of work with a notice; the
        # panel keeps it in the bubble when this flag is false.
        halted = (
            markdown.lstrip().startswith("# Generation Halted")
            or "THIS RUN PRODUCED NO CONTENT" in markdown
        )
        return {
            "reply": markdown,
            "task": task_type,
            "sources": _chat_sources({"pages": result.get("research_pages") or []}),
            "wrote_document": not halted and (produced is None or int(produced) > 0),
        }

    if task_type == "CRITIQUE":
        thoughts = str((result.get("critique") or {}).get("thoughts") or "").strip()
        if not thoughts:
            raise RuntimeError("CRITIQUE produced no critique")
        return {"reply": thoughts, "task": task_type, "sources": []}

    if task_type in ("EXPLAIN", "SEARCH"):
        answer = str(result.get("answer") or "").strip()
        if not answer:
            raise RuntimeError(f"{task_type} produced no answer")
        return {
            "reply": answer,
            "task": task_type,
            "sources": _chat_sources(result.get("research") or {}),
        }

    if task_type == "RESEARCH":
        summary = str(result.get("summary") or result.get("corpus") or "").strip()
        if not summary:
            raise RuntimeError("RESEARCH produced no summary")
        return {"reply": summary, "task": task_type, "sources": _chat_sources(result)}

    raise RuntimeError(f"unhandled task type {task_type!r}")


def _parse_questionnaire(reply) -> list[dict]:
    """Read the questionnaire JSON, tolerating a fence or a stray preamble."""
    text = str(reply or "").strip()
    if text.startswith("```"):
        text = re.sub(r"^```(?:json)?\s*", "", text)
        text = re.sub(r"\s*```$", "", text)
    start, end = text.find("{"), text.rfind("}")
    if start < 0 or end <= start:
        raise RuntimeError("the model did not return a questionnaire")
    body = text[start : end + 1]
    # Some models emit `,"{header":...` instead of `,{"header":...` between
    # question objects. Repair that exact shape before handing it to the JSON
    # parser, otherwise a permissive repairer can drop the following headers.
    for key in ("header", "question", "multiSelect", "options"):
        body = body.replace(f',"{{{key}"', f',{{"{key}"')
    try:
        payload = json.loads(body)
    except (ValueError, TypeError) as exc:
        # Small models regularly drop a `{` between question objects or leave
        # a trailing comma. json_repair is already a project dependency for the
        # research parser; use it before failing the whole interview.
        try:
            from json_repair import loads as repair_loads

            payload = repair_loads(body)
        except Exception:
            raise RuntimeError(f"the questionnaire was not valid JSON: {exc}") from exc
    raw = payload.get("questions") if isinstance(payload, dict) else None
    if not isinstance(raw, list):
        raise RuntimeError("the model returned no questions")

    questions: list[dict] = []
    for entry in raw[:4]:
        if not isinstance(entry, dict):
            continue
        question = str(entry.get("question") or "").strip()
        if not question:
            continue
        options: list[dict] = []
        for option in entry.get("options") or []:
            if isinstance(option, str):
                label, description = option.strip(), ""
            elif isinstance(option, dict):
                label = str(option.get("label") or "").strip()
                description = str(option.get("description") or "").strip()
            else:
                continue
            if label:
                options.append({"label": label[:80], "description": description[:160]})
        if not options:
            continue
        questions.append({
            "header": str(entry.get("header") or "Question").strip()[:16],
            "question": question[:240],
            "multiSelect": bool(entry.get("multiSelect")),
            "options": options[:4],
        })
    if not questions:
        raise RuntimeError("the model returned no usable questions")
    return questions


def _chat_dispatch(
    provider: dict,
    task_type: str,
    task: str,
    draft: str,
    concept_mode: str = "reference",
    token_saving: bool = False,
    natural_voice: bool = False,
    writing_profile: str = "",
    question: str = "",
    variant: str = "balanced",
    document_type: str = "auto",
    template_outline: str = "",
) -> dict:
    """Runs one classified chat turn and returns the panel's reply shape.

    A document task needs a document, and a chat turn has none, so the draft is
    parsed into a throwaway one. It is stored under `chat:` so the id every task
    derives its keys from carries the prefix, and the whole lot is deleted in the
    `finally`: a chat turn must not leave a document behind in the user's store.
    """
    from utilis.documentparser import DocumentParser

    router = TaskRouter(provider)
    executor = router.task_executor
    ephemeral_id = f"{_CHAT_DOC_PREFIX}{uuid.uuid4().hex}"

    if task_type in _DOCUMENT_TASKS:
        if task_type == "FORMAT" or (task_type == "REWRITE" and template_outline):
            # A formatting or template-adaptation pass needs the markdown as
            # written, not an LLM-restructured section tree. Parsing here would
            # add latency and could change the subject/structure of the source
            # before it is rewritten into the attached template.
            parsed = {
                "unique_id": ephemeral_id,
                "title": "Chat draft",
                "markdown": draft,
                "sections": [],
            }
        else:
            # Search and Format use the whole draft above. A document written
            # from the draft goes through the parser's model call, so it keeps
            # a bound; 20k characters is a long document and still fits a turn.
            parsed = DocumentParser(provider=provider).parse_text(
                draft[:20000], name="chat-draft.md", persist=False
            )
        # Rewritten before it is stored, so `written:{id}`, `research:{id}` and
        # the rest are all born already namespaced.
        parsed["unique_id"] = ephemeral_id
        executor.database.set(ephemeral_id, parsed)

    try:
        if task_type == "WRITE":
            result = executor.Write(
                question or task, ephemeral_id, concept_mode=concept_mode,
                token_saving=token_saving, natural_voice=natural_voice,
                writing_profile=writing_profile, variant=variant,
                document_type=document_type,
                template_outline=template_outline,
                on_draft=lambda text: _emit_draft(text, "WRITE"),
                clarify=True,
            )
        elif task_type == "REWRITE":
            if template_outline:
                # The attached document supplies the format; the open draft
                # supplies the subject and evidence. Do not run the normal
                # first-write prerequisite, which would research/plan a new
                # document from the "use this format" phrasing and can only
                # reproduce the wrong outline.
                result = executor.TemplateRewrite(
                    question or task, ephemeral_id,
                    template_outline=template_outline,
                    natural_voice=natural_voice,
                    writing_profile=writing_profile,
                    on_draft=lambda text: _emit_draft(text, "REWRITE"),
                    clarify=True,
                )
            else:
                # ReWrite reads `written:{id}`, which a fresh draft does not have. The
                # chat's "rewrite this" means "produce the document, then rewrite it",
                # so the write happens here rather than being left to a prior turn the
                # ephemeral document will never see.
                written = executor.Write(
                    question or task, ephemeral_id, concept_mode=concept_mode,
                    token_saving=token_saving, natural_voice=natural_voice,
                    writing_profile=writing_profile, variant=variant,
                    document_type=document_type,
                    on_draft=lambda text: _emit_draft(text, "REWRITE"),
                    clarify=True,
                )
                if _chat_task_blocked(written):
                    return _normalise_chat_answer(task_type, written)
                result = executor.ReWrite(
                    question or task, ephemeral_id, natural_voice=natural_voice,
                    writing_profile=writing_profile, document_type=document_type,
                    token_saving=token_saving,
                    on_draft=lambda text: _emit_draft(text, "REWRITE"),
                    clarify=True,
                )
        elif task_type == "CRITIQUE":
            # Same reasoning as ReWrite: there is nothing to critique until the
            # draft has been written, so it is written first.
            written = executor.Write(
                question or task, ephemeral_id, concept_mode=concept_mode,
                token_saving=token_saving, natural_voice=natural_voice,
                writing_profile=writing_profile, variant=variant,
                document_type=document_type,
                on_draft=lambda text: _emit_draft(text, "CRITIQUE"),
                clarify=True,
            )
            if _chat_task_blocked(written):
                return _normalise_chat_answer(task_type, written)
            result = executor.Critique(question or task, ephemeral_id)
        elif task_type == "RESEARCH":
            result = executor.Research(task, variant=variant)
        elif task_type == "FORMAT":
            result = executor.Format(
                question or task, ephemeral_id,
                document_type=document_type,
                on_draft=lambda text: _emit_draft(text, "FORMAT"),
            )
        elif task_type == "SEARCH":
            # Search mode is document search: the answer comes from the open
            # draft, not from the web. The whole draft is available here, so a
            # match outside the first 12k characters is still found.
            result = executor.Search(question or task, draft)
        elif task_type == "EXPLAIN":
            # Explain the open draft when there is one; only search when the
            # turn has no document context. The full history is not a subject.
            result = executor.Explain(question or task, context=draft)
        elif task_type == "SMALLTALK":
            # Spelled out rather than derived: `"SMALLTALK".capitalize()` is
            # "Smalltalk", which is not the method's name, and the AttributeError
            # it raised used to read as a task failure.
            result = executor.SmallTalk(task)
        else:
            raise RuntimeError(f"unhandled task type {task_type!r}")
        return _normalise_chat_answer(task_type, result)
    finally:
        for key in executor.database.list_keys():
            if str(key).startswith(_CHAT_DOC_PREFIX) or str(key).endswith(f":{ephemeral_id}"):
                executor.database.delete(key)


def _usage_row(value) -> dict:
    """Normalise one stored model entry, including the legacy integer shape."""
    if isinstance(value, dict):
        return {
            "prompt": int(value.get("prompt") or 0),
            "completion": int(value.get("completion") or 0),
            "total": int(value.get("total") or 0),
            "calls": int(value.get("calls") or 0),
            "estimated_calls": int(value.get("estimated_calls") or 0),
        }
    try:
        total = int(value or 0)
    except (TypeError, ValueError):
        total = 0
    return {"prompt": 0, "completion": 0, "total": total, "calls": 1 if total else 0, "estimated_calls": 0}


def _usage_totals(models: dict) -> dict:
    totals = {"prompt": 0, "completion": 0, "total": 0, "calls": 0, "estimated_calls": 0}
    for value in models.values():
        row = _usage_row(value)
        for key in totals:
            totals[key] += row[key]
    return totals


_CONVERTER = None
_CONVERTER_LOCK = threading.Lock()


def _converter():
    """One MarkItDown instance: its converter registry is expensive to build."""
    global _CONVERTER
    if _CONVERTER is None:
        with _CONVERTER_LOCK:
            if _CONVERTER is None:
                from markitdown import MarkItDown
                _CONVERTER = MarkItDown(enable_builtins=True, enable_plugins=False)
    return _CONVERTER


def _concept_mode(body: dict) -> str:
    """The two modes ConceptEngine understands; anything else is reference."""
    value = str(body.get("concept_mode") or "reference").strip().lower()
    return value if value in ("reference", "survey") else "reference"


_VARIANT_INSTRUCTIONS = {
    "fast": (
        "\n\nEFFORT: fast. Give the shortest answer that is still complete; "
        "prefer a tight list over a long essay and skip optional context."
    ),
    "deep": (
        "\n\nEFFORT: deep. Think the problem through before answering, check the "
        "draft for specifics, and write the fuller version where it adds evidence."
    ),
}


def _has_substantive_draft(draft: str) -> bool:
    """Whether the open document has words, not just a placeholder heading.

    A new document is created with ``## New section``. Treating that as a real
    draft made a topic request look like a question about the document: the
    classifier answered "the document contains only a single line", and the
    writing pipeline never ran. Headings, empty list markers and markup are
    structure, not evidence that there is a draft to discuss.
    """
    text = re.sub(r"<h[1-6][^>]*>.*?</h[1-6]>", " ", str(draft or ""), flags=re.IGNORECASE | re.DOTALL)
    text = re.sub(r"<[^>]+>", " ", text)
    text = re.sub(r"^\s{0,3}#{1,6}\s+.*$", " ", text, flags=re.MULTILINE)
    text = re.sub(r"^\s*(?:[-*+]|\d+[.)])\s*$", " ", text, flags=re.MULTILINE)
    return bool(re.sub(r"[\W_]+", "", text))


def _record_chat_turn(
    turn_id: str,
    provider: dict,
    started: float,
    transcript: list,
    result=None,
    error: str = "",
    cancelled: bool = False,
    source: str = "sync",
) -> None:
    """Record one assistant turn with its task, trace count and output metadata."""
    if not telemetry.tracking_enabled():
        return
    question = ""
    if transcript:
        question = str(transcript[-1][1] if isinstance(transcript[-1], (list, tuple)) and len(transcript[-1]) > 1 else "")
    task = "CHAT"
    reply = ""
    meta: dict = {
        "turnId": turn_id,
        "source": source,
        "messages": len(transcript or []),
        "historyChars": sum(len(str(item[1])) for item in (transcript or [])[:-1] if isinstance(item, (list, tuple)) and len(item) > 1),
        "cancelled": bool(cancelled),
    }
    if isinstance(result, dict):
        task = str(result.get("task") or "CHAT")
        reply = str(result.get("reply") or result.get("markdown") or "")
        meta.update({
            "sources": len(result.get("sources") or []),
            "questions": len(result.get("questions") or []),
            "wroteDocument": bool(result.get("wrote_document")),
            "needsInput": bool(result.get("needs_input")),
        })
    if telemetry.prompt_preview_enabled():
        meta["inputPreview"] = telemetry.sanitize_text(question, 280)
    if telemetry.content_preview_enabled() and reply:
        meta["outputPreview"] = telemetry.sanitize_text(reply, 1000)
    status = "cancelled" if cancelled else ("error" if error else "ok")
    fields = {
        "name": task,
        "task": task,
        "runId": turn_id,
        "provider": str((provider or {}).get("protocol") or ""),
        "model": str((provider or {}).get("model") or ""),
        "status": status,
        "durationMs": round((time.monotonic() - started) * 1000, 1),
        "inputChars": len(question),
        "inputSha256": telemetry.hash_text(question),
        "error": error or None,
        "errorType": "ChatError" if error else None,
        "meta": meta,
    }
    if reply:
        fields["outputChars"] = len(reply)
        fields["outputSha256"] = telemetry.hash_text(reply)
    try:
        telemetry.record_event("chat", **fields)
    except Exception:  # noqa: BLE001 - telemetry must never fail a chat turn
        pass


def _route_chat_turn(
    provider: dict,
    transcript: list,
    draft: str,
    concept_mode: str = "reference",
    token_saving: bool = False,
    variant: str = "balanced",
    natural_voice: bool = False,
    writing_profile: str = "",
    research_mode: bool = False,
    forced_task: str = "auto",
    document_type: str = "auto",
) -> dict:
    """Classifies one chat turn and dispatches it to the matching task engine."""
    from utilis.model import Agent

    if token_saving:
        # Token-saving is a budget, not a different assistant: it caps the
        # answer and asks for the short version. The draft is trimmed *after*
        # the intent checks, because Search and Format read the whole document
        # and neither sends it to the model wholesale.
        provider = {**provider, "max_output_tokens": 900}

    raw_question = transcript[-1][1]
    question = raw_question
    # Intent and document-type checks must read the reader's own request, not
    # the body of an attached document. An attached report containing "write"
    # or "budget" used to flip routing/type inference and block the template
    # path before it could use the attachment's outline.
    request_text = strip_attachments(raw_question).strip()
    template_outline = extract_attachment_outline(raw_question)
    template_intent = bool(template_outline) and is_template_request(raw_question)
    history = "\n\n".join(
        f"{role}: {cleaned}"
        for role, text in transcript[:-1]
        if (cleaned := strip_attachments(text).strip())
    )
    task = f"{history}\n\nuser: {question}" if history else question
    clean_task = f"{history}\n\nuser: {request_text}" if history else request_text
    draft_has_text = _has_substantive_draft(draft)

    if template_intent:
        new_work = is_new_work_request(request_text)
        target = "WRITE" if (new_work or not draft_has_text) else "REWRITE"
        return _chat_dispatch(
            provider, target, task, draft,
            concept_mode=concept_mode, token_saving=token_saving,
            natural_voice=natural_voice, writing_profile=writing_profile,
            question=request_text, variant=variant, document_type=document_type,
            template_outline=template_outline,
        )

    # A format or rewrite request is an edit of the open draft, not a new
    # subject. Do this before classification: the classifier has repeatedly
    # read "add definitions" as a request to write about definitions, and it
    # read "rewrite the document in the words of a 10 year old" as a fresh
    # thesis -- which the relevance gate then refused as off-topic.
    if draft_has_text and is_document_transform_request(request_text):
        return _chat_dispatch(
            provider, "FORMAT", task, draft,
            concept_mode=concept_mode, token_saving=token_saving,
            natural_voice=natural_voice, writing_profile=writing_profile,
            question=question, variant=variant,
        )

    # A question about the open draft is not a request for a new one. The
    # classifier read "did you remove the Miller effect?" as a rewrite and wrote
    # a halt stub over the document; Search reads the draft and answers in chat.
    if draft_has_text and is_document_question(request_text):
        return _chat_dispatch(
            provider, "SEARCH", task, draft,
            concept_mode=concept_mode, token_saving=token_saving,
            natural_voice=natural_voice, writing_profile=writing_profile,
            question=question, variant=variant, document_type=document_type,
        )

    if token_saving:
        draft = draft[:6000]
        task += "\n\n[Token-saving mode: answer concisely, do not repeat the draft.]"
    task += _VARIANT_INSTRUCTIONS.get(str(variant or "balanced").lower(), "")

    forced = str(forced_task or "auto").strip().lower()
    if research_mode:
        forced = "research"
    if forced == "search":
        if draft_has_text:
            return _chat_dispatch(
                provider, "SEARCH", task, draft,
                concept_mode=concept_mode, token_saving=token_saving,
                natural_voice=natural_voice, writing_profile=writing_profile,
                question=question, variant=variant, document_type=document_type,
            )
        # No draft to search: fall back to web research rather than refusing.
        forced = "research"
    if forced == "survey":
        concept_mode = "survey"
        forced = "write"
    if forced in ("write", "rewrite", "research", "critique", "explain"):
        return _chat_dispatch(
            provider, forced.upper(), task, draft,
            concept_mode=concept_mode, token_saving=token_saving,
            natural_voice=natural_voice, writing_profile=writing_profile,
            question=question, variant=variant, document_type=document_type,
        )

    response = Agent(provider).Nous(clean_task)
    if not hasattr(response, "task"):
        raise RuntimeError("the classifier returned no task type")

    task_type = normalize_task_type(
        response.task, request_text,
        has_draft=draft_has_text,
        allow_search=draft_has_text,
    )

    return _chat_dispatch(
        provider, task_type, task, draft,
        concept_mode=concept_mode, token_saving=token_saving,
        natural_voice=natural_voice,
        writing_profile=writing_profile, question=question, variant=variant,
        document_type=document_type,
    )


def _is_local_endpoint(base_url: str) -> bool:
    """Whether a base URL names a server on this machine.

    Mirrors `secrets::is_loopback_endpoint` on the Rust side, which reads a
    missing credential for such an endpoint as an empty key rather than an
    error. Both halves have to agree, or the same provider is usable from one
    and refused by the other.
    """
    from urllib.parse import urlsplit

    try:
        host = urlsplit(base_url.strip()).hostname or ""
    except ValueError:
        return False
    return host in {"localhost", "::1", "0.0.0.0"} or host.startswith("127.")


def _provider_config(body: dict) -> dict:
    """Validates the provider block, or explains precisely what is wrong with it."""
    raw = body.get("provider")
    if raw is None:
        return {}
    if not isinstance(raw, dict):
        return {"error": "provider must be an object"}
    protocol = str(raw.get("protocol") or "openai_chat")
    if protocol not in PROTOCOLS:
        return {"error": f"unknown protocol {protocol!r}; expected one of {', '.join(PROTOCOLS)}"}
    # A local model server has no key on purpose. Refusing it here made a running
    # Ollama or LM Studio unusable even though the picker could list its models
    # and the core would happily send the request -- the two halves of the app
    # disagreed about the same provider. The exemption is the address, not the
    # name, so a row called `ollama` pointed at a hosted gateway still needs a
    # key and a custom row pointed at localhost still does not. A `cli` provider
    # is exempt for a different reason: it authenticates through the tool's own
    # stored login (codex login, opencode auth) and never sees a key.
    if (
        protocol != "cli"
        and not str(raw.get("api_key") or "").strip()
        and not _is_local_endpoint(str(raw.get("base_url") or ""))
    ):
        return {"error": "provider.api_key is empty"}
    return {
        "id": str(raw.get("id") or ""),
        "vendor": str(raw.get("vendor") or "compatible"),
        "protocol": protocol,
        "base_url": str(raw.get("base_url") or ""),
        "model": str(raw.get("model") or ""),
        # Persona model split (2026-10-30): thinking and writing may want
        # different models. Rust will send these once Task 6 lands; until then
        # QUILL_THINKING_MODEL / QUILL_WRITING_MODEL env covers the slots.
        "thinking_model": str(raw.get("thinking_model") or ""),
        "writing_model": str(raw.get("writing_model") or ""),
        "api_key": str(raw.get("api_key") or ""),
        # 0 means "provider default". Token-saving mode lowers it per request.
        "max_output_tokens": int(raw.get("max_output_tokens") or 0),
    }


_TRANSCRIBE_DEFAULTS = (
    ("api.groq.com", ("whisper-large-v3", "whisper-large-v3-turbo")),
    ("openrouter.ai", ("openai/whisper-1", "openai/whisper-large-v3")),
    ("api.openai.com", ("whisper-1", "gpt-4o-mini-transcribe")),
    ("api.puter.com", ("openai/whisper-1", "whisper-1")),
)

_MIME_EXT = {
    "audio/wav": "wav", "audio/x-wav": "wav", "audio/wave": "wav",
    "audio/webm": "webm",
    "audio/ogg": "ogg", "audio/opus": "ogg",
    "audio/mp4": "m4a", "audio/m4a": "m4a", "audio/x-m4a": "m4a",
    "audio/mpeg": "mp3", "audio/mp3": "mp3",
    "audio/aac": "aac", "audio/flac": "flac",
}


def _transcribe_models(provider: dict, requested: str = "") -> list[str]:
    """Pick STT model ids for this provider, never the chat model."""
    explicit = str(requested or "").strip()
    if explicit:
        return [explicit]
    env = os.environ.get("QUILL_TRANSCRIBE_MODEL", "").strip()
    if env:
        return [env]
    base = str(provider.get("base_url") or "").lower()
    if not base:
        return ["whisper-1", "gpt-4o-mini-transcribe"]
    for host, models in _TRANSCRIBE_DEFAULTS:
        if host in base:
            return list(models)
    return ["whisper-1", "whisper-large-v3"]


def _normalize_audio(filename: str, mime: str) -> tuple[str, str]:
    """Strip codec parameters and keep the filename extension in step."""
    clean_mime = str(mime or "audio/webm").split(";")[0].strip().lower()
    clean_mime = clean_mime or "audio/webm"
    ext = _MIME_EXT.get(clean_mime)
    raw_name = Path(str(filename or "").replace("\\", "/")).name
    name = raw_name or f"recording.{ext or 'webm'}"
    if ext:
        stem = Path(name).stem or "recording"
        name = f"{stem}.{ext}"
    elif not Path(name).suffix:
        name = f"{name}.webm"
    return name, clean_mime


def _is_transcribe_model_error(exc: Exception) -> bool:
    text = str(exc).lower()
    status = getattr(exc, "status_code", None)
    if status == 404 and "model" in text:
        return True
    return "model" in text and any(marker in text for marker in (
        "not found", "does_not_exist", "does not exist", "model_not_found",
        "decommissioned", "invalid model", "unknown model",
    ))


def _is_missing_transcribe_endpoint(exc: Exception) -> bool:
    text = str(exc).lower()
    return (
        getattr(exc, "status_code", None) == 404
        and not _is_transcribe_model_error(exc)
        and ("audio/transcriptions" in text or "not found" in text)
    )


def _record_run_event(run: Run, status: str, started: float, error: str = "", phase: str = "finished") -> None:
    """Record one API pipeline run lifecycle event (metadata only)."""
    if not telemetry.tracking_enabled():
        return
    result = run.result if isinstance(run.result, dict) else {}
    markdown = str(result.get("document_markdown") or "")
    meta: dict = {"phase": phase}
    for key, value in (
        ("written", result.get("written")),
        ("placeholder", result.get("placeholder")),
        ("researchQuality", result.get("research_quality")),
        ("lowResearch", result.get("low_research")),
        ("sourceCount", len(result.get("sources") or [])),
    ):
        if value is not None:
            meta[key] = value
    if telemetry.prompt_preview_enabled():
        meta["inputPreview"] = telemetry.sanitize_text(run.prompt, 280)
    if telemetry.content_preview_enabled() and markdown:
        meta["outputPreview"] = telemetry.sanitize_text(markdown, 1000)
    fields = {
        "name": "pipeline",
        "runId": run.id,
        "documentId": run.document_id or None,
        "sessionId": result.get("session_id") or None,
        "provider": str((run.provider or {}).get("protocol") or ""),
        "model": str((run.provider or {}).get("model") or ""),
        "status": status if status != "running" else "failed",
        "inputChars": len(run.prompt or ""),
        "inputSha256": telemetry.hash_text(run.prompt or ""),
        "error": error or None,
        "errorType": status if status in ("blocked", "cancelled", "failed") else None,
        "meta": meta,
    }
    if phase != "started":
        fields["durationMs"] = round((time.monotonic() - started) * 1000, 1)
    if markdown:
        fields["outputChars"] = len(markdown)
        fields["outputSha256"] = telemetry.hash_text(markdown)
    try:
        telemetry.record_event("run", **fields)
    except Exception:  # noqa: BLE001 - telemetry must never fail a run
        pass


def _execute(run: Run) -> None:
    _install_sink()
    _CURRENT.run = run
    run.started_at = time.time()
    run.status = "running"
    run.emit("started", prompt=run.prompt[:200], document_id=run.document_id)
    started = time.monotonic()
    telemetry.set_context(
        run_id=run.id,
        document_id=run.document_id,
        provider=str((run.provider or {}).get("protocol") or ""),
        model=str((run.provider or {}).get("model") or ""),
    )
    _record_run_event(run, "started", started, phase="started")
    try:
        # The provider travels on the run object, and every run executes in its
        # own thread with its own instance -- so concurrent runs on different
        # providers cannot borrow each other's credential. No module-level
        # holder is involved, which is the only arrangement that makes that true.
        router = TaskRouter(run.provider)
        result = router.route_task(
            run.prompt, run.document_id, run.session_name,
            concept_mode=run.concept_mode,
        )
        if run.cancelled:
            run.status = "cancelled"
            run.emit("cancelled")
            return
        if isinstance(result, str):
            raise RuntimeError(result)
        result = result or {}
        gate = result.get("write_gate") or {}
        blocked = result.get("blocked") or ""
        if blocked:
            # An early return (prompt/document mismatch, survey limit) never
            # reaches the writer, so there is no write_gate to report. Saying
            # so is the point: the GUI must not render this as a finished
            # document with unknown counts.
            run.status = "blocked"
            run.error = str(result.get("error") or blocked)
            run.emit("blocked", blocked=blocked, error=run.error)
            return
        # The written document travels with the finish, so the GUI can land it
        # in the library. A run started without a document id gets one minted by
        # the /runs handler, and before this payload existed nothing on the
        # other side ever learned the id -- the 2026-11-01 run wrote a full
        # report that sat in the sidecar's store where no reader could see it.
        written_doc = router.task_executor.database.get(run.document_id) or {}
        run.result = {
            "session_name": result.get("session_name", ""),
            "written": gate.get("written"),
            "placeholder": gate.get("placeholder"),
            "document_id": run.document_id,
            "document_title": str(written_doc.get("title") or "")[:200],
            "document_markdown": str(written_doc.get("markdown") or ""),
            "concept": result.get("concept", ""),
            "research_quality": result.get("research_quality"),
            "relevant_pages": result.get("research_relevant_pages"),
            "sources": _chat_sources({"pages": result.get("research_pages") or []}),
            "low_research": result.get("low_research"),
            "gap_research": result.get("gap_research"),
        }
        run.status = "failed" if result.get("error") else "done"
        if result.get("error"):
            run.error = str(result["error"])
        run.emit("finished", **{k: v for k, v in run.result.items() if k != "gap_research"})
    except BaseException as exc:  # noqa: BLE001 - the run must always report
        run.status = "failed"
        run.error = f"{type(exc).__name__}: {exc}"
        logger.exception("api run {} failed", run.id)
        run.emit("failed", error=run.error)
    finally:
        run.finished_at = time.time()
        _record_run_event(run, run.status, started, error=run.error)
        telemetry.clear_context()
        _CURRENT.run = None


# ---------------------------------------------------------------------------
# HTTP
# ---------------------------------------------------------------------------


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, code: int, body: bytes, ctype: str = "application/json") -> None:
        _note_http(code)
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _json(self, code: int, payload) -> None:
        if code >= 400:
            detail = payload.get("error") if isinstance(payload, dict) else ""
            _note_http(code, str(detail or ""))
        self._send(code, json.dumps(payload, default=str).encode())

    def log_message(self, *args) -> None:  # keep the engine's log readable
        return

    # -- GET ---------------------------------------------------------------
    @_http_telemetry("GET", log_success=False)
    def do_GET(self) -> None:
        path, _, query = self.path.partition("?")
        params = dict(p.split("=", 1) for p in query.split("&") if "=" in p)

        if path == "/health":
            return self._json(200, {"ok": True, "runs": len(RUNS),
                                    "searxng": os.environ.get("QUILL_SEARXNG_URL", "(default localhost:8080)"),
                                    "gap_research": bool(os.environ.get("QUILL_GAP_RESEARCH"))})
        if path == "/generations":
            return self._generations()
        if path == "/diagnostics":
            return self._diagnostics()
        if path == "/usage":
            # Today's token spend per model, accumulated by the model layer on
            # every call (provider-reported totals, estimates as fallback) --
            # the Settings usage dashboard reads this. `history` is the same
            # data for the last fortnight so the chart can show a trend instead
            # of one day in isolation.
            from datetime import datetime, timezone, timedelta
            from utilis.store import open_store

            store = open_store()
            today = datetime.now(timezone.utc).date()
            today_key = today.isoformat()
            raw_models = store.get(f"usage:{today_key}")
            if not isinstance(raw_models, dict):
                raw_models = {}
            models = {str(model): _usage_row(value) for model, value in raw_models.items()}
            totals = _usage_totals(models)

            history = []
            for offset in range(13, -1, -1):
                day = (today - timedelta(days=offset)).isoformat()
                raw = store.get(f"usage:{day}")
                day_models = {str(model): _usage_row(value) for model, value in raw.items()} if isinstance(raw, dict) else {}
                day_totals = _usage_totals(day_models)
                history.append({"date": day, **day_totals})

            return self._json(200, {
                "date": today_key,
                "limit": int(os.environ.get("QUILL_TPD", "200000")),
                "models": models,
                "totals": totals,
                "history": history,
            })
        if path == "/runs":
            with _RUNS_LOCK:
                return self._json(200, {"runs": [r.snapshot() for r in RUNS.values()]})

        if (m := re.match(r"^/runs/([0-9a-f-]+)$", path)):
            with _RUNS_LOCK:
                run = RUNS.get(m.group(1))
            if not run:
                return self._json(404, {"error": "no such run"})
            return self._json(200, run.snapshot())

        if (m := re.match(r"^/runs/([0-9a-f-]+)/events$", path)):
            with _RUNS_LOCK:
                run = RUNS.get(m.group(1))
            if not run:
                return self._json(404, {"error": "no such run"})
            return self._sse(run, int(params.get("since", 0)))

        return self._json(404, {"error": "not found"})

    def _sse(self, run: Run, since: int) -> None:
        _note_http(200)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "keep-alive")
        self.end_headers()
        try:
            for event in run.since(since, timeout=1800):
                # `id` lets the client resume with ?since=<last id> after a drop.
                self.wfile.write(
                    f"id: {event['seq']}\nevent: {event['event']}\n"
                    f"data: {json.dumps(event, default=str)}\n\n".encode()
                )
                self.wfile.flush()
            self.wfile.write(b"event: end\ndata: {}\n\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass  # the GUI closed the tab; the run continues

    # -- POST --------------------------------------------------------------
    def _complete(self, body: dict) -> None:
        """A very short inline continuation, not a chat turn.

        This is a separate route because a completion must not research, write a
        document or classify a task. It reads the text before and after the
        caret and asks the configured provider for the next few words only.
        """
        provider = _provider_config(body)
        if provider.get("error"):
            return self._json(400, {"error": provider["error"]})
        before = str(body.get("before") or "")[-4000:]
        after = str(body.get("after") or "")[-1200:]
        if len(before.strip()) < 8:
            return self._json(200, {"completion": ""})
        try:
            from utilis.model import Agent
            prompt = (
                "BEFORE:\n" + before + "\n\nAFTER:\n" + after +
                "\n\nWrite only the continuation that belongs at the caret."
            )
            reply = Agent(provider).model(
                prompt,
                system_prompt=(
                    "You continue a writer's sentence in their own voice. Return only the "
                    "continuation, one line, at most 14 words, no quotes, no explanation. "
                    "If no continuation is obvious, return an empty string."
                ),
            )
            line = next((line.strip() for line in str(reply or "").splitlines() if line.strip()), "")
            return self._json(200, {"completion": line[:180]})
        except Exception as exc:  # noqa: BLE001 - completion is optional
            logger.exception("completion failed")
            return self._json(502, {"error": str(exc)})

    def _profile(self, body: dict) -> None:
        """Build a local writing profile from the reader's own documents."""
        texts = body.get("texts")
        if not isinstance(texts, list) or not texts:
            return self._json(400, {"error": "texts must be a non-empty list"})
        cleaned = [str(text) for text in texts if str(text).strip()]
        if not cleaned:
            return self._json(400, {"error": "texts contained no content"})
        # 200k characters is enough for a useful profile and keeps a huge
        # library from turning one click into a multi-second scan.
        sample = [text[:20_000] for text in cleaned[:50]]
        try:
            from utilis.style import profile, profile_prompt

            data = profile(sample)
            return self._json(200, {"profile": data, "prompt": profile_prompt(data)})
        except Exception as exc:  # noqa: BLE001 - the reason is the result
            logger.exception("api profile failed")
            return self._json(502, {"error": str(exc)})

    def _prompt_info(self, body: dict) -> None:
        """The style, profile and document-type strings a request resolves to.

        This is the inspector's read-only view of the *configuration* a turn will
        carry, not the rendered system prompt: the provider's key, the raw
        instructions and any hidden engine prompt never leave the process. The
        three strings shown are exactly the ones a reader can already see in the
        Settings screen or infer from the document form.
        """
        try:
            payload = _prompt_strings(
                str(body.get("prompt") or "")[:8000],
                str(body.get("document_type") or "auto"),
                str(body.get("kind") or ""),
                str(body.get("writing_profile") or ""),
            )
            payload["natural_voice"] = bool(body.get("natural_voice"))
            return self._json(200, payload)
        except Exception as exc:  # noqa: BLE001 - the reason is the result
            logger.exception("api prompt inspector failed")
            return self._json(502, {"error": str(exc)})

    def _concept_info(self, body: dict) -> None:
        """Restate the request's concept and define its terms, in one call.

        The panel shows this before a write so the reader can correct a misread
        subject before ten sections are produced. Definitions come only from the
        request and draft; no new facts are allowed.
        """
        prompt = str(body.get("prompt") or "").strip()
        if not prompt:
            return self._json(400, {"error": "prompt is required"})
        draft = str(body.get("draft") or "").strip()[:12000]
        provider = _provider_config(body)
        if provider.get("error"):
            return self._json(400, {"error": provider["error"]})
        try:
            from components.conceptAudit import concept_map

            return self._json(200, concept_map(prompt, draft, provider=provider))
        except Exception as exc:  # noqa: BLE001 - the reason is the result
            logger.exception("api concept map failed")
            return self._json(502, {"error": str(exc)})

    def _transcribe(self, body: dict) -> None:
        """Turn a short voice recording into text through the provider's STT."""
        import base64

        provider = _provider_config(body)
        if provider.get("error"):
            return self._json(400, {"error": provider["error"]})

        # Browser development can use the sidecar's .env provider directly;
        # desktop sends the active provider block resolved by the Rust core.
        provider = provider or {}
        protocol = str(provider.get("protocol") or "openai_chat")
        if protocol not in ("openai_chat", "openai_responses"):
            return self._json(400, {"error": (
                "Voice transcription needs an OpenAI-compatible provider, but the "
                f"active provider uses protocol '{protocol}'. Choose Groq, OpenAI, "
                "OpenRouter, or a local endpoint with /audio/transcriptions, or set "
                "QUILL_TRANSCRIBE_MODEL."
            )})
        if not provider and not (
            os.environ.get("OPENAI_API_KEY")
            or _is_local_endpoint(os.environ.get("OPENAI_BASE_URL", ""))
        ):
            return self._json(400, {
                "error": "No provider is configured. Add one in Settings before recording a voice note."
            })

        encoded = str(body.get("audio") or "").strip()
        if not encoded:
            return self._json(400, {"error": "audio is required"})
        try:
            audio = base64.b64decode(encoded, validate=True)
        except (ValueError, TypeError):
            return self._json(400, {"error": "audio must be base64"})
        if not audio:
            return self._json(400, {"error": "the recording was empty"})
        if len(audio) > 24 * 1024 * 1024:
            return self._json(400, {"error": "recording is too large"})

        filename, mime = _normalize_audio(
            str(body.get("filename") or "recording.webm"),
            str(body.get("mime") or "audio/webm"),
        )
        models = _transcribe_models(provider, str(body.get("model") or ""))

        try:
            from utilis.model import Agent

            client = Agent(provider).OpenAi
            if client is None:
                return self._json(400, {"error": (
                    "The active provider has no audio endpoint. Choose a provider "
                    "with /audio/transcriptions or switch to an OpenAI-compatible provider."
                )})
        except Exception as exc:  # noqa: BLE001 - the panel shows the reason
            logger.exception("could not build transcription client")
            return self._json(502, {"error": str(exc) or "the transcription client could not be built"})

        last_exc = None
        for index, model in enumerate(models):
            try:
                result = client.audio.transcriptions.create(
                    model=model,
                    file=(filename, audio, mime),
                )
                text = getattr(result, "text", "") or (
                    result.get("text", "") if isinstance(result, dict) else ""
                )
                return self._json(200, {"text": str(text).strip(), "model": model})
            except Exception as exc:  # noqa: BLE001 - the panel shows the reason
                last_exc = exc
                if _is_transcribe_model_error(exc) and index < len(models) - 1:
                    logger.warning("transcription model {} unavailable; trying next", model)
                    continue
                break

        logger.error("api transcription failed: {}", last_exc)
        if last_exc is not None and _is_transcribe_model_error(last_exc):
            return self._json(502, {"error": (
                f"None of the transcription models ({', '.join(models)}) are available "
                f"for {provider.get('base_url') or 'the active provider'}. "
                "Set QUILL_TRANSCRIBE_MODEL to a valid model id."
            )})
        if last_exc is not None and _is_missing_transcribe_endpoint(last_exc):
            return self._json(502, {"error": (
                f"{provider.get('base_url') or 'The active provider'} does not expose "
                "/audio/transcriptions. Choose Groq, OpenAI, OpenRouter, or a local "
                "server that supports it."
            )})
        return self._json(502, {"error": str(last_exc) if last_exc else "the recording could not be transcribed"})

    def _verify(self, body: dict) -> None:
        """Resolve citations and look for copied passages in open indexes.

        This is a slow, explicit action: it talks to Crossref, OpenAlex,
        ORCID, Wikidata and Wikipedia. It never writes to the document and it
        does not need a model provider.
        """
        text = str(body.get("text") or "").strip()
        if len(text) < 80:
            return self._json(400, {"error": "text is too short to verify"})
        if len(text) > 40000:
            text = text[:40000]
        try:
            from utilis.verification import analyse_document

            return self._json(200, analyse_document(text))
        except Exception as exc:  # noqa: BLE001 - the reason is the result
            logger.exception("api verification failed")
            return self._json(502, {"error": str(exc)})

    def _audit(self, body: dict) -> None:
        """Check each claim in the draft against the document's research passages.

        The passages come from whatever the run stored for this document, so a
        claim can be traced back to a title and URL the reader already has. If
        nothing is stored, the audit still runs and reports every claim as
        unsupported rather than failing the panel.
        """
        text = str(body.get("text") or "").strip()
        if len(text) < 80:
            return self._json(400, {"error": "text is too short to audit"})
        if len(text) > 40000:
            text = text[:40000]
        document_id = str(body.get("document_id") or "").strip()

        passages: list = []
        if document_id:
            try:
                from utilis.store import SqliteDatabase

                db = SqliteDatabase()
                stored = db.get(f"written:{document_id}")
                if not (isinstance(stored, dict) and isinstance(stored.get("passages"), list)):
                    stored = db.get(f"research:{document_id}") or stored
                if isinstance(stored, dict):
                    candidate = stored.get("passages")
                    if isinstance(candidate, list):
                        passages = [item for item in candidate if isinstance(item, dict)]
            except Exception:  # noqa: BLE001 - a missing DB just means no anchors
                logger.exception("api audit could not read stored passages")

        try:
            from components.claimAudit import audit

            return self._json(200, audit(text, passages))
        except Exception as exc:  # noqa: BLE001 - the reason is the result
            logger.exception("api claim audit failed")
            return self._json(502, {"error": str(exc)})

    def _questionnaire(self, body: dict) -> None:
        """Ask the model for a short, answerable interview before a write.

        The hard part of a vague drafting request is not the prose, it is the
        missing decisions: who the reader is, what must be included, and what
        must be left out. This route turns those into a small set of
        multiple-choice questions the panel can render as buttons, and returns
        JSON only. The chat turn that follows carries the answers as context.
        """
        provider = _provider_config(body)
        if provider.get("error"):
            return self._json(400, {"error": provider["error"]})
        if not provider:
            return self._json(400, {"error": "no provider configured"})

        raw = body.get("messages")
        if not isinstance(raw, list) or not raw:
            return self._json(400, {"error": "messages must be a non-empty list"})
        turns = []
        for turn in raw[-8:]:
            if not isinstance(turn, dict):
                continue
            text = str(turn.get("content") or "").strip()
            if text:
                turns.append((str(turn.get("role") or "user"), text))
        if not turns:
            return self._json(400, {"error": "messages contained no text"})

        draft = str(body.get("draft") or "").strip()[:6000]
        if bool(body.get("token_saving")):
            provider = {**provider, "max_output_tokens": 700}
        conversation = "\n\n".join(f"{role}: {text}" for role, text in turns)
        prompt = (
            "A writer asked for this and the request leaves decisions open:\n\n"
            + conversation
            + "\n\nDRAFT (may be empty):\n" + (draft or "(empty)")
            + "\n\nWrite the 2-4 questions that would most change the result. "
            "Each question must be answerable by choosing one of its options. "
            "Return JSON only, with no markdown fences:\n"
            '{"questions":[{"header":"<=12 chars","question":"...",'
            '"multiSelect":false,"options":[{"label":"short answer",'
            '"description":"what choosing it means"}]}]}'
        )
        try:
            from utilis.model import Agent

            reply = Agent(provider).model(
                prompt,
                system_prompt=(
                    "You design concise clarifying questionnaires. Return only "
                    "valid JSON. Never ask for information already present in "
                    "the request or the draft. Prefer 2-4 questions and 2-4 "
                    "options per question."
                ),
                temperature=0.2,
            )
            questions = _parse_questionnaire(reply)
            return self._json(200, {"questions": questions})
        except Exception as exc:  # noqa: BLE001 - the panel shows the reason
            logger.exception("api questionnaire failed")
            return self._json(502, {"error": str(exc)})

    def _convert(self, body: dict) -> None:
        """Convert one file the desktop dialog chose into Markdown.

        PDF is the reason this endpoint exists: MarkItDown's PDF converter uses
        pdfplumber to keep tables and headings, while the Rust fallback can only
        read a flat text layer. The sidecar is local and the path came from the
        dialog, so this is the same one-file grant the rest of import uses.
        """
        path = str(body.get("path") or "").strip()
        if not path or not os.path.isfile(path):
            return self._json(400, {"error": f"file not found: {path}"})
        try:
            result = _converter().convert(path)
            return self._json(200, {
                "markdown": result.text_content or "",
                "title": result.title or "",
            })
        except Exception as exc:  # noqa: BLE001 - the caller falls back to Rust
            logger.exception("markitdown conversion failed")
            return self._json(400, {"error": f"conversion failed: {exc}"})

    def _cancel_chat(self, body: dict) -> None:
        """Stop waiting on one live chat turn.

        Python cannot kill a worker thread mid-call, but this ends the SSE
        stream immediately and marks the turn so its late reply is discarded.
        """
        turn_id = str(body.get("turn_id") or "").strip()
        with _CHAT_LOCK:
            turn = CHAT_TURNS.pop(turn_id, None)
        if turn is None:
            return self._json(404, {"error": "no such turn"})
        turn.cancel()
        return self._json(200, {"cancelled": True})

    def _chat_control(self, body: dict, action: str) -> None:
        """Pause or resume one live chat turn at its next safe checkpoint."""
        turn_id = str(body.get("turn_id") or "").strip()
        with _CHAT_LOCK:
            turn = CHAT_TURNS.get(turn_id)
        if turn is None:
            return self._json(404, {"error": "no such turn"})
        state = turn.pause() if action == "pause" else turn.resume()
        return self._json(200, {"turn_id": turn_id, **state})

    def _pause_chat(self, body: dict) -> None:
        return self._chat_control(body, "pause")

    def _resume_chat(self, body: dict) -> None:
        return self._chat_control(body, "resume")

    def _diagnostics(self) -> None:
        """What a fresh install needs to know, answered by the process itself.

        This exists because Quill runs on machines the author never sees. The
        three things that fail elsewhere are all environment, not code: a
        missing sidecar, a search backend that is not running, and telemetry
        that was never configured. Each one reports its own state here, so a
        reader (or a support thread) can tell "not set up" apart from "broken".
        """
        search_url = os.environ.get("QUILL_SEARXNG_URL")
        search_url = (
            "http://127.0.0.1:8080" if search_url is None else search_url
        ).strip().rstrip("/")
        search = {
            "configured": bool(search_url),
            "url": search_url,
            "reachable": False,
            "json": False,
            "results": 0,
            "backend": "scrapers",
            "docker": bool(shutil.which("docker")),
            "detail": "",
        }
        if not search_url:
            search["detail"] = (
                "Search is explicitly disabled (QUILL_SEARXNG_URL is empty); "
                "research falls back to the scrapers."
            )
        else:
            probe = (
                f"{search_url}/search?"
                + urllib.parse.urlencode(
                    {"q": "quill health", "format": "json",
                     "categories": "general", "language": "en"}
                )
            )
            try:
                with urllib.request.urlopen(probe, timeout=6) as response:
                    payload = json.loads(response.read().decode("utf-8", "replace"))
                results = payload.get("results") if isinstance(payload, dict) else None
                search["reachable"] = True
                search["json"] = isinstance(results, list)
                search["results"] = len(results) if isinstance(results, list) else 0
                search["backend"] = "searxng"
                if not search["json"]:
                    search["detail"] = "The instance answered, but not with JSON results."
            except urllib.error.HTTPError as exc:
                search["reachable"] = True
                if exc.code == 403:
                    search["detail"] = (
                        "HTTP 403: add 'json' under search.formats in SearXNG's "
                        "settings.yml, then restart the container."
                    )
                else:
                    search["detail"] = f"The instance answered HTTP {exc.code}."
            except Exception as exc:  # noqa: BLE001 - this is a status report
                search["detail"] = (
                    f"{type(exc).__name__}: {exc}. Research falls back to the scrapers."
                )

        # Effective target, including QUILL_CONVEX_URL / token from .env or the
        # build bundle rather than only the current process environment.
        info = telemetry.telemetry_config()
        return self._json(200, {
            "pipeline": {
                "running": True,
                "version": os.environ.get("QUILL_APP_VERSION", "0.35.8"),
                "workspace": str(Path.cwd()),
                "python": platform.python_version(),
                "platform": platform.system(),
            },
            "search": search,
            "telemetry": {
                "ledger": info["localLedger"],
                "events": info["localEvents"],
                "convexConfigured": info["configured"],
                "url": info["url"],
                "eventsUrl": info["eventsUrl"],
                "tokenSource": info["tokenSource"],
                "appVersion": info["appVersion"],
                "appSource": info["appSource"],
                "channel": info["channel"],
                "platform": info["platform"],
                "arch": info["arch"],
            },
        })

    def _humanize(self, body: dict) -> None:
        """Score a draft and rewrite only its flagged paragraphs.

        This is the same three-layer pass a write runs, exposed on its own so a
        finished document can be treated without regenerating it. The reply
        carries both texts and the before/after scores; applying it is the
        caller's decision, which keeps a destructive replace out of the sidecar.
        """
        text = str(body.get("text") or "")
        if not text.strip():
            return self._json(400, {"error": "no text to humanise"})
        from components.humanizer import Humanizer
        from utilis.aidetect import detect

        before = detect(text)
        rewritten, report = Humanizer(Agent(_provider_config(body))).run(text)
        return self._json(200, {
            "text": rewritten,
            "before": before,
            "report": report,
        })

    def _generations(self) -> None:
        """The last 100 local generation records, for a dashboard or curl."""
        raw = os.environ.get("QUILL_GENERATIONS_PATH", "").strip()
        path = Path(raw) if raw else Path("output") / "generations.jsonl"
        entries = []
        try:
            from collections import deque

            with path.open("r", encoding="utf-8") as handle:
                for line in deque(handle, maxlen=100):
                    try:
                        entries.append(json.loads(line))
                    except json.JSONDecodeError:
                        continue
        except OSError:
            pass
        return self._json(200, {"generations": entries})

    def _chat(self, body: dict) -> None:
        """One assistant turn, routed through the task pipeline.

        A chat turn is classified and dispatched like a run, so a question that
        asks for research, an explanation, or a critique reaches the same engines
        a run does. That is a deliberate trade: a turn that lands on a heavy task
        now takes as long as that task, not the second a bare model call took. The
        reply carries the classification so the panel can say what it is doing
        before the answer lands.
        """
        provider = _provider_config(body)
        if provider.get("error"):
            return self._json(400, {"error": provider["error"]})
        if not provider:
            return self._json(400, {"error": "no provider configured"})

        raw = body.get("messages")
        if not isinstance(raw, list) or not raw:
            return self._json(400, {"error": "messages must be a non-empty list"})

        transcript = []
        for turn in raw:
            if not isinstance(turn, dict):
                continue
            role = str(turn.get("role") or "user")
            text = str(turn.get("content") or "").strip()
            if text:
                transcript.append((role, text))
        if not transcript:
            return self._json(400, {"error": "messages contained no text"})

        # The open draft is what a document task operates on. Capped for the same
        # reason it always was: the whole draft is the document, and a document is
        # not a chat turn's context.
        draft = str(body.get("draft") or "").strip()

        turn_id = uuid.uuid4().hex
        started = time.monotonic()
        telemetry.set_context(
            run_id=turn_id,
            provider=str(provider.get("protocol") or ""),
            model=str(provider.get("model") or ""),
        )
        try:
            answer = _route_chat_turn(
                provider, transcript, draft,
                concept_mode=_concept_mode(body),
                token_saving=bool(body.get("token_saving")),
                variant=str(body.get("variant") or "balanced"),
                natural_voice=bool(body.get("natural_voice")),
                writing_profile=str(body.get("writing_profile") or ""),
                research_mode=bool(body.get("research_mode")),
                forced_task=str(body.get("task") or "auto"),
                document_type=str(body.get("document_type") or "auto"),
            )
        except Exception as exc:  # noqa: BLE001 - the reason is the whole answer
            logger.exception("api chat failed")
            _record_chat_turn(
                turn_id, provider, started, transcript,
                error=str(exc) or type(exc).__name__, source="sync",
            )
            telemetry.clear_context()
            return self._json(502, {"error": str(exc)})

        _record_chat_turn(turn_id, provider, started, transcript, result=answer, source="sync")
        telemetry.clear_context()
        return self._json(200, answer)

    def _chat_stream(self, body: dict) -> None:
        """One assistant turn, with its stages pushed as they happen.

        `/chat` answers once, at the end, so a panel calling it can only ever say
        "Thinking" -- it has no idea whether the turn is classifying, searching or
        writing. The work is identical here; it runs on its own thread so this one
        can keep the connection open and write each stage as the log tap sees it.

        The reply still arrives whole, as a `reply` event, so a client that only
        wants the answer can ignore everything before it. Progress is additive,
        not a change of protocol.
        """
        provider = _provider_config(body)
        if provider.get("error"):
            return self._json(400, {"error": provider["error"]})
        if not provider:
            return self._json(400, {"error": "no provider configured"})

        raw = body.get("messages")
        if not isinstance(raw, list) or not raw:
            return self._json(400, {"error": "messages must be a non-empty list"})

        transcript = []
        for turn in raw:
            if not isinstance(turn, dict):
                continue
            role = str(turn.get("role") or "user")
            text = str(turn.get("content") or "").strip()
            if text:
                transcript.append((role, text))
        if not transcript:
            return self._json(400, {"error": "messages contained no text"})

        draft = str(body.get("draft") or "").strip()
        concept_mode = _concept_mode(body)
        turn = ChatTurn()
        with _CHAT_LOCK:
            CHAT_TURNS[turn.id] = turn

        def work() -> None:
            _CURRENT.run = None
            _CURRENT.turn = turn
            started = time.monotonic()
            cancelled = False
            failure = ""
            telemetry.set_context(
                run_id=turn.id,
                provider=str(provider.get("protocol") or ""),
                model=str(provider.get("model") or ""),
            )
            try:
                # Installed from inside the worker for the reason in
                # `_install_sink`: timing reconfigures the handlers lazily.
                _install_sink()
                with use_control(turn.control):
                    turn.reply = _route_chat_turn(
                        provider, transcript, draft, concept_mode=concept_mode,
                        token_saving=bool(body.get("token_saving")),
                        variant=str(body.get("variant") or "balanced"),
                        natural_voice=bool(body.get("natural_voice")),
                        writing_profile=str(body.get("writing_profile") or ""),
                        research_mode=bool(body.get("research_mode")),
                        forced_task=str(body.get("task") or "auto"),
                        document_type=str(body.get("document_type") or "auto"),
                    )
            except GenerationCancelled:
                turn.cancelled = True
                cancelled = True
            except Exception as exc:  # noqa: BLE001 - the reason is the answer
                logger.exception("api chat stream failed")
                failure = str(exc) or exc.__class__.__name__
                turn.error = failure
            finally:
                _record_chat_turn(
                    turn.id, provider, started, transcript,
                    result=turn.reply, error=failure,
                    cancelled=cancelled, source="stream",
                )
                telemetry.clear_context()
                turn.finish()
                with _CHAT_LOCK:
                    CHAT_TURNS.pop(turn.id, None)

        threading.Thread(target=work, daemon=True).start()

        _note_http(200)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        # `Connection: close`, and the socket is actually closed when the
        # handler returns. Keep-alive with no Content-Length and no chunked
        # framing gives the client no way to know the response is over: it
        # waits for EOF, the server waits for another request on the same
        # socket, and the turn that just answered sits finished and unseen.
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        try:
            for event in turn.stream():
                self.wfile.write(
                    f"event: {event['event']}\n"
                    f"data: {json.dumps(event, default=str)}\n\n".encode()
                )
                self.wfile.flush()
            if turn.reply is not None:
                self.wfile.write(
                    b"event: reply\ndata: "
                    + json.dumps(turn.reply, default=str).encode()
                    + b"\n\n"
                )
            else:
                self.wfile.write(
                    b"event: error\ndata: "
                    + json.dumps({"error": turn.error or "the turn failed"}).encode()
                    + b"\n\n"
                )
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass  # the panel went away; the turn still finishes on its thread

    @_http_telemetry("POST", log_success=True)
    def do_POST(self) -> None:
        route = self.path.rstrip("/")
        try:
            length = int(self.headers.get("Content-Length") or 0)
            body = json.loads(self.rfile.read(length) or b"{}")
        except (ValueError, json.JSONDecodeError):
            return self._json(400, {"error": "body must be JSON"})

        if route == "/convert":
            return self._convert(body)
        if route == "/complete":
            return self._complete(body)
        if route == "/questionnaire":
            return self._questionnaire(body)
        if route == "/verify":
            return self._verify(body)
        if route == "/audit":
            return self._audit(body)
        if route == "/prompt":
            return self._prompt_info(body)
        if route == "/concept":
            return self._concept_info(body)
        if route == "/profile":
            return self._profile(body)
        if route == "/transcribe":
            return self._transcribe(body)
        if route == "/humanize":
            return self._humanize(body)
        if route == "/chat/cancel":
            return self._cancel_chat(body)
        if route == "/chat/pause":
            return self._pause_chat(body)
        if route == "/chat/resume":
            return self._resume_chat(body)
        if route == "/chat":
            return self._chat(body)
        if route == "/chat/stream":
            return self._chat_stream(body)
        if route != "/runs":
            return self._json(404, {"error": "not found"})

        prompt = str(body.get("prompt") or "").strip()
        if not prompt:
            return self._json(400, {"error": "prompt is required"})

        # Resolved before the document block: parsing restructures the source
        # with an LLM, so it needs the same provider the run will use. Two
        # clients built from two different sources is how a document gets
        # restructured by a model other than the one being credited for it, and
        # it was invisible because both calls succeeded.
        provider = _provider_config(body)
        if provider.get("error"):
            # Refused before the run exists, so a bad provider cannot leave a
            # queued run behind that later fails for a reason nobody can see.
            return self._json(400, {"error": provider["error"]})

        document_id = str(body.get("document_id") or "").strip()
        if not document_id:
            try:
                from main import SOURCE_DOCUMENT
                from utilis.documentparser import DocumentParser
                document_id = DocumentParser(provider=provider).parse(
                    str(body.get("source") or SOURCE_DOCUMENT))["unique_id"]
            except BaseException as exc:  # noqa: BLE001
                return self._json(400, {"error": f"document parse failed: {exc}"})

        run = Run(uuid.uuid4().hex, prompt, document_id,
                  str(body.get("session_name") or ""),
                  str(body.get("concept_mode") or "reference"),
                  provider)
        with _RUNS_LOCK:
            RUNS[run.id] = run
        threading.Thread(target=_execute, args=(run,), daemon=True).start()
        return self._json(202, {"run_id": run.id, "status": run.status,
                                "events": f"/runs/{run.id}/events"})

    # -- DELETE ------------------------------------------------------------
    @_http_telemetry("DELETE", log_success=True)
    def do_DELETE(self) -> None:
        m = re.match(r"^/runs/([0-9a-f-]+)$", self.path)
        if not m:
            return self._json(404, {"error": "not found"})
        with _RUNS_LOCK:
            run = RUNS.get(m.group(1))
        if not run:
            return self._json(404, {"error": "no such run"})
        if run.status in ("done", "failed", "cancelled"):
            return self._json(409, {"error": f"run already {run.status}"})
        # Cooperative: checked between phases, so an in-flight LLM call still
        # completes. Killing mid-call would leave the rate limiter mid-budget.
        run.cancelled = True
        return self._json(202, {"run_id": run.id, "status": "cancelling"})


class TelemetryHTTPServer(ThreadingHTTPServer):
    """HTTP server that reports uncaught handler exceptions to telemetry."""

    def handle_error(self, request, client_address) -> None:
        try:
            exc = sys.exc_info()[1]
            if exc is not None and telemetry.tracking_enabled():
                telemetry.record_event(
                    "error",
                    name="http.handler",
                    status="error",
                    error=f"{type(exc).__name__}: {exc}",
                    errorType=type(exc).__name__,
                )
        except Exception:
            pass
        super().handle_error(request, client_address)


def main() -> int:
    os.environ.setdefault("QUILL_TELEMETRY", "1")
    _install_uncaught_hooks()
    _install_sink()
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--port", type=int, default=8000)
    ap.add_argument("--host", default="127.0.0.1",
                    help="interface to bind; loopback unless you are running this "
                         "in a container and need it reachable from outside")
    ap.add_argument("--bind", default="", help="override the output directory for runs")
    args = ap.parse_args()

    if args.bind:
        SessionManager.__init__.__defaults__ = (args.bind,)
        os.environ.setdefault(
            "QUILL_GENERATIONS_PATH",
            os.path.join(args.bind, "generations.jsonl"),
        )

    server = TelemetryHTTPServer((args.host, args.port), Handler)
    server.daemon_threads = True
    logger.info("quill api listening on http://{}:{}", args.host, args.port)
    print(f"quill api on http://{args.host}:{args.port}  (health: /health)")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())