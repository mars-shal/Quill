"""Score Markdown reports with SlopTotal quick-score, paced, and record local shape.

Usage: python score_batch.py A2_natural.md C2_voice.md C3_v2.md ...
Results merge into hosted_scores.json.
"""
import json, re, sys, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "hosted_scores.json"


def shape(text: str) -> dict:
    body = re.sub(r"^#{1,6}\s*.*$", "", text, flags=re.M)
    paras = [p.strip() for p in re.split(r"\n\s*\n", body) if p.strip()]
    sents = [s.strip() for s in re.split(r"(?<=[.!?])\s+", " ".join(paras)) if s.strip()]
    lens = sorted(len(re.findall(r"[A-Za-z0-9'’.-]+", s)) for s in sents)
    def pct(p):
        return lens[min(len(lens) - 1, int(len(lens) * p))] if lens else 0
    return {
        "words": len(re.findall(r"[A-Za-z0-9'’.-]+", text)),
        "paragraphs": len(paras),
        "sentences": len(sents),
        "sent_median": pct(0.5),
        "sent_p90": pct(0.9),
        "sent_max": lens[-1] if lens else 0,
        "over35_pct": round(100 * sum(1 for n in lens if n > 35) / len(lens), 1) if lens else 0.0,
        "citations_pct": round(100 * sum(1 for s in sents if re.search(r"\([A-Z][^)]*\d{4}[a-z]?\)", s)) / len(sents), 1) if sents else 0.0,
        "paren_pct": round(100 * sum(1 for s in sents if "(" in s) / len(sents), 1) if sents else 0.0,
    }


def quick(text: str) -> dict:
    body = json.dumps({"text": re.sub(r"^#{1,6}\s*", "", text, flags=re.M)[:9000]}).encode()
    req = urllib.request.Request(
        "https://api.sloptotal.com/api/quick-score", data=body,
        headers={"Content-Type": "application/json", "User-Agent": "quill-batch/1"},
    )
    with urllib.request.urlopen(req, timeout=90) as r:
        return json.load(r)


def main() -> None:
    names = sys.argv[1:]
    scores = json.loads(OUT.read_text()) if OUT.exists() else {}
    for name in names:
        path = HERE / name
        if not path.exists():
            print(f"{name}: missing", flush=True)
            continue
        text = path.read_text()
        row = {"file": name, **shape(text)}
        for attempt in range(10):
            try:
                q = quick(text)
                row.update(slop=q.get("score"), verdict=q.get("verdict"),
                           confidence=q.get("confidence"), raw=q)
                print(f"{name}: slop={row['slop']} human={round(100-row['slop'],1) if row['slop'] is not None else None} "
                      f"words={row['words']} paras={row['paragraphs']}", flush=True)
                break
            except Exception as e:
                code = getattr(e, "code", type(e).__name__)
                print(f"{name}: retry {attempt} {code}", flush=True)
                time.sleep(45 if code == 429 else 15)
        else:
            row.update(slop=None, verdict="blocked")
            print(f"{name}: blocked", flush=True)
        scores[name] = row
        OUT.write_text(json.dumps(scores, indent=2))
        time.sleep(20)
    print("saved", OUT, flush=True)


if __name__ == "__main__":
    main()
