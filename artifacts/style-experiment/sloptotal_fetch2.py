#!/usr/bin/env python3
"""Second pass: reproduce the pipeline's own scoring path and isolate body paragraphs.

rescore_run.py calls quick-score with heading markers stripped and text truncated
to 9000 chars, which is what produced the reported human 61.7 / 64.8. This script
repeats that exact call, plus a paragraph-score on heading-free text so body
paragraphs can be attributed to sections without heading noise.
"""
import json
import re
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = "https://api.sloptotal.com/api"
HEADERS = {"Content-Type": "application/json", "User-Agent": "quill-analysis/1"}
PACING, BACKOFF, MAX_RETRIES = 5, 30, 8

LOG = []


def log(m):
    line = f"[{time.strftime('%H:%M:%S')}] {m}"
    print(line, flush=True)
    LOG.append(line)


def post(path, text):
    body = json.dumps({"text": text}).encode()
    req = urllib.request.Request(BASE + path, data=body, headers=HEADERS, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=180) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")
    except Exception as e:  # noqa: BLE001
        return None, f"{type(e).__name__}: {e}"


def fetch(path, text):
    for attempt in range(1, MAX_RETRIES + 1):
        status, body = post(path, text)
        if status == 200:
            log(f"OK {path} attempt {attempt}")
            return status, json.loads(body), body
        if status == 429:
            log(f"429 {path} attempt {attempt}; sleep {BACKOFF}s")
            time.sleep(BACKOFF)
            continue
        log(f"HTTP {status} {path}: {body[:160]}")
        return status, None, body
    return 429, None, "exhausted retries"


def main():
    out = {}
    first = True
    for doc_id in ("A2", "C2"):
        raw = (HERE / f"{doc_id}_{'natural' if doc_id == 'A2' else 'voice'}.md").read_text()
        stripped = re.sub(r"^#{1,6}\s*", "", raw, flags=re.M)
        pipeline_text = stripped[:9000]
        body_only = re.sub(r"^#{1,6}.*$", "", raw, flags=re.M)
        body_only = re.sub(r"\n{3,}", "\n\n", body_only).strip()

        rec = {"doc_id": doc_id,
               "pipeline_text_chars": len(pipeline_text),
               "body_only_chars": len(body_only),
               "endpoints": {}}
        for label, path, text in (
            ("quick_pipeline_path", "/quick-score", pipeline_text),
            ("paragraph_body_only", "/paragraph-score", body_only),
        ):
            if not first:
                time.sleep(PACING)
            first = False
            status, parsed, body = fetch(path, text)
            rec["endpoints"][label] = {"http_status": status,
                                       "response": parsed if parsed is not None else body}
        out[doc_id] = rec

    (HERE / "sloptotal_pipeline_check.json").write_text(
        json.dumps(out, indent=2, ensure_ascii=False) + "\n")
    (HERE / "sloptotal_pipeline_check.log").write_text("\n".join(LOG) + "\n")
    log("wrote sloptotal_pipeline_check.json")


if __name__ == "__main__":
    main()
