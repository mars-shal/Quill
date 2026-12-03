import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.readability import flesch_reading_ease, outliers, prose_paragraphs

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def main() -> int:
    simple = "The roof stayed cool. Water ran off it. The city measured a difference."
    dense = (
        "Notwithstanding the heterogeneous characterisation of substrate moisture "
        "dynamics, the quantification of evapotranspirative contributions remains "
        "methodologically contingent upon instrumentation protocols."
    )
    check("simple prose is easier than dense prose",
          flesch_reading_ease(simple) > flesch_reading_ease(dense),
          f"{flesch_reading_ease(simple):.1f} vs {flesch_reading_ease(dense):.1f}")
    check("empty text is zero", flesch_reading_ease("") == 0.0)

    doc = "# Heading\n\n- a list item that is not prose\n\n" + dense + "\n\nThe roof stayed cool. Water ran off it."
    rows = prose_paragraphs(doc)
    check("headings and lists are excluded",
          all("list item" not in text and "Heading" not in text for _, text in rows),
          str([text[:20] for _, text in rows]))
    flagged = outliers(doc, low=10, high=60, min_words=12)
    check("the dense paragraph is flagged", any("heterogeneous" in row["text"] for row in flagged),
          str([(row["words"], row["flesch"]) for row in flagged]))
    check("the simple paragraph is not flagged",
          all("roof stayed cool" not in row["text"] for row in flagged),
          str([row["text"][:30] for row in flagged]))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
