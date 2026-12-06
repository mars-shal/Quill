"""Offline tests for the claim/citation/evidence fields in the generation ledger.

Run: PYTHONPATH=$PWD .venv/bin/python tests/test_generation_ledger.py
No network and no LLM calls: the Convex mirror is patched out and the ledger
path points at a temporary file.
"""
from __future__ import annotations

import json
import os
import sys
import tempfile
import time
import types

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import utilis.generations as G
from components.orchestrator import Task

RESULTS: list[tuple[bool, str, str]] = []


def chk(label: str, ok: bool, extra: str = "") -> None:
    RESULTS.append((bool(ok), label, extra))


# --- direct ledger write: snake_case in, camelCase out ------------------------
_prev_path = os.environ.get("QUILL_GENERATIONS_PATH")
_prev_url = os.environ.get("QUILL_CONVEX_URL")
_prev_token = os.environ.get("QUILL_CONVEX_TOKEN")
_prev_post = G._post_to_convex
_posted: list[dict] = []
try:
    with tempfile.TemporaryDirectory() as tmp:
        ledger = os.path.join(tmp, "generations.jsonl")
        os.environ["QUILL_GENERATIONS_PATH"] = ledger
        # Credentials set so the (patched) mirror path runs; no request is made.
        os.environ["QUILL_CONVEX_URL"] = "https://example.invalid/ingest"
        os.environ["QUILL_CONVEX_TOKEN"] = "test-token"
        G._post_to_convex = lambda payload: _posted.append(dict(payload))

        G.record_generation(
            run_id="ledger-claims",
            task="WRITE",
            document_id="doc-1",
            session_id="session-1",
            status="done",
            pdf_sources=6,
            source_count=9,
            passage_count=41,
            claim_count=12,
            consensus_claims=3,
            single_source_claims=4,
            unsupported_claims=5,
            contradicted_claims=0,
            citations_total=18,
            citations_verified=11,
            citations_probable=3,
            citations_not_found=6,
            citations_retracted=1,
            high_impact_refs=7,
            dangling_citations=2,
        )

        with open(ledger, encoding="utf-8") as handle:
            lines = [json.loads(line) for line in handle if line.strip()]
        chk("one ledger line appended", len(lines) == 1, str(len(lines)))
        record = lines[0]

        expected = {
            "pdfSources": 6,
            "sourceCount": 9,
            "passageCount": 41,
            "claimCount": 12,
            "consensusClaims": 3,
            "singleSourceClaims": 4,
            "unsupportedClaims": 5,
            "contradictedClaims": 0,
            "citationsTotal": 18,
            "citationsVerified": 11,
            "citationsProbable": 3,
            "citationsNotFound": 6,
            "citationsRetracted": 1,
            "highImpactRefs": 7,
            "danglingCitations": 2,
        }
        for key, value in expected.items():
            chk(f"ledger has {key}", record.get(key) == value, repr(record.get(key)))

        chk("snake_case single source renamed",
            "single_source_claims" not in record
            and record.get("singleSourceClaims") == 4,
            repr({k: v for k, v in record.items() if "ource" in k}))
        chk("all new aliases are camelCase",
            not any(k in record for k in (
                "pdf_sources", "source_count", "passage_count", "claim_count",
                "consensus_claims", "unsupported_claims", "contradicted_claims",
                "citations_total", "citations_verified", "citations_probable",
                "citations_not_found", "citations_retracted", "high_impact_refs",
                "dangling_citations",
            )))
        chk("existing fields untouched",
            record.get("documentId") == "doc-1"
            and record.get("sessionId") == "session-1"
            and record.get("task") == "WRITE")
        chk("Convex mirror receives the same record",
            bool(_posted) and _posted[-1].get("pdfSources") == 6
            and _posted[-1].get("citationsVerified") == 11
            and _posted[-1].get("citationsProbable") == 3)
