"""Stable source and passage identities for research verification.

The writer and the grounding layer currently see one flattened corpus string,
so a claim cannot say which page supported it and one page can "confirm" a
claim as easily as ten. This module builds the missing join keys:

    Source  ->  Passage  ->  Claim

A source key prefers a DOI, then a canonical URL. A passage key is the source
key plus its ordinal, so it survives re-chunking as long as the source and the
paragraph order do not change.
"""

from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass, field

_WS = re.compile(r"[ \t]+")
_PARAGRAPH = re.compile(r"\n\s*\n")
_SENTENCE = re.compile(r"(?<=[.!?])\s+")


def _clean(text: str) -> str:
    text = (text or "").replace("\r\n", "\n").replace("\r", "\n")
    text = _WS.sub(" ", text)
    text = re.sub(r"\n{3,}", "\n\n", text)
    return text.strip()


def _key(value: str) -> str:
    return hashlib.sha1(value.strip().lower().encode("utf-8", "ignore")).hexdigest()[:16]


def source_id(url: str = "", doi: str = "") -> str:
    """Stable source key: DOI first, canonical URL second."""
    doi = (doi or "").strip().lower()
    if doi:
        return "src_" + _key("doi:" + doi)
    url = (url or "").strip()
    if url:
        return "src_" + _key("url:" + url)
    raise ValueError("source_id needs a DOI or URL")


@dataclass
class Source:
    id: str
    url: str = ""
    doi: str = ""
    title: str = ""
    kind: str = "web"          # web | pdf | abstract
    is_pdf: bool = False
    ocr: bool = False
    venue: str = ""
    year: int | None = None
    text: str = ""
    meta: dict = field(default_factory=dict)

    @classmethod
    def build(cls, *, url: str = "", doi: str = "", title: str = "",
              kind: str = "web", is_pdf: bool = False, ocr: bool = False,
              venue: str = "", year: int | None = None, text: str = "",
              **meta) -> "Source":
        return cls(
            id=source_id(url=url, doi=doi), url=url, doi=doi, title=title,
            kind=kind, is_pdf=is_pdf, ocr=ocr, venue=venue, year=year,
            text=_clean(text), meta=meta,
        )

    def to_dict(self, include_text: bool = False) -> dict:
        data = {
            "id": self.id, "url": self.url, "doi": self.doi,
            "title": self.title, "kind": self.kind, "is_pdf": self.is_pdf,
            "ocr": self.ocr, "venue": self.venue, "year": self.year,
            **self.meta,
        }
        if include_text:
            data["text"] = self.text
        return data


@dataclass
class Passage:
    id: str
    source_id: str
    ordinal: int
    text: str
    start: int
    end: int

    @property
    def chars(self) -> int:
        return len(self.text)

    def to_dict(self) -> dict:
        return {
            "id": self.id, "source_id": self.source_id, "ordinal": self.ordinal,
            "text": self.text, "chars": self.chars, "start": self.start,
            "end": self.end,
        }


def _split_units(text: str, max_chars: int) -> list[str]:
    """Paragraphs first, then sentences, then a hard split for long runs."""
    units: list[str] = []
    for para in _PARAGRAPH.split(text):
        para = _clean(para)
        if not para:
            continue
        if len(para) <= max_chars:
            units.append(para)
            continue
        sentences = [s.strip() for s in _SENTENCE.split(para) if s.strip()]
        current = ""
        for sentence in sentences:
            if len(sentence) > max_chars:
                if current:
                    units.append(current)
                    current = ""
                for i in range(0, len(sentence), max_chars):
                    units.append(sentence[i : i + max_chars])
                continue
            if current and len(current) + 1 + len(sentence) > max_chars:
                units.append(current)
                current = sentence
            else:
                current = f"{current} {sentence}".strip()
        if current:
            units.append(current)
    return units


def chunk_text(text: str, max_chars: int = 1200) -> list[str]:
    """Split prose into readable passage units without losing characters."""
    clean = _clean(text)
    if not clean:
        return []
    if len(clean) <= max_chars:
        return [clean]
    units = _split_units(clean, max_chars)
    chunks: list[str] = []
    current = ""
    for unit in units:
        if current and len(current) + 2 + len(unit) > max_chars:
            chunks.append(current)
            current = unit
        else:
            current = f"{current}\n\n{unit}".strip()
    if current:
        chunks.append(current)
    return chunks


def build_passages(source: Source, *, max_chars: int = 1200) -> list[Passage]:
    """Build passage records with stable IDs and character offsets."""
    text = _clean(source.text)
    out: list[Passage] = []
    cursor = 0
    for ordinal, chunk in enumerate(chunk_text(text, max_chars=max_chars)):
        start = text.find(chunk, cursor)
        if start < 0:
            start = cursor
        end = start + len(chunk)
        out.append(Passage(
            id=f"{source.id}:p{ordinal:03d}",
            source_id=source.id,
            ordinal=ordinal,
            text=chunk,
            start=start,
            end=end,
        ))
        cursor = end
    return out


def build_corpus(sources: list[Source], *, max_chars: int = 1200) -> tuple[list[dict], list[dict]]:
    """Return `(source_rows, passage_rows)` for a research payload."""
    source_rows, passage_rows = [], []
    for source in sources:
        source_rows.append(source.to_dict())
        passage_rows.extend(p.to_dict() for p in build_passages(source, max_chars=max_chars))
    return source_rows, passage_rows
