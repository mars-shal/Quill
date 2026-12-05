"""Deterministic claim-to-passage audit.

This is the first half of verification: split the draft into claims, retrieve
the passages that could support each one, and report whether zero, one or
several distinct sources agree. The LLM judge for contradiction is a pluggable
callback; the default is conservative and never invents a contradiction.

The output is evidence, not an edit. Nothing here rewrites the draft.
"""

from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass, field
from typing import Callable

from utilis.embeddings import Embedder

try:  # Optional: repairs the loose JSON that small models actually emit.
    import json_repair as _json_repair
except Exception:  # pragma: no cover - dependency is optional
    _json_repair = None

_HEADING = re.compile(r"^#{1,6}\s+(.*?)\s*$")
_SENTENCE = re.compile(r"(?<=[.!?])\s+")
_WORD = re.compile(r"[A-Za-z0-9][A-Za-z0-9'’.-]*")
_NUMBER = re.compile(r"\b\d+(?:[.,]\d+)?\b")
_CITATION = re.compile(
    r"\([A-Z][^()]{1,80}?(?:19|20)\d{2}[a-z]?\)|\[\d{1,3}\]|\([^()]*\bdoi\b[^()]*\)",
    re.IGNORECASE,
)
_META = re.compile(
    r"\b(this (report|section|chapter|paper)|in this section|we will|this document)\b",
    re.IGNORECASE,
)


def _key(value: str) -> str:
    return hashlib.sha1(value.encode("utf-8", "ignore")).hexdigest()[:12]


def _numbers(text: str) -> list[str]:
    return [n.replace(",", "") for n in _NUMBER.findall(text or "")]


def _overlap(a: str, b: str) -> float:
    aw = {w.lower() for w in _WORD.findall(a or "") if len(w) > 3}
    bw = {w.lower() for w in _WORD.findall(b or "") if len(w) > 3}
    if not aw or not bw:
        return 0.0
    return len(aw & bw) / len(aw)


def extract_claims(markdown: str, *, min_words: int = 8, max_claims: int = 200) -> list[dict]:
    """Split prose into section-attributed sentences that assert something."""
    claims: list[dict] = []
    section = "(preamble)"
    for block in re.split(r"\n\s*\n", markdown or ""):
        text = block.strip()
        if not text:
            continue
        heading = _HEADING.match(text)
        if heading:
            section = heading.group(1).strip() or section
            continue
        if text.startswith((">", "- ", "* ", "|", "```", "1. ", "2. ", "3. ")):
            continue
        for sentence in _SENTENCE.split(text):
            sentence = " ".join(sentence.split()).strip()
            if len(_WORD.findall(sentence)) < min_words:
                continue
            if sentence.endswith("?") or _META.search(sentence):
                continue
            claims.append({
                "id": "claim_" + _key(f"{section}|{sentence}"),
                "section": section,
                "text": sentence,
                "numbers": _numbers(sentence),
                "citations": _CITATION.findall(sentence),
            })
            if len(claims) >= max_claims:
                return claims
    return claims


@dataclass
class ClaimResult:
    claim: dict
    verdict: str
    support: list[dict] = field(default_factory=list)
    source_count: int = 0
    top_score: float = 0.0

    def to_dict(self) -> dict:
        return {
            **self.claim,
            "verdict": self.verdict,
            "source_count": self.source_count,
            "top_score": round(self.top_score, 3),
            "support": self.support,
        }


def _passage_text(passage: dict) -> str:
    return str(passage.get("text") or "")


def _passage_source(passage: dict) -> str:
    return str(passage.get("source_id") or passage.get("id") or "")


