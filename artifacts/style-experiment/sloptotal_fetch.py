#!/usr/bin/env python3
"""Fetch SlopTotal scores for the Quill style-experiment reports.

Paces requests >= 5s apart, backs off 30s on 429, retries up to 8 times.
Writes raw JSON to sloptotal_<ID>.json.
"""
import json
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = "https://api.sloptotal.com/api"
HEADERS = {
    "Content-Type": "application/json",
    "User-Agent": "quill-analysis/1",
}
PACING_SECONDS = 5
BACKOFF_SECONDS = 30
MAX_RETRIES = 8

LOG = []


def log(msg):
    stamp = time.strftime("%H:%M:%S")
    line = f"[{stamp}] {msg}"
    print(line, flush=True)
    LOG.append(line)


def post(path, text):
    payload = json.dumps({"text": text}).encode("utf-8")
    req = urllib.request.Request(BASE + path, data=payload, headers=HEADERS, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=180) as resp:
            body = resp.read().decode("utf-8")
            return resp.status, body
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read().decode("utf-8", "replace")
    except Exception as exc:  # noqa: BLE001
        return None, f"{type(exc).__name__}: {exc}"


def fetch(path, text):
    """Return (status, parsed_or_raw, raw_body)."""
    last = (None, None, "")
    for attempt in range(1, MAX_RETRIES + 1):
        status, body = post(path, text)
        raw_status = status
        if status == 200:
            try:
                parsed = json.loads(body)
            except json.JSONDecodeError:
                parsed = None
            log(f"OK {path} (attempt {attempt})")
            return raw_status, parsed, body
        if status == 429:
            log(f"429 on {path} (attempt {attempt}/{MAX_RETRIES}); sleeping {BACKOFF_SECONDS}s")
            time.sleep(BACKOFF_SECONDS)
            last = (status, None, body)
            continue
        if status is None:
            log(f"network error on {path} (attempt {attempt}/{MAX_RETRIES}): {body}")
            time.sleep(BACKOFF_SECONDS)
            last = (None, None, body)
            continue
        log(f"HTTP {status} on {path} (attempt {attempt}): {body[:200]}")
        return status, None, body
    log(f"GAVE UP on {path} after {MAX_RETRIES} attempts")
    return last[0], None, last[2]


def main():
    jobs = [
        ("A2", BASE_DIR := HERE / "A2_natural.md"),
        ("C2", HERE / "C2_voice.md"),
    ]
    first = True
    for doc_id, doc_path in jobs:
        text = doc_path.read_text(encoding="utf-8")
        record = {
            "doc_id": doc_id,
            "source_file": doc_path.name,
            "char_count": len(text),
            "requested_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            "endpoints": {},
        }
        for endpoint in ("paragraph-score", "quick-score"):
            if not first:
                time.sleep(PACING_SECONDS)
            first = False
            status, parsed, body = fetch("/" + endpoint, text)
            record["endpoints"][endpoint] = {
                "http_status": status,
                "response": parsed if parsed is not None else body,
            }
        out = HERE / f"sloptotal_{doc_id}.json"
        out.write_text(json.dumps(record, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        log(f"wrote {out.name}")

    (HERE / "sloptotal_fetch.log").write_text("\n".join(LOG) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
