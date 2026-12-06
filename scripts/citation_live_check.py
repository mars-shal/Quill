"""Live check of the citation scheme: a real model, stubbed research.

The search backends are unreliable from this machine, so the research half of
the pipeline is stubbed out. Everything that matters here is real: the planner
sees the document-type rules, the writer is handed the numbered list, the body
cites it, the references are appended, and the structure gate passes.
"""
import os
import sys
import types
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
os.environ.setdefault("QUILL_DB_PATH", "/tmp/opencode/citation-live.db")
os.environ.setdefault("QUILL_GENERATIONS_PATH", "/tmp/opencode/citation-live.jsonl")
os.environ.setdefault("QUILL_CITATION_CHECK", "1")

from dotenv import load_dotenv

load_dotenv(Path(__file__).resolve().parent.parent / ".env", override=True)

import components.orchestrator as O  # noqa: E402
from components.writingEngine import WritingEngine  # noqa: E402

_plans = []
_real_planner = WritingEngine.planner


def _record_planner(self, research_prompt):
    plan = _real_planner(self, research_prompt)
    _plans.append(plan)
    return plan


WritingEngine.planner = _record_planner

_plans_written = []
_real_writer = WritingEngine.writer


def _record_writer(self, sections, *args, **kwargs):
    _plans_written.append(sections)
    return _real_writer(self, sections, *args, **kwargs)


WritingEngine.writer = _record_writer

SOURCES = [
    {
        "title": "Green roofs for stormwater management in temperate cities",
        "doi": "10.1016/j.jenvman.2020.111",
        "url": "https://doi.org/10.1016/j.jenvman.2020.111",
        "is_pdf": True, "year": 2020, "venue": "Journal of Environmental Management",
    },
    {
        "title": "Urban heat island mitigation with cool roofs",
        "url": "https://example.org/uhi-cool-roofs",
        "is_pdf": True, "year": 2019, "venue": "Building and Environment",
    },
    {
        "title": "Green roof stormwater retention in Chicago",
        "url": "https://example.org/chicago-stormwater",
        "is_pdf": False, "year": 2018, "venue": "Journal of Hydrology",
    },
    {
        "title": "Cooling performance of vegetated roofs measured in Toronto",
        "url": "https://example.org/toronto-cooling",
        "is_pdf": True, "year": 2021, "venue": "Urban Climate",
    },
]

CORPUS = (
    "Green roofs retain stormwater on the roof and release it slowly, so the "
    "peak flow into a municipal storm sewer falls. Measured surface cooling "
    "reaches 45 W per square metre in temperate cities, and a vegetated roof "
    "cuts building cooling electricity use by roughly twelve per cent in "
    "typical office towers. Toronto measured the largest flux reductions in "
    "low-rise districts, while high-rise towers saw the strongest effect. "
    "Substrate depth of five to seven centimetres balances water availability "
    "against heat removal. Chicago's storm-water manual records a seventy-five "
    "per cent retention rate for a one-inch storm on a green roof. "
) * 6

O.ResearchEngine = lambda agent, **kw: types.SimpleNamespace(
    run=lambda concept, uid="", prompt="": {
        "corpus": CORPUS,
        "pages": [], "passages": [], "quality": 0.9, "relevant_pages": 4,
        "low_research": False, "sources": list(SOURCES),
        "evidence": {"pdf_sources": 3, "source_count": 4,
                     "passage_count": 4, "min_pdf_sources": 6},
        "summary": {},
    },
    min_research_quality=0.3, min_pdf_sources=6,
)
O.ConceptEngine = lambda agent, concept_mode: types.SimpleNamespace(
    run=lambda doc, prompt_hint="": {"concept": "green roofs as urban heat island mitigation"})
O.Humanizer = lambda agent: types.SimpleNamespace(run=lambda text, h=None: (text, None))
O.PlagiarismEngine = lambda agent=None: types.SimpleNamespace(
    run=lambda text, sources=None, unique_id=None: {"score": 92, "verdict": "clean"})

task = O.Task.__new__(O.Task)
task.database = types.SimpleNamespace(
    get=lambda key: ({"unique_id": "cite-live", "title": "Green roofs",
                      "kind": "report", "markdown": "# Green roofs\n\nx"} if key == "cite-live" else {}),
    set=lambda key, value: None,
)
task.agent = O.Agent({
    "protocol": "openai_chat",
    "base_url": os.environ.get("OPENAI_BASE_URL", ""),
    "model": os.environ.get("LLM_MODEL", ""),
    "thinking_model": os.environ.get("QUILL_THINKING_MODEL", ""),
    "writing_model": os.environ.get("QUILL_WRITING_MODEL", ""),
    "max_output_tokens": 900,
})
task.sessions = types.SimpleNamespace(
    create=lambda *a, **k: {"id": "s", "name": "n"},
    save=lambda *a, **k: None,
)

result = task.Write(
    "Write a technical report on green roofs as a strategy for urban heat "
    "island mitigation.",
    "cite-live", document_type="report", token_saving=False, humanize=False,
)

markdown = str(result.get("markdown") or "")
print("=" * 70)
print("STRUCTURE:", result.get("structure"))
print("REFERENCES:", result.get("references"))
print("CITATIONS:", (result.get("citations") or {}).get("summary"))
print("=" * 70)

import re  # noqa: E402

print("=" * 70)
print("PLAN SECTIONS:")
for plan in _plans:
    for section in (plan.get("sections") or []):
        print("  -", section.get("title"), "|", str(section.get("claim"))[:50])
print("PLAN THE WRITER GOT:")
for plan in _plans_written:
    print("  ", str(plan)[:600])
print("DOCUMENT HEADINGS:")
for line in markdown.splitlines():
    if line.startswith("#"):
        print("  ", line[:80])
print("=" * 70)

citations = re.findall(r"\[(\d{1,3})\]", markdown)
print("inline citations found:", citations)
print("unclosed brackets:", markdown.count("[") - markdown.count("]"))
print("parenthetical fragments:", re.findall(r"\([A-Z][^()]{0,40}", markdown)[:5])
print("=" * 70)
print(markdown[:2500])
