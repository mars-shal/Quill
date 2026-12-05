"""Reference quality checks: journal metrics, OA, retraction and impact.

Every network helper is monkeypatched, so this test never touches the network.
"""
import os
import sys
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import utilis.verification as verification

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(bool(cond))
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


CROSSREF = {
    "10.5555/high": {
        "message": {
            "DOI": "10.5555/high",
            "title": ["A highly cited work"],
            "container-title": ["Nature"],
            "issued": {"date-parts": [[2019]]},
        }
    },
    "10.5555/retracted": {
        "message": {
            "DOI": "10.5555/retracted",
            "title": ["A retracted work"],
            "container-title": ["Journal of Mistakes"],
            "issued": {"date-parts": [[2021]]},
        }
    },
}

WORKS = {
    "10.5555/high": {
        "id": "https://openalex.org/W1",
        "doi": "https://doi.org/10.5555/high",
        "title": "A highly cited work",
        "publication_year": 2019,
        "cited_by_count": 60,
        "is_retracted": False,
        "primary_location": {
            "source": {
                "id": "https://openalex.org/S1",
                "display_name": "Nature",
                "issn_l": "0028-0836",
            }
        },
        "open_access": {"is_oa": True},
        "authorships": [],
    },
    "10.5555/retracted": {
        "id": "https://openalex.org/W2",
        "doi": "https://doi.org/10.5555/retracted",
        "title": "A retracted work",
        "publication_year": 2021,
        "cited_by_count": 1,
        "is_retracted": True,
        "primary_location": {
            "source": {
                "id": "https://openalex.org/S2",
                "display_name": "Journal of Mistakes",
                "issn_l": "1111-2222",
            }
        },
        "open_access": {"is_oa": False},
        "authorships": [],
    },
}

SOURCES = {
    "S1": {
        "display_name": "Nature",
        "issn_l": "0028-0836",
        "summary_stats": {"2yr_mean_citedness": 3.5},
        "works_count": 1000,
        "cited_by_count": 50000,
    },
    "S2": {
        "display_name": "Journal of Mistakes",
        "issn_l": "1111-2222",
        "summary_stats": {"2yr_mean_citedness": 0.4},
        "works_count": 20,
        "cited_by_count": 30,
    },
}


def fake_json(url, **kwargs):
    path = urllib.parse.unquote(url)
    if "api.crossref.org/works/" in path:
        doi = path.split("works/", 1)[1].split("?")[0]
        return CROSSREF.get(doi)
    if "api.openalex.org/sources/" in path:
        source_id = path.split("/sources/", 1)[1].split("?")[0].rsplit("/", 1)[-1]
        return SOURCES.get(source_id)
    if "api.openalex.org/works/" in path:
        doi = path.split("/works/https://doi.org/", 1)[1].split("?")[0]
        return WORKS.get(doi)
    if "wikidata.org" in path:
        return None
    if "pub.orcid.org" in path:
        return None
    return None


def fake_get(url, **kwargs):
    raise AssertionError(f"unexpected network GET: {url}")


def install():
    verification._json = fake_json
    verification._get = fake_get


def main():
    install()

    # 1. openalex_lookup keeps its old keys and gains the quality fields.
    work = verification.openalex_lookup("10.5555/high")
    check("openalex_lookup keeps cited_by", work.get("cited_by") == 60, str(work))
    check("openalex_lookup has is_oa", work.get("is_oa") is True, str(work))
    check("openalex_lookup has issn_l", work.get("issn_l") == "0028-0836", str(work))
    check("openalex_lookup has source_id", work.get("source_id", "").endswith("S1"), str(work))
    check("openalex_lookup has host_venue", work.get("host_venue") == "Nature", str(work))

    # 2. journal_metrics parses the source summary stats.
    metrics = verification.journal_metrics("10.5555/high")
    check("journal_metrics returns a dict", isinstance(metrics, dict), str(metrics))
    check("journal_metrics journal", metrics["journal"] == "Nature", str(metrics))
    check("journal_metrics issn", metrics["issn_l"] == "0028-0836", str(metrics))
    check("journal_metrics 2yr", metrics["2yr_mean_citedness"] == 3.5, str(metrics))
    check("journal_metrics works", metrics["works_count"] == 1000, str(metrics))
    check("journal_metrics cited_by", metrics["cited_by_count"] == 50000, str(metrics))
    check("journal_metrics None on unknown DOI", verification.journal_metrics("10.9999/missing") is None)

    # 3. annotate_references verifies a DOI, marks it high impact and flags a retraction.
    report = verification.annotate_references(
        "See 10.5555/high and 10.5555/retracted for details."
    )
    by_input = {item["input"]: item for item in report["references"]}
    high = by_input["10.5555/high"]
    bad = by_input["10.5555/retracted"]
    check("high-impact DOI verified", high["status"] == "verified", str(high["status"]))
    check("high-impact flagged", high["high_impact"] is True, str(high["quality"]))
    check("quality carries 2yr metric", high["quality"]["2yr_mean_citedness"] == 3.5, str(high["quality"]))
    check("quality carries OA flag", high["quality"]["is_oa"] is True, str(high["quality"]))
    check("quality carries venue", high["quality"]["venue"] == "Nature", str(high["quality"]))
    check("retracted work flagged", bad["quality"]["is_retracted"] is True, str(bad["quality"]))
    check("retracted work not high impact", bad["high_impact"] is False, str(bad["quality"]))
    check("summary total", report["summary"]["total"] == 2, str(report["summary"]))
    check("summary verified", report["summary"]["verified"] == 2, str(report["summary"]))
    check("summary retracted", report["summary"]["retracted"] == 1, str(report["summary"]))
    check("summary high impact", report["summary"]["high_impact"] == 1, str(report["summary"]))
    check("summary not_found empty", report["summary"]["not_found"] == 0, str(report["summary"]))

    # 4. A DOI that resolves nowhere is not_found, never an exception.
    missing = verification.annotate_references("See 10.9999/missing for details.")
    check("missing DOI not_found", missing["references"][0]["status"] == "not_found", str(missing))
    check("missing DOI summary", missing["summary"]["not_found"] == 1, str(missing["summary"]))
    check("missing DOI quality None metrics", missing["references"][0]["journal_metrics"] is None)
    check("missing DOI not high impact", missing["references"][0]["high_impact"] is False)

    passed = sum(RESULTS)
    print(f"\n{'ALL PASS' if passed == len(RESULTS) else 'FAILURES'}: {passed}/{len(RESULTS)}")
    return 0 if passed == len(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
