"""Citation, plagiarism and OSINT checks for the evaluation harness.

All sources are open or public:
  * Crossref       -- DOI metadata
  * OpenAlex       -- works, authors, institutions, retraction flag, full text search
  * ORCID          -- author employment records
  * Wikidata       -- entity lookup
  * Wikipedia     -- an open-source web search engine

The checks are deliberately conservative. A DOI that resolves is "verified";
a citation string without a DOI is only "probable" when Crossref's top result
has a high title similarity. Plagiarism is reported as matched passages, not a
single percentage, because a single percentage hides which sentences matched.
"""

from __future__ import annotations

import difflib
import json
import re
import sys
import time
import urllib.parse
from dataclasses import dataclass, asdict, field
from typing import Any

import requests
from bs4 import BeautifulSoup

UA = "QuillEval/1.0 (open-source citation and plagiarism checks; mailto:eval@example.com)"
SESSION = requests.Session()
SESSION.headers.update({"User-Agent": UA, "Accept": "application/json"})

DOI_RE = re.compile(r"\b10\.\d{4,9}/[-._;()/:A-Z0-9]+\b", re.I)
URL_RE = re.compile(r"https?://[^\s<>)\]]+", re.I)


def _get(url: str, **kwargs) -> requests.Response | None:
    try:
        response = SESSION.get(url, timeout=kwargs.pop("timeout", 25), **kwargs)
        if response.status_code == 404:
            return None
        response.raise_for_status()
        return response
    except requests.RequestException:
        return None


def _json(url: str, **kwargs) -> Any:
    response = _get(url, **kwargs)
    if response is None:
        return None
    try:
        return response.json()
    except ValueError:
        return None


def extract_dois(text: str) -> list[str]:
    seen: list[str] = []
    for match in DOI_RE.findall(text):
        doi = match.rstrip(".,;:)")
        if doi.lower() not in {item.lower() for item in seen}:
            seen.append(doi)
    return seen


def extract_urls(text: str) -> list[str]:
    seen: list[str] = []
    for match in URL_RE.findall(text):
        url = match.rstrip(".,;:)")
        if "doi.org/" in url:
            continue
        if url not in seen:
            seen.append(url)
    return seen


def title_similarity(a: str, b: str) -> float:
    return difflib.SequenceMatcher(None, (a or "").lower(), (b or "").lower()).ratio()


_STOPWORDS = frozenset({
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in",
    "into", "is", "of", "on", "or", "the", "to", "with",
})
_LEADING_MARK = re.compile(r"^\s*(?:\[\d+\]|\d+\.)\s*")
_TRAILING_URL = re.compile(r"\s+https?://\S+\s*$", re.I)
_TRAILING_DOI = re.compile(r"\s+doi:\s*\S+\s*$", re.I)


def _content_tokens(text: str) -> set[str]:
    return {
        word
        for word in re.findall(r"[a-z0-9]+", (text or "").lower())
        if len(word) > 1 and word not in _STOPWORDS
    }


def reference_query(reference: str) -> str:
    """Strip list numbering and a trailing URL before a Crossref title search."""
    text = _LEADING_MARK.sub("", (reference or "").strip())
    text = _TRAILING_DOI.sub("", text)
    text = _TRAILING_URL.sub("", text)
    return text.strip() or (reference or "").strip()


def title_match_score(reference: str, title: str) -> float:
    """Score a candidate title against a full reference line.

    A generated list entry is ``Title. (Year). Venue. URL``, so a plain string
    ratio against the bare title stays around 0.4 even when the match is exact.
    Content-word coverage fixes that: every meaningful word of the candidate
    title appears in the line. Stopwords are ignored so a generic candidate
    cannot win on "the/of/and" alone.
    """
    base = title_similarity(reference, title)
    wanted = _content_tokens(title)
    if len(wanted) < 2:
        return base
    available = _content_tokens(reference)
    return max(base, len(wanted & available) / len(wanted))


def crossref_lookup(doi: str) -> dict | None:
    data = _json(f"https://api.crossref.org/works/{urllib.parse.quote(doi)}")
    if not data or "message" not in data:
        return None
    m = data["message"]
    authors = []
    for author in m.get("author") or []:
        name = " ".join(x for x in (author.get("given"), author.get("family")) if x)
        if name:
            authors.append(name)
    year = None
    for key in ("published-print", "published-online", "issued", "created"):
        parts = (m.get(key) or {}).get("date-parts") or []
        if parts and parts[0]:
            year = parts[0][0]
            break
    return {
        "source": "crossref",
        "doi": m.get("DOI", doi),
        "title": (m.get("title") or [""])[0],
        "authors": authors,
        "year": year,
        "venue": (m.get("container-title") or [""])[0],
        "publisher": m.get("publisher", ""),
        "url": m.get("URL", ""),
    }


