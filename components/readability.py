"""Flesch readability helpers for prose repair.

The C6 experiment showed that a single dense paragraph can dominate a
document's SlopTotal score: five paragraphs with Flesch scores between -29 and
2.5 produced a Readability Uniformity score of 1.0, and simplifying them raised
the human score by 16.6 points. These helpers identify those paragraphs without
calling a model, so the repair pass only rewrites what is actually dense.
"""

from __future__ import annotations

import re

from loguru import logger

_WORD = re.compile(r"[A-Za-z][A-Za-z'’-]*")
_SENTENCE = re.compile(r"(?<=[.!?])\s+")
_SENTENCE_END = re.compile(r"[.!?](?:\s|$)")
_NUMBER = re.compile(r"\d+(?:[.,]\d+)*%?")
_VOWELS = re.compile(r"[aeiouy]+")
_BLOCK_SEP = re.compile(r"(\n\s*\n)")
_MARK = re.compile(r"\[\[(\d+)\]\]\s*(.*?)(?=\n\s*\[\[\d+\]\]|\Z)", re.S)

REPAIR_PROMPT = """You are a line editor repairing paragraphs that are too hard to read.

Rewrite each numbered paragraph so a general reader can follow it on one pass.
Keep every fact, number, citation and claim. Add nothing. Do not summarise and
do not merge paragraphs.

Rules for every paragraph:
- Aim for a Flesch reading ease between 10 and 35; keep most sentences to 8-18
  words.
- Use plain verbs and concrete subjects. Unpack nominalisations: "the
  quantification of" becomes "measure".
- Split long sentences, but keep all of their content and keep every sentence.
- Keep citations, units and figures exactly as written.
- No stock transitions: Furthermore, Moreover, Additionally, Therefore, Thus.
- Do not drop or merge sentences; the rewrite must stay close to the original
  length.

Return only the rewritten paragraphs, each prefixed with the same marker and
nothing else:

[[1]] rewritten paragraph
[[2]] rewritten paragraph
"""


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


def _is_prose(text: str) -> bool:
    """A stripped block that is editable prose rather than a heading or list."""
    if not text or re.match(r"^#{1,6}\s", text):
        return False
    if text.startswith((">", "- ", "* ", "|", "```", "1. ", "2. ", "3. ")):
        return False
    return len(_WORD.findall(text)) >= 12


def prose_paragraphs(markdown: str) -> list[tuple[int, str]]:
    """Editable prose blocks with their ordinal, excluding headings and lists."""
    out: list[tuple[int, str]] = []
    for block in re.split(r"\n\s*\n", markdown or ""):
        text = block.strip()
        if _is_prose(text):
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


def _band_distance(score: float, low: float, high: float) -> float:
    if score < low:
        return low - score
    if score > high:
        return score - high
    return 0.0


def _sentences(text: str) -> int:
    return len(_SENTENCE_END.findall(text))


def _keep_rewrite(original: str, cleaned: str, *, low: float, high: float) -> bool:
    """Whether a model rewrite may replace the paragraph it came from.

    A rewrite is only an edit if it is still the same paragraph: close in
    length, still multi-sentence, with every figure intact, and closer to the
    readable band than the original. Anything else is a summary or a drift.
    """
    if len(cleaned) < 40:
        return False
    if len(cleaned.split()) < 0.8 * len(original.split()):
        return False
    if _sentences(original) >= 3 and _sentences(cleaned) <= 1:
        return False
    if not set(_NUMBER.findall(original)) <= set(_NUMBER.findall(cleaned)):
        return False
    return _band_distance(flesch_reading_ease(cleaned), low, high) < _band_distance(
        flesch_reading_ease(original), low, high
    )


def _replace_paragraphs(markdown: str, replacements: dict[int, str]) -> str:
    """Swap prose blocks by ordinal, leaving headings and separators alone."""
    pieces = _BLOCK_SEP.split(markdown or "")
    out: list[str] = []
    ordinal = 0
    for piece in pieces:
        if _BLOCK_SEP.fullmatch(piece):
            out.append(piece)
            continue
        text = piece.strip()
        if text and _is_prose(text):
            if ordinal in replacements:
                piece = replacements[ordinal]
            ordinal += 1
        out.append(piece)
    return "".join(out)


def _repair_batch(
    batch: list[dict], agent, *, low: float, high: float, temperature: float
) -> dict[int, str]:
    numbered = "\n\n".join(
        f"[[{position + 1}]] {row['text']}" for position, row in enumerate(batch)
    )
    try:
        reply = agent.Quill(
            f"{REPAIR_PROMPT}\n{numbered}", temperature=temperature
        ) or ""
    except Exception as exc:  # a failed batch must not fail the run
        logger.warning("readability: batch failed: {}: {}", type(exc).__name__, exc)
        return {}

    parsed: dict[int, str] = {}
    for number, body in _MARK.findall(reply):
        position = int(number) - 1
        if not 0 <= position < len(batch):
            continue
        cleaned = " ".join(body.split()).strip()
        original = batch[position]["text"]
        if _keep_rewrite(original, cleaned, low=low, high=high):
            parsed[batch[position]["index"]] = cleaned
        else:
            logger.info(
                "readability: rejected rewrite ({} -> {} words)",
                len(original.split()),
                len(cleaned.split()),
            )
    return parsed


def repair_paragraphs(
    markdown: str,
    agent,
    *,
    low: float = 8.0,
    high: float = 45.0,
    min_words: int = 20,
    max_paragraphs: int = 8,
    temperature: float = 0.4,
) -> tuple[str, dict]:
    """Rewrite the least readable prose blocks and report what changed.

    Only paragraphs flagged by :func:`outliers` are sent to the model, in
    batches of four with ``[[i]]`` markers. Every rewrite is validated against
    its original: it must stay within 80% of the original word count, keep its
    sentences and figures, and move closer to the readable band. Rejected
    rewrites leave the original paragraph untouched.
    """
    report = {"flagged": 0, "rewritten": 0, "skipped": 0}
    flagged = outliers(markdown, low=low, high=high, min_words=min_words)[
        :max_paragraphs
    ]
    report["flagged"] = len(flagged)
    if not flagged or agent is None:
        report["skipped"] = len(flagged)
        return markdown, report

    replacements: dict[int, str] = {}
    for start in range(0, len(flagged), 4):
        replacements.update(
            _repair_batch(
                flagged[start : start + 4],
                agent,
                low=low,
                high=high,
                temperature=temperature,
            )
        )

    if replacements:
        markdown = _replace_paragraphs(markdown, replacements)
    report["rewritten"] = len(replacements)
    report["skipped"] = len(flagged) - len(replacements)
    logger.info(
        "readability: {} flagged, {} rewritten, {} skipped",
        report["flagged"],
        report["rewritten"],
        report["skipped"],
    )
    return markdown, report
