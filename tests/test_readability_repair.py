import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.readability import (
    REPAIR_PROMPT,
    flesch_reading_ease,
    outliers,
    repair_paragraphs,
)

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


DENSE = (
    "Notwithstanding the heterogeneous characterisation of substrate moisture "
    "dynamics, the quantification of evapotranspirative contributions (Smith, "
    "2020) remains methodologically contingent upon instrumentation protocols, "
    "and the reported cooling of 5 C was observed across 12 rooftop sites "
    "during the summer measurement campaign."
)
DOC = "# Findings\n\n" + DENSE + "\n\nThe roof stayed cool.\n"

# Keeps every figure and citation, but is plain enough to clear the band.
SIMPLIFIED = (
    "The study measured how much water plants release. Smith (2020) showed that "
    "the method depends on the instruments used. Rooftop readings at 12 sites "
    "showed cooling of 5 C in summer, and the effect held across the whole "
    "season."
)
# A summary: six words instead of thirty-nine, so it must be rejected.
COMPRESSED = "Plants release water. The method works."

NUMBERS = re.compile(r"\d+(?:[.,]\d+)*%?")


class FakeAgent:
    """Agent stub: records prompts and returns one fixed reply."""

    def __init__(self, reply):
        self.reply = reply
        self.prompts = []

    def Quill(self, prompt, temperature=0.0):
        self.prompts.append(prompt)
        return self.reply


def main() -> int:
    before = outliers(DOC, low=8, high=45, min_words=20)
    check("the dense paragraph is flagged first", len(before) == 1, str(before))

    agent = FakeAgent(f"[[1]] {SIMPLIFIED}")
    fixed, report = repair_paragraphs(DOC, agent)
    check("the dense paragraph is rewritten",
          report == {"flagged": 1, "rewritten": 1, "skipped": 0}, str(report))
    check("the rewrite replaces the original",
          "The study measured" in fixed and "Notwithstanding" not in fixed,
          fixed)
    check("headings and readable paragraphs are untouched",
          "# Findings" in fixed and "The roof stayed cool." in fixed, fixed)
    check("the model saw a numbered marker",
          "[[1]]" in agent.prompts[0] and REPAIR_PROMPT in agent.prompts[0],
          agent.prompts[0][:80])
    check("the accepted rewrite is easier to read",
          flesch_reading_ease(SIMPLIFIED) > flesch_reading_ease(DENSE),
          f"{flesch_reading_ease(SIMPLIFIED):.1f} vs {flesch_reading_ease(DENSE):.1f}")

    original_numbers = set(NUMBERS.findall(DENSE))
    fixed_numbers = set(NUMBERS.findall(fixed))
    check("facts are preserved in the accepted rewrite",
          original_numbers <= fixed_numbers, f"{original_numbers} vs {fixed_numbers}")
    check("the citation is preserved",
          "Smith" in fixed and "2020" in fixed, fixed)

    rejected, report = repair_paragraphs(DOC, FakeAgent(f"[[1]] {COMPRESSED}"))
    check("a compressed rewrite is rejected",
          report == {"flagged": 1, "rewritten": 0, "skipped": 1}, str(report))
    check("a rejected rewrite leaves the original",
          rejected == DOC, rejected)

    empty, report = repair_paragraphs("# Clean\n\nNothing to repair here.", FakeAgent(""))
    check("clean prose is a no-op",
          empty == "# Clean\n\nNothing to repair here."
          and report == {"flagged": 0, "rewritten": 0, "skipped": 0},
          str(report))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
