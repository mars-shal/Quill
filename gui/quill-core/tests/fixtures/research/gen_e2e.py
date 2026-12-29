"""Regenerates e2e.json: the real Python `ResearchEngine.run` driven through
scripted replies, so the Rust engine can be compared with it end to end.

Everything outside the engine is stood in for with the same canned data the Rust
test serves from local mock servers:
  * the model: `Agent.model` answers each persona from a queue (the real
    `Agent.Scout` / `Agent.Oracle` wrap it, so their parsing runs),
  * search: `ResearchEngine.search` answers from a function of the query,
  * pages and PDFs: `_http_get` / `_http_get_pdf` answer from a table by path,
  * embeddings: a hashed bag of words, the same function in both languages.
It records the calls the engine made (prompts, queries, fetched paths), the
payload `run` returned and the pages it kept. URLs are written against
`http://mock.test`; the Rust test points them at its mock server and recomputes
the source ids, which hash the URL.

Run from the repository root:
    .venv/bin/python -I gui/quill-core/tests/fixtures/research/gen_e2e.py
"""

import base64
import json
import os
import pathlib
import re
import sys
import tempfile
import urllib.error

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(ROOT))
os.chdir(tempfile.mkdtemp(prefix="research-e2e-"))
os.environ["QUILL_NONINTERACTIVE"] = "1"
os.environ.pop("QUILL_GAP_RESEARCH", None)

from components.researchEngine import ResearchEngine  # noqa: E402
from utilis.model import Agent  # noqa: E402

BASE = "http://mock.test"
sys.path.insert(0, str(HERE))
from bag import BagEmbedder  # noqa: E402


class Db:
    def __init__(self):
        self.data = {}

    def get(self, key, default=None):
        return self.data.get(key, default)

    def set(self, key, value):
        self.data[key] = value


class FakeAgent(Agent):
    """The real persona methods over a scripted `model`."""

    def __init__(self, replies):
        self.queues = {k: list(v) for k, v in replies.items()}
        self.calls = []
        self._thinking_model = "think-model"

    def _resolve_model(self, name):
        return "test-model"

    def model(self, prompt, model_name=None, system_prompt="", temperature=None):
        kind = ("entity" if "entity resolver" in system_prompt else
                "plan" if "research planner" in system_prompt else
                "scout" if "You are a research agent" in system_prompt else
                "oracle" if "(Oracle)" in system_prompt else "needs")
        reply = self.queues[kind].pop(0)
        self.calls.append({"kind": kind, "prompt": prompt, "system": system_prompt,
                           "model": model_name or "test-model", "reply": reply})
        return reply


def sample_pdf(lines):
    """The one-page PDF `convert.rs`'s tests draw: each line is its own text line."""
    content = "BT /F1 12 Tf 14 TL 72 720 Td\n" + "".join(f"({line}) Tj T*\n" for line in lines) + "ET"
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R "
        "/Resources << /Font << /F1 5 0 R >> >> >>",
        f"<< /Length {len(content)} >>\nstream\n{content}\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    pdf = b"%PDF-1.4\n"
    offsets = []
    for index, obj in enumerate(objects):
        offsets.append(len(pdf))
        pdf += f"{index + 1} 0 obj\n{obj}\nendobj\n".encode()
    xref = len(pdf)
    pdf += f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode()
    for offset in offsets:
        pdf += f"{offset:010} 00000 n \n".encode()
    pdf += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return pdf


def html(title, body, junk=True):
    furniture = ("<nav>Menu Home About</nav><script>var tracking = 1;</script>"
                 "<aside>Related links</aside>") if junk else ""
    tail = "<footer>Copyright notice</footer><noscript>enable scripts</noscript>" if junk else ""
    return (f"<html><head><title>{title}</title><style>p {{ margin: 0 }}</style></head>"
            f"<body>{furniture}<h1>{title}</h1>{body}{tail}</body></html>")


def hit(title, path, snippet):
    return {"title": title, "path": path, "snippet": snippet}


# --------------------------------------------------------------------------
# scenarios
# --------------------------------------------------------------------------

VERDANA_PDF_LINES = [
    "Port Verdana crane report",
    "The harbour cranes of Port Verdana were installed between 1952 and 1961.",
    "Each crane lifted 40 tonnes and the quay carried six cranes in total.",
    "The Port Verdana Harbour Authority reported annual throughput figures for the cranes.",
    "Maintenance records show the cranes were refurbished in 1988 and again in 2004.",
    "The report compares crane capacity at Port Verdana with neighbouring harbours.",
]


