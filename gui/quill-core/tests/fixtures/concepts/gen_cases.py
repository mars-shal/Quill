"""Regenerates parity_cases.json, runs.json and vectors.json: what the real
components/conceptEngine.py (with the real `Agent.Sage` / `Agent.MergeConcepts` personas
over a scripted `Agent.model`, and the real MiniLM `Embedder`) makes of the inputs below.

The Rust port in gui/quill-core/src/concepts.rs compares its own results with these.

  parity_cases.json  pure helpers: placeholders, Sage replies, flatten, source headings
  runs.json          engine scenarios: input, the model calls the Python made (system
                     prompt, prompt, reply) and the payload it returned
  vectors.json       text -> the MiniLM vector the Python embedder gave it, so the Rust
                     tests need no ONNX

Offline: no provider, no network (HF_HUB_OFFLINE, the repo's local fastembed cache).
Run from anywhere:
    .venv/bin/python -I gui/quill-core/tests/fixtures/concepts/gen_cases.py
"""

import json
import os
import pathlib
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(ROOT))
os.chdir(tempfile.mkdtemp(prefix="concepts-gen-"))  # the timing module writes logs under cwd
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["FASTEMBED_CACHE_DIR"] = str(ROOT / "build" / "fastembed-cache")

import numpy as np  # noqa: E402
from loguru import logger  # noqa: E402

logger.remove()

from components import conceptEngine as CE  # noqa: E402
from components.conceptEngine import ConceptEngine  # noqa: E402
from utilis import model as M  # noqa: E402
from utilis.embeddings import Embedder  # noqa: E402
from utilis.model import Agent  # noqa: E402


class ScriptedAgent(Agent):
    """The real persona methods over a scripted `model`: `responder(system, prompt)` gives
    the reply, or raises to fail the call."""

    def __init__(self, responder):
        self.responder = responder
        self.calls = []
        self._thinking_model = "think-model"
        self._writing_model = "write-model"

    def _resolve_model(self, name):
        return "test-model"

    def model(self, prompt, model_name=None, system_prompt="", temperature=None):
        call = {"system": system_prompt, "prompt": prompt, "model": model_name or "test-model"}
        self.calls.append(call)
        try:
            call["reply"] = self.responder(system_prompt, prompt)
        except RuntimeError as error:
            call["error"] = str(error)
            raise
        return call["reply"]


class Recorder:
    """The real Embedder, remembering every vector it hands out."""

    def __init__(self):
        self.real = Embedder()
        self.vectors = {}

    def embed(self, texts, batch_size=32):
        items = [str(t) for t in texts if t and str(t).strip()]
        missing = list(dict.fromkeys(t for t in items if t not in self.vectors))
        if missing:
            for text, vector in zip(missing, self.real.embed(missing)):
                self.vectors[text] = vector
        return [self.vectors[t] for t in items]

    def embed_one(self, text):
        return self.embed([text])[0]

    def similarity(self, a, b):
        return Embedder.similarity(a, b)


EMBEDDER = Recorder()
USED = set()


class Db:
    def __init__(self):
        self.rows = {}

    def set(self, key, value):
        self.rows[key] = value


def sage(concept, confidence=0.8):
    return json.dumps({"concept": concept, "confidence": confidence})


# --- pure helpers -----------------------------------------------------------------------

PLACEHOLDERS = [
    "", "   ", "<UNIFIED OR EXTRACTED CONCEPT>", "<anything>", "Unified or extracted concept",
    "unified_or_extracted_concept", "Concept", "THE CONCEPT", "core-concept", "N/A", "n.a.",
    "None", "null", "Unknown", "TBD", "to do", "TODO", "Water extraction on Mars",
    "concepts", "concept of water", "<", "a <b>", "none of the above", "merged concept!",
]

