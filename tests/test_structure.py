import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.structure import REQUIRED_SECTIONS, validate

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


THESIS = """# A study of cool roofs

## Abstract
Green roofs lower rooftop temperature in summer.

## 1. Introduction
Cities are heating up and roofs are part of the reason.

## 2. Literature review
The literature reports cooling of 2-6 C.

## 3. Results
Rooftop sensors recorded a 5 C difference.

## 4. Discussion
The result agrees with earlier field studies.

## 5. Conclusion
Cool roofs are a practical heat measure.

## 6. References
Smith, J. (2020). Green roofs. Journal of Urban Heat.
"""

REPORT = """# Annual review

## Executive summary
The programme met four of its five targets.

## Background
The review covers the 2025-26 financial year.

## Findings
Adoption rose by 18 percent across the pilot.

## Recommendations
Extend the pilot to two more districts.

## Next steps
The steering group meets again in March.

## References
Internal programme reports, 2025.
"""


def main() -> int:
    missing = validate(THESIS, "thesis")
    check("thesis missing Methodology is flagged",
          "Methodology" in missing["missing"], str(missing))
    check("a missing section makes the draft invalid", missing["ok"] is False)
    check("the present sections are listed",
          "Introduction" in missing["present"] and "References" in missing["present"],
          str(missing["present"]))

    complete = validate(REPORT, "report")
    check("a complete report passes",
          complete["ok"] is True and complete["missing"] == [], str(complete))
    check("report summary accepts an executive summary",
          "Summary" in complete["present"], str(complete["present"]))

    fuzzy = validate("## 1. Introduction\n\nText.\n", "thesis")
    check("'1. Introduction' matches Introduction",
          "Introduction" in fuzzy["present"], str(fuzzy))
    numbered = validate("## 7. REFERENCES\n\nText.\n", "thesis")
    check("numbering and case are ignored",
          "References" in numbered["present"], str(numbered))

    check("every document type has requirements",
          set(REQUIRED_SECTIONS) == {"thesis", "paper", "report"},
          str(sorted(REQUIRED_SECTIONS)))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
