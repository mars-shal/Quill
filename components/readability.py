"""Flesch readability helpers for prose repair.

The C6 experiment showed that a single dense paragraph can dominate a
document's SlopTotal score: five paragraphs with Flesch scores between -29 and
2.5 produced a Readability Uniformity score of 1.0, and simplifying them raised
the human score by 16.6 points. These helpers identify those paragraphs without
calling a model, so the repair pass only rewrites what is actually dense.
"""

from __future__ import annotations

import re

_WORD = re.compile(r"[A-Za-z][A-Za-z'’-]*")
_SENTENCE = re.compile(r"(?<=[.!?])\s+")
_VOWELS = re.compile(r"[aeiouy]+")


def syllables(word: str) -> int:
    """A small English syllable estimate; stable enough for relative ranking."""
    value = re.sub(r"[^a-z]", "", word.lower())
    if not value:
        return 0
    groups = len(_VOWELS.findall(value))
    if value.endswith("e") and groups > 1:
        groups -= 1
    return max(1, groups)


def flesch_reading_ease(text: str) -> float:
    """Flesch Reading Ease, 0-100 (higher is easier). Returns 0 for empty text."""
    sentences = [s for s in _SENTENCE.split((text or "").strip()) if s.strip()]
    words = _WORD.findall(text or "")
    if not sentences or not words:
        return 0.0
    return (
        206.835
        - 1.015 * (len(words) / len(sentences))
        - 84.6 * (sum(syllables(w) for w in words) / len(words))
    )


def prose_paragraphs(markdown: str) -> list[tuple[int, str]]:
    """Editable prose blocks with their ordinal, excluding headings and lists."""
    out: list[tuple[int, str]] = []
    for block in re.split(r"\n\s*\n", markdown or ""):
        text = block.strip()
        if not text or re.match(r"^#{1,6}\s", text):
            continue
        if text.startswith((">", "- ", "* ", "|", "```", "1. ", "2. ", "3. ")):
            continue
        if len(_WORD.findall(text)) < 12:
            continue
        out.append((len(out), text))
    return out


def outliers(
    markdown: str, *, low: float = 8.0, high: float = 45.0, min_words: int = 20
) -> list[dict]:
    """Paragraphs whose readability is far from the readable 10-35 band."""
    rows: list[dict] = []
    for index, text in prose_paragraphs(markdown):
        words = len(_WORD.findall(text))
        if words < min_words:
            continue
        score = flesch_reading_ease(text)
        if score < low or score > high:
            rows.append(
                {
                    "index": index,
                    "words": words,
                    "flesch": round(score, 1),
                    "reason": "dense" if score < low else "flat",
                    "text": text,
                }
            )
    return rows