finally:
    G._post_to_convex = _prev_post
    for name, prior in (
        ("QUILL_GENERATIONS_PATH", _prev_path),
        ("QUILL_CONVEX_URL", _prev_url),
        ("QUILL_CONVEX_TOKEN", _prev_token),
    ):
        if prior is None:
            os.environ.pop(name, None)
        else:
            os.environ[name] = prior


# --- orchestrator: payload summaries are flattened into ledger metrics --------
_captured: list[dict] = []


class _FakeDb:
    def get(self, key):
        return {}


class _FakeAgent:
    protocol = "test"
    _model = "test-model"


_Stub = types.SimpleNamespace(
    database=_FakeDb(),
    agent=_FakeAgent(),
)

_prev_orch_record = None
_orch_module = sys.modules[Task.__module__]
try:
    _prev_orch_record = _orch_module.record_generation
    _orch_module.record_generation = lambda **kw: _captured.append(kw)

    payload = {
        "markdown": "A paragraph of real prose.",
        "write_gate": {"written": 3, "placeholder": 1},
        "timings": {"research_ms": 10, "writing_ms": 20},
        "session_id": "session-x",
        "research_evidence": {
            "pdf_sources": 6,
            "source_count": 14,
            "passage_count": 220,
            "min_pdf_sources": 6,
        },
        "claim_audit": {"summary": {
            "claims": 12, "consensus": 3, "single_source": 4,
            "unsupported": 5, "contradicted": 0,
        }},
        "citations": {"summary": {
            "total": 18, "verified": 11, "probable": 3, "not_found": 6,
            "retracted": 1, "high_impact": 7, "dangling_citations": [9, 12],
        }},
    }
    Task._record_generation(
        _Stub, "a prompt", "doc-2", payload, time.monotonic(), {},
    )
    chk("orchestrator recorded once", len(_captured) == 1, str(len(_captured)))
    metrics = _captured[-1] if _captured else {}
    for key, value in (
        ("pdf_sources", 6), ("source_count", 14), ("passage_count", 220),
        ("claim_count", 12), ("consensus_claims", 3),
        ("single_source_claims", 4), ("unsupported_claims", 5),
        ("contradicted_claims", 0), ("citations_total", 18),
        ("citations_verified", 11), ("citations_probable", 3),
        ("citations_not_found", 6), ("citations_retracted", 1),
        ("high_impact_refs", 7), ("dangling_citations", 2),
    ):
        chk(f"orchestrator forwards {key}", metrics.get(key) == value,
            repr(metrics.get(key)))
    chk("orchestrator keeps existing fields",
        metrics.get("document_id") == "doc-2"
        and metrics.get("sections") == 3
        and metrics.get("placeholders") == 1)

    # A run with no audit/citation stage must not crash or invent metrics.
    _captured.clear()
    Task._record_generation(
        _Stub, "a prompt", "doc-3",
        {"markdown": "text", "claim_audit": None, "citations": None},
        time.monotonic(), {},
    )
    empty = _captured[-1] if _captured else {}
    chk("missing evidence blocks become zero",
        all(empty.get(key) == 0 for key in (
            "pdf_sources", "source_count", "passage_count", "claim_count",
            "consensus_claims", "single_source_claims", "unsupported_claims",
            "contradicted_claims", "citations_total", "citations_verified",
            "citations_probable", "citations_not_found", "citations_retracted",
            "high_impact_refs", "dangling_citations",
        )),
        repr({k: v for k, v in empty.items() if k.startswith("citation")}))
finally:
    if _prev_orch_record is not None:
        _orch_module.record_generation = _prev_orch_record


def main() -> int:
    passed = sum(1 for ok, _, _ in RESULTS if ok)
    for ok, label, extra in RESULTS:
        print(("PASS  " if ok else "FAIL  ") + label + (f"   [{extra}]" if extra else ""))
    print(f"\n{'ALL PASS' if passed == len(RESULTS) else 'FAILURES'}: "
          f"{passed}/{len(RESULTS)}")
    return 0 if passed == len(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
