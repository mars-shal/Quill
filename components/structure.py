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
