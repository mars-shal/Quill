"""Generate with the C6 readability profile + C6 editor + humaniser, then score."""
import json, os, re, sys, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
os.environ["QUILL_DB_PATH"] = str(HERE / "db" / "quill.db")
from dotenv import load_dotenv
load_dotenv("/home/marshall/Documents/projects/InProgress/Quill_New/.env", override=True)

from components.orchestrator import Task, _research_note, _evidence_of
from components.writingEngine import WritingEngine
from components.humanizer import Humanizer
from utilis.model import Agent
from edit_draft_c6 import edit

CORPUS = json.loads((HERE / "corpus.json").read_text())
CONCEPT = "green roofs as urban heat island mitigation"
PROMPT = ("Write a rigorous technical report on green roofs as a strategy for urban heat "
          "island mitigation. Cover the mechanism, measured cooling performance, design "
          "parameters, co-benefits, costs, policy and research gaps. Use the research "
          "corpus; do not invent citations or numbers.")
SCOPE = ["1. The urban heat island mechanism and why roofs matter",
         "2. How green roofs cool: evapotranspiration, albedo and insulation",
         "3. Measured cooling performance across climates",
         "4. Design parameters that change performance",
         "5. Co-benefits: stormwater, biodiversity, energy and air quality",
         "6. Costs, maintenance and lifecycle",
         "7. Policy instruments and adoption barriers",
         "8. Limitations, measurement uncertainty and research gaps"]


def cfg():
    return {"protocol": "openai_chat", "base_url": os.environ["OPENAI_BASE_URL"],
            "model": "openai/gpt-oss-120b", "thinking_model": "openai/gpt-oss-120b",
            "writing_model": "openai/gpt-oss-120b"}


def document():
    return {"unique_id": "v5", "title": "Green roofs as urban heat island mitigation",
            "markdown": "\n\n".join(f"# {h}" for h in SCOPE),
            "sections": [{"level": 1, "no": str(i + 1), "title": h, "blocks": [], "children": []}
                         for i, h in enumerate(SCOPE)]}


def quick(text):
    body = json.dumps({"text": re.sub(r"^#{1,6}\s*", "", text, flags=re.M)[:9000]}).encode()
    for i in range(8):
        req = urllib.request.Request("https://api.sloptotal.com/api/quick-score", data=body,
            headers={"Content-Type": "application/json", "User-Agent": "quill-v5/1"})
        try:
            with urllib.request.urlopen(req, timeout=90) as r:
                return json.load(r)
        except Exception as e:
            print("quick retry", i, getattr(e, "code", type(e).__name__), flush=True)
            time.sleep(30)
    return {}


def run(name):
    agent = Agent(cfg())
    profile = (HERE / "profile_c6.txt").read_text().strip()
    plan = Task._source_plan(document(), PROMPT)
    note = _research_note(CORPUS); evidence = _evidence_of(CORPUS)
    writer = WritingEngine(model=agent, style=profile,
                           words_per_section=260, max_words_per_section=400)
    started = time.time()
    text = writer.writer(plan, f"{CONCEPT}\n\nRESEARCH:\n{CORPUS['corpus']}", note, evidence=evidence)
    text = edit(agent, text)
    text, hreport = Humanizer(agent, threshold=0.3, max_paragraphs=8, rounds=2, batch_size=4).run(text)
    elapsed = round(time.time() - started, 1)
    (HERE / f"{name}.md").write_text(text)
    words = len(re.findall(r"[A-Za-z0-9'’.-]+", text))
    print(name, "written", words, elapsed, "s", flush=True)
    result = {"name": name, "profile": "profile_c6.txt", "words": words, "elapsed_s": elapsed,
              "gate": writer.last_gate, "humanize": hreport, "slop": None, "human": None}
    (HERE / f"{name}.json").write_text(json.dumps(result, indent=2))
    print(name, "quick human", result["human"], flush=True)


if __name__ == "__main__":
    run(sys.argv[1] if len(sys.argv) > 1 else "D1_c6profile")
