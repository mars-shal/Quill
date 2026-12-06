"""Reference-list assembly and the structure gate that consumes it."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.references import (  # noqa: E402
    LONG_FORM_TYPES,
    append_references,
    build_references,
    has_reference_section,
)
from components.structure import validate  # noqa: E402
import utilis.verification as verification  # noqa: E402
from utilis.verification import _reference_lines, extract_dois  # noqa: E402

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(bool(cond))
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


SOURCES = [
    {
        "title": "Green roofs for stormwater management",
        "doi": "10.1016/j.jenvman.2020.111",
        "url": "https://doi.org/10.1016/j.jenvman.2020.111",
        "is_pdf": True,
        "year": 2020,
        "venue": "Journal of Environmental Management",
    },
    {
        "title": "Green roofs for stormwater management",
        "url": "https://mirror.example/green-roofs",
        "is_pdf": False,
    },
    {
        "title": "Urban heat islands",
        "url": "https://example.org/uhi",
        "year": 2021,
        "venue": "Journal of Climate",
        "is_pdf": False,
    },
    {"title": "   ", "url": "https://example.org/untitled"},
    {"title": "Home", "url": "https://example.org/home"},
]


def report_without_references() -> str:
    return (
        "# Summary\n\nA short summary.\n\n"
        "# Context\n\nBackground.\n\n"
        "# Findings\n\nWhat the evidence shows.\n\n"
        "# Recommendations\n\nWhat to do.\n\n"
        "# Next steps\n\nWhat happens next.\n"
    )


def main() -> int:
    entries = build_references(SOURCES)
    check("duplicates and generic titles collapse", len(entries) == 2, entries)
    check("DOI source sorts first", "https://doi.org/10.1016/j.jenvman.2020.111" in entries[0], entries)
    check("venue and year are rendered", "Journal of Environmental Management" in entries[0]
          and "(2020)" in entries[0], entries[0])
    check("second source keeps its URL", "https://example.org/uhi" in entries[1], entries[1])
    check("the DOI is machine-readable", extract_dois("\n".join(entries))
          == ["10.1016/j.jenvman.2020.111"], extract_dois("\n".join(entries)))

    markdown, report = append_references(report_without_references(), SOURCES, "report")
    check("report gains a References heading", has_reference_section(markdown), report)
    check("the report records two appended entries", report.get("appended") == 2, report)
    check("the structure gate passes once references are present",
          validate(markdown, "report")["ok"], validate(markdown, "report"))
    check("references are listed as present", "References" in validate(markdown, "report")["present"])

    missing = validate(report_without_references(), "report")
    check("the structure gate fails without references",
          not missing["ok"] and "References" in missing["missing"], missing)

    for kind in sorted(LONG_FORM_TYPES):
        appended, info = append_references(report_without_references(), SOURCES, kind)
        check(f"{kind} appends references", info.get("appended") == 2 and has_reference_section(appended), info)

    unchanged, info = append_references(report_without_references(), SOURCES, "essay")
    check("non-long-form types are untouched", unchanged == report_without_references()
          and info.get("reason") == "not_long_form", info)

    existing = report_without_references() + "\n## Bibliography\n\n1. A source. (2020).\n"
    untouched, info = append_references(existing, SOURCES, "report")
    check("an existing bibliography is not duplicated", untouched == existing
          and info.get("reason") == "already_present", info)

    undated, info = append_references(
        report_without_references(),
        [{"title": "Undated source", "url": "https://example.org/u"}],
        "report",
    )
    lines = _reference_lines(undated, [])
    check("undated reference lines are recognised", any("example.org/u" in line for line in lines), lines)
    check("an empty source list leaves the draft alone",
          append_references(report_without_references(), [], "report")[1].get("reason") == "no_usable_sources")

    # A full list entry is mostly URL and venue; title similarity alone scored
    # it around 0.4 even for an exact title. Content-word coverage is the fix.
    line = "1. Urban heat islands. (2021). Journal of Climate. https://example.org/uhi"
    check("the Crossref query drops numbering and the URL",
          verification.reference_query(line) == "Urban heat islands. (2021). Journal of Climate.",
          verification.reference_query(line))
    original = verification.search_crossref
    verification.search_crossref = lambda query, rows=3: [
        {"doi": "10.5555/uhi", "title": "Urban heat islands", "year": 2021,
         "venue": "Journal of Climate"},
        {"doi": "10.5555/other", "title": "A different study", "year": 2019,
         "venue": "Other Journal"},
    ]
    try:
        matched = verification.verify_citation(reference=line)
    finally:
        verification.search_crossref = original
    check("a generated entry matches its title", matched["status"] == "probable", matched)
    check("the correct candidate wins", matched.get("best_match", {}).get("doi") == "10.5555/uhi", matched)

    # Telemetry must show a real number for a URL-only bibliography, but a
    # title match is not the same claim as a resolved DOI.
    original_verify = verification.verify_citation
    original_openalex = verification.openalex_lookup
    verification.verify_citation = lambda doi=None, reference="": {
        "input": doi or reference,
        "status": "probable",
        "best_match": {"doi": "10.5555/uhi", "title": "Urban heat islands"},
        "similarity": 1.0,
    }
    verification.openalex_lookup = lambda doi: {}
    try:
        annotated = verification.annotate_references(markdown)
    finally:
        verification.verify_citation = original_verify
        verification.openalex_lookup = original_openalex
    check("probable references are summarised",
          annotated["summary"]["probable"] == 2, annotated["summary"])
    check("a title match is not counted as a resolved DOI",
          annotated["summary"]["verified"] == 0, annotated["summary"])

    # The writer cites the numbered list it was given, so the numbers must
    # line up with the entries the list carries.
    from components.references import citation_guide as _guide  # noqa: E402
    entries = _guide([
        "1. Green roofs (2020). https://example.org/a.pdf",
        "2. Urban heat (2021). https://example.org/b.pdf",
    ])
    check("the guide numbers the entries",
          "[1] Green roofs" in entries and "[2] Urban heat" in entries, entries)

    cited = "# Findings\n\nCooling is real [1] and so is heat [2].\n\n# References\n\n1. Green roofs (2020). https://example.org/a.pdf\n2. Urban heat (2021). https://example.org/b.pdf\n"
    check("citations that resolve are not dangling",
          verification.dangling_citations(cited) == [], verification.dangling_citations(cited))
    check("a citation with no entry is dangling",
          verification.dangling_citations(cited.replace("[2]", "[9]")) == [9],
          verification.dangling_citations(cited.replace("[2]", "[9]")))
    check("a markdown link is not a citation",
          verification.dangling_citations(
              "See [the study](https://example.org/a) for details."
          ) == [],
          verification.dangling_citations("See [the study](https://example.org/a) for details."))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
