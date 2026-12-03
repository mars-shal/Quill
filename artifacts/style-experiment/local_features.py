#!/usr/bin/env python3
"""Local stylometric features for the two reports (no API).

Used to substantiate the qualitative pattern claims in detector-analysis.md,
e.g. openings, sentence shape variance, hedges, tricolons, closing sentences.
"""
import json
import re
from pathlib import Path

HERE = Path(__file__).resolve().parent
DOCS = {"A2": HERE / "A2_natural.md", "C2": HERE / "C2_voice.md"}

HEDGES = ["may", "might", "could", "typically", "generally", "often", "usually",
          "roughly", "approximately", "about", "suggest", "suggests", "likely",
          "potentially", "can ", "tend", "appears", "seems", "relatively"]
TRANSITIONS = ["however", "moreover", "furthermore", "additionally", "therefore",
               "thus", "consequently", "overall", "collectively", "in addition",
               "nevertheless", "meanwhile", "despite", "while", "although", "yet"]
FIRST_PERSON = ["we ", "we'", "our ", "i "]
MODALS_CNT = ["demonstrat", "illustrat", "underscor", "highlight", "reinforc",
              "confirm", "reflect", "suggest", "reveal", "show"]


def sentences(text):
    parts = re.split(r"(?<=[.!?])\s+", text.strip())
    return [p.strip() for p in parts if p.strip()]


def split_sections(raw):
    """Return [(heading, body)] split on level-1 headings."""
    blocks = re.split(r"^#\s*", raw, flags=re.M)
    out = []
    for b in blocks:
        b = b.strip()
        if not b:
            continue
        lines = b.split("\n")
        head = lines[0].strip()
        body = "\n".join(lines[1:]).strip()
        out.append((head, body))
    return out


def analyse(raw):
    sections = split_sections(raw)
    body_paras = [b for _, b in sections if b]
    all_sents = [s for p in body_paras for s in sentences(p)]
    words = re.findall(r"[A-Za-z0-9'’%°\-‑]+", "\n".join(body_paras))
    n_words = len(words)
    lens = [len(re.findall(r"[A-Za-z0-9'’%°\-‑]+", s)) for s in all_sents]

    # sentence-opening shapes
    openings = [s.split()[0].lower().strip(",;:") for s in all_sents if s.split()]
    def pct(pred):
        return round(100.0 * sum(1 for o in openings if pred(o)) / max(1, len(openings)), 1)

    # openings that are a determiner+noun subject (The / These / This / Green ...)
    det_open = pct(lambda o: o in {"the", "these", "this", "those", "its", "their", "our"})
    green_open = pct(lambda o: o == "green")
    research_open = pct(lambda o: o in {"researchers", "studies", "data", "measurements", "field",
                                        "campaigns", "evidence", "most", "many"})

    def count(pred):
        return sum(1 for s in all_sents if pred(s.lower()))

    hedge_sents = count(lambda s: any(h in s for h in HEDGES))
    trans_sents = count(lambda s: any(s.startswith(t) for t in TRANSITIONS))
    first_person_sents = count(lambda s: any(s.startswith(f) for f in FIRST_PERSON))
    # "X, Y, and Z" tricolon
    tricolon = count(lambda s: bool(re.search(r",\s[^,;]{3,60},?\s+and\s[^,;]{3,60}", s)))
    # sentence ending in a "conclusion" phrase
    concluding = count(lambda s: bool(re.search(
        r"(tangible|measurable|pathway|role in|resilien|guidance|trade-off|"
        r"will require|address these|amplify outcomes|financially viable|"
        r"beyond temperature|design)',? (?:demonstrat|offer|provid|reinforc|highlight)", s)))
    # nominalisation-heavy endings
    nominal_end = count(lambda s: bool(re.search(r"(tion|ment|ance|ence|ity|ness)\.$", s)))
    # em dash / semicolon density
    em = raw.count("—")
    semi = raw.count(";")
    # numbers with units
    units = len(re.findall(r"\b\d+(?:[.,]\d+)?\s?(?:°F|°C|%|percent|in|inch|dB|m²|years?|square foot)\b", "\n".join(body_paras)))
    # comma-separated triad density per 100 words
    return {
        "n_sections": len(sections),
        "body_paragraphs": len(body_paras),
        "body_words": n_words,
        "sentences": len(all_sents),
        "sent_len_mean": round(sum(lens) / max(1, len(lens)), 1),
        "sent_len_sd": round((sum((x - sum(lens) / max(1, len(lens))) ** 2 for x in lens) / max(1, len(lens))) ** 0.5, 1),
        "sent_len_min": min(lens) if lens else 0,
        "sent_len_max": max(lens) if lens else 0,
        "pct_sent_lt_12w": round(100.0 * sum(1 for x in lens if x < 12) / max(1, len(lens)), 1),
        "pct_opens_determiner": det_open,
        "pct_opens_green": green_open,
        "pct_opens_research": research_open,
        "hedged_sentences": hedge_sents,
        "hedged_pct": round(100.0 * hedge_sents / max(1, len(all_sents)), 1),
        "transition_opening_sentences": trans_sents,
        "transition_pct": round(100.0 * trans_sents / max(1, len(all_sents)), 1),
        "first_person_sentences": first_person_sents,
        "first_person_pct": round(100.0 * first_person_sents / max(1, len(all_sents)), 1),
        "tricolon_sentences": tricolon,
        "tricolon_per_100w": round(100.0 * tricolon / max(1, n_words / 100.0), 1),
        "nominalised_endings": nominal_end,
        "em_dashes": em,
        "semicolons": semi,
        "semicolons_per_1k_words": round(1000.0 * semi / max(1, n_words), 1),
        "numeric_claims": units,
        "modality_verbs": sum(sum(1 for s in all_sents if m in s.lower()) for m in MODALS_CNT) // max(1, len(MODALS_CNT)),
    }


def per_section(raw):
    rows = []
    for i, (head, body) in enumerate(split_sections(raw), 1):
        ss = sentences(body)
        rows.append({
            "no": i,
            "heading": head,
            "words": len(re.findall(r"[A-Za-z0-9'’%°\-‑]+", body)),
            "sentences": len(ss),
            "mean_sent_len": round(sum(len(s.split()) for s in ss) / max(1, len(ss)), 1),
            "opening_words": " ".join(body.split()[:8]) if body else "",
            "last_sentence": ss[-1][:120] if ss else "",
        })
    return rows


if __name__ == "__main__":
    report = {}
    for doc_id, path in DOCS.items():
        raw = path.read_text()
        report[doc_id] = {"features": analyse(raw), "sections": per_section(raw)}
    (HERE / "local_features.json").write_text(json.dumps(report, indent=2, ensure_ascii=False))
    for doc_id, r in report.items():
        print("=====", doc_id)
        for k, v in r["features"].items():
            print(f"  {k:28s} {v}")
        for s in r["sections"]:
            print(f"  §{s['no']} w={s['words']:4d} s={s['sentences']:2d} len={s['mean_sent_len']:5.1f} "
                  f"open={s['opening_words'][:50]!r}")