def openalex_lookup(doi: str) -> dict | None:
    data = _json(
        "https://api.openalex.org/works/https://doi.org/"
        + urllib.parse.quote(doi)
        + "?mailto=eval@example.com"
    )
    if not data:
        return None
    authors = []
    institutions = []
    orcids = []
    countries = []
    for authorship in data.get("authorships") or []:
        author = authorship.get("author") or {}
        if author.get("display_name"):
            authors.append(author["display_name"])
        if author.get("orcid"):
            orcids.append(author["orcid"].rsplit("/", 1)[-1])
        for inst in authorship.get("institutions") or []:
            if inst.get("display_name"):
                institutions.append(inst["display_name"])
            if inst.get("country_code"):
                countries.append(inst["country_code"])
    primary_location = data.get("primary_location") or {}
    source = primary_location.get("source") or {}
    return {
        "source": "openalex",
        "id": data.get("id", ""),
        "doi": (data.get("doi") or "").replace("https://doi.org/", ""),
        "title": data.get("title", ""),
        "authors": authors,
        "year": data.get("publication_year"),
        "venue": source.get("display_name", ""),
        "cited_by": data.get("cited_by_count", 0),
        "is_retracted": bool(data.get("is_retracted")),
        "type": data.get("type", ""),
        "institutions": list(dict.fromkeys(institutions)),
        "countries": list(dict.fromkeys(countries)),
        "orcids": list(dict.fromkeys(orcids)),
        "source_id": source.get("id") or "",
        "issn_l": source.get("issn_l") or "",
        "is_oa": bool((data.get("open_access") or {}).get("is_oa")),
        "host_venue": source.get("display_name", ""),
    }


def journal_metrics(doi: str, openalex: dict | None = None) -> dict | None:
    """Return journal-level quality metrics for a DOI's host source.

    ``openalex`` may be passed in when the work lookup has already been done,
    so annotating a document does not repeat the same request. Returns None on
    any missing field or lookup failure instead of raising.
    """
    work = openalex if openalex is not None else openalex_lookup(doi)
    if not work:
        return None
    source_id = (work.get("source_id") or "").rsplit("/", 1)[-1]
    if not source_id:
        return None
    data = _json(
        f"https://api.openalex.org/sources/{urllib.parse.quote(source_id)}"
        "?mailto=eval@example.com"
    )
    if not data:
        return None
    stats = data.get("summary_stats") or {}
    return {
        "journal": data.get("display_name") or work.get("venue") or "",
        "issn_l": data.get("issn_l") or work.get("issn_l") or "",
        "2yr_mean_citedness": stats.get("2yr_mean_citedness"),
        "works_count": data.get("works_count", stats.get("works_count")),
        "cited_by_count": data.get("cited_by_count", stats.get("cited_by_count")),
    }


def search_crossref(query: str, rows: int = 3) -> list[dict]:
    data = _json(
        "https://api.crossref.org/works",
        params={"query.bibliographic": query, "rows": rows, "mailto": "eval@example.com"},
    )
    items = ((data or {}).get("message") or {}).get("items") or []
    out = []
    for m in items:
        out.append({
            "doi": m.get("DOI", ""),
            "title": (m.get("title") or [""])[0],
            "year": (((m.get("issued") or {}).get("date-parts") or [[None]])[0][0]),
            "venue": (m.get("container-title") or [""])[0],
        })
    return out


def orcid_employment(orcid: str) -> list[str]:
    data = _json(
        f"https://pub.orcid.org/v3.0/{urllib.parse.quote(orcid)}/employments",
        headers={"Accept": "application/json"},
    )
    orgs = []
    for group in (data or {}).get("affiliation-group") or []:
        for summary in group.get("summaries") or []:
            employment = summary.get("employment-summary") or {}
            org = (employment.get("organization") or {}).get("name")
            if org:
                orgs.append(org)
    return list(dict.fromkeys(orgs))


def wikidata_lookup(title: str) -> dict | None:
    data = _json(
        "https://www.wikidata.org/w/api.php",
        params={
            "action": "wbsearchentities",
            "search": title,
            "language": "en",
            "format": "json",
            "limit": 1,
        },
    )
    hits = (data or {}).get("search") or []
    if not hits:
        return None
    hit = hits[0]
    return {"qid": hit.get("id"), "label": hit.get("label"), "description": hit.get("description")}