def audit(
    markdown: str,
    passages: list[dict],
    *,
    embedder: Embedder | None = None,
    top_k: int = 5,
    support_threshold: float = 0.55,
    min_overlap: float = 0.25,
    judge: Callable[[dict, list[dict]], str | None] | None = None,
) -> dict:
    """Return a claim-level report with consensus / single-source / unsupported flags."""
    embedder = embedder or Embedder.get()
    claims = extract_claims(markdown)
    if not claims or not passages:
        return {
            "claims": [],
            "summary": {"claims": len(claims), "consensus": 0, "single_source": 0,
                        "unsupported": len(claims), "contradicted": 0},
            "passages": len(passages),
        }

    vectors: dict[str, list[float]] = {}
    for passage in passages:
        key = str(passage.get("id") or _passage_source(passage))
        if key in vectors:
            continue
        try:
            vectors[key] = embedder.embed_one(_passage_text(passage))
        except Exception:
            continue

    results: list[ClaimResult] = []
    for claim in claims:
        try:
            claim_vec = embedder.embed_one(claim["text"])
        except Exception:
            continue
        ranked: list[tuple[float, dict]] = []
        for passage in passages:
            key = str(passage.get("id") or _passage_source(passage))
            vec = vectors.get(key)
            if not vec:
                continue
            try:
                score = embedder.similarity(claim_vec, vec)
            except Exception:
                continue
            body = _passage_text(passage)
            if claim["numbers"] and not all(n in body for n in claim["numbers"]):
                continue
            # Embedding similarity alone is fooled by shared topic words ("roof"
            # in a cost claim and a temperature passage). Require some lexical
            # overlap with the claim as a second gate.
            if _overlap(claim["text"], body) < min_overlap:
                continue
            ranked.append((score, passage))
        ranked.sort(key=lambda pair: pair[0], reverse=True)
        top = ranked[:top_k]
        supporting = [
            {
                "passage_id": p.get("id") or _passage_source(p),
                "source_id": _passage_source(p),
                "title": p.get("title") or "",
                "url": p.get("url") or "",
                "score": round(score, 3),
                "text": _passage_text(p)[:300],
            }
            for score, p in top
            if score >= support_threshold
        ]
        source_count = len({item["source_id"] for item in supporting if item["source_id"]})
        verdict = "unsupported"
        if source_count >= 2:
            verdict = "consensus"
        elif source_count == 1:
            verdict = "single_source"
        if judge is not None and supporting:
            try:
                judged = judge(claim, supporting)
            except Exception:
                judged = None
            if judged in ("supported", "partial", "contradicted", "not_found"):
                verdict = judged
        results.append(ClaimResult(
            claim=claim, verdict=verdict, support=supporting,
            source_count=source_count, top_score=top[0][0] if top else 0.0,
        ))

    summary = {"claims": len(results), "consensus": 0, "single_source": 0,
               "unsupported": 0, "contradicted": 0}
    for result in results:
        summary[result.verdict if result.verdict in summary else "unsupported"] += 1
    return {
        "claims": [result.to_dict() for result in results],
        "summary": summary,
        "passages": len(passages),
    }


_JUDGE_VERDICTS = ("supported", "partial", "contradicted", "not_found")


def _judge_prompt(claim: dict, support: list[dict], max_passages: int) -> str:
    lines = [
        "Decide whether the passages below agree with the claim.",
        "Return JSON only, with this shape:",
        '{"verdict": "supported" | "partial" | "contradicted" | "not_found", "reason": "..."}',
        "",
        f"Claim: {str(claim.get('text') or '').strip()}",
        "",
        "Passages:",
    ]
    for index, item in enumerate(support[:max_passages], 1):
        title = str(item.get("title") or "").strip()
        url = str(item.get("url") or "").strip()
        source = str(item.get("source_id") or item.get("passage_id") or "").strip()
        header = " ".join(part for part in (title, f"({source})" if source else "", url) if part)
        lines.append(f"[{index}] {header}".rstrip())
        lines.append(str(item.get("text") or "").strip())
    lines.extend([
        "",
        "Use 'contradicted' only when a passage states the opposite of the claim.",
        "Use 'not_found' when the passages do not address the claim.",
        "JSON:",
    ])
    return "\n".join(lines)


def _parse_verdict(raw: object) -> str | None:
    """Pull a known verdict out of a model reply, or return None."""
    text = str(raw or "").strip()
    if not text:
        return None
    verdict: object = None
    if _json_repair is not None:
        try:
            data = _json_repair.loads(text)
            if isinstance(data, dict):
                verdict = data.get("verdict")
        except Exception:
            verdict = None
    if not isinstance(verdict, str):
        match = re.search(
            r"""["']?verdict["']?\s*[:=]\s*["']?([A-Za-z_]+)""",
            text,
            re.IGNORECASE,
        )
        verdict = match.group(1) if match else None
    if not isinstance(verdict, str):
        return None
    verdict = verdict.strip().lower()
    return verdict if verdict in _JUDGE_VERDICTS else None


def judge_with_agent(agent, max_passages: int = 3) -> Callable[[dict, list[dict]], str | None]:
    """Build a judge callback backed by an agent exposing ``.Quill``.

    The returned callable never raises: any model or parse failure becomes
    ``None`` so the deterministic verdict is kept.
    """

    def judge(claim: dict, support: list[dict]) -> str | None:
        try:
            prompt = _judge_prompt(claim, support, max_passages)
            raw = agent.Quill(prompt, temperature=0)
            return _parse_verdict(raw)
        except Exception:
            return None

    return judge
