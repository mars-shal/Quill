"""Compose a reference section from the sources a run actually used.

The writer cites author-year fragments from the corpus but rarely emits a
bibliography, which leaves citation verification with nothing to resolve. This
module builds a deterministic list from the source rows the research engine
already deduplicated. It prefers DOI-bearing and full-text sources, removes
mirror duplicates, and never touches a draft that already has a reference
section.

The output is deliberately plain Markdown: one numbered line per source, with
the DOI as a URL when one is known. ``utilis.verification`` recognizes both the
DOI lines and the undated URL lines, so the same list can be verified instead
of merely displayed.
"""

from __future__ import annotations

import re
from urllib.parse import urlsplit

LONG_FORM_TYPES = frozenset({"report", "thesis", "paper"})
DEFAULT_LIMIT = 25

_REFERENCE_HEADING = re.compile(
    r"^#{1,6}[ \t]*(?:\d+[.)]?[ \t]*)?"
    r"(references|bibliography|works cited)[ \t]*#*[ \t]*$",
    re.I | re.M,
)
_GENERIC_TITLES = {
    "untitled", "pdf", "document", "download", "home", "index", "article",
    "research", "publication", "full text", "view pdf",
}
_DOI_PREFIX = "https://doi.org/"


def has_reference_section(markdown: str) -> bool:
    """True when the draft already has a References/Bibliography heading."""
    return bool(_REFERENCE_HEADING.search(markdown or ""))


def _clean(value: object) -> str:
    return " ".join(str(value or "").split())


def _title_key(value: object) -> str:
    return re.sub(r"[^a-z0-9]+", " ", _clean(value).lower()).strip()


def _url_key(value: object) -> str:
    raw = _clean(value)
    if not raw:
        return ""
    try:
        parts = urlsplit(raw)
    except ValueError:
        return raw.lower()
    host = parts.netloc.lower()
    if host.startswith("www."):
        host = host[4:]
    return (host + parts.path.rstrip("/")).lower()


def _usable(source: dict) -> bool:
    if not isinstance(source, dict):
        return False
    title = _clean(source.get("title"))
    if len(title) < 4 or _title_key(title) in _GENERIC_TITLES:
        return False
    return bool(_clean(source.get("doi")) or _clean(source.get("url")))


def _doi(source: dict) -> str:
    value = _clean(source.get("doi")).lower()
    for prefix in ("https://doi.org/", "http://doi.org/", "doi:"):
        if value.startswith(prefix):
            value = value[len(prefix):]
    return value.strip()


def _entry(source: dict, number: int) -> str:
    title = _clean(source.get("title")).rstrip(".")
    year = _clean(source.get("year"))
    venue = _clean(source.get("venue")).rstrip(".")
    doi = _doi(source)
    url = _clean(source.get("url"))

    parts = [f"{number}. {title}."]
    parts.append(f"({year})." if year else "(n.d.).")
    if venue:
        parts.append(f"{venue}.")
    if doi:
        parts.append(_DOI_PREFIX + doi)
    elif url:
        parts.append(url)
    return " ".join(parts)


def _source_keys(source: dict) -> set[str]:
    """The identity keys a source is deduplicated by."""
    return {
        key
        for key in (
            f"doi:{_doi(source)}" if _doi(source) else "",
            f"title:{_title_key(source.get('title'))}",
            f"url:{_url_key(source.get('url'))}" if _url_key(source.get("url")) else "",
        )
        if key
    }


def select_sources(sources: list[dict], limit: int = DEFAULT_LIMIT) -> list[dict]:
    """Pick the sources a reference list should carry, best-evidenced first.

    Duplicates are collapsed by DOI, then normalized title, then mirror URL, so
    the same paper reached through a publisher page, a repository and a PDF does
    not appear three times.
    """
    ordered = sorted(
        (source for source in (sources or []) if _usable(source)),
        key=lambda source: (
            not bool(_doi(source)),
            not bool(source.get("is_pdf")),
        ),
    )
    try:
        cap = max(1, int(limit))
    except (TypeError, ValueError):
        cap = DEFAULT_LIMIT

    chosen: list[dict] = []
    seen: set[str] = set()
    for source in ordered:
        keys = _source_keys(source)
        if keys & seen:
            continue
        seen.update(keys)
        chosen.append(source)
        if len(chosen) >= cap:
            break
    return chosen


def build_references(sources: list[dict], limit: int = DEFAULT_LIMIT) -> list[str]:
    """Return numbered reference lines, best-evidenced sources first."""
    chosen = select_sources(sources, limit=limit)
    return [_entry(source, number) for number, source in enumerate(chosen, 1)]


def extend_references(
    entries: list[str], sources: list[dict], limit: int = DEFAULT_LIMIT
) -> list[str]:
    """Add sources the list does not carry yet, without renumbering.

    A gap round can add pages after the write. The body has already cited the
    numbers it was given, so a new source joins the end of the list rather
    than shifting the entries above it.
    """
    if not entries:
        return build_references(sources, limit=limit)
    taken: set[str] = set()
    for entry in entries:
        title = entry.partition(". ")[2]
        taken.add(f"title:{_title_key(title)}")
        for marker in (".pdf", "http"):
            if marker in title:
                url = title[title.find(marker):].split()[0].rstrip(".")
                taken.add(f"url:{_url_key(url)}")
                break
    out = list(entries)
    for source in select_sources(sources, limit=limit):
        keys = _source_keys(source)
        if keys & taken:
            continue
        taken.update(keys)
        out.append(_entry(source, len(out) + 1))
    return out


def citation_guide(entries: list[str]) -> str:
    """A numbered source list the writer can cite as ``[12]``.

    The writer had no idea what a citation should look like, so it invented
    fragments -- "(Toronto bylaw)", "(Chicago City Hall report)" -- which
    resolve to nothing and are sometimes left unclosed. Handing it the
    numbered list it must draw from gives every inline citation a referent
    that exists in the reference section.
    """
    lines = []
    for entry in entries:
        number, _, rest = entry.partition(". ")
        lines.append(f"[{number}] {rest}")
    return "\n".join(lines)


def append_references(
    markdown: str,
    sources: list[dict],
    document_type: str,
    limit: int = DEFAULT_LIMIT,
    entries: list[str] | None = None,
) -> tuple[str, dict]:
    """Append a References section when the genre expects one.

    Returns the possibly extended Markdown and a small report the caller can
    put in the payload and the write gate. A non-long-form type, an existing
    reference heading, or an empty source list leaves the text unchanged.
    """
    key = (document_type or "").strip().lower().replace("-", "_")
    report = {
        "document_type": key,
        "appended": 0,
        "source_count": len(sources or []),
        "reason": "",
    }
    if key not in LONG_FORM_TYPES:
        report["reason"] = "not_long_form"
        return markdown, report
    if has_reference_section(markdown):
        report["reason"] = "already_present"
        return markdown, report

    # The writer was handed this same list before the write, so the numbers it
    # cites in the body are the numbers that end up here.
    entries = list(entries) if entries is not None else build_references(
        sources, limit=limit
    )
    if not entries:
        report["reason"] = "no_usable_sources"
        return markdown, report

    body = (markdown or "").rstrip()
    body = f"{body}\n\n# References\n\n" if body else "# References\n\n"
    body += "\n".join(entries) + "\n"
    report["appended"] = len(entries)
    report["dois"] = sum(1 for line in entries if _DOI_PREFIX in line)
    return body, report
