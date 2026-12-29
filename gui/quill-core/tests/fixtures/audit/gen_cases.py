"""Regenerates parity_cases.json, runs.json, documents.json and vectors.json: what the real
components/claimAudit.py and the api.py `_audit` handler make of the inputs below, with
the real MiniLM `Embedder` and the real `Agent.Quill` persona over a scripted
`Agent.model`.

The Rust port in gui/quill-core/src/audit.rs compares its own results with these.

  parity_cases.json  pure helpers: extract_claims, _parse_verdict, _judge_prompt
  runs.json          `audit()` scenarios, with judges and the model calls they made
  documents.json     `Handler._audit` scenarios: the stored records, the body, the reply
  vectors.json       text -> the MiniLM vector the Python embedder gave it

Offline: no provider, no network (HF_HUB_OFFLINE, the repo's local fastembed cache).
Run from anywhere:
    .venv/bin/python -I gui/quill-core/tests/fixtures/audit/gen_cases.py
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
WORK = tempfile.mkdtemp(prefix="audit-gen-")
os.chdir(WORK)  # the timing module writes logs under cwd
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["FASTEMBED_CACHE_DIR"] = str(ROOT / "build" / "fastembed-cache")
os.environ["QUILL_DB_PATH"] = os.path.join(WORK, "quill.db")

import numpy as np  # noqa: E402
from loguru import logger  # noqa: E402

logger.remove()

import api  # noqa: E402
from components import claimAudit as CA  # noqa: E402
from utilis.embeddings import Embedder  # noqa: E402
from utilis.model import Agent  # noqa: E402
from utilis.store import SqliteDatabase  # noqa: E402


class ScriptedAgent(Agent):
    """The real persona methods over a scripted `model`: `replies` answers each call in turn
    (an `{"error": ...}` item raises)."""

    def __init__(self, replies):
        self.replies = list(replies)
        self.calls = []
        self._thinking_model = "think-model"
        self._writing_model = "write-model"

    def _resolve_model(self, name):
        return "test-model"

    def model(self, prompt, model_name=None, system_prompt="", temperature=None):
        call = {"system": system_prompt, "prompt": prompt, "model": model_name or "test-model",
                "temperature": temperature}
        self.calls.append(call)
        reply = self.replies.pop(0)
        if isinstance(reply, dict):
            call["error"] = reply["error"]
            raise RuntimeError(reply["error"])
        call["reply"] = reply
        return reply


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
Embedder._instance = EMBEDDER  # what `audit(text, passages)` reaches through `Embedder.get()`

# --- pure helpers -----------------------------------------------------------------------

CLAIM_INPUTS = [
    {"markdown": "# Cooling\n\nGreen roofs reduce rooftop temperature by 5 C in summer. The annual cost of maintaining an intensive roof is high.\n\n# Policy\n\nToronto requires green roofs on new commercial buildings, and the bylaw applies to large roofs.\n"},
    {"markdown": ""},
    {"markdown": "   \n\n  \n"},
    {"markdown": "Preamble sentence that has plenty of words in it. Another sentence with enough words to count here."},
    {"markdown": "> A quoted block that should be skipped entirely because it starts with a marker.\n\n- A list item that should also be skipped even though it has many words in it.\n\n* Another bullet that is skipped for the very same reason as the dash one above.\n\n| a | table | row | that | is | skipped | for | sure |\n\n```\ncode fence that is skipped completely even with lots of words in the block\n```\n\n1. numbered one is skipped because of its prefix and not its length at all.\n\n2. numbered two is skipped as well because of its prefix and not its length.\n\n3. numbered three is skipped as well because of its prefix and not its length.\n\n4. numbered four is not skipped because only the first three numbers are listed."},
    {"markdown": "## Title ##\n\nA sentence under a heading with trailing hashes that has enough words.\n\n#NoSpace is not a heading but a paragraph that has more than eight words in it.\n\n####### seven hashes is not a heading either but a paragraph with enough words.\n\n#\n\n# \n\n###### Deep heading   \n\nSentence under the deepest heading level with enough words to be a claim."},
    {"markdown": "# Head\nbody sentence on the next line of the same block with enough words to count.\n\nSecond block under no new heading with plenty of words to be counted as one."},
    {"markdown": "Sentence one has the number 1,200 in it and also 3.5 and 12.5.3 and 2019 and a1b2 and 1,2,3 for good measure."},
    {"markdown": "The study (Smith et al., 2019) found that roofs cool cities [12] and later work (doi: 10.1234/abc.5) agreed (smith 2019) plus (Jones 1999a) and [1234] and [7]."},
    {"markdown": "Is this a question that has enough words in it to be a claim? This report covers the topic in plenty of detail for readers. In this section we describe it at length for you. We will now describe the method in some detail. This Document lists every step of the process in order. THIS PAPER argues that roofs matter a great deal for cities. A real claim with enough words to count as one in this test."},
    {"markdown": "Dr. Smith went home after the long meeting ended. He slept well! Did he really sleep that well?! Nobody knew for sure afterwards.  Spaces   and\nnewlines\nbetween words are collapsed into one single space."},
    {"markdown": "Non\u00a0breaking\u00a0space\u00a0sentence\u00a0has\u00a0enough\u00a0words\u00a0to\u00a0count. Second\u2003em\u2003space\u2003sentence\u2003has\u2003enough\u2003words\u2003to\u2003count.\u2028Line separator sentence has enough words to be counted here.\n\u00a0\nAfter a blank line with a no-break space there is another sentence with enough words.\n\x1c\nAfter a file separator line there is yet another sentence with enough words in it.\n\u3000\nIdeographic\u3000space\u3000sentence\u3000with\u3000enough\u3000words\u3000to\u3000be\u3000counted\u3000here."},
    {"markdown": "Mixed-case l\u2019apostrophe words don\u2019t split and neither do hyphen-ated or dotted.words in this sentence."},
    {"markdown": "# Section A\n\nFirst claim sentence has enough words to be counted. Second claim sentence has enough words to be counted. Third claim sentence has enough words to be counted.\n\n# Section B\n\nFourth claim sentence has enough words to be counted.", "max_claims": 2},
    {"markdown": "# Section A\n\nShort one. Another short. This sentence has exactly eight words in it.", "min_words": 8},
    {"markdown": "# Section A\n\nShort one. Another short. This sentence has exactly eight words in it.", "min_words": 2},
    {"markdown": "# Section A\n\nShort one. Another short. This sentence has exactly eight words in it.", "min_words": 0},
    {"markdown": "# Repeated\n\nThe same sentence appears twice with enough words. The same sentence appears twice with enough words."},
    {"markdown": "Text without any terminal punctuation but with enough words to count as a claim"},
    {"markdown": "Ellipsis... and trailing space .  Another one!  \n\n  Indented block that has enough words to count as a claim  ."},
]

VERDICT_REPLIES = [
    '{"verdict": "supported", "reason": "x"}',
    '{"verdict": "Contradicted"}',
    '{"verdict": " partial "}',
    '{"verdict": "not_found"}',
    '{"verdict": "maybe"}',
    '```json\n{"verdict": "contradicted", "reason": "The passage says costs are high."}\n```',
    "verdict: supported",
    'Verdict = "partial"',
    "The verdict is contradicted",
    "'verdict': 'not_found'",
    '{"verdict": null}\nverdict: supported',
    '{"verdict": 5}',
    "",
    "   ",
    "no json here at all",
    '{"verdict": "supported",}',
    "{'verdict': 'supported'}",
    '{"verdict": "supported" "reason": "x"}',
    'Sure! {"verdict": "partial", "reason": "ok"} hope that helps',
    '[{"verdict": "supported"}]',
    '"verdict": "supported"',
    "VERDICT:contradicted.",
    '{"Verdict": "supported"}',
    '{"verdict":"supported"',
    '{"verdict": "supported", "reason": "has {braces} inside"}',
    "verdict: supported_",
    "verdict: Not_Found",
    "verdict : partial extra words",
    '{"verdict": ["supported"]}',
    '{"reason": "x", "verdict": "contradicted"} {"verdict":"supported"}',
    "{verdict: supported}",
    "{verdict: 'partial'}",
    '{"verdict": "supported"} trailing words',
    'prefix {"verdict": "supported"',
    '{"verdict": "SUPPORTED"}',
    '{"verdict": "supported", "verdict": "partial"}',
    'The claim is partly right. verdict: "partial" because of the date.',
    "verdict=contradicted",
    "verdictsupported",
    "my verdict: unknown",
    "{}",
    "null",
    "42",
    '{"verdict": "contradicted"\n"reason": "no comma between the pairs"}',
]

SUPPORTS = [
    [],
    [{"passage_id": "p1", "source_id": "s1", "title": "A study", "url": "https://example.org/a", "text": "  Roofs cool buildings.  "}],
    [{"passage_id": "p1", "source_id": "", "title": "", "url": "", "text": "Only text"}],
    [{"passage_id": "p9", "source_id": "", "title": "Fallback id", "url": "", "text": "Falls back to the passage id"}],
    [{"title": "No ids", "text": "Neither id is there"}, {"source_id": "s2", "url": "https://example.org/b", "text": "Source and url only"}],
    [{"passage_id": f"p{i}", "source_id": f"s{i}", "title": f"Title {i}", "url": f"https://example.org/{i}", "text": f"Text number {i}."} for i in range(1, 6)],
    [{"passage_id": "p1", "source_id": "s1", "title": "T", "url": "", "text": None}, {"passage_id": "p2", "source_id": 7, "title": "T2", "url": "u", "text": 12}],
]


def judge_prompt_cases():
    cases = []
    for support in SUPPORTS:
        for claim, limit in (("  A claim with padding.  ", 3), ("Second claim", 1), ("Third", 0), ("Fourth", 10)):
            cases.append({"claim": claim, "support": support, "max_passages": limit,
                          "expect": CA._judge_prompt({"text": claim}, support, limit)})
    return cases


def pure_cases():
    claims = []
    for case in CLAIM_INPUTS:
        kwargs = {k: v for k, v in case.items() if k != "markdown"}
        claims.append({**case, "expect": CA.extract_claims(case["markdown"], **kwargs)})
    return {
        "extract_claims": claims,
        "parse_verdict": [{"reply": r, "expect": CA._parse_verdict(r)} for r in VERDICT_REPLIES],
        "judge_prompt": judge_prompt_cases(),
    }


# --- audit scenarios --------------------------------------------------------------------

PASSAGES = [
    {"id": "p1", "source_id": "s1", "title": "Field measurements", "url": "https://example.org/field",
     "text": "Green roofs reduce rooftop surface temperature by 5 degrees in summer, according to field measurements on several intensive roofs."},
    {"id": "p2", "source_id": "s2", "title": "A July study", "url": "https://example.org/july",
     "text": "A field study found that a green roof lowered the roof surface temperature by 5 degrees during July, compared with a conventional roof."},
    {"id": "p3", "source_id": "s3", "title": "Running costs", "url": "https://example.org/costs",
     "text": "The annual maintenance cost of an intensive green roof is high, because irrigation, weeding and inspections are needed every season."},
    {"id": "p4", "source_id": "s4", "title": "Toronto bylaw", "url": "https://example.org/bylaw",
     "text": "Toronto's municipal bylaw requires green roofs on new commercial buildings above a minimum floor area."},
    {"id": "p5", "source_id": "s4", "title": "Toronto bylaw", "url": "https://example.org/bylaw",
     "text": "The bylaw applies to large roofs, and owners may pay a cash-in-lieu fee when installing a green roof is impractical."},
    {"id": "p6", "source_id": "s5", "title": "Extensive roofs", "url": "https://example.org/extensive",
     "text": "Extensive green roofs use shallow soil and hardy sedum plants, so they are lighter and cheaper than intensive roofs."},
    {"id": "p7", "source_id": "s6", "title": "Ballads", "url": "https://example.org/ballads",
     "text": "The medieval poet wrote ballads about knights and dragons in the courts of southern France."},
    {"id": "p8", "source_id": "s2", "title": "A July study", "url": "https://example.org/july",
     "text": "Stormwater runoff falls by half when a green roof absorbs rainfall before it reaches the drain."},
    {"id": "p9", "source_id": "s7", "title": "Blank", "url": "", "text": "   "},
    {"source_id": "s8", "title": "No passage id", "url": "https://example.org/noid",
     "text": "Intensive green roofs need irrigation and regular weeding, which keeps the annual maintenance cost high."},
    {"id": "p11", "title": "No source id", "text": "Roof gardens cool the roof surface by several degrees in the summer months."},
]

DRAFT = """# Cooling

