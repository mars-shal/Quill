#!/usr/bin/env python3
"""Openings, closings, repeated frames and abstract-noun density."""
import json
import re
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
DOCS = {"A2": "A2_natural.md", "C2": "C2_voice.md"}
ABSTRACT = ["performance", "benefit", "benefits", "resilien", "adoption", "mitigation",
            "uncertainty", "standard", "standards", "efficien", "potential", "pathway",
            "framework", "implementation", "optimization", "optimisation", "service",
            "services", "strategy", "strategies"]


def sections(raw):
    blocks = re.split(r"^#\s*", raw, flags=re.M)
    out = []
    for b in blocks:
        b = b.strip()
        if not b:
            continue
        lines = b.split("\n")
        out.append((lines[0].strip(), "\n".join(lines[1:]).strip()))
    return out


def sents(t):
    return [s.strip() for s in re.split(r"(?<=[.!?])\s+", t.strip()) if s.strip()]


report = {}
for doc_id, name in DOCS.items():
    raw = (HERE / name).read_text()
    secs = sections(raw)
    rows = []
    for i, (head, body) in enumerate(secs, 1):
        ss = sents(body)
        if not ss:
            continue
        w = body.split()
        rows.append({
            "sec": i,
            "heading": head,
            "opening_12w": " ".join(w[:12]),
            "closing_15w": " ".join(ss[-1].split()[-15:]),
            "n_sent": len(ss),
            "mean_len": round(sum(len(s.split()) for s in ss) / len(ss), 1),
            "len_profile": [len(s.split()) for s in ss],
        })
    # repeated sentence frames
    frames = Counter()
    for _, body in secs:
        for s in sents(body):
            low = s.lower()
            m = re.match(r"^(the|these|this|we|researchers|studies|many|most|green)\b[^,]{0,40}", low)
            if m:
                frames[m.group(1)] += 1
    # 3-word opening grams
    grams = Counter(" ".join(s.split()[:3]).lower().strip(",.") for _, b in secs for s in sents(b))
    abstract_hits = sum(len(re.findall(rf"\b{a}\w*", raw, flags=re.I)) for a in ABSTRACT)
    words = len(re.findall(r"[A-Za-z0-9'’\-]+", raw))
    report[doc_id] = {
        "sections": rows,
        "repeated_3gram_openings": [(g, c) for g, c in grams.most_common(8) if c > 1],
        "subject_openings": frames.most_common(6),
        "abstract_nouns": abstract_hits,
        "abstract_per_1k": round(1000 * abstract_hits / words, 1),
        "semicolon_sentences": sum(1 for _, b in secs for s in sents(b) if ";" in s),
        "total_sentences": sum(len(sents(b)) for _, b in secs),
    }

(HERE / "pattern_features.json").write_text(json.dumps(report, indent=2, ensure_ascii=False))
for doc_id, r in report.items():
    print("=" * 60, doc_id)
    print("abstract nouns:", r["abstract_nouns"], "per 1k:", r["abstract_per_1k"])
    print("semicolon sentences:", r["semicolon_sentences"], "/", r["total_sentences"])
    print("repeated 3-gram openings:", r["repeated_3gram_openings"])
    print("subject openings:", r["subject_openings"])
    for s in r["sections"]:
        print(f"§{s['sec']} n={s['n_sent']} mean={s['mean_len']:4.1f} profile={s['len_profile']}")
        print(f"   OPEN  {s['opening_12w']}")
        print(f"   CLOSE ...{s['closing_15w']}")