def verdana():
    pages = {
        "/wiki/verdana-cranes": html("Port Verdana harbour cranes", (
            "<p>The harbour cranes of Port Verdana lifted cargo onto ships from the 1950s. "
            "Port Verdana is a harbour town &amp; the cranes stood on its quay.</p>"
            "<p>History of the cranes: built in 1952 and extended in 1961 by the harbour authority.</p>")),
        "/pages/authority": html("Port Verdana Harbour Authority history", (
            "<p>The Port Verdana Harbour Authority ordered six cranes. The history of the harbour "
            "cranes shows steady growth in cargo handled at Port Verdana.</p>")),
        "/pages/stats": html("Crane statistics for Port Verdana", (
            "<p>Statistics and data on the harbour cranes of Port Verdana: capacity, throughput and "
            "annual lifts. The study of crane capacity at Port Verdana covers 1952 to 2004.</p>")),
        "/pages/ads": html("Crane rental offers", "<p>Cheap crane rental near you. Call now.</p>"),
        "/docs/verdana-cranes.pdf": {"pdf": VERDANA_PDF_LINES},
    }
    hits = [
        hit("Port Verdana harbour cranes - Wikipedia", "/wiki/verdana-cranes",
            "The harbour cranes of Port Verdana and their history"),
        hit("Port Verdana Harbour Authority history", "/pages/authority",
            "History of the Port Verdana Harbour Authority and its cranes"),
        hit("Crane statistics for Port Verdana", "/pages/stats",
            "Statistics for the harbour cranes of Port Verdana"),
        hit("Crane rental offers", "/pages/ads", "Cheap crane rental near you"),
        hit("Port Verdana harbour cranes archive", "/pages/missing",
            "The archive of Port Verdana harbour cranes"),
    ]
    pdf_hits = [hit("Port Verdana crane report (PDF)", "/docs/verdana-cranes.pdf",
                    "Technical report on the Port Verdana harbour cranes")]

    def search(query):
        low = query.lower()
        if "filetype:pdf" in low:
            return pdf_hits
        return hits if "verdana" in low else []

    return {
        "name": "verdana",
        "concept": "the harbour cranes of Port Verdana",
        "prompt": "Write a short history of the harbour cranes of Port Verdana",
        "options": {"max_iterations": 3, "pages_per_query": 4, "max_pages_total": 12,
                    "dork": True, "dork_queries": 1, "min_pdf_sources": 1},
        "replies": {
            "entity": ['{"entity": "Port Verdana", "ambiguous": false}'],
            "plan": [json.dumps({"strategies": [
                {"level": 1, "query": "harbour cranes history", "goal": "history",
                 "sub_queries": [{"level": 2, "query": "crane construction engineering", "goal": "mechanism"}]},
                {"level": 1, "query": "<key milestone event> Unified or Extracted Concept:", "goal": "junk"},
                {"level": 1, "query": "Port Verdana crane capacity statistics data", "goal": "evidence"},
            ]})],
            "scout": ['{"status": "done", "summary": "The Port Verdana cranes are well covered."}'],
        },
        "search": search, "pages": pages,
    }


def marlow():
    """A subject the web barely covers: every page is thin, so the rescue rounds run."""
    pages = {
        "/p/one": html("Cape Marlow lighthouse", "<p>A short note on Cape Marlow.</p>", junk=False),
        "/p/two": html("Cape Marlow lighthouse keepers", "<p>Weather and tides near the cape.</p>", junk=False),
        "/p/three": html("Cape Marlow lighthouse tours", "<p>Opening hours and tickets.</p>", junk=False),
    }
    hits = [
        hit("Cape Marlow lighthouse", "/p/one", "Cape Marlow lighthouse overview"),
        hit("Cape Marlow lighthouse keepers", "/p/two", "Cape Marlow lighthouse keepers and weather"),
        hit("Cape Marlow lighthouse tours", "/p/three", "Cape Marlow lighthouse tours"),
    ]

    def search(query):
        return hits if "marlow" in query.lower() and "filetype:pdf" not in query.lower() else []

    return {
        "name": "marlow",
        "concept": "the lighthouse of Cape Marlow",
        "prompt": "",
        "options": {"max_iterations": 2, "pages_per_query": 3, "max_pages_total": 6,
                    "dork": True, "dork_queries": 2, "min_pdf_sources": 2},
        "replies": {
            "entity": ['{"entity": "Cape Marlow", "ambiguous": false}'],
            "plan": [json.dumps({"strategies": [
                {"level": 1, "query": "lighthouse history", "goal": "history"}]})],
            "scout": [
                json.dumps({"status": "needs_user_input", "questionnaire": [
                    "When was the lighthouse built in Cape Marlow?",
                    "Which lighthouse do you mean, the old one or the new one?",
                    "How much detail do you want on the keepers?"]}),
                json.dumps({"status": "needs_user_input", "questionnaire": [
                    "Which lighthouse do you mean exactly, the old one or the new one?"]}),
            ],
            "oracle": [
                json.dumps({"thoughts": "need keepers", "decision": "continue_research",
                            "next_queries": ["Cape Marlow lighthouse keepers log"]}),
                json.dumps({"thoughts": "try phrasing", "decision": "continue_research",
                            "next_queries": ["", "Cape Marlow beacon light history"]}),
                json.dumps({"thoughts": "rescue", "decision": "continue_research", "next_queries": []}),
                "not json at all",
            ],
        },
        "search": search, "pages": pages,
    }


