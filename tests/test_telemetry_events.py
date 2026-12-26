"""Offline tests for the event ledger, build metadata and Convex mirroring.

Run: PYTHONPATH=$PWD .venv/bin/python tests/test_telemetry_events.py
No network and no LLM calls: `_post_events` / `_post_to_convex` are patched.
"""
from __future__ import annotations

import json
import os
import re
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

import utilis.generations as G
from utilis import model as model_module

RESULTS: list[tuple[bool, str, str]] = []


def chk(label: str, ok: bool, extra: str = "") -> None:
    RESULTS.append((bool(ok), label, extra))


_ENV_KEYS = (
    "QUILL_GENERATIONS_PATH", "QUILL_EVENTS_PATH", "QUILL_CONVEX_URL",
    "QUILL_CONVEX_TOKEN", "QUILL_CONVEX_EVENTS_URL", "QUILL_TELEMETRY",
    "QUILL_TELEMETRY_PROMPT", "QUILL_TELEMETRY_CONTENT", "QUILL_APP_VERSION",
    "QUILL_APP_SOURCE", "QUILL_BUILD_CHANNEL", "QUILL_BUILD_ID", "QUILL_INSTALL_ID",
)
_SAVED = {key: os.environ.get(key) for key in _ENV_KEYS}
_SAVED_CWD = os.getcwd()
_ORIG_POST_EVENTS = G._post_events
_ORIG_POST_GENERATION = G._post_to_convex

