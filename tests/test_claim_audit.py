import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.claimAudit import audit, extract_claims, judge_with_agent

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


class FakeEmbedder:
    """Keyword vector: enough to separate the three test claims."""
    AXES = [
        ("roof", "green", "temperature", "cool"),
        ("cost", "maintenance", "budget"),
        ("policy", "bylaw", "city"),
    ]

    def _vec(self, text):
        low = str(text).lower()
        return [1.0 if any(w in low for w in axis) else 0.0 for axis in self.AXES]

    def embed_one(self, text):
        return self._vec(text)

    def similarity(self, a, b):
        import math
        dot = sum(x * y for x, y in zip(a, b))
        na = math.sqrt(sum(x * x for x in a)) or 1.0
        nb = math.sqrt(sum(x * x for x in b)) or 1.0
        return dot / (na * nb)


class FakeAgent:
    """Agent stub: records the prompt and returns a fixed JSON verdict."""

    def __init__(self, reply):
        self.reply = reply
        self.prompts = []

    def Quill(self, prompt, temperature=0):
        self.prompts.append(prompt)
        return self.reply


def main() -> int:
    markdown = """# Cooling

Green roofs reduce rooftop temperature by 5 C in summer. The annual cost of maintaining an intensive roof is high.

# Policy

Toronto requires green roofs on new commercial buildings, and the bylaw applies to large roofs.
"""
    claims = extract_claims(markdown)
    check("claims are extracted", len(claims) == 3, str(claims))
    check("claims carry a section", claims[0]["section"] == "Cooling", str(claims[0]))
    check("numbers are extracted", claims[0]["numbers"] == ["5"], str(claims[0]))

    passages = [
        {"id": "p1", "source_id": "s1", "title": "A", "text": "Green roofs reduce rooftop temperature by 5 C in summer."},
        {"id": "p2", "source_id": "s2", "title": "B", "text": "A green roof lowered roof temperature by 5 C in July."},
        {"id": "p3", "source_id": "s3", "title": "C", "text": "Maintenance cost is high for intensive roofs."},
        {"id": "p4", "source_id": "s4", "title": "D", "text": "Toronto's bylaw requires green roofs on new commercial buildings."},
    ]
    report = audit(markdown, passages, embedder=FakeEmbedder(), support_threshold=0.5)
    by_text = {row["text"]: row for row in report["claims"]}
    cooling = by_text.get("Green roofs reduce rooftop temperature by 5 C in summer.")
    check("two sources produce consensus",
          cooling and cooling["verdict"] == "consensus" and cooling["source_count"] == 2,
          str(cooling))
    cost = by_text.get("The annual cost of maintaining an intensive roof is high.")
    check("one source produces single_source",
          cost and cost["verdict"] == "single_source" and cost["source_count"] == 1,
          str(cost))
    check("summary counts consensus", report["summary"]["consensus"] == 1, str(report["summary"]))

    unsupported = audit("# X\n\nBananas orbit the moon every Tuesday, according to the lunar survey.", passages, embedder=FakeEmbedder(), support_threshold=0.5)
    check("no passage produces unsupported",
          unsupported["claims"] and unsupported["claims"][0]["verdict"] == "unsupported",
          str(unsupported["claims"]))

    mismatch = audit("# X\n\nGreen roofs reduce rooftop temperature by 9 C.",
                     [{"id": "p1", "source_id": "s1", "text": "Green roofs reduce rooftop temperature by 5 C."}],
                     embedder=FakeEmbedder(), support_threshold=0.5)
    check("a mismatched number is not support",
          mismatch["claims"][0]["verdict"] == "unsupported", str(mismatch["claims"]))

    def judge(claim, support):
        return "contradicted" if "cost" in claim["text"].lower() else None
    judged = audit("# X\n\nThe annual cost of maintaining an intensive roof is low.", passages, embedder=FakeEmbedder(),
                   support_threshold=0.5, judge=judge)
    check("the judge can override the verdict",
          judged["claims"][0]["verdict"] == "contradicted", str(judged["claims"]))

    fake = FakeAgent(
        '{"verdict": "contradicted", "reason": "The passage says costs are high."}'
    )
    agent_judge = judge_with_agent(fake)
    claim = {"text": "The annual maintenance cost of an intensive roof is low."}
    support = [{
        "passage_id": "p3",
        "source_id": "s3",
        "title": "C",
        "url": "https://example.org/c",
        "text": "Maintenance cost is high for intensive roofs.",
    }]
    check("judge_with_agent parses the verdict",
          agent_judge(claim, support) == "contradicted", str(fake.prompts))
    check("judge_with_agent puts the passage in the prompt",
          support[0]["text"] in fake.prompts[-1] and claim["text"] in fake.prompts[-1],
          fake.prompts[-1])

    flipped = audit("# X\n\nThe annual maintenance cost of an intensive roof is low.",
                    passages, embedder=FakeEmbedder(), support_threshold=0.5,
                    judge=judge_with_agent(fake))
    check("judge_with_agent flips the audit to contradicted",
          flipped["claims"][0]["verdict"] == "contradicted", str(flipped["claims"]))

    broken = judge_with_agent(FakeAgent("no json here at all"))
    check("judge_with_agent returns None on unparseable output",
          broken(claim, support) is None, str(broken(claim, support)))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