SAGE_REPLIES = [
    ('{"concept": "Water ice mining", "confidence": 0.7}', "", 0.0),
    ('{"concept": "Water ice mining"}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": null}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": 7}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": -3}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": "0.25"}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": "high"}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": true}', "", 0.0),
    ('{"concept": "Water ice mining", "confidence": [1]}', "", 0.0),
    ('{"concept": null, "confidence": 0.9}', "", 0.0),
    ('{"concept": null, "confidence": 0.9}', "the master", 1.0),
    ('{"confidence": 0.9}', "the master", 1.0),
    ('{"concept": "", "confidence": 0.9}', "", 0.0),
    ('{"concept": "<MERGED CONCEPT>", "confidence": 0.9}', "the master", 1.0),
    ('{"concept": "<MERGED CONCEPT>", "confidence": 0.9}', "", 1.0),
    ('{"concept": "Concept", "confidence": 0.9}', "fallback", 0.4),
    ('{"concept": {"name": "Wrapped name", "summary": "x"}, "confidence": 0.6}', "", 0.0),
    ('{"concept": {"summary": "Wrapped summary"}, "confidence": 0.6}', "", 0.0),
    ('{"concept": {"name": "  ", "text": "Wrapped text"}, "confidence": 0.6}', "", 0.0),
    ('{"concept": {"other": "x"}, "confidence": 0.6}', "fb", 0.5),
    ('{"concept": 42, "confidence": 0.6}', "", 0.0),
    ('{"concept": "Extra keys ignored", "confidence": 0.6, "notes": [1, 2]}', "", 0.0),
    ("Plain text answer about regolith", "", 0.0),
    ("  Plain text with spaces  ", "", 0.0),
    ("", "the master", 1.0),
    ("", "", 0.0),
    ("None", "anchor", 0.7),
    ('"just a json string"', "", 0.0),
    ("[1, 2, 3]", "", 0.0),
    ("42", "", 0.0),
    ('{"concept": "Unicode: caf\u00e9 \u2014 water", "confidence": 0.5}', "", 0.0),
]

TREES = [
    [],
    [{"no": 1, "title": " Intro ", "path": "1", "blocks": [{"content": " First. "}, "  second  ", {"content": ""}, {"content": None}, 5, None, {"kind": "x"}], "children": [
        {"no": "1.1", "title": "Sub", "path": "1.1", "blocks": [{"content": "Deep text."}]},
        {"no": None, "title": None, "blocks": None, "children": [{"title": "Grandchild", "blocks": ["only string"]}]},
    ]}, {"title": "Second", "blocks": []}],
    [{"title": "A", "blocks": [{"content": "x" * 5000}, {"content": "y" * 3000}]}],
    [{"title": "Unicode \u00e9", "no": 2.5, "path": None, "blocks": [{"content": "caf\u00e9 \u2014 naïve text\n\nsecond"}]}],
    ["not a dict", 3, None, {"title": "Kept"}],
    [{"title": "Child holder", "children": "not a list"}],
    [{"title": "Tab\tTitle\n", "no": True}],
]

HEADING_CASES = [
    ("Demolition of the Stadium of Rome", [{"title": "Demolition of the Stadium of Rome"}]),
    ("Demolition of the Stadium of Rome", [{"title": "Stadium Demolition in Rome today"}]),
    ("Extracting water ice from Martian regolith", [{"title": "Overview"}, {"title": "Terrain"}]),
    ("AD 70", [{"title": "AD 70"}]),
    ("Nineteenth century municipal water policy", [{"title": "Municipal water supply"}]),
    ("Water ice extraction", [{"title": "", "concept": "Ice extraction from water"}]),
    ("Water ice extraction", [{"title": "", "concept": ""}]),
    ("Water ice extraction", []),
    ("", [{"title": "Anything"}]),
    ("water water water", [{"title": "water"}]),
    ("Ice ice baby forever", [{"title": "Forever ice"}, {"title": "Other"}]),
    ("Regolith heating methods compared", [{"title": "Compared methods of regolith heating, in depth"}]),
]


