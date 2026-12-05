"""Tests for the one-call concept audit and the prompt inspector strings.

No network and no provider: the model is injected, and the prompt inspector only
reads the type rules and the writing profile.
"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from components.conceptAudit import concept_map
from api import _prompt_strings

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(bool(cond))
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


class FakeAgent:
    """Records every call so the tests can assert there is exactly one."""

    def __init__(self, reply):
        self.reply = reply
        self.calls = []

    def model(self, prompt, system_prompt="", temperature=None):
        self.calls.append({
            "prompt": prompt,
            "system": system_prompt,
            "temperature": temperature,
        })
        if isinstance(self.reply, Exception):
            raise self.reply
        return self.reply


def main() -> int:
    reply = json.dumps({
        "concept": "Green roofs and urban heat",
        "confidence": 0.82,
        "terms": [
            {"term": "albedo", "definition": "how much sunlight a surface reflects"},
            {"term": "Albedo", "definition": "a duplicate that must be dropped"},
            {"term": "", "definition": "no term"},
            {"term": "runoff", "definition": "rain that the roof does not absorb"},
        ],
    })
    agent = FakeAgent(reply)
    result = concept_map("Compare green roofs and cool roofs for heat", "A draft.", agent=agent)
    check("one model call", len(agent.calls) == 1, str(agent.calls))
    check("temperature is zero", agent.calls[0]["temperature"] == 0, str(agent.calls[0]))
    check("concept is returned", result["concept"] == "Green roofs and urban heat", str(result))
    check("confidence is kept", abs(result["confidence"] - 0.82) < 1e-6, str(result))
    check("terms dedupe case-insensitively", len(result["terms"]) == 2, str(result["terms"]))
    check("term order is stable", result["terms"][0]["term"] == "albedo", str(result["terms"]))
    check("no fallback on a good reply", not result.get("fallback"), str(result))

    clamped = concept_map("x", agent=FakeAgent(json.dumps({
        "concept": "X", "confidence": 4.2, "terms": [],
    })))
    check("confidence is clamped to 1", clamped["confidence"] == 1.0, str(clamped))

    fenced = concept_map("y", agent=FakeAgent("```json\n{\"concept\": \"Y\", \"confidence\": 0.3}\n```"))
    check("fenced JSON is parsed", fenced["concept"] == "Y", str(fenced))
    check("missing terms become empty", fenced["terms"] == [], str(fenced))

    empty = concept_map("")
    check("empty prompt returns empty map", empty == {"concept": "", "confidence": 0.0, "terms": []}, str(empty))

    broken = concept_map("A request with no JSON", agent=FakeAgent("not json at all"))
    check("unparseable reply falls back", broken.get("fallback") is True, str(broken))
    check("fallback keeps the request words", broken["concept"] == "A request with no JSON", str(broken))
    check("fallback has no terms", broken["terms"] == [], str(broken))

    failed = concept_map("A request that errors", agent=FakeAgent(RuntimeError("offline")))
    check("a model failure degrades instead of raising", failed.get("fallback") is True, str(failed))

    terms = concept_map("z", agent=FakeAgent(json.dumps({
        "concept": "Z",
        "confidence": 0.5,
        "terms": [{"term": f"t{i}", "definition": "d"} for i in range(30)],
    })))
    check("terms are capped", len(terms["terms"]) == 12, str(len(terms["terms"])))

    # The inspector resolves the same type and profile the writer receives.
    thesis = _prompt_strings("Write my thesis on green roofs", "auto", "", "")
    check("thesis is inferred", thesis["document_type"] == "thesis", str(thesis))
    check("thesis rule is present", "DOCUMENT TYPE" in thesis["type_rule"], str(thesis))
    check("thesis gets the default profile", thesis["profile_source"] == "default", str(thesis))
    check("default profile is non-empty", bool(thesis["writing_profile"]), str(thesis))

    meeting = _prompt_strings("Draft the meeting minutes", "auto", "", "")
    check("meeting is inferred", meeting["document_type"] == "meeting", str(meeting))
    check("meeting has no long-form profile", meeting["profile_source"] == "none", str(meeting))

    notes = _prompt_strings("something", "auto", "notes", "")
    check("kind resolves to type", notes["document_type"] == "meeting", str(notes))

    custom = _prompt_strings("something", "auto", "", "MY PROFILE")
    check("custom profile wins", custom["writing_profile"] == "MY PROFILE", str(custom))
    check("custom profile is labelled", custom["profile_source"] == "custom", str(custom))

    passed = sum(RESULTS)
    print(f"\n{passed}/{len(RESULTS)} checks passed")
    return 0 if passed == len(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
