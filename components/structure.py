"""Required-section validation for academic and professional documents.

A generated draft can read well and still be unusable because an examiner's
checklist expects a named section -- a thesis without a methodology, a report
without recommendations. This module answers that structural question without a
model: it collects the Markdown headings, normalises them (case, leading
numbers and inline markup are ignored) and checks each required section against
them.

The requirements are deliberately small and alias-aware. "1. Introduction",
"INTRODUCTION" and "## Introduction" all satisfy the same requirement, and
"Executive summary" satisfies "Summary" in a report.
"""

from __future__ import annotations

import re

# Canonical section label -> keyword alternatives that satisfy it. The first
# alternative is the label used in ``present``/``missing``.
REQUIRED_SECTIONS: dict[str, dict[str, tuple[str, ...]]] = {
    "thesis": {
        "Abstract": ("abstract",),
        "Introduction": ("introduction",),
        "Literature review": ("literature review", "literature"),
        "Methodology": ("methodology", "methods", "method"),
        "Results": ("results", "findings"),
        "Discussion": ("discussion",),
        "Conclusion": ("conclusion", "conclusions"),
        "References": ("references", "bibliography", "works cited"),
    },
    "paper": {
        "Abstract": ("abstract",),
        "Introduction": ("introduction",),
        "Related work": ("related work", "related literature", "background"),
        "Method": ("method", "methods", "methodology", "approach"),
        "Results": ("results", "findings"),
        "Discussion": ("discussion",),
        "Limitations": ("limitations", "limitation"),
        "Conclusion": ("conclusion", "conclusions"),
        "References": ("references", "bibliography", "works cited"),
    },
    "report": {
        "Summary": ("summary", "executive summary"),
        "Context": ("context", "background"),
        "Findings": ("findings", "results"),
        "Recommendations": ("recommendations", "recommendation"),
        "Next steps": ("next steps", "next step"),
        "References": ("references", "bibliography", "works cited"),
    },
}

_HEADING = re.compile(r"^#{1,6}[ \t]*(.+?)[ \t]*#*[ \t]*$", re.M)
_LEADING_NUMBER = re.compile(
    r"""^\s*(?:
        (?:chapter|section|part)\s+\d+[.:]?\s*
        |\d+(?:\.\d+)*[.)]?\s+
        |\(\d+\)\s*
        |\d+\)\s*
        |[ivxlcdm]+[.)]\s+
        |[a-z][.)]\s+
    )""",
    re.I | re.X,
)


def _normalise(text: str) -> str:
    """Lowercase a heading and strip numbering, emphasis and punctuation."""
    value = re.sub(r"[*_`~]", "", text or "").strip()
    value = _LEADING_NUMBER.sub("", value)
    value = re.sub(r"[^a-z0-9]+", " ", value.lower())
    return " ".join(value.split())


def headings(markdown: str) -> list[str]:
    """ATX headings in document order, without their ``#`` markers."""
    return [match.group(1).strip() for match in _HEADING.finditer(markdown or "")]


def validate(markdown: str, document_type: str) -> dict:
    """Check a Markdown draft against the required sections of its type.

    Returns ``{"document_type", "present", "missing", "ok"}``. A section is
    present when any heading contains one of its keyword alternatives.
    """
    key = (document_type or "").strip().lower().replace("-", "_").replace(" ", "_")
    if key not in REQUIRED_SECTIONS:
        raise ValueError(
            f"unknown document type {document_type!r}; "
            f"expected one of {sorted(REQUIRED_SECTIONS)}"
        )

    normalised = [_normalise(heading) for heading in headings(markdown)]
    present: list[str] = []
    missing: list[str] = []
    for label, alternatives in REQUIRED_SECTIONS[key].items():
        found = any(
            alternative in heading
            for heading in normalised
            for alternative in alternatives
        )
        (present if found else missing).append(label)

    return {
        "document_type": key,
        "present": present,
        "missing": missing,
        "ok": not missing,
    }


# What a section has to establish, when the plan has to supply one itself.
_SECTION_CLAIMS = {
    "Summary": "State what the evidence shows, in order of importance.",
    "Context": "Set out the background the findings depend on.",
    "Findings": "State what the measurements and sources show.",
    "Recommendations": "Say what should be done, and what the evidence supports.",
    "Next steps": "Say what happens next, and who would do it.",
    "Abstract": "Summarise the question, the method and the result.",
    "Introduction": "Open the question and say why it matters.",
    "Literature review": "Show what the existing work establishes and leaves open.",
    "Related work": "Show what the existing work establishes and leaves open.",
    "Methodology": "Describe how the evidence was gathered and tested.",
    "Method": "Describe how the evidence was gathered and tested.",
    "Results": "State what the measurements and sources show.",
    "Discussion": "Interpret the results and their limits.",
    "Limitations": "State what the evidence cannot settle.",
    "Conclusion": "Close with what follows from the findings.",
}


def _required_only(key: str, topic: str = "") -> list[dict]:
    """The required sections of a document type, and nothing else."""
    out: list[dict] = []
    for label in REQUIRED_SECTIONS[key]:
        if label == "References":
            # The bibliography is generated from the sources the run gathered,
            # and appended after the write. A section the writer invented would
            # be a list of references nobody checked.
            continue
        claim = _SECTION_CLAIMS.get(label, "Establish what the evidence shows.")
        if topic:
            claim = f"{claim} Keep it on {topic}."
        out.append({"title": label, "claim": claim, "chapters": []})
    return out


def ensure_sections(plan: dict, document_type: str, topic: str = "") -> dict:
    """Make the plan carry every section the genre requires.

    The planner is told which headings the document type needs, but a model
    that answers with its own outline ("Summary", "Key Outcomes") leaves the
    document short of sections the reader expects -- and the check that could
    report it happens only after the whole document is written. The plan is
    repaired here instead: a section the planner produced is kept as it is,
    and one it did not produce is supplied.

    Sections the planner produced but that match no requirement keep their
    place at the end: they are the writer's own material and are not thrown
    away to make room for a schema.
    """
    key = (document_type or "").strip().lower().replace("-", "_").replace(" ", "_")
    if key not in REQUIRED_SECTIONS:
        return plan
    sections = list((plan or {}).get("sections") or [])
    if not sections:
        # The planner answered with something the writer could not read, so
        # the writer would fall back to a generic outline and the document
        # would carry none of the sections the genre needs. The required
        # sections are supplied here instead.
        repaired = dict(plan or {})
        repaired["sections"] = _required_only(key, topic)
        return repaired

    ordered: list[dict] = []
    used: set[int] = set()
    for label, alternatives in REQUIRED_SECTIONS[key].items():
        if label == "References":
            continue
        match = None
        for index, section in enumerate(sections):
            if index in used or not isinstance(section, dict):
                continue
            title = _normalise(str(section.get("title") or ""))
            if any(alternative in title for alternative in alternatives):
                match = index
                break
        if match is None:
            claim = _SECTION_CLAIMS.get(label, "Establish what the evidence shows.")
            if topic:
                claim = f"{claim} Keep it on {topic}."
            ordered.append({"title": label, "claim": claim, "chapters": []})
        else:
            used.add(match)
            ordered.append(sections[match])
    for index, section in enumerate(sections):
        if index not in used:
            ordered.append(section)

    repaired = dict(plan)
    repaired["sections"] = ordered
    return repaired