def pure_cases():
    return {
        "placeholder": [{"value": v, "expect": M._is_concept_placeholder(v)} for v in PLACEHOLDERS],
        "sage": [
            {"reply": r, "fallback": f, "confidence": c,
             "expect": (lambda s: {"concept": s.concept, "confidence": s.confidence})(
                 M._sage_concept(r, fallback=f, confidence=c))}
            for r, f, c in SAGE_REPLIES
        ],
        "flatten": [{"sections": t, "expect": [list(row) for row in ConceptEngine(agent=object(), embedder=object(), database=Db())._flatten(t)]} for t in TREES],
        "source_heading": [
            {"concept": c, "sections": s, "expect": ConceptEngine._is_source_heading(c, s)}
            for c, s in HEADING_CASES
        ],
    }


# --- engine scenarios -------------------------------------------------------------------

MARS = "Extracting water ice from Martian regolith"
OVERVIEW = ("Water ice mixed into Martian regolith can be extracted by heating the soil and capturing "
            "the vapour, giving settlers drinking water and rocket propellant.")
HEATING = ("Microwave and resistive heating drive water out of frozen regolith at moderate "
           "temperatures, and the vapour is condensed in a cold trap.")
PASTA = ("Boil the pasta for nine minutes in salted water, then toss it with olive oil, garlic "
         "and fresh basil.")
POETRY = ("The medieval poet wrote ballads about knights, dragons and unrequited love in the "
          "courts of southern France.")
MINING = ("Ice mining on Mars relies on drilling into subsurface ice deposits near the poles and "
          "melting the ice into liquid water for storage.")
STORAGE = ("Extracted water must be stored in insulated tanks to prevent it freezing again in the "
           "cold Martian night.")


def block(text):
    return {"type": "paragraph", "content": text}


def mars_tree(unique_id="doc-mars", title="Mars Resource Notes"):
    return {
        "unique_id": unique_id,
        "title": title,
        "sections": [
            {"no": 1, "title": "Overview", "path": "1", "blocks": [block(OVERVIEW)], "children": [
                {"no": "1.1", "title": "Heating methods", "path": "1.1", "blocks": [block(HEATING)]},
            ]},
            {"no": 2, "title": "Cooking", "path": "2", "blocks": [block(PASTA)]},
            {"no": 3, "title": "Empty section", "path": "3", "blocks": []},
            {"no": 4, "title": "Poetry", "path": "4", "blocks": [block(POETRY)]},
            {"no": 5, "title": "Ice mining", "path": "5", "blocks": [block(MINING)]},
            {"no": 6, "title": "Storage", "path": "6", "blocks": [block(STORAGE)]},
        ],
    }


def section_title(prompt):
    return prompt.split("PROMPT 1:\n", 1)[1].split("\n\nPROMPT 2:", 1)[0] if "PROMPT 1:" in prompt else prompt


def standard_responder(seed_reply=None, merge_fail=False):
    """Sage answers `Concept of <title>`; a call whose two prompts are the same text is the
    seed call and gets `seed_reply`; merges answer `<master> (+n)` unless told to fail."""

    def respond(system, prompt):
        if "concept-merging" in system:
            if merge_fail:
                raise RuntimeError("merge call failed")
            master = prompt.split("MASTER CONCEPT:\n", 1)[1].split("\n\nSUPPORTING", 1)[0]
            return sage(f"{master} (+{prompt.count(chr(10) + '- ')})", 0.9)
        if "Fold the new concept" in prompt:
            return sage("Folded: " + prompt.split("NEW CONCEPT: ", 1)[1].split("\n", 1)[0], 0.6)
        first = section_title(prompt)
        if seed_reply is not None and "\n\nPROMPT 2:\n" in prompt and prompt.split("PROMPT 2:\n", 1)[1] == first:
            return seed_reply
        return sage(f"Concept of {first}", 0.7)

    return respond


SEED = sage(MARS, 0.95)


def run_scenario(name, parsed, hint, responder, **options):
    agent = ScriptedAgent(responder)
    db = Db()
    engine = ConceptEngine(agent=agent, embedder=EMBEDDER, database=db, **options)
    payload = engine.run(parsed, prompt_hint=hint)
    return {
        "name": name,
        "kind": "run",
        "parsed": parsed,
        "hint": hint,
        "options": options,
        "calls": agent.calls,
        "expect": payload,
        "stored": sorted(db.rows),
    }