def verify_citation(doi: str | None = None, reference: str = "") -> dict:
    doi = (doi or "").strip()
    if doi:
        crossref = crossref_lookup(doi)
        openalex = openalex_lookup(doi)
        if not crossref and not openalex:
            return {
                "input": doi,
                "status": "not_found",
                "reason": "DOI did not resolve at Crossref or OpenAlex",
            }
        base = openalex or crossref or {}
        osint = {
            "institutions": (openalex or {}).get("institutions", []),
            "countries": (openalex or {}).get("countries", []),
            "cited_by": (openalex or {}).get("cited_by", None),
            "is_retracted": (openalex or {}).get("is_retracted", None),
            "wikidata": wikidata_lookup(base.get("title", "")) if base.get("title") else None,
            "orcid_employment": [],
        }
        for orcid in (openalex or {}).get("orcids", [])[:2]:
            osint["orcid_employment"].append({
                "orcid": orcid,
                "employment": orcid_employment(orcid),
            })
        return {
            "input": doi,
            "status": "verified",
            "crossref": crossref,
            "openalex": openalex,
            "osint": osint,
        }

    candidates = search_crossref(reference_query(reference))
    if not candidates:
        return {"input": reference, "status": "not_found", "reason": "no Crossref match"}
    best = max(
        candidates,
        key=lambda item: title_match_score(reference, item.get("title", "")),
    )
    similarity = title_match_score(reference, best.get("title", ""))
    return {
        "input": reference,
        "status": "probable" if similarity >= 0.75 else "unverified",
        "similarity": round(similarity, 3),
        "best_match": best,
        "candidates": candidates,
    }


def _sentences(text: str) -> list[str]:
    parts = re.split(r"(?<=[.!?])\s+", text)
    return [re.sub(r"\s+", " ", p).strip() for p in parts if len(p.split()) >= 12]


def _ngram_overlap(a: str, b: str, n: int = 4) -> float:
    aw = re.findall(r"[a-z0-9']+", (a or "").lower())
    bw = re.findall(r"[a-z0-9']+", (b or "").lower())
    if len(aw) < n or len(bw) < n:
        return 0.0
    aset = {" ".join(aw[i : i + n]) for i in range(len(aw) - n + 1)}
    bset = {" ".join(bw[i : i + n]) for i in range(len(bw) - n + 1)}
    return len(aset & bset) / max(1, len(aset))


def _openalex_phrase(phrase: str, limit: int = 3) -> list[dict]:
    query = urllib.parse.quote(f'"{phrase}"')
    data = _json(
        f"https://api.openalex.org/works?filter=fulltext.search:{query}&per-page={limit}&mailto=eval@example.com"
    )
    if not (data or {}).get("results"):
        # Exact fulltext search is strict. Fall back to the ordinary search,
        # then compare abstracts, so a paraphrased match is still visible.
        data = _json(
            "https://api.openalex.org/works",
            params={"search": phrase, "per-page": limit, "mailto": "eval@example.com"},
        )
    out = []
    for work in (data or {}).get("results") or []:
        abstract = ""
        inverted = work.get("abstract_inverted_index")
        if isinstance(inverted, dict):
            words = []
            for word, positions in inverted.items():
                for pos in positions or []:
                    words.append((pos, word))
            abstract = " ".join(word for _, word in sorted(words))
        out.append({
            "title": work.get("title", ""),
            "doi": (work.get("doi") or "").replace("https://doi.org/", ""),
            "url": work.get("id", ""),
            "abstract": abstract,
        })
    return out


def _page_text(url: str) -> str:
    response = _get(url, headers={"Accept": "text/html"}, timeout=12)
    if response is None:
        return ""
    soup = BeautifulSoup(response.text, "html.parser")
    for node in soup(["script", "style", "noscript"]):
        node.decompose()
    return " ".join(soup.get_text(" ", strip=True).split())


def _wikipedia(phrase: str, limit: int = 3) -> list[dict]:
    """Search Wikipedia's open API for the exact phrase.

    Wikipedia is currently bot-gated and returns a challenge page to scripted
    clients. Wikipedia is stable, open, and useful as a web-copy check even
    though it is not a scholarly index.
    """
    data = _json(
        "https://en.wikipedia.org/w/api.php",
        params={
            "action": "query",
            "list": "search",
            "srsearch": f'"{phrase}"',
            "srlimit": limit,
            "format": "json",
            "utf8": 1,
        },
    )
    out = []
    for hit in ((data or {}).get("query") or {}).get("search") or []:
        title = hit.get("title", "")
        snippet = BeautifulSoup(hit.get("snippet", ""), "html.parser").get_text(" ", strip=True)
        out.append({
            "title": title,
            "url": "https://en.wikipedia.org/wiki/" + urllib.parse.quote(title.replace(" ", "_")),
            "snippet": snippet[:300],
            "phrase_found": phrase.lower() in snippet.lower(),
        })
    return out


