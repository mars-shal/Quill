"""The research merge must keep bibliographic fields and source rows in step.

A gap round adds pages after the first draft. If the merged payload rebuilds
``pages`` without DOI/year/venue and copies the first-pass ``sources``, the
rewritten sections cite evidence that the reference list and claim audit cannot
see.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.orchestrator import _merge_gap_research  # noqa: E402

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(bool(cond))
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


PAGES = [
    {
        "level": 1, "query": "green roofs", "title": "Green roofs for stormwater",
        "url": "https://example.org/green", "snippet": "A study.",
        "doi": "10.5555/green", "year": 2020,
        "venue": "Journal of Environmental Management",
        "is_pdf": True, "ocr": False,
        "text": (
            "Green roofs retain stormwater and reduce runoff during heavy rain. "
            "They also cool buildings through evapotranspiration and shade, "
            "which lowers peak surface temperatures and cuts cooling demand. "
            "Measured performance varies with substrate depth, plant cover and "
            "climate, so the published ranges are wide.\n\n"
            "They also cool buildings."
        ),
    },
    {
        "level": 2, "query": "urban heat", "title": "Urban heat islands",
        "url": "https://example.org/uhi", "snippet": "A review.",
        "doi": "", "year": 2021, "venue": "Journal of Climate",
        "is_pdf": False, "ocr": False,
        "text": "Cities are warmer than their surroundings.",
    },
    {
        # Same DOI as the first page: a mirror, not a second source.
        "level": 2, "query": "green roofs", "title": "Green roofs for stormwater",
        "url": "https://mirror.example/green", "snippet": "A study.",
        "doi": "10.5555/green", "year": 2020,
        "venue": "Journal of Environmental Management",
        "is_pdf": True, "ocr": False,
        "text": (
            "Green roofs retain stormwater and reduce runoff during heavy rain. "
            "They also cool buildings through evapotranspiration and shade. "
            "Measured performance varies with substrate depth and plant cover."
        ),
    },
]

ASSESSMENT = {"quality": 0.8, "relevant_pages": 3, "scored": 3}


def main() -> int:
    merged = _merge_gap_research(
        {"summary": "first pass", "pages": [], "sources": [], "passages": []},
        PAGES,
        "merged corpus",
        ASSESSMENT,
        min_quality=0.25,
        min_pdf_sources=6,
    )

    check("pages keep their DOI", merged["pages"][0].get("doi") == "10.5555/green",
          merged["pages"][0])
    check("pages keep their year", merged["pages"][0].get("year") == 2020,
          merged["pages"][0])
    check("pages keep their venue",
          merged["pages"][0].get("venue") == "Journal of Environmental Management",
          merged["pages"][0])
    check("pages keep the PDF flag", merged["pages"][0].get("is_pdf") is True,
          merged["pages"][0])
    check("the mirror is not a second source", len(merged["sources"]) == 2,
          merged["sources"])
    check("sources carry the DOI", any(s.get("doi") == "10.5555/green"
                                       for s in merged["sources"]),
          merged["sources"])
    check("sources carry the year and venue",
          any(s.get("year") == 2021 and s.get("venue") == "Journal of Climate"
              for s in merged["sources"]),
          merged["sources"])
    check("passages are rebuilt for the merged corpus", len(merged["passages"]) == 2,
          len(merged["passages"]))
    check("evidence counts the merged sources",
          merged["evidence"]["source_count"] == 2
          and merged["evidence"]["pdf_sources"] == 1,
          merged["evidence"])
    check("evidence counts the merged passages",
          merged["evidence"]["passage_count"] == len(merged["passages"]),
          merged["evidence"])
    check("the configured floor survives the merge",
          merged["evidence"]["min_pdf_sources"] == 6, merged["evidence"])
    check("the merged corpus replaces the first pass",
          merged["corpus"] == "merged corpus", merged["corpus"])
    check("the assessment replaces quality",
          merged["quality"] == 0.8 and merged["relevant_pages"] == 3
          and merged["low_research"] is False, merged)
    check("first-pass keys survive", merged["summary"] == "first pass", merged)

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