def synth_scenario(name, title, sections, seed, responder, **options):
    agent = ScriptedAgent(responder)
    engine = ConceptEngine(agent=agent, embedder=EMBEDDER, database=Db(), **options)
    report = engine.synthesize(title, sections, seed_concept=seed)
    return {"name": name, "kind": "synthesize", "title": title, "sections": sections,
            "seed": seed, "options": options, "calls": agent.calls, "expect": report}


def merge_scenario(name, seed, concepts, responder, title=""):
    agent = ScriptedAgent(responder)
    engine = ConceptEngine(agent=agent, embedder=EMBEDDER, database=Db())
    master, confidences = engine._merge_tree(seed, concepts, title)
    return {"name": name, "kind": "merge_tree", "seed": seed, "concepts": concepts, "title": title,
            "calls": agent.calls, "expect": {"master": master, "confidences": confidences}}


def row(title, concept, similarity, covered=False, confidence=0.7):
    return {"path": "", "no": "", "title": title, "concept": concept, "confidence": confidence,
            "covered": covered, "seed_similarity": similarity, "extracted": not covered, "text_chars": 10}


def scenarios():
    out = []
    out.append(run_scenario("mars", mars_tree(), "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED)))
    out.append(run_scenario("mars survey", mars_tree("doc-survey"), "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED), concept_mode="survey"))
    out.append(run_scenario("top n of one", mars_tree("doc-top1"), "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED), concept_top_n=1))
    out.append(run_scenario("rank cap of two", mars_tree("doc-cap2"), "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED), rank_top_k=2))
    out.append(run_scenario("no prompt", mars_tree("doc-noprompt"), "   ", standard_responder(SEED)))
    out.append(run_scenario("no unique id", mars_tree(""), "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED)))
    out.append(run_scenario("seed equals title", mars_tree("doc-title", title=MARS),
                            "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED)))
    out.append(run_scenario("seed is a schema echo", mars_tree("doc-echo"),
                            "Write about extracting water ice from Martian regolith",
                            standard_responder(sage("<UNIFIED OR EXTRACTED CONCEPT>", 0.5))))
    out.append(run_scenario("seed is plain text", mars_tree("doc-plain"),
                            "Write about extracting water ice from Martian regolith",
                            standard_responder("Water ice extraction on Mars")))
    out.append(run_scenario("merge call fails", mars_tree("doc-mergefail"),
                            "Write about extracting water ice from Martian regolith",
                            standard_responder(SEED, merge_fail=True)))
    heading_tree = mars_tree("doc-heading")
    heading_tree["sections"][0]["title"] = "Extracting water ice from regolith"

    def heading_responder(system, prompt):
        if "concept-merging" in system:
            return sage("Extracting water ice from regolith", 0.9)
        return standard_responder(SEED)(system, prompt)

    out.append(run_scenario("master is a source heading", heading_tree,
                            "Write about extracting water ice from Martian regolith", heading_responder))
    out.append(run_scenario("nothing relevant", {"unique_id": "doc-none", "title": "Cooking", "sections": [
        {"no": 1, "title": "Pasta", "blocks": [block(PASTA)]},
        {"no": 2, "title": "Poetry", "blocks": [block(POETRY)]}]},
        "Write about extracting water ice from Martian regolith", standard_responder(SEED)))

    many = [f"Concept {i}: {w}" for i, w in enumerate(
        "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quebec".split())]
    out.append(merge_scenario("merge: nothing", "the seed", [], standard_responder()))
    out.append(merge_scenario("merge: nothing, no seed", "", ["", ""], standard_responder()))
    out.append(merge_scenario("merge: one concept wins over the seed", "the seed", ["only one"], standard_responder()))
    out.append(merge_scenario("merge: three", "the seed", ["a one", "b two", "c three"], standard_responder(), "Doc title"))
    out.append(merge_scenario("merge: duplicates and blanks", "the seed", ["x", "", "x", "y"], standard_responder()))
    out.append(merge_scenario("merge: no seed anchors on the first", "", ["first one", "second one"], standard_responder()))
    out.append(merge_scenario("merge: seventeen fold in three levels", "the seed", many, standard_responder()))
    out.append(merge_scenario("merge: nine leave a single left over", "the seed", many[:9], standard_responder()))
    out.append(merge_scenario("merge: failing batch folds pairwise", "the seed", ["p", "q", "r"],
                              standard_responder(merge_fail=True), "Doc title"))
    out.append(merge_scenario("merge: failing batch folds pairwise, no title", "the seed", ["p", "q"],
                              standard_responder(merge_fail=True)))

    def echo(system, prompt):
        return sage("<MERGED CONCEPT>", 0.3) if "concept-merging" in system else sage("never", 0.1)

    out.append(merge_scenario("merge: a schema echo restates the master", "the seed", ["p", "q"], echo))

    def empty_concept(system, prompt):
        if "concept-merging" in system:
            return sage("", 0.3)
        return sage("Pairwise " + prompt.split("NEW CONCEPT: ", 1)[1].split("\n", 1)[0], 0.4)

    out.append(merge_scenario("merge: an empty master falls back to pairwise", "", ["p", "q", "r"], empty_concept))

    def blank_pairwise(system, prompt):
        if "concept-merging" in system:
            raise RuntimeError("no")
        return "<MERGED CONCEPT>"

    out.append(merge_scenario("merge: a blank pairwise answer keeps the master", "", ["p", "q", "r"], blank_pairwise))

    sections = [
        row("A", "alpha concept", 0.9), row("B", "beta concept", 0.8), row("C", "gamma concept", 0.7),
        row("D", "off topic", 0.4), row("E", "covered one", 0.95, covered=True),
        row("F", "  ", 0.85), row("G", "no score", None), row("H", "alpha concept", 0.65),
    ]
    out.append(synth_scenario("synthesize: floor and covered", "Doc", sections, "seed concept", standard_responder()))
    out.append(synth_scenario("synthesize: rank cap", "Doc", sections, "seed concept", standard_responder(), rank_top_k=2))
    out.append(synth_scenario("synthesize: floor raised", "Doc", sections, "", standard_responder(), relevance_floor=0.86))
    out.append(synth_scenario("synthesize: one concept, no merge call", "Doc", [row("A", "alpha concept", 0.9)],
                              "seed concept", standard_responder()))
    out.append(synth_scenario("synthesize: nothing selected, no title", "", [row("A", "alpha", 0.1)], "",
                              standard_responder()))
    out.append(synth_scenario("synthesize: nothing selected falls back to the title", "Doc title", [row("A", "alpha", 0.1)],
                              "", standard_responder()))
    return out


def main():
    cases = pure_cases()
    runs = scenarios()
    # Every vector must survive the trip through JSON as the same float32.
    vectors = {}
    for text, vector in sorted(EMBEDDER.vectors.items()):
        wanted = np.asarray(vector, dtype=np.float32)
        compact = [float(str(x)) for x in wanted]
        assert np.array_equal(np.asarray(compact, dtype=np.float32), wanted), text
        vectors[text] = compact
    # Thresholds must not sit on a rounding edge, or float32 noise in Rust could tip them.
    margins = []
    for run in runs:
        if run["kind"] != "run":
            continue
        for section in run["expect"]["sections"]:
            sim = section["seed_similarity"]
            if sim is not None:
                margins.append(abs(sim - 0.6))
    print("closest section to the 0.60 floor:", min(margins))
    assert min(margins) > 1e-3
    for name, value in (("parity_cases.json", cases), ("runs.json", runs), ("vectors.json", vectors)):
        (HERE / name).write_text(json.dumps(value, indent=None if name == "vectors.json" else 1,
                                            ensure_ascii=False, sort_keys=True) + "\n")
    print({k: len(v) for k, v in cases.items()}, "runs:", len(runs), "vectors:", len(vectors))


if __name__ == "__main__":
    main()
