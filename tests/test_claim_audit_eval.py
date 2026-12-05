"""Precision/recall harness for the claim audit over a small gold set.

The first eight cases exercise the deterministic auditor (two sources, one
source, no source, number mismatch). The last four need the contradiction
judge because the passages retrieve cleanly but say the opposite.
"""

import json
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from components.claimAudit import audit, judge_with_agent

HERE = os.path.dirname(os.path.abspath(__file__))
GOLD_PATH = os.path.join(HERE, "eval", "claim_audit_gold.json")

CLASSES = ["consensus", "single_source", "unsupported", "contradicted"]
RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


class FakeEmbedder:
    """Keyword axis vectors: no model, but enough to rank the gold passages."""

    AXES = [
        ("roof", "rooftop", "green", "temperature", "summer"),
        ("solar", "panels", "energy", "percent", "kilowatt"),
        ("trees", "tree", "street", "sidewalk", "air", "planting"),
        ("bylaw", "city", "commercial", "building", "buildings", "policy", "municipal"),
    ]

    def embed_one(self, text):
        low = str(text).lower()
        return [1.0 if any(word in low for word in axis) else 0.0 for axis in self.AXES]

    def similarity(self, a, b):
        dot = sum(x * y for x, y in zip(a, b))
        na = math.sqrt(sum(x * x for x in a)) or 1.0
        nb = math.sqrt(sum(x * x for x in b)) or 1.0
        return dot / (na * nb)


class FakeAgent:
    """Stub agent: flags an antonym pair shared by the claim and a passage."""

    PAIRS = (
        ("increase", "reduce"),
        ("increases", "lowers"),
        ("forbids", "requires"),
        ("raise", "cut"),
    )

    def Quill(self, prompt, temperature=0):
        low = str(prompt).lower()
        for asserted, stated in self.PAIRS:
            if asserted in low and stated in low:
                return json.dumps({
                    "verdict": "contradicted",
                    "reason": f"The claim says '{asserted}' but the passage says '{stated}'.",
                })
        return json.dumps({
            "verdict": "supported",
            "reason": "The passages agree with the claim.",
        })


def classify(case, judge=None):
    markdown = f"# Eval\n\n{case['claim']}\n"
    report = audit(markdown, case["passages"], embedder=FakeEmbedder(), judge=judge)
    claims = report["claims"]
    return (claims[0]["verdict"] if claims else "unsupported"), report


def per_class_scores(expected, predicted):
    rows = {}
    for label in CLASSES:
        tp = sum(1 for e, p in zip(expected, predicted) if e == label and p == label)
        fp = sum(1 for e, p in zip(expected, predicted) if e != label and p == label)
        fn = sum(1 for e, p in zip(expected, predicted) if e == label and p != label)
        precision = tp / (tp + fp) if tp + fp else 0.0
        recall = tp / (tp + fn) if tp + fn else 0.0
        f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
        rows[label] = {
            "support": sum(1 for e in expected if e == label),
            "tp": tp, "fp": fp, "fn": fn,
            "precision": precision, "recall": recall, "f1": f1,
        }
    return rows


def overall_scores(rows):
    tp = sum(row["tp"] for row in rows.values())
    fp = sum(row["fp"] for row in rows.values())
    fn = sum(row["fn"] for row in rows.values())
    precision = tp / (tp + fp) if tp + fp else 0.0
    recall = tp / (tp + fn) if tp + fn else 0.0
    f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
    macro_p = sum(row["precision"] for row in rows.values()) / len(rows)
    macro_r = sum(row["recall"] for row in rows.values()) / len(rows)
    macro_f = sum(row["f1"] for row in rows.values()) / len(rows)
    return {
        "precision": precision, "recall": recall, "f1": f1,
        "macro_precision": macro_p, "macro_recall": macro_r, "macro_f1": macro_f,
    }


def report_scores(title, rows, overall, total):
    print(f"\n{title}")
    print(f"{'class':<15}{'n':>3}{'tp':>4}{'fp':>4}{'fn':>4}"
          f"{'prec':>8}{'rec':>8}{'f1':>8}")
    for label in CLASSES:
        row = rows[label]
        print(f"{label:<15}{row['support']:>3}{row['tp']:>4}{row['fp']:>4}{row['fn']:>4}"
              f"{row['precision']:>8.2f}{row['recall']:>8.2f}{row['f1']:>8.2f}")
    print(f"{'overall (micro)':<15}{total:>3}{'':>12}"
          f"{overall['precision']:>8.2f}{overall['recall']:>8.2f}{overall['f1']:>8.2f}")
    print(f"{'overall (macro)':<15}{'':>3}{'':>12}"
          f"{overall['macro_precision']:>8.2f}{overall['macro_recall']:>8.2f}"
          f"{overall['macro_f1']:>8.2f}")


def main() -> int:
    with open(GOLD_PATH, encoding="utf-8") as handle:
        cases = json.load(handle)
    check("gold set has 12 cases", len(cases) == 12, str(len(cases)))

    deterministic = cases[:8]
    contradictions = cases[8:]
    agent_judge = judge_with_agent(FakeAgent())

    expected = []
    predicted = []
    det_hits = 0
    judge_hits = 0

    print(f"{'id':<5}{'expected':<15}{'det':<15}{'judged':<15}ok")
    for case in cases:
        det_verdict, _ = classify(case)
        if case in deterministic:
            final = det_verdict
            det_hits += int(det_verdict == case["expected"])
            judged_note = "-"
        else:
            judged_verdict, _ = classify(case, judge=agent_judge)
            final = judged_verdict
            judge_hits += int(judged_verdict == "contradicted")
            judged_note = judged_verdict
        expected.append(case["expected"])
        predicted.append(final)
        print(f"{case['id']:<5}{case['expected']:<15}{det_verdict:<15}{judged_note:<15}"
              f"{'yes' if final == case['expected'] else 'NO'}")

    check("deterministic audit gets at least 6 of the first 8", det_hits >= 6,
          f"{det_hits}/8")
    check("judge calls at least 3 of the 4 contradictions", judge_hits >= 3,
          f"{judge_hits}/4")

    rows = per_class_scores(expected, predicted)
    overall = overall_scores(rows)
    report_scores("score (deterministic for c01-c08, judge for c09-c12)",
                  rows, overall, len(cases))

    errors = [
        (case["id"], case["expected"], got)
        for case, got in zip(cases, predicted)
        if case["expected"] != got
    ]
    if errors:
        print("\nmisclassified:", ", ".join(f"{cid} expected {exp} got {got}"
                                            for cid, exp, got in errors))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
