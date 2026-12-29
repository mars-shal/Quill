"""Generates long_turns.json: what the real api._chat_dispatch makes of a chat turn for each long
task, with the model and the web replaced by the same canned replies the Rust tests serve.

Run from the repository root:
    .venv/bin/python -I gui/quill-core/tests/fixtures/pipeline/gen_long_turns.py

Stood in for: the model (every persona answers from personas.json by its system prompt, through
the real Agent methods), search and page fetches (pages.json, at http://mock.test), the
embedder (the research fixtures' hashed bag of words), and the stores (dicts). Recorded: every
model call (the system prompt's start and the prompt), the reply `_chat_dispatch` returned or
the error it raised, and the ledger record of the write.
"""
import json
import os
import pathlib
import re
import sys
import tempfile
import types
import urllib.error

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(HERE.parent / "research"))
os.chdir(tempfile.mkdtemp(prefix="long-turns-"))
os.environ["QUILL_NONINTERACTIVE"] = "1"
os.environ["QUILL_GENERATIONS_PATH"] = str(pathlib.Path(os.getcwd()) / "generations.jsonl")
for name in ("QUILL_GAP_RESEARCH", "QUILL_HUMANIZE", "QUILL_CITATION_CHECK", "QUILL_CLAIM_JUDGE", "SURVEY_FORCE"):
    os.environ.pop(name, None)

import api  # noqa: E402
import components.orchestrator as orchestrator  # noqa: E402
import components.researchEngine as research_engine  # noqa: E402
import utilis.embeddings as embeddings  # noqa: E402
import utilis.model as model  # noqa: E402
from bag import BagEmbedder, vector  # noqa: E402

BASE = "http://mock.test"
PERSONAS = json.loads((HERE / "personas.json").read_text())
PAGES = json.loads((HERE / "pages.json").read_text())
HITS = [{"title": p["title"], "url": BASE + p["path"], "snippet": p["text"][:120].strip()} for p in PAGES]


class Embedder(BagEmbedder):
    def embed(self, texts):
        return [vector(t) for t in texts if t.strip()]

    def embed_one(self, text):
        if not text.strip():
            raise ValueError("nothing to embed: the text is blank")
        return vector(text)


class Db:
    """The sidecar's one store: every instance reads and writes the same keys."""

    data = {}

    def get(self, key, default=None):
        return self.data.get(key, default)

    def set(self, key, value):
        self.data[key] = value

    def delete(self, key):
        self.data.pop(key, None)

    def list_keys(self):
        return list(self.data)


STATE = {"calls": [], "writes": 0, "results": True, "searched": []}


def say(value):
    return value if isinstance(value, str) else json.dumps(value)


def persona(system, prompt):
    starts = system.startswith
    if starts("You are a reasoning agent responsible for routing"):
        return say(PERSONAS["routing"])
    if starts("You are a concept-understanding agent") or starts("You are a concept-merging agent"):
        return say(PERSONAS["sage"])
    if starts("You are an entity resolver"):
        return say(PERSONAS["entity"])
    if starts("You are a research planner"):
        return say(PERSONAS["plan"])
    if starts("You are a research agent"):
        return say(PERSONAS["scout"])
    if starts("You are a reasoning agent (Oracle)"):
        return say(PERSONAS["critique"] if prompt.startswith("Critique this document critically") else PERSONAS["oracle"])
    if starts("You are a fact-checking and plagiarism agent"):
        return say(PERSONAS["warden"])
    if starts("You are a planning agent"):
        return say(PERSONAS["planner"])
    if starts("You give concise, well-grounded explanations."):
        return PERSONAS["explain"]
    if starts("You are a writing agent"):
        STATE["writes"] += 1
        return PERSONAS["writer"][(STATE["writes"] - 1) % 2]
    return PERSONAS["fallback"]


class FakeAgent(model.Agent):
    """The real persona methods over a scripted `model`."""

    def __init__(self, provider=None):
        self._model = "test-model"
        self.protocol = "openai_chat"
        self._thinking_model = "think-model"
        self._writing_model = "write-model"

    def _resolve_model(self, name):
        return name or "test-model"

    def _resolve_thinking(self):
        return "think-model"

    def _resolve_writing(self):
        return "write-model"

    def model(self, prompt, model_name=None, system_prompt="", temperature=None, **kwargs):
        reply = persona(system_prompt, prompt)
        STATE["calls"].append({"system": system_prompt[:48], "prompt": prompt})
        return reply


def http_get(self, url, **kwargs):
    path = url[len(BASE):]
    for page in PAGES:
        if page["path"] == path:
            return f"<html><body><article><p>{page['text']}</p></article></body></html>".encode()
    raise urllib.error.HTTPError(url, 404, "not found", None, None)


def search(self, query):
    STATE["searched"].append(query)
    return list(HITS) if STATE["results"] else []


