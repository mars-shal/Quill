"""Score texts with SlopTotal's 23-engine web report endpoint.

The direct /api/quick-score endpoint has a daily quota; /api/web/analyze is the
endpoint the site itself uses and returns the calibrated 23-engine score.
"""
import json, re, sys, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "web_scores.json"
API = "https://api.sloptotal.com"
HEADERS = {
    "Content-Type": "application/json",
    "Origin": "https://sloptotal.com",
    "Referer": "https://sloptotal.com/",
    "User-Agent": "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/130 Safari/537.36",
}


def post(path, payload):
    req = urllib.request.Request(API + path, data=json.dumps(payload).encode(), headers=HEADERS)
    with urllib.request.urlopen(req, timeout=90) as r:
        return r.status, json.load(r)


def get(path):
    req = urllib.request.Request(API + path, headers=HEADERS)
    with urllib.request.urlopen(req, timeout=90) as r:
        return r.status, json.load(r)


def analyze(text, tries=6):
    body = re.sub(r"^#{1,6}\s*", "", text, flags=re.M)[:9000]
    for attempt in range(tries):
        try:
            status, data = post("/api/web/analyze", {"text": body, "fast": True})
            if status == 202 and data.get("ticket_id"):
                ticket = data["ticket_id"]
                for _ in range(40):
                    time.sleep(2)
                    st, tick = get(f"/api/queue/ticket/{ticket}")
                    if tick.get("report_id"):
                        return get(f"/api/report/{tick['report_id']}")[1]
                    if tick.get("status") in ("failed", "error"):
                        break
                continue
            report_id = data.get("report_id")
            if not report_id:
                print("no report id", data, flush=True)
                time.sleep(5)
                continue
            # The report is populated progressively: an immediate fetch can
            # return a provisional score that later doubles. Wait past the
            # 2-8 s analysis window, then require two identical readings.
            time.sleep(12)
            last = None
            for _ in range(20):
                st, report = get(f"/api/report/{report_id}")
                score = report.get("overall_score")
                if score is not None and score == last:
                    return report
                last = score
                time.sleep(4)
        except Exception as e:
            code = getattr(e, "code", type(e).__name__)
            print("retry", attempt, code, flush=True)
            time.sleep(20 if code == 429 else 5)
    return {}


def shape(text):
    body = re.sub(r"^#{1,6}\s*.*$", "", text, flags=re.M)
    paras = [p.strip() for p in re.split(r"\n\s*\n", body) if p.strip()]
    sents = [s.strip() for s in re.split(r"(?<=[.!?])\s+", " ".join(paras)) if s.strip()]
    lens = sorted(len(re.findall(r"[A-Za-z0-9'’.-]+", s)) for s in sents)
    return {"words": len(re.findall(r"[A-Za-z0-9'’.-]+", text)), "paragraphs": len(paras),
            "sent_median": lens[len(lens)//2] if lens else 0,
            "sent_p90": lens[int(len(lens)*0.9)] if lens else 0,
            "sent_max": lens[-1] if lens else 0}


def record(name, text):
    report = analyze(text)
    row = {"file": name, **shape(text)}
    if report:
        row.update(score=report.get("overall_score"), verdict=report.get("overall_verdict"),
                   engines_flagged=report.get("engines_flagged"),
                   engines_total=report.get("engines_total"),
                   report_id=report.get("id"),
                   engines=[{"name": e.get("engine_name"), "score": e.get("score"),
                             "verdict": e.get("verdict")}
                            for e in report.get("engine_results", [])])
        print(f"{name}: score={row['score']} human={round(100-row['score'],1)} "
              f"words={row['words']} flagged={row['engines_flagged']}/{row['engines_total']}", flush=True)
    else:
        row.update(score=None, verdict="blocked")
        print(f"{name}: blocked", flush=True)
    scores = json.loads(OUT.read_text()) if OUT.exists() else {}
    scores[name] = row
    OUT.write_text(json.dumps(scores, indent=2))
    time.sleep(3)


if __name__ == "__main__":
    args = sys.argv[1:]
    if args and args[0] == "--papers":
        for f in sorted((HERE / "papers" / "md").glob("p*.md")):
            record(f"paper_{f.stem}", f.read_text())
    else:
        for name in args:
            record(name, (HERE / name).read_text())
