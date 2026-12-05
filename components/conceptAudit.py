"""Concept audit — what the assistant thinks the request is about.

The panel shows this before a write: one sentence naming the subject, a
confidence, and the few terms the request actually depends on. It is a read-only
readout, not a plan. The single model call is told to define terms only from the
supplied text and never to add facts, examples, numbers or sources.

`ConceptEngine` distils a concept from a whole document tree and costs several
calls; this is deliberately the cheap, one-call version for a chat turn. It
returns the same ``{concept, confidence}`` shape plus a ``terms`` list so the
caller can render one card before and after writing.
"""

from __future__ import annotations

import json
import re

from loguru import logger

from utilis.model import Agent

try:  # Optional: repairs the loose JSON small models actually emit.
    import json_repair as _json_repair
except Exception:  # pragma: no cover - dependency is optional
    _json_repair = None

_MAX_PROMPT_CHARS = 4000
_MAX_DRAFT_CHARS = 6000
_MAX_TERMS = 12
_MAX_TERM_CHARS = 80
_MAX_DEFINITION_CHARS = 240

_SYSTEM = (
    "You restate a writer's subject and define the terms it uses. Return only "
    "valid JSON. Define only what the request or draft already contains: never "
    "add facts, examples, numbers, citations or sources. If a term cannot be "
    "defined from the supplied text, leave it out."
)

_INSTRUCTIONS = """REQUEST:
{prompt}

DRAFT (may be empty):
{draft}

Return JSON only, with no markdown fences:
{{"concept":"one sentence naming the subject, at most 30 words",
 "confidence":0.0,
 "terms":[{{"term":"a term from the request or draft",
           "definition":"what this text means by it, using only the text"}}]}}

Rules:
- Define 3-8 terms that carry the argument.
- A definition is a restatement, not new information.
- Confidence is 0.0-1.0: how clearly the request states its own subject.
"""

_FENCE = re.compile(r"```(?:json)?\s*(.*?)```", re.S | re.I)


def _clean_text(value, limit: int) -> str:
    return " ".join(str(value or "").split())[:limit].strip()


def _parse_json(text: str) -> dict | None:
    """Pull the JSON object out of a model reply, fences and all."""
    raw = str(text or "").strip()
    if not raw:
        return None
    if _json_repair is not None:
        try:
            repaired = _json_repair.loads(raw)
            if isinstance(repaired, dict):
                return repaired
        except Exception:  # noqa: BLE001 - fall through to the strict parsers
            pass
    fenced = _FENCE.search(raw)
    candidate = fenced.group(1).strip() if fenced else raw
    try:
        parsed = json.loads(candidate)
        return parsed if isinstance(parsed, dict) else None
    except (ValueError, TypeError):
        pass
    start, end = candidate.find("{"), candidate.rfind("}")
    if start != -1 and end > start:
        try:
            parsed = json.loads(candidate[start:end + 1])
            return parsed if isinstance(parsed, dict) else None
        except (ValueError, TypeError):
            return None
    return None


def _confidence(value) -> float:
    try:
        number = float(value)
    except (TypeError, ValueError):
        return 0.0
    return round(max(0.0, min(1.0, number)), 3)


def _terms(raw) -> list[dict]:
    """Trim, dedupe and cap the term list the model returned."""
    if not isinstance(raw, list):
        return []
    cleaned: list[dict] = []
    seen: set[str] = set()
    for item in raw:
        if not isinstance(item, dict):
            continue
        term = _clean_text(item.get("term"), _MAX_TERM_CHARS)
        definition = _clean_text(item.get("definition"), _MAX_DEFINITION_CHARS)
        key = term.lower()
        if not term or not definition or key in seen:
            continue
        seen.add(key)
        cleaned.append({"term": term, "definition": definition})
        if len(cleaned) >= _MAX_TERMS:
            break
    return cleaned


def _fallback(prompt: str, confidence: float = 0.0) -> dict:
    """A deterministic readout for when the model call or its JSON fails.

    The reader still gets the subject they typed and an honest zero confidence;
    better than an empty card or a second model call this route promised not to
    make.
    """
    return {
        "concept": _clean_text(prompt, 240),
        "confidence": _confidence(confidence),
        "terms": [],
        "fallback": True,
    }


def concept_map(
    prompt: str,
    draft: str = "",
    *,
    agent: Agent | None = None,
    provider: dict | None = None,
) -> dict:
    """Return ``{concept, confidence, terms}`` for one request.

    Exactly one model call, temperature 0. ``agent`` exists for tests and for a
    caller that already owns an ``Agent``; otherwise one is built from
    ``provider`` (the same provider block every other route receives). A failed
    call degrades to the request's own words with confidence 0 rather than
    raising, because the card is an aid and must never block the write behind it.
    """
    prompt = str(prompt or "").strip()
    if not prompt:
        return {"concept": "", "confidence": 0.0, "terms": []}
    draft = str(draft or "").strip()

    owner = agent if agent is not None else Agent(provider)
    instructions = _INSTRUCTIONS.format(
        prompt=prompt[:_MAX_PROMPT_CHARS],
        draft=(draft[:_MAX_DRAFT_CHARS] or "(empty)"),
    )
    try:
        reply = owner.model(instructions, system_prompt=_SYSTEM, temperature=0)
    except Exception as exc:  # noqa: BLE001 - the card is optional, the write is not
        logger.warning("concept audit: model call failed: {}", exc)
        return _fallback(prompt)

    data = _parse_json(reply)
    if data is None:
        logger.warning("concept audit: reply was not JSON; falling back to the request")
        return _fallback(prompt)

    confidence = _confidence(data.get("confidence"))
    concept = _clean_text(data.get("concept"), 240)
    if not concept:
        concept = _clean_text(prompt, 240)
    return {
        "concept": concept,
        "confidence": confidence,
        "terms": _terms(data.get("terms")),
    }