orchestrator.Agent = FakeAgent
orchestrator.SqliteDatabase = Db
research_engine.SqliteDatabase = Db
embeddings.Embedder.get = classmethod(lambda cls: Embedder())
research_engine.ResearchEngine.search = search
research_engine.ResearchEngine._openalex_hits = lambda self, query, limit=8: []
research_engine.ResearchEngine._http_get = http_get
research_engine.ResearchEngine._http_get_pdf = lambda self, url, deadline=None: http_get(self, url)
LEDGER = []
orchestrator.record_generation = lambda *a, **k: LEDGER.append(k)

DRAFT = "## Origins\n\nThe harbour cranes of Port Verdana were raised on the eastern quay in 1931 by the Harbour Authority.\n\n## Mechanism\n\nA steam winch drove a luffing jib on each of the cranes at Port Verdana."
TEMPLATE = "Use this format for the notes.\n\nAttached file: template.md\n# Meeting notes\n## Attendees\n## Decisions\n## Actions\n--- end of template.md ---"
MEETING = "The Port Verdana crane meeting was held on the eastern quay. " * 16
SURVEY = "".join(f"# Section {i}\n\nSome words about section {i}.\n\n" for i in range(1, 202))
MOTION = "# Motion detector alarm system\n\nNotes.\n\n# Passive infrared sensor design\n\nNotes.\n\n# Microcontroller signal debouncing logic\n\nNotes.\n\n# Siren relay and battery power\n\nNotes.\n\n# Installation wiring and testing\n\nNotes."

CASES = [
    {"name": "write", "task": "WRITE", "question": "Write about the harbour cranes of Port Verdana.", "draft": ""},
    {"name": "write from a draft", "task": "WRITE", "question": "Write about the harbour cranes of Port Verdana.", "draft": DRAFT},
    {"name": "write with no sources", "task": "WRITE", "question": "Write about the harbour cranes of Port Verdana.", "draft": "", "results": False},
    {"name": "critique", "task": "CRITIQUE", "question": "Critique my piece on the harbour cranes of Port Verdana.", "draft": ""},
    {"name": "research", "task": "RESEARCH", "question": "What do we know about the harbour cranes of Port Verdana?", "draft": ""},
    {"name": "research deep", "task": "RESEARCH", "question": "What do we know about the harbour cranes of Port Verdana?", "draft": "", "variant": "deep"},
    {"name": "explain with no draft", "task": "EXPLAIN", "question": "Why were the harbour cranes of Port Verdana built?", "draft": ""},
    {"name": "template rewrite", "task": "REWRITE", "question": "Use this format for the notes.", "full": TEMPLATE, "draft": MEETING, "template": True},
    {"name": "rewrite", "task": "REWRITE", "question": "Rework the harbour cranes piece for schoolchildren.", "draft": DRAFT},
    {"name": "survey too large", "task": "WRITE", "question": "Survey the document.", "draft": SURVEY, "concept_mode": "survey"},
    {"name": "unrelated prompt", "task": "WRITE", "question": "Write a thesis about the Stadio dei Marmi in Rome.", "draft": MOTION},
]

out = []
for case in CASES:
    Db.data.clear()
    STATE.update(calls=[], writes=0, results=case.get("results", True), searched=[])
    LEDGER.clear()
    question = case["question"]
    full = case.get("full", question)
    outline = ""
    if case.get("template"):
        from utilis.attachments import extract_attachment_outline
        outline = extract_attachment_outline(full)
    # The router appends the effort instruction to the turn's text, except on the template path.
    task_text = full if case.get("template") else full + api._VARIANT_INSTRUCTIONS.get(case.get("variant", "balanced"), "")
    record = {"name": case["name"], "task": case["task"], "question": full, "draft": case["draft"],
              "variant": case.get("variant", "balanced"), "concept_mode": case.get("concept_mode", "reference"),
              "results": case.get("results", True)}
    try:
        record["reply"] = api._chat_dispatch(
            {"protocol": "openai_chat", "base_url": BASE, "model": "test-model", "api_key": "k",
             "thinking_model": "think-model", "writing_model": "write-model"},
            case["task"], task_text, case["draft"], concept_mode=case.get("concept_mode", "reference"),
            question=question, variant=case.get("variant", "balanced"), template_outline=outline)
    except Exception as exc:  # the sidecar turns this into the turn's failure
        record["error"] = f"{type(exc).__name__}: {exc}"
        record["error_text"] = str(exc)
    record["calls"] = list(STATE["calls"])
    record["searched"] = list(STATE["searched"])
    record["ledger"] = [{k: v for k, v in entry.items() if k in ("task", "status", "sections", "words", "sources", "placeholders", "quality")} for entry in LEDGER]
    out.append(record)
    print(case["name"], "->", record.get("error") or {k: record["reply"].get(k) for k in ("task", "wrote_document")}, len(record["calls"]), "calls")

from utilis.passages import source_id  # noqa: E402

ids = {page["path"]: source_id(BASE + page["path"]) for page in PAGES}
(HERE / "long_turns.json").write_text(
    json.dumps({"base": BASE, "ids": ids, "turns": out}, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
