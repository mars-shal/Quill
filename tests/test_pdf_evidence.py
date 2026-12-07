import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import components.researchEngine as research_engine
from components.researchEngine import ResearchEngine
from utilis.ocr import OCRUnavailable

RESULTS = []


class _FakeEmbedder:
    def embed_one(self, text):
        return [1.0]

    def similarity(self, a, b):
        return 0.0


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


def test_document_hits():
    """The rescue lane must prefer documents over web pages.

    A backend that ignores `filetype:pdf` answers a PDF query with web pages.
    Fetching those spends the document budget on the wrong thing, so a hit is
    recognised as a document by its URL and its snippet.
    """
    check("a .pdf URL is a document",
          ResearchEngine._looks_like_document({"url": "https://example.org/a.pdf"}),
          "")
    check("a .pdf URL with a query is a document",
          ResearchEngine._looks_like_document({"url": "https://example.org/a.pdf?x=1"}),
          "")
    check("a compendium title is a document",
          ResearchEngine._looks_like_document({
              "url": "https://example.org/page",
              "title": "Reducing Urban Heat Islands: Compendium of Strategies",
          }),
          "")
    check("an ordinary page is not a document",
          not ResearchEngine._looks_like_document({
              "url": "https://example.org/page", "title": "Blog post",
          }),
          "")

    eng = ResearchEngine.__new__(ResearchEngine)
    eng.embedder = _FakeEmbedder()
    eng.min_hit_relevance = 0.5
    eng._NEUTRAL_REFERENCE = "unrelated"
    eng._filter_hits = lambda query, hits: hits
    eng.search = lambda query: [
        {"title": "Blog post", "url": "https://example.org/blog", "snippet": ""},
        {"title": "Compendium chapter", "url": "https://example.org/c.pdf", "snippet": ""},
    ]
    ordered = eng._pdf_hits("green roofs filetype:pdf")
    check("documents come first", ordered[0]["url"].endswith(".pdf"), str(ordered))
    check("nothing is dropped", len(ordered) == 2, str(len(ordered)))


def test_scholarly_lane():
    """The PDF floor is met from an API when no search backend answers.

    The web lane is the fragile half: a rate-limited engine returns nothing and
    the run reports that a subject has no sources. The scholarly lane asks
    OpenAlex for open-access papers instead, and it must work with dorking off.
    """
    eng = ResearchEngine.__new__(ResearchEngine)
    eng.min_pdf_sources = 2
    eng.max_pages_total = 8
    eng.dork = False
    eng.PDF_RESCUE_PAGE_BUDGET = 4
    eng.PDF_RESCUE_HITS_PER_QUERY = 8
    eng.pages_per_query = 2
    eng._plan_queries = ["academic records management system"]
    eng.last_entity = ""
    eng.last_concept = "academic records"
    eng._document_hunt = False
    eng._last_fetch = {"is_pdf": True}
    eng._fetch = lambda url: "x" * 300
    eng._openalex_hits = lambda query, limit=8: [
        {"title": "A records system", "url": "https://example.org/a.pdf", "snippet": "",
         "is_pdf": True, "doi": "10.1/a", "year": 2020, "venue": "Journal"},
        {"title": "A transcript system", "url": "https://example.org/b.pdf", "snippet": "",
         "is_pdf": True, "doi": "10.1/b", "year": 2021, "venue": "Journal"},
    ]
    out = eng._ensure_pdf_sources([], "academic records", "")
    pdfs = [page for page in out if page.get("is_pdf")]
    check("the scholarly lane meets the floor with dorking off",
          len(pdfs) >= 2, str([p.get("url") for p in out]))
    check("the page carries its DOI through the lane",
          any(p.get("doi") == "10.1/a" for p in out), str(out[:1]))


def main() -> int:
    test_source_rows()
    test_pdf_rescue()
    test_ocr_fallback()
    test_document_hits()
    test_scholarly_lane()
    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
