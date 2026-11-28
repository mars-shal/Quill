"""Offline checks for the Google-dork research lane.

The lane is deliberately small: it builds capped `filetype:pdf` variants of the
planner's queries and hands them to the same search backend. These tests cover
the query contract and the PDF decision, not the network.

Run: PYTHONPATH=$PWD .venv/bin/python tests/test_dorking.py
"""

from __future__ import annotations

import os
import sys
from types import SimpleNamespace

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from components.researchEngine import ResearchEngine

PASSED = 0
FAILED = 0


def chk(label: str, condition: bool, detail: str = "") -> None:
    global PASSED, FAILED
    if condition:
        PASSED += 1
        print(f"PASS  {label}")
    else:
        FAILED += 1
        print(f"FAIL  {label}  {detail}")


def engine(dork: bool = True, queries: int = 2):
    return SimpleNamespace(dork=dork, dork_queries=queries)


book = [
    "encryption at rest for student records",
    "site:example.edu transcript verification",
    "distributed records and key management",
]


def test_builds_filetype_pdf_variants():
    found = ResearchEngine._dork_queries(engine(), book, "distributed student records")
    chk("a dork lane is produced", len(found) == 2, str(found))
    chk("every query asks for a PDF", all(q.endswith("filetype:pdf") for q in found), str(found))
    chk("the first plan query leads", found[0].startswith("encryption at rest"), str(found))


def test_existing_operators_are_not_stacked():
    found = ResearchEngine._dork_queries(engine(queries=1), ["site:example.edu transcript verification"], "x")
    chk("site: is removed before the PDF operator", "site:" not in found[0], str(found))
    chk("the rest of the query survives", "transcript verification" in found[0], str(found))


def test_cap_and_dedupe():
    found = ResearchEngine._dork_queries(
        engine(queries=3),
        ["encryption at rest", "encryption at rest", "encryption at rest  "],
        "encryption at rest",
    )
    chk("near-identical bases collapse", len(found) == 1, str(found))


def test_disabled_lane_does_nothing():
    chk("dork off returns no queries", ResearchEngine._dork_queries(engine(dork=False), book, "x") == [])
    chk("zero cap returns no queries", ResearchEngine._dork_queries(engine(queries=0), book, "x") == [])


def test_short_queries_are_skipped():
    found = ResearchEngine._dork_queries(engine(queries=2), ["pdf", "a b"], "c")
    chk("a two-word concept is not a dork base", found == [], str(found))


def test_pdf_extraction_fails_softly():
    text = ResearchEngine._pdf_text(object(), b"not a pdf")
    chk("a bad PDF returns empty text instead of raising", text == "", repr(text))


def main() -> int:
    print("--- dork queries ---")
    test_builds_filetype_pdf_variants()
    test_existing_operators_are_not_stacked()
    test_cap_and_dedupe()
    test_disabled_lane_does_nothing()
    test_short_queries_are_skipped()
    print("--- pdf ---")
    test_pdf_extraction_fails_softly()
    print()
    if FAILED:
        print(f"FAILURES: {PASSED}/{PASSED + FAILED}")
        return 1
    print(f"ALL PASS: {PASSED}/{PASSED + FAILED}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
