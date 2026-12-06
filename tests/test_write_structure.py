"""The write path must carry the document type into the plan and the list.

A report written without the document-type rules comes out with seven thematic
chapters and none of the required headings, so the post-write structure gate
can only report the mismatch. And a body that invents its own citation
fragments -- "(Toronto bylaw)" -- cites nothing a reader can follow.

This test drives the orchestrator with stubbed research, planner and writer, so
it never touches the network or a model.
"""
import os
import sys
import types

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import components.orchestrator as O  # noqa: E402

RESULTS = []

SOURCES = [{
    "title": "Green roofs for stormwater management",
    "doi": "10.1016/j.jenvman.2020.111",
    "url": "https://doi.org/10.1016/j.jenvman.2020.111",
    "is_pdf": True, "year": 2020, "venue": "Journal of Environmental Management",
}]

PLAN = {"sections": [
    {"title": "Summary", "claim": "What the evidence shows."},
    {"title": "Context", "claim": "The background."},
    {"title": "Findings", "claim": "What the measurements show."},
    {"title": "Recommendations", "claim": "What to do."},
    {"title": "Next steps", "claim": "What happens next."},
]}


def check(name, cond, detail=""):
    RESULTS.append(bool(cond))
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


class _FakeModel:
    protocol = "test"
    _model = "test-model"

    def __init__(self):
        self.planner_prompt = ""
        self.body_prompts = []

    def atlas(self, prompt):
        self.planner_prompt = prompt
        return dict(PLAN)

    def Quill(self, prompt, temperature=None):
        self.body_prompts.append(prompt)
        return "Measured cooling reaches 45 W m-2 in temperate cities [1]. " * 12


class _FakeDb:
    def get(self, key):
        if key == "d1":
            return {"unique_id": "d1", "title": "T", "kind": "report",
                    "markdown": "# T\n\nx"}
        return {}

    def set(self, key, value):
        pass


def _run(model, document_type="report", prompt="Write a technical report on green roofs"):
    """One orchestrator write with the research, planner and writer stubbed."""
    original = (O.ResearchEngine, O.ConceptEngine, O.Humanizer, O.PlagiarismEngine)
    O.ResearchEngine = lambda agent, **kw: types.SimpleNamespace(
        run=lambda concept, uid="", prompt="": {
            "corpus": "Green roofs retain stormwater and cool buildings. " * 200,
            "pages": [], "passages": [], "quality": 0.9, "relevant_pages": 3,
            "low_research": False, "sources": list(SOURCES),
            "evidence": {"pdf_sources": 1, "source_count": 1,
                         "passage_count": 1, "min_pdf_sources": 6},
            "summary": {},
        },
        min_research_quality=0.3, min_pdf_sources=6,
    )
    O.ConceptEngine = lambda agent, concept_mode: types.SimpleNamespace(
        run=lambda doc, prompt_hint="": {"concept": "green roofs"})
    O.Humanizer = lambda agent: types.SimpleNamespace(run=lambda text, h=None: (text, None))
    O.PlagiarismEngine = lambda agent=None: types.SimpleNamespace(
        run=lambda text, sources=None, unique_id=None: {"score": 90, "verdict": "clean"})
    try:
        task = O.Task.__new__(O.Task)
        task.database = _FakeDb()
        task.agent = model
        task.sessions = types.SimpleNamespace(
            create=lambda *a, **k: {"id": "s", "name": "n"},
            save=lambda *a, **k: None,
        )
        return task.Write(prompt, "d1", document_type=document_type,
                          token_saving=True, humanize=False)
    finally:
        (O.ResearchEngine, O.ConceptEngine, O.Humanizer,
         O.PlagiarismEngine) = original


class _StubbornModel(_FakeModel):
    """A planner that ignores the required headings and invents its own."""

    def atlas(self, prompt):
        self.planner_prompt = prompt
        return {"sections": [
            {"title": "Summary", "claim": "What the evidence shows."},
            {"title": "Key Outcomes", "claim": "The measured outcomes."},
        ]}


class _UnreadableModel(_FakeModel):
    """A planner that answers with something the writer cannot read."""

    def atlas(self, prompt):
        self.planner_prompt = prompt
        return {"plan": "I could not produce JSON this time."}


def main() -> int:
    model = _FakeModel()
    result = _run(model)

    check("the planner sees the document-type rules",
          "DOCUMENT TYPE" in model.planner_prompt, model.planner_prompt[:120])
    check("the planner is told the required headings",
          "Summary" in model.planner_prompt and "Next steps" in model.planner_prompt,
          model.planner_prompt[:200])
    check("the writer sees the citation guide",
          any("CITATIONS:" in prompt for prompt in model.body_prompts),
          str(model.body_prompts[:1])[:120])
    check("the guide names the numbered source",
          any("[1] Green roofs for stormwater management" in prompt
              for prompt in model.body_prompts),
          str(model.body_prompts[:1])[:200])

    references = result.get("references") or {}
    check("a reference list is appended", references.get("appended") == 1, str(references))
    check("the appended entry carries its DOI",
          "https://doi.org/10.1016/j.jenvman.2020.111" in str(result.get("markdown")),
          str(result.get("markdown"))[:200])

    structure = result.get("structure") or {}
    check("the structure gate passes", structure.get("ok") is True, str(structure))
    check("no section is missing", structure.get("missing") == [], str(structure))
    check("references are not reported missing",
          structure.get("references_missing") is False, str(structure))

    # A short form has no reference section, so nothing is appended.
    short = _run(_FakeModel(), document_type="essay",
                 prompt="Write an essay about green roofs")
    check("an essay gets no reference list",
          "# References" not in str(short.get("markdown")),
          str(short.get("markdown"))[:200])
    check("an essay is not put through the structure gate",
          short.get("structure") is None, str(short.get("structure")))

    # A planner that ignores the required headings leaves the document short
    # of them, and the check that would report it runs only after the whole
    # document is written. The plan is repaired instead.
    stubborn = _run(_StubbornModel())
    stubborn_structure = stubborn.get("structure") or {}
    check("a plan that ignores the requirements is repaired",
          stubborn_structure.get("ok") is True, str(stubborn_structure))
    check("no section is missing after the repair",
          stubborn_structure.get("missing") == [], str(stubborn_structure))
    check("the planner's own section is kept",
          "Key Outcomes" in str(stubborn.get("markdown")),
          str(stubborn.get("markdown"))[:200])
    check("the repaired sections are written",
          all(f"# {name}" in str(stubborn.get("markdown"))
              for name in ("Context", "Findings", "Recommendations", "Next steps")),
          str(stubborn.get("markdown"))[:400])

    # A planner that answers with unreadable JSON used to leave the writer
    # with a generic outline -- Introduction, Historical background -- and the
    # document with none of the sections the genre needs.
    unreadable = _run(_UnreadableModel())
    unreadable_structure = unreadable.get("structure") or {}
    check("an unreadable plan still yields the required sections",
          unreadable_structure.get("ok") is True, str(unreadable_structure))
    check("the required sections are written after a bad plan",
          all(f"# {name}" in str(unreadable.get("markdown"))
              for name in ("Summary", "Context", "Findings",
                           "Recommendations", "Next steps")),
          str(unreadable.get("markdown"))[:400])

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