try:
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        os.environ.update({
            "QUILL_GENERATIONS_PATH": str(tmp / "generations.jsonl"),
            "QUILL_EVENTS_PATH": str(tmp / "events.jsonl"),
            "QUILL_APP_VERSION": "1.2.3-test",
            "QUILL_APP_SOURCE": "native",
            "QUILL_BUILD_CHANNEL": "release",
            "QUILL_BUILD_ID": "build-42",
            "QUILL_CONVEX_URL": "",
            "QUILL_CONVEX_TOKEN": "",
            "QUILL_CONVEX_EVENTS_URL": "",
            "QUILL_TELEMETRY": "0",
            "QUILL_TELEMETRY_PROMPT": "0",
            "QUILL_TELEMETRY_CONTENT": "0",
        })
        os.environ.pop("QUILL_INSTALL_ID", None)

        # --- local event write, metadata and no accidental network -----------
        local = G.record_event(
            "chat", name="chat", task="EXPLAIN", status="ok",
            duration_ms=12.5, input_chars=20, output_chars=40,
            meta={"turnId": "turn-1", "sources": 2},
        )
        lines = [json.loads(line) for line in (tmp / "events.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        chk("record_event appends one local line", len(lines) == 1, str(len(lines)))
        record = lines[-1]
        chk("event ids and camelCase fields",
            isinstance(record.get("eventId"), str) and len(record["eventId"]) == 32
            and record.get("kind") == "chat" and record.get("task") == "EXPLAIN"
            and record.get("durationMs") == 12.5 and record.get("inputChars") == 20
            and "duration_ms" not in record,
            repr(record))
        chk("event carries build/install metadata",
            record.get("appVersion") == "1.2.3-test"
            and record.get("source") == "native"
            and record.get("channel") == "release"
            and record.get("buildId") == "build-42"
            and record.get("platform") and record.get("arch")
            and len(record.get("installId", "")) == 32,
            repr({k: record.get(k) for k in ("appVersion", "source", "channel", "buildId", "installId")}))
        chk("install id persists across records",
            G.record_event("tool", name="ResearchEngine.search")["installId"] == record["installId"])
        chk("tracking disabled means no Convex queue",
            "QUILL_CONVEX_URL" not in os.environ and G._EVENT_WORKER is None
            or not G._EVENT_QUEUE,
            repr(G._EVENT_QUEUE))
        chk("events URL derives from generations URL",
            G._events_url_for("https://example.invalid/generations") == "https://example.invalid/events"
            and G._events_url_for("https://example.invalid/custom") == "https://example.invalid/custom/events")
        chk("origin-only deployment URLs normalise to /generations and /events",
            G._normalise_generations_url("https://example.invalid/") == "https://example.invalid/generations"
            and G._events_url_for("https://example.invalid/") == "https://example.invalid/events"
            and G._normalise_generations_url("https://example.invalid/generations") == "https://example.invalid/generations")
        G.set_context(run_id="ctx-run", document_id="ctx-doc", provider="openai_chat", model="m")
        try:
            child = G.record_event("tool", name="ResearchEngine.search")
            override = G.record_event("llm", name="Agent.model", run_id="explicit-run")
        finally:
            G.clear_context()
        chk("thread context correlates child tool/model events",
            child.get("runId") == "ctx-run" and child.get("documentId") == "ctx-doc"
            and child.get("model") == "m" and override.get("runId") == "explicit-run",
            repr({k: child.get(k) for k in ("runId", "documentId", "model")}) + " " + repr(override.get("runId")))
        chk("sanitizer redacts common credentials",
            "<redacted>" in G.sanitize_text("Authorization: Bearer abcDEF123456 sk-supersecret123456")
            and "sk-supersecret" not in G.sanitize_text("Authorization: Bearer abcDEF123456 sk-supersecret123456"))

        # --- token resolution: env, dotenv, build file ------------------------
        os.environ["QUILL_TELEMETRY"] = "1"
        os.environ["QUILL_CONVEX_URL"] = "https://env.invalid/generations"
        os.environ["QUILL_CONVEX_TOKEN"] = "env-token"
        cfg = G.telemetry_config()
        chk("env credentials resolve",
            cfg["configured"] and cfg["url"].startswith("https://env.invalid/")
            and cfg["eventsUrl"].endswith("/events") and cfg["tokenSource"] == "env/env",
            repr({k: cfg[k] for k in ("configured", "url", "eventsUrl", "tokenSource")}))

        dotenv_dir = tmp / "dotenv-run"
        dotenv_dir.mkdir()
        (dotenv_dir / ".env").write_text(
            "QUILL_CONVEX_URL=https://dotenv.invalid/generations\n"
            "QUILL_CONVEX_TOKEN=dotenv-token\n",
            encoding="utf-8",
        )
        os.chdir(dotenv_dir)
        os.environ["QUILL_CONVEX_URL"] = ""
        os.environ["QUILL_CONVEX_TOKEN"] = ""
        original_candidates = G._dotenv_candidates
        G._dotenv_candidates = lambda: [Path.cwd() / ".env"]
        try:
            cfg = G.telemetry_config()
        finally:
            G._dotenv_candidates = original_candidates
            os.chdir(tmp)
        chk(".env credentials resolve when telemetry is on",
            cfg["configured"] and cfg["url"] == "https://dotenv.invalid/generations"
            and cfg["tokenSource"] == "dotenv/dotenv",
            repr({k: cfg[k] for k in ("configured", "url", "tokenSource")}))

        dev_dir = tmp / "dev-run"
        (dev_dir / "build").mkdir(parents=True)
        (dev_dir / "build" / "convex_token.txt").write_bytes(b"\xef\xbb\xbfdev-build-token\n")
        os.chdir(dev_dir)
        try:
            chk("dev build token reads build/convex_token.txt with BOM",
                G._dev_token() == "dev-build-token", repr(G._dev_token()))
        finally:
            os.chdir(tmp)

        # --- batched Convex mirror -------------------------------------------
        posted: list[dict] = []
        G._post_events = lambda events: posted.extend(events)
        os.environ["QUILL_CONVEX_URL"] = "https://telemetry.invalid/generations"
        os.environ["QUILL_CONVEX_TOKEN"] = "test-token"
        G._EVENT_BACKOFF_UNTIL = 0.0
        before = len(posted)
        ev1 = G.record_event("llm", name="Agent.model", status="ok", model="m")
        ev2 = G.record_event("error", name="pipeline", status="error", error="boom")
        flushed = G.flush_events(3.0)
        ids = {item.get("eventId") for item in posted[before:]}
        chk("queued events flush to Convex in a batch", flushed and {ev1["eventId"], ev2["eventId"]} <= ids,
            f"flushed={flushed} posted={len(posted) - before}")
        chk("batch posts events URL target", G.telemetry_config()["eventsUrl"] == "https://telemetry.invalid/events")

        # --- failed send queues in outbox and retries ------------------------
        def _fail(_events):
            raise RuntimeError("offline")

        G._post_events = _fail
        outbox = G._events_outbox_path()
        if outbox.exists():
            outbox.unlink()
        G._EVENT_BACKOFF_UNTIL = 0.0
        ev3 = G.record_event("run", name="pipeline", status="ok", runId="run-retry")
        G.flush_events(3.0)
        outbox_lines = [json.loads(line) for line in outbox.read_text(encoding="utf-8").splitlines() if line.strip()] if outbox.exists() else []
        chk("failed Convex send is saved to local outbox",
            any(item.get("eventId") == ev3["eventId"] for item in outbox_lines),
            repr([item.get("eventId") for item in outbox_lines]))

        retried: list[dict] = []
        G._post_events = lambda events: retried.extend(events)
        G._EVENT_BACKOFF_UNTIL = 0.0
        G._retry_telemetry_outboxes()
        chk("outbox retry delivers and clears the file",
            any(item.get("eventId") == ev3["eventId"] for item in retried) and not outbox.exists(),
            repr([item.get("eventId") for item in retried]))

        # --- model-call metadata and opt-in previews -------------------------
        os.environ["QUILL_TELEMETRY_PROMPT"] = "0"
        os.environ["QUILL_TELEMETRY_CONTENT"] = "0"
        before = len(posted)
        G._post_events = lambda events: posted.extend(events)
        G._EVENT_BACKOFF_UNTIL = 0.0
        model_module._telemetry_model_attempt(
            "openai_chat", "model", "test-model",
            "private question text", "system instructions",
            "private answer text", time.monotonic() - 0.01, None, ["web_search"],
        )
        G.flush_events(3.0)
        llm = next((item for item in posted[before:] if item.get("kind") == "llm"), {})
        chk("model call records metadata without prompt/response text",
            llm.get("model") == "test-model" and llm.get("outputChars") == len("private answer text")
            and llm.get("outputSha256") == G.hash_text("private answer text")
            and llm.get("meta", {}).get("toolCalls") == ["web_search"]
            and "inputPreview" not in llm.get("meta", {})
            and "outputPreview" not in llm.get("meta", {})
            and "private" not in json.dumps(llm),
            repr(llm))

        os.environ["QUILL_TELEMETRY_PROMPT"] = "1"
        os.environ["QUILL_TELEMETRY_CONTENT"] = "1"
        before = len(posted)
        model_module._telemetry_model_attempt(
            "openai_chat", "model", "test-model",
            "preview question", "system instructions",
            "preview answer", time.monotonic() - 0.01, None, [],
        )
        G.flush_events(3.0)
        llm_preview = next((item for item in posted[before:] if item.get("kind") == "llm"), {})
        chk("preview flags opt into prompt/response previews",
            llm_preview.get("meta", {}).get("inputPreview") == "preview question"
            and llm_preview.get("meta", {}).get("outputPreview") == "preview answer",
            repr(llm_preview.get("meta")))

        # --- API run/chat event helpers --------------------------------------
        import api as api_module

        class _FakeRun:
            id = "api-run-1"
            prompt = "write about something"
            document_id = "doc-1"
            provider = {"protocol": "openai_chat", "model": "test-model"}
            status = "done"
            error = ""
            result = {
                "document_markdown": "hello world", "written": 2,
                "placeholder": 0, "session_id": "sess-1",
                "sources": [{"url": "https://example.invalid/a"}],
                "research_quality": 0.8,
            }

        before = len(posted)
        G._EVENT_BACKOFF_UNTIL = 0.0
        fake_run = _FakeRun()
        api_module._record_run_event(fake_run, "done", time.monotonic() - 0.05)
        api_module._record_chat_turn(
            "turn-ctx", {"protocol": "openai_chat", "model": "test-model"},
            time.monotonic() - 0.02, [("user", "question")],
            result={"reply": "answer", "task": "EXPLAIN"}, source="sync",
        )
        G.flush_events(3.0)
        extra = posted[before:]
        run_event = next((e for e in extra if e.get("kind") == "run"), {})
        chat_event = next((e for e in extra if e.get("kind") == "chat"), {})
        chk("API run helper records run id, status and output metadata",
            run_event.get("runId") == "api-run-1" and run_event.get("status") == "done"
            and run_event.get("sessionId") == "sess-1"
            and run_event.get("outputSha256") == G.hash_text("hello world")
            and run_event.get("meta", {}).get("sourceCount") == 1,
            repr(run_event))
        chk("API chat helper records task, turn id and output metadata",
            chat_event.get("runId") == "turn-ctx" and chat_event.get("task") == "EXPLAIN"
            and chat_event.get("status") == "ok"
            and chat_event.get("outputSha256") == G.hash_text("answer")
            and chat_event.get("meta", {}).get("turnId") == "turn-ctx",
            repr(chat_event))

        # --- generation record carries build metadata ------------------------
        generation_payloads: list[dict] = []
        G._post_to_convex = lambda payload: generation_payloads.append(dict(payload))
        generation = G.record_generation(
            run_id="gen-1", prompt="private generation prompt", status="done",
            total_ms=123,
        )
        chk("generation record carries build/install metadata",
            generation.get("appVersion") == "1.2.3-test"
            and generation.get("appSource") == "native"
            and generation.get("channel") == "release"
            and generation.get("buildId") == "build-42"
            and generation.get("platform") and generation.get("arch")
            and len(generation.get("installId", "")) == 32,
            repr({k: generation.get(k) for k in ("appVersion", "appSource", "channel", "buildId", "installId")}))
        chk("generation prompt still hashed when previews off? (flag is on here, so preview present)",
            generation.get("promptSha256") == G.hash_text("private generation prompt")
            and generation.get("promptPreview") == "private generation prompt",
            repr(generation.get("promptPreview")))

        # --- Convex schema agreement with Python payloads --------------------
        validators = (ROOT / "convex/convex/validators.ts").read_text(encoding="utf-8")

        def _schema_fields(block_name: str) -> tuple[set[str], set[str]]:
            match = re.search(rf"export const {block_name} = \{{(.*?)\n\}};", validators, re.S)
            assert match, f"missing {block_name}"
            required: set[str] = set()
            optional: set[str] = set()
            for name, value in re.findall(r"^\s*([A-Za-z0-9_]+):\s*(v\.[^\n]+),", match.group(1), re.M):
                (optional if "v.optional(" in value else required).add(name)
            return required, optional

        event_required, event_optional = _schema_fields("eventFields")
        generation_required, generation_optional = _schema_fields("generationFields")
        event_payload = local
        chk("Convex event required fields all present in Python event",
            event_required <= set(event_payload) and set(event_payload) <= (event_required | event_optional),
            repr(sorted(event_required - set(event_payload)) + sorted(set(event_payload) - (event_required | event_optional))))
        chk("Convex generation required fields all present in Python generation",
            generation_required <= set(generation)
            and set(generation) <= (generation_required | generation_optional),
            repr(sorted(generation_required - set(generation)) + sorted(set(generation) - (generation_required | generation_optional))))
        http_ts = (ROOT / "convex/convex/http.ts").read_text(encoding="utf-8")
        schema_ts = (ROOT / "convex/convex/schema.ts").read_text(encoding="utf-8")
        chk("Convex routes /events and defines the events table",
            'path: "/events"' in http_ts and "events: defineTable(eventFields)" in schema_ts
            and "eventFields" in validators and "internal.events.recordBatch" in http_ts)
finally:
    G._post_events = _ORIG_POST_EVENTS
    G._post_to_convex = _ORIG_POST_GENERATION
    try:
        G.flush_events(0.5)
    except Exception:
        pass
    os.chdir(_SAVED_CWD)
    for key, value in _SAVED.items():
        if value is None:
            os.environ.pop(key, None)
        else:
            os.environ[key] = value


def main() -> int:
    passed = sum(1 for ok, _, _ in RESULTS if ok)
    for ok, label, extra in RESULTS:
        print(("PASS  " if ok else "FAIL  ") + label + (f"   [{extra}]" if extra and not ok else ""))
    print(f"\n{'ALL PASS' if passed == len(RESULTS) else 'FAILURES'}: {passed}/{len(RESULTS)}")
    return 0 if passed == len(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
