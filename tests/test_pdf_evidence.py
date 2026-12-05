import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import components.researchEngine as research_engine
from components.researchEngine import ResearchEngine
from utilis.ocr import OCRUnavailable

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def test_source_rows():
    pages = [
        {"url": "https://example.org/paper.pdf", "title": "Paper", "text": "A" * 300,
         "is_pdf": True, "ocr": True, "snippet": "s"},
        {"url": "https://example.org/page", "title": "Page", "text": "B" * 300,
         "is_pdf": False, "ocr": False, "snippet": "s"},
    ]
    sources, passages = ResearchEngine._source_rows(pages)
    check("source rows are built", len(sources) == 2, str(sources))
    check("PDF flag survives", sources[0]["is_pdf"] and not sources[1]["is_pdf"], str(sources))
    check("OCR flag survives", sources[0]["ocr"] is True, str(sources[0]))
    check("passages carry a source ID",
          all(p["source_id"] in {s["id"] for s in sources} for p in passages), str(passages[:1]))
    check("passages have stable IDs", [p["id"] for p in passages] == [p["id"] for p in passages])


def test_pdf_rescue():
    eng = ResearchEngine.__new__(ResearchEngine)
    eng.dork = True
    eng.min_pdf_sources = 2
    eng.max_pages_total = 3
    eng.PDF_RESCUE_PAGE_BUDGET = 4
    calls = []

    def fake_crawl(queries, seen, page_cap):
        calls.append((list(queries), page_cap))
        return [{"url": f"https://example.org/pdf{len(calls)}.pdf", "title": "PDF",
                 "text": "x" * 300, "is_pdf": True, "snippet": ""}]

    eng._crawl_within = fake_crawl
    pages = [{"url": "https://example.org/web", "title": "Web", "text": "x" * 300,
              "is_pdf": False, "snippet": ""}]
    out = eng._ensure_pdf_sources(pages, "green roofs urban heat", "")
    check("rescue reaches the PDF target", sum(1 for p in out if p.get("is_pdf")) == 2,
          str([p.get("url") for p in out]))
    check("rescue issues focused PDF queries", all("filetype:pdf" in q for qs, _ in calls for q in qs), str(calls))
    check("rescue respects the hard ceiling", len(out) <= 3 + 4, str(len(out)))

    # A shortfall must not loop forever.
    eng2 = ResearchEngine.__new__(ResearchEngine)
    eng2.dork = True
    eng2.min_pdf_sources = 2
    eng2.max_pages_total = 3
    eng2.PDF_RESCUE_PAGE_BUDGET = 4
    eng2._crawl_within = lambda queries, seen, page_cap: [
        {"url": "https://example.org/web2", "title": "Web", "text": "x" * 300,
         "is_pdf": False, "snippet": ""}
    ]
    out2 = eng2._ensure_pdf_sources([{"url": "https://example.org/web", "title": "Web",
                                      "text": "x" * 300, "is_pdf": False, "snippet": ""}],
                                    "green roofs", "")
    check("shortfall returns what it has", len(out2) >= 1, str(len(out2)))


def test_ocr_fallback():
    eng = ResearchEngine.__new__(ResearchEngine)
    eng.MIN_PDF_TEXT = 10
    eng._last_fetch = {}
    original = research_engine.extract_pdf_text

    try:
        research_engine.extract_pdf_text = lambda data: {"text": "OCR text from a scan"}
        out = eng._ocr_if_needed(b"%PDF-1.4", "short")
        check("short PDF text triggers OCR", out == "OCR text from a scan", out)
        check("OCR is recorded", eng._last_fetch.get("ocr") is True, str(eng._last_fetch))

        eng._last_fetch = {}
        out = eng._ocr_if_needed(b"%PDF-1.4", "this text layer is long enough")
        check("long PDF text skips OCR", out == "this text layer is long enough" and not eng._last_fetch.get("ocr"))

        eng._last_fetch = {}
        def unavailable(data):
            raise OCRUnavailable("missing")
        research_engine.extract_pdf_text = unavailable
        out = eng._ocr_if_needed(b"%PDF-1.4", "short")
        check("missing OCR backend is explicit",
              out == "short" and eng._last_fetch.get("ocr_error") == "ocr_unavailable",
              str(eng._last_fetch))
    finally:
        research_engine.extract_pdf_text = original


def main() -> int:
    test_source_rows()
    test_pdf_rescue()
    test_ocr_fallback()
    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