def plagiarism_scan(text: str, max_sentences: int = 5) -> dict:
    candidates = []
    for sentence in _sentences(text):
        if len(sentence) < 90 or sentence.startswith("#"):
            continue
        candidates.append(sentence)
    # Prefer long, distinctive sentences, spread across the document.
    step = max(1, len(candidates) // max_sentences)
    selected = candidates[::step][:max_sentences] if candidates else []

    matches = []
    for sentence in selected:
        words = sentence.split()
        phrase = " ".join(words[:14])
        scholarly = _openalex_phrase(phrase)
        web = _wikipedia(phrase)
        best_similarity = 0.0
        best_title = ""
        for work in scholarly:
            score = max(
                _ngram_overlap(sentence, work.get("title", "")),
                _ngram_overlap(sentence, work.get("abstract", "")[:1200]),
            )
            if score > best_similarity:
                best_similarity = score
                best_title = work.get("title", "")
        matches.append({
            "sentence": sentence,
            "query": phrase,
            "scholarly": scholarly,
            "web": web,
            "best_similarity": round(best_similarity, 3),
            "best_title": best_title,
            "web_phrase_found": any(hit.get("phrase_found") for hit in web),
            "flagged": best_similarity >= 0.35 or any(hit.get("phrase_found") for hit in web),
        })
    flagged = [m for m in matches if m["flagged"]]
    return {
        "checked_sentences": len(matches),
        "flagged_sentences": len(flagged),
        "matches": matches,
    }


def analyse_document(text: str) -> dict:
    dois = extract_dois(text)
    urls = extract_urls(text)
    citations = [verify_citation(doi=doi) for doi in dois]
    # A short "References" line without a DOI can still be checked against
    # Crossref. `_reference_lines` is the shared detector, so the dialog sees
    # the same entries the run's citation check did.
    reference_lines = _reference_lines(text, dois)
    probable = [verify_citation(reference=line) for line in reference_lines[:6]]
    url_checks = []
    for url in urls[:8]:
        response = _get(url, headers={"Accept": "text/html"})
        title = ""
        if response is not None:
            soup = BeautifulSoup(response.text, "html.parser")
            title = (soup.title.string or "").strip() if soup.title else ""
        url_checks.append({
            "url": url,
            "status": "reachable" if response is not None else "unreachable",
            "title": title[:160],
        })
    return {
        "dois": dois,
        "urls": urls,
        "url_checks": url_checks,
        "citations": citations,
        "reference_lines": probable,
        "verified_dois": sum(1 for item in citations if item["status"] == "verified"),
        "dangling_citations": dangling_citations(text),
        "plagiarism": plagiarism_scan(text),
    }


def _reference_lines(text: str, dois: list[str]) -> list[str]:
    lines = []
    for line in text.splitlines():
        stripped = line.strip(" -*\t")
        words = stripped.split()
        if len(words) > 60:
            continue
        lower = stripped.lower()
        # DOI entries are resolved directly by extract_dois; treating the same
        # line as a bibliographic query would verify it twice.
        if any(doi.lower() in lower for doi in dois):
            continue
        marked = bool(re.match(r"^(?:\[\d+\]|\d+\.)\s", stripped))
        has_year = bool(re.search(r"\b(19|20)\d{2}\b", stripped))
        # A generated reference list can be undated ("n.d.") when the source
        # row carried no year. A numbered line with a URL is still a reference,
        # even when its title is short enough to fail the prose heuristic.
        if marked and ("http" in lower or "doi" in lower) and (has_year or "(n.d.)" in lower):
            lines.append(stripped[:300])
            continue
        if len(words) < 8:
            continue
        starts_like_reference = bool(
            re.match(r"^(?:\[\d+\]|\d+\.)\s", stripped)
            or re.match(r"^[A-Z][^.]{2,80}\(?(?:19|20)\d{2}\)?", stripped)
        )
        if ("doi" in lower or "http" in lower or starts_like_reference) and has_year:
            lines.append(stripped[:300])
    return lines


def _quality(openalex: dict | None, crossref: dict | None, metrics: dict | None) -> dict:
    openalex = openalex or {}
    crossref = crossref or {}
    metrics = metrics or {}
    return {
        "venue": openalex.get("venue") or crossref.get("venue") or "",
        "year": openalex.get("year") or crossref.get("year"),
        "cited_by": openalex.get("cited_by"),
        "2yr_mean_citedness": metrics.get("2yr_mean_citedness"),
        "is_oa": openalex.get("is_oa"),
        "is_retracted": openalex.get("is_retracted"),
    }


def _is_high_impact(quality: dict) -> bool:
    return bool(
        (quality.get("2yr_mean_citedness") or 0) >= 2.0
        or (quality.get("cited_by") or 0) >= 50
    )


_NUMBERED_ENTRY = re.compile(r"^\s*(\d+)[.)]\s+\S")
_BRACKET_CITATION = re.compile(r"\[(\d{1,3})\]")


def reference_numbers(text: str) -> set[int]:
    """The numbers a reference list actually carries."""
    numbers: set[int] = set()
    for line in (text or "").splitlines():
        match = _NUMBERED_ENTRY.match(line)
        if match:
            numbers.add(int(match.group(1)))
    return numbers


def dangling_citations(text: str) -> list[int]:
    """Inline ``[n]`` citations with no matching reference entry.

    A numbered body that points at a number the list does not carry is a
    citation the reader cannot follow. Markdown links (``[text](url)``) are
    not citations and are skipped.
    """
    entries = reference_numbers(text)
    if not entries:
        return []
    missing: list[int] = []
    for match in _BRACKET_CITATION.finditer(text or ""):
        number = int(match.group(1))
        if number in entries or number in missing:
            continue
        # A markdown link follows the bracket; that is not a citation.
        tail = (text or "")[match.end():match.end() + 1]
        if tail == "(":
            continue
        missing.append(number)
    return missing


def annotate_references(text: str) -> dict:
    """Verify citations in ``text`` and attach journal-quality metadata.

    Each annotated entry carries a ``quality`` block and a ``high_impact``
    flag. A work is high impact when its journal's 2-year mean citedness is at
    least 2.0 or the work itself has at least 50 citations. Journal metrics are
    computed from the OpenAlex work already fetched during verification, so no
    lookup is repeated.
    """
    dois = extract_dois(text)
    references: list[dict] = []

    for doi in dois:
        result = verify_citation(doi=doi)
        openalex = result.get("openalex") or {}
        crossref = result.get("crossref") or {}
        metrics = journal_metrics(doi, openalex=openalex) if openalex else None
        quality = _quality(openalex, crossref, metrics)
        references.append({
            "input": doi,
            "kind": "doi",
            "status": result.get("status"),
            "doi": openalex.get("doi") or crossref.get("doi") or doi,
            "title": openalex.get("title") or crossref.get("title") or "",
            "quality": quality,
            "high_impact": _is_high_impact(quality),
            "journal_metrics": metrics,
            "verification": result,
        })

    for line in _reference_lines(text, dois):
        result = verify_citation(reference=line)
        best = result.get("best_match") or {}
        matched_doi = best.get("doi") or ""
        openalex = {}
        metrics = None
        if result.get("status") == "probable" and matched_doi:
            # Only probable matches have a reliable DOI; resolve its quality
            # once and reuse the work for the journal lookup.
            openalex = openalex_lookup(matched_doi) or {}
            if openalex:
                metrics = journal_metrics(matched_doi, openalex=openalex)
        quality = _quality(openalex, best, metrics)
        references.append({
            "input": line,
            "kind": "reference",
            "status": result.get("status"),
            "doi": openalex.get("doi") or matched_doi,
            "title": openalex.get("title") or best.get("title") or "",
            "quality": quality,
            "high_impact": _is_high_impact(quality),
            "journal_metrics": metrics,
            "verification": result,
        })

    summary = {
        "total": len(references),
        "verified": sum(1 for item in references if item["status"] == "verified"),
        # A reference without a DOI can still resolve: Crossref matches it by
        # title. Counting those separately keeps "verified" meaning "DOI
        # resolved" while leaving a real number for URL-only bibliographies.
        "probable": sum(1 for item in references if item["status"] == "probable"),
        "not_found": sum(1 for item in references if item["status"] == "not_found"),
        "retracted": sum(1 for item in references if item["quality"].get("is_retracted")),
        "high_impact": sum(1 for item in references if item["high_impact"]),
        # Inline citations that point at a number the list does not carry.
        "dangling_citations": dangling_citations(text),
    }
    return {"dois": dois, "references": references, "summary": summary}


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit("usage: verify.py <file> [out.json]")
    path = sys.argv[1]
    text = open(path, encoding="utf-8").read()
    result = analyse_document(text)
    print(json.dumps(result, indent=2, ensure_ascii=False))
    if len(sys.argv) > 2:
        with open(sys.argv[2], "w", encoding="utf-8") as handle:
            json.dump(result, handle, indent=2, ensure_ascii=False)


if __name__ == "__main__":
    main()