def drifting():
    """News about a different decade: no entity resolves, quality is low and the
    corpus is dominated by 2024-2026, so the rescue rounds and the drift gate run."""
    news = " ".join(f"In {year} the club announced a new sponsorship, ticket prices and a kit launch."
                    for year in (2024, 2025, 2025, 2026) for _ in range(6))
    pages = {f"/news/{i}": html(f"Stadium news {i}", f"<p>{news} Edition {i}.</p>", junk=False)
             for i in range(1, 4)}
    hits = [hit(f"Stadium news {i}", f"/news/{i}", "Latest stadium news about the old stadium demolition")
            for i in range(1, 4)]

    def search(query):
        low = query.lower()
        if low.startswith("stadio vecchio") or "filetype:pdf" in low:
            return []
        return hits if "stadium" in low else []

    return {
        "name": "drifting",
        "concept": "the demolition of the old stadium",
        "prompt": "Write about the demolition of the old stadium",
        "options": {"max_iterations": 2, "pages_per_query": 3, "max_pages_total": 5,
                    "dork": False, "dork_queries": 0, "min_pdf_sources": 0},
        "replies": {
            "entity": ['{"entity": "Stadio Vecchio", "ambiguous": false}'],
            "plan": ["not even json"],
            "scout": ['{"status": "done", "summary": "Looks fine."}'],
            "oracle": [json.dumps({"thoughts": "rephrase", "decision": "continue_research",
                                   "next_queries": ["old stadium demolition history 1968", "   "]})],
        },
        "search": search, "pages": pages,
    }


# --------------------------------------------------------------------------
# the run
# --------------------------------------------------------------------------

def run(scenario):
    pages = scenario["pages"]
    events, searched, fetched = [], {}, []

    def search(query):
        events.append(["search", query])
        found = scenario["search"](query)
        searched[query] = found
        return [{"title": h["title"], "url": BASE + h["path"], "snippet": h["snippet"][:300]} for h in found][:8]

    def body(path):
        entry = pages.get(path)
        if entry is None:
            raise urllib.error.HTTPError(BASE + path, 404, "not found", None, None)
        return sample_pdf(entry["pdf"]) if isinstance(entry, dict) else entry.encode()

    def http_get(url, **kwargs):
        path = url[len(BASE):]
        events.append(["get", path])
        fetched.append(path)
        return body(path)

    def http_get_pdf(url, deadline=None):
        return http_get(url)

    agent = FakeAgent(scenario["replies"])
    engine = ResearchEngine(agent=agent, embedder=BagEmbedder(), db=Db(), use_questionary=False,
                            **scenario["options"])
    engine.search = search
    engine._openalex_hits = lambda query, limit=8: []  # the Rust mock answers `{"results": []}`
    engine._http_get = http_get
    engine._http_get_pdf = http_get_pdf
    payload = engine.run(scenario["concept"], "doc-1", prompt=scenario["prompt"])
    # What the scripted queue gave, in call order, so the Rust provider mock replays it.
    return {
        "name": scenario["name"],
        "concept": scenario["concept"],
        "prompt": scenario["prompt"],
        "options": scenario["options"],
        "site": {
            "search": {q: [{"title": h["title"], "path": h["path"], "snippet": h["snippet"]} for h in found]
                       for q, found in searched.items()},
            "pages": {path: ({"pdf_b64": base64.b64encode(sample_pdf(e["pdf"])).decode()} if isinstance(e, dict)
                             else {"html": e}) for path, e in pages.items()},
        },
        "python": {
            "llm": [{k: c[k] for k in ("kind", "prompt", "system", "model", "reply")} for c in agent.calls],
            "events": events,
            "payload": payload,
            "stored": engine.db.get("research:doc-1") == json.loads(json.dumps(payload)),
            "last_pages": engine.last_pages,
        },
    }


def main():
    out = [run(verdana()), run(marlow()), run(drifting())]
    (HERE / "e2e.json").write_text(json.dumps(out, ensure_ascii=False, indent=1, default=str))
    for case in out:
        p = case["python"]["payload"]
        print(case["name"], "llm calls", len(case["python"]["llm"]), "events", len(case["python"]["events"]),
              "pages", len(p["pages"]), "quality", p["quality"], "relevant", p["relevant_pages"],
              "low", p["low_research"], "rescue", p["rescue_rounds"], "iters", p["iterations"],
              "status", p["status"], "pdf", p["evidence"]["pdf_sources"])


if __name__ == "__main__":
    main()