Green roofs reduce rooftop surface temperature by 5 degrees in summer. The annual maintenance cost of an intensive green roof is high every season. Why do roofs matter for cities and their residents in summer?

# Policy

Toronto requires green roofs on new commercial buildings through a municipal bylaw. The bylaw applies to large roofs and owners may pay a cash-in-lieu fee. This section describes the policy in more detail for readers.

## Stormwater

Stormwater runoff falls by 60 percent when a green roof absorbs rainfall. Bananas orbit the moon every Tuesday according to the lunar survey committee. Extensive green roofs use shallow soil and are cheaper than intensive roofs.
"""

VERDICT_BY_TEXT = {
    "Toronto requires green roofs on new commercial buildings through a municipal bylaw.": "supported",
    "The annual maintenance cost of an intensive green roof is high every season.": "contradicted",
    "Green roofs reduce rooftop surface temperature by 5 degrees in summer.": "something else",
    "Extensive green roofs use shallow soil and are cheaper than intensive roofs.": "partial",
    "The bylaw applies to large roofs and owners may pay a cash-in-lieu fee.": None,
}


def audit_scenario(name, markdown, passages, judge=None, **options):
    seen = []

    def callback(claim, support):
        seen.append({"claim": claim["id"], "support": support})
        answer = judge.get(claim["text"])
        if answer == "raise":
            raise RuntimeError("judge failed")
        return answer

    report = CA.audit(markdown, passages, embedder=EMBEDDER, judge=callback if judge is not None else None, **options)
    return {"name": name, "kind": "audit", "markdown": markdown, "passages": passages,
            "options": options, "judge": judge, "judged": seen, "expect": report}


def agent_scenario(name, markdown, passages, replies, **options):
    agent = ScriptedAgent(replies)
    report = CA.audit(markdown, passages, embedder=EMBEDDER, judge=CA.judge_with_agent(agent), **options)
    return {"name": name, "kind": "agent", "markdown": markdown, "passages": passages,
            "options": options, "calls": agent.calls, "expect": report}


def scenarios():
    out = [
        audit_scenario("defaults", DRAFT, PASSAGES),
        audit_scenario("a high threshold", DRAFT, PASSAGES, support_threshold=0.8),
        audit_scenario("one passage per claim", DRAFT, PASSAGES, top_k=1),
        audit_scenario("no lexical gate", DRAFT, PASSAGES, min_overlap=0.0),
        audit_scenario("a strict lexical gate", DRAFT, PASSAGES, min_overlap=0.9),
        audit_scenario("no passages", DRAFT, []),
        audit_scenario("no claims", "# Heading\n\nToo short.", PASSAGES),
        audit_scenario("a judge overrules", DRAFT, PASSAGES, judge=VERDICT_BY_TEXT),
        audit_scenario("a judge that raises", DRAFT, PASSAGES,
                       judge={t: "raise" for t in VERDICT_BY_TEXT}),
        audit_scenario("a judge with nothing to judge", DRAFT, PASSAGES[6:7], judge=VERDICT_BY_TEXT),
        audit_scenario("passages that are not usable", DRAFT, [PASSAGES[8], {"id": "p0"}, {"id": 5, "source_id": 6, "text": "Green roofs reduce rooftop surface temperature by 5 degrees."}]),
        audit_scenario("a claim with several numbers", "# Numbers\n\nGreen roofs lowered the surface temperature by 5 degrees on 12 of the 1,200 roofs. Another claim sentence with plenty of words but no digits at all in it.",
                       [{"id": "n1", "source_id": "sn1", "text": "Green roofs lowered the surface temperature by 5 degrees on 12 of the 1200 roofs in the study."},
                        {"id": "n2", "source_id": "sn2", "text": "Green roofs lowered the surface temperature by 5 degrees on 12 roofs in the study."}]),
        agent_scenario("the agent judge", DRAFT, PASSAGES, [
            '{"verdict": "supported", "reason": "x"}', "no json here", {"error": "provider down"},
            '```json\n{"verdict": "contradicted"}\n```', "verdict: partial", '{"verdict": "unknown"}',
            '{"verdict": "not_found"}', '{"verdict": "supported"}']),
    ]
    return out


# --- the sidecar's _audit handler -------------------------------------------------------

class Reply:
    """What `Handler._audit` writes: the status and the JSON body."""

    def _json(self, status, payload):
        self.status, self.payload = status, payload


def handler_scenario(name, body, records):
    db = SqliteDatabase()
    for key, value in records.items():
        db.set(key, value)
    reply = Reply()
    api.Handler._audit(reply, body)
    return {"name": name, "body": body, "records": records, "status": reply.status, "expect": reply.payload}


def filler(chars):
    line = "Short filler line. "
    return (line * (chars // len(line) + 1))[:chars]


def documents():
    research = {"passages": PASSAGES}
    other = {"passages": [PASSAGES[0], PASSAGES[3]]}
    cases = [
        handler_scenario("research only", {"text": DRAFT, "document_id": "doc1"}, {"research:doc1": research}),
        handler_scenario("written wins over research", {"text": DRAFT, "document_id": "doc2"},
                         {"written:doc2": other, "research:doc2": research}),
        handler_scenario("written without passages falls back to research", {"text": DRAFT, "document_id": "doc3"},
                         {"written:doc3": {"text": "x"}, "research:doc3": research}),
        handler_scenario("nothing stored", {"text": DRAFT, "document_id": "doc4"}, {}),
        handler_scenario("no document id", {"text": DRAFT}, {"research:doc1": research}),
        handler_scenario("a padded document id", {"text": DRAFT, "document_id": "  doc1  "}, {"research:doc1": research}),
        handler_scenario("a draft that is too short", {"text": DRAFT[:60] + "   ", "document_id": "doc1"}, {}),
        handler_scenario("a draft of exactly 80 characters", {"text": ("x" * 79 + "."), "document_id": "doc1"}, {"research:doc1": research}),
        handler_scenario("a draft of 79 characters", {"text": ("x" * 78 + "."), "document_id": "doc1"}, {}),
        handler_scenario("non-object passages are dropped", {"text": DRAFT, "document_id": "doc5"},
                         {"research:doc5": {"passages": ["junk", 5, None, PASSAGES[0], PASSAGES[3]]}}),
        handler_scenario("an empty research record falls back to written", {"text": DRAFT, "document_id": "doc6"},
                         {"written:doc6": {"passages": "not a list"}, "research:doc6": {}}),
        handler_scenario("a written record without a list and no research", {"text": DRAFT, "document_id": "doc7"},
                         {"written:doc7": {"passages": {"a": 1}}}),
        handler_scenario("a draft past 40000 characters is cut", {
            "text": filler(39_950) + " The annual maintenance cost of an intensive green roof is high and keeps growing every year. Toronto requires green roofs on new commercial buildings through a municipal bylaw.",
            "document_id": "doc1"}, {"research:doc1": research}),
    ]
    return cases


def main():
    cases = pure_cases()
    runs = scenarios()
    docs = documents()
    vectors = {}
    for text, vector in sorted(EMBEDDER.vectors.items()):
        wanted = np.asarray(vector, dtype=np.float32)
        compact = [float(str(x)) for x in wanted]
        assert np.array_equal(np.asarray(compact, dtype=np.float32), wanted), text
        vectors[text] = compact
    # No score may sit on a threshold or a rounding edge, or float32 noise in Rust could tip it.
    claims = [c["text"] for c in CA.extract_claims(DRAFT)]
    edges, rounding = [], []
    for claim in claims:
        for passage in PASSAGES:
            if passage["text"].strip():
                score = Embedder.similarity(EMBEDDER.embed_one(claim), EMBEDDER.embed_one(passage["text"]))
                edges += [abs(score - 0.55), abs(score - 0.8)]
                rounding.append(abs((score * 1000) % 1 - 0.5) / 1000)
    print("closest score to a threshold:", min(edges), "to a rounding edge:", min(rounding))
    assert min(edges) > 1e-6 and min(rounding) > 5e-7  # float32 noise in Rust stays below 1.5e-7
    for name, value in (("parity_cases.json", cases), ("runs.json", runs), ("documents.json", docs), ("vectors.json", vectors)):
        (HERE / name).write_text(json.dumps(value, indent=None if name == "vectors.json" else 1,
                                            ensure_ascii=False, sort_keys=True) + "\n")
    print({k: len(v) for k, v in cases.items()}, "runs:", len(runs), "documents:", len(docs), "vectors:", len(vectors))


if __name__ == "__main__":
    main()
