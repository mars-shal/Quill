"""Regenerate A2/C2 from one corpus, persist everything, then score with SlopTotal."""
import json, os, re, threading, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
os.environ["QUILL_DB_PATH"] = str(HERE / "db" / "quill.db")
os.environ["QUILL_GAP_RESEARCH"] = "0"
from dotenv import load_dotenv
load_dotenv("/home/marshall/Documents/projects/InProgress/Quill_New/.env", override=True)

from components.orchestrator import Task, _research_note, _evidence_of
from components.researchEngine import ResearchEngine
from components.writingEngine import WritingEngine, NATURAL_VOICE_STYLE
from components.humanizer import Humanizer
from utilis.model import Agent

CONCEPT = "green roofs as urban heat island mitigation"
PROMPT = (
    "Write a rigorous technical report on green roofs as a strategy for urban heat "
    "island mitigation. Cover the mechanism, measured cooling performance, design "
    "parameters, co-benefits, costs, policy and research gaps. Use the research "
    "corpus; do not invent citations or numbers."
)
SCOPE = [
    "1. The urban heat island mechanism and why roofs matter",
    "2. How green roofs cool: evapotranspiration, albedo and insulation",
    "3. Measured cooling performance across climates",
    "4. Design parameters that change performance",
    "5. Co-benefits: stormwater, biodiversity, energy and air quality",
    "6. Costs, maintenance and lifecycle",
    "7. Policy instruments and adoption barriers",
    "8. Limitations, measurement uncertainty and research gaps",
]
VOICE = (HERE / "voice_profile.txt").read_text().strip()

def agent_cfg():
    return {"protocol":"openai_chat","base_url":os.environ["OPENAI_BASE_URL"],
            "model":"openai/gpt-oss-120b","thinking_model":"openai/gpt-oss-120b",
            "writing_model":"openai/gpt-oss-120b"}

def document():
    return {"unique_id":"style-rescore","title":"Green roofs as urban heat island mitigation",
            "markdown":"\n\n".join(f"# {h}" for h in SCOPE),
            "sections":[{"level":1,"no":str(i+1),"title":h,"blocks":[],"children":[]} for i,h in enumerate(SCOPE)]}

def research(agent):
    engine = ResearchEngine(agent=agent, use_questionary=False, max_iterations=2,
                            pages_per_query=4, max_pages_total=16, dork=False)
    started = time.time()
    result = engine.run(CONCEPT, unique_id="style-rescore", prompt=PROMPT)
    result["_elapsed_s"] = round(time.time()-started, 1)
    (HERE / "corpus.json").write_text(json.dumps(result))
    return result

def quick(text):
    body = json.dumps({"text": re.sub(r"^#{1,6}\s*", "", text, flags=re.M)[:9000]}).encode()
    for attempt in range(5):
        req = urllib.request.Request("https://api.sloptotal.com/api/quick-score", data=body,
            headers={"Content-Type":"application/json","User-Agent":"quill-exp/1"})
        try:
            with urllib.request.urlopen(req, timeout=90) as r:
                return json.load(r)
        except Exception as exc:
            print("score retry", attempt, getattr(exc, "code", type(exc).__name__), flush=True)
            time.sleep(20)
    return {}

def write_one(name, voice, research_payload, results):
    agent = Agent(agent_cfg())
    plan = Task._source_plan(document(), PROMPT)
    note = _research_note(research_payload)
    evidence = _evidence_of(research_payload)
    style = NATURAL_VOICE_STYLE + ("\n\nVOICE AND MOVEMENT:\n" + VOICE if voice else "")
    writer = WritingEngine(model=agent, style=style)
    started = time.time()
    text = writer.writer(plan, f"{CONCEPT}\n\nRESEARCH:\n{research_payload['corpus']}", note, evidence=evidence)
    humanize = None
    if voice:
        text, humanize = Humanizer(agent, threshold=0.3, max_paragraphs=8, rounds=2, batch_size=4).run(text)
    elapsed = round(time.time()-started, 1)
    (HERE / f"{name}.md").write_text(text)
    results[name] = {"words": len(re.findall(r"[A-Za-z0-9']+", text)),
                     "elapsed_s": elapsed, "gate": writer.last_gate,
                     "humanize": humanize, "markdown": text}
    print(name, "written", elapsed, "s", writer.last_gate, flush=True)

agent = Agent(agent_cfg())
print("researching…", flush=True)
research_payload = research(agent)
print("corpus", len(research_payload.get("corpus") or ""),
      "pages", research_payload.get("relevant_pages"), "quality", research_payload.get("quality"), flush=True)
if int(research_payload.get("relevant_pages") or 0) == 0:
    print("retrying research with dork lane", flush=True)
    engine = ResearchEngine(agent=agent, use_questionary=False, max_iterations=2,
                            pages_per_query=4, max_pages_total=16, dork=True)
    research_payload = engine.run(CONCEPT, unique_id="style-rescore-2", prompt=PROMPT)
    (HERE / "corpus.json").write_text(json.dumps(research_payload))
    print("corpus2", len(research_payload.get("corpus") or ""),
          "pages", research_payload.get("relevant_pages"), flush=True)

if len(research_payload.get("corpus") or "") < 800 or int(research_payload.get("relevant_pages") or 0) == 0:
    print("research still too thin; refusing to score a halt stub", flush=True)
    raise SystemExit(2)

results = {}
threads = [threading.Thread(target=write_one, args=("A2_natural", False, research_payload, results)),
           threading.Thread(target=write_one, args=("C2_voice", True, research_payload, results))]
for t in threads: t.start()
for t in threads: t.join()

for name in ("A2_natural", "C2_voice"):
    if results[name]["words"] < 80:
        print(name, "blocked, not scoring", flush=True)
        continue
    q = quick(results[name]["markdown"])
    results[name]["slop"] = q.get("score")
    results[name]["human"] = round(100-q["score"], 1) if q.get("score") is not None else None
    (HERE / "scores.json").write_text(json.dumps({k:{kk:vv for kk,vv in v.items() if kk!="markdown"} for k,v in results.items()}, indent=2))
    print(name, "slop", results[name]["slop"], "human", results[name]["human"], flush=True)
    time.sleep(10)
print("done", flush=True)
