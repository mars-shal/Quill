"""Generate the parity fixtures for `quill_core::writing` from the real Python modules.

Run from the repo root (no network, no model: pure functions and a scripted agent):

    .venv/bin/python -I gui/quill-core/tests/fixtures/writing/gen_cases.py

Writes next to this file:

* `unit.json`: each deterministic function of `components/writingEngine.py`,
  `utilis/grounding.py` and the orchestrator's plan helpers, with the arguments and the exact
  result the Python returned;
* `runs.json`: whole writing runs. Each scenario scripts the Agent's replies, runs the real
  `WritingEngine` (with the same `Task._write` composition around it), and records the prompts
  sent in order, the drafts emitted, the chat stream's stage events (through `api._sink`, the
  sidecar's own log tap), the control events, the document and the run metadata;
* `ledger.json`: the generation ledger's records.

Inputs are fixed texts plus a seeded fuzz, so re-running reproduces the same files. The
embedder is a deterministic bag-of-words stand-in that `tests/fixtures.rs` mirrors in Rust.
"""

from __future__ import annotations

import json
import os
import random
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT))
os.environ.pop("GROUNDING_PROFILE", None)
os.environ.pop("QUILL_MIN_SECTION_SUPPORT", None)
os.environ["QUILL_GENERATIONS_PATH"] = str(Path(tempfile.mkdtemp()) / "generations.jsonl")
os.environ["QUILL_APP_VERSION"] = "0.35.8"
os.environ.pop("QUILL_TELEMETRY_PROMPT", None)

from loguru import logger  # noqa: E402

from utilis import timing  # noqa: E402

timing._configured = True  # no log files, no stdout mirror
logger.remove()

import api  # noqa: E402
from components import orchestrator as orch  # noqa: E402
from components import writingEngine as we  # noqa: E402
from components.references import (  # noqa: E402
    append_references, build_references, citation_guide,
)
from components.structure import ensure_sections, validate  # noqa: E402
from components.writing_profiles import default_writing_profile  # noqa: E402
from utilis import generations, grounding  # noqa: E402
from utilis.embeddings import Embedder  # noqa: E402
from utilis.generationControl import (  # noqa: E402
    GenerationCancelled, GenerationControl, checkpoint, current_control, use_control,
)

OUT = Path(__file__).resolve().parent
RNG = random.Random(20261226)
WritingEngine = we.WritingEngine


class FakeEmbedder(Embedder):
    """16 signed bag-of-words buckets; `tests/fixtures.rs::FakeEmbedder` is the same function."""

    def __init__(self):
        super().__init__("fake")

    def embed(self, texts, batch_size=32):
        items = [str(t) for t in texts if t and str(t).strip()]
        return [self.vector(t) for t in items]

    @staticmethod
    def vector(text):
        out = [0.0] * 16
        for token in re.findall(r"[a-z0-9]+", text.lower()):
            h = sum(ord(c) * (i + 1) for i, c in enumerate(token))
            out[h % 16] += 1.0 if (h // 16) % 2 == 0 else -1.0
        return out


def engine(**kwargs):
    return WritingEngine(model=object(), embedder=FakeEmbedder(), **kwargs)


def dump(name, data):
    (OUT / name).write_text(json.dumps(data, ensure_ascii=False) + "\n", encoding="utf-8")


# ---------------------------------------------------------------------------
# Corpus
# ---------------------------------------------------------------------------

PARAGRAPHS = [
    "Toronto plants street trees to cool pavement and shade walkers during summer heat. City "
    "foresters surveyed mature canopy in July 2019 and recorded surface temperatures 2.5 °C "
    "lower than open asphalt. Residents on shaded blocks reported fewer heat complaints, and "
    "nearby shops kept their doors closed longer. The survey counted 600000 street trees "
    "across the city.",
    "Young trees need regular watering for three summers before roots reach deeper soil. Crews "
    "check each planting monthly, prune damaged limbs, and replace failures within a year. "
    "Maintenance budgets therefore drive survival more than the original planting does, and "
    "neglected blocks lose canopy quickly. Cities that fund care early avoid expensive removals "
    "later.",
    "Planting programmes work best when neighbours help choose species. The Hansen Institute "
    "awarded a grant of $4 million to expand planting in 2021. Volunteers water saplings and "
    "report storm damage through a shared map. Local knowledge improves placement because "
    "residents know which corners flood or collect heat.",
    "Shade changes how people use public space. Benches under canopy fill first on hot "
    "afternoons, while bare plazas stand empty until evening. Retail owners notice longer "
    "visits and calmer crowds. These habits suggest that comfort, not decoration, explains much "
    "of the public support for planting along busy streets.",
    "Roots lift sidewalks and crack drains when planted in narrow strips. Engineers now specify "
    "structural soil and wider pits to give roots room. The added cost per tree is modest "
    "compared with repeated pavement repairs. Where space is tight, designers choose smaller "
    "species with shallow, spreading roots and accept a lighter canopy.",
    "Air quality benefits come from leaves trapping fine particles and from cooler air slowing "
    "the chemistry that forms smog. Measured effects stay small near heavy traffic, yet they "
    "grow with canopy density. Researchers caution that species choice matters, because some "
    "trees emit compounds that raise ozone when summers turn very hot.",
    "Dr. Amara Singh of Toronto Metropolitan University led a 2018 study of 45 blocks. Her team "
    "found that blocks with 30 % canopy cover stayed 1.8 °C cooler at noon. The study appeared "
    "in the Journal of Urban Forestry and is cited by the city's 2020 canopy plan.",
]
REFUSAL = (
    "I'm sorry, but I cannot provide that information because it falls outside what I am able "
    "to discuss."
)
CORPUS = "\n\n".join(PARAGRAPHS)
LONG_CORPUS = "\n\n".join(
    f"{p} Further detail on item {i}: the dataset lists {100 + i * 7} plots, each visited "
    f"{3 + i % 4} times between {2010 + i % 9} and {2012 + i % 9}, with notes on soil, species "
    f"and canopy cover recorded by trained volunteers and checked by city staff."
    for i, p in enumerate(PARAGRAPHS * 4)
)
PASSAGES = [
    {"id": f"p{i}", "source_id": f"s{i % 3}", "title": f"Source {i % 3} on street trees", "text": p}
    for i, p in enumerate(PARAGRAPHS)
] + [{"id": "", "source_id": "", "title": "no key", "text": "orphan passage with no key"},
     {"id": "blank", "source_id": "x", "title": "blank", "text": "   "}]
SOURCES = [
    {"title": "Street tree canopy and summer surface temperature", "doi": "10.1000/xyz123",
     "url": "https://example.org/a", "year": 2019, "venue": "Urban Climate"},
    {"title": "Maintenance budgets and urban canopy survival", "url": "https://example.org/b",
     "year": 2021, "venue": ""},
    {"title": "pdf", "url": "https://example.org/c"},
    {"title": "A neighbourhood planting programme", "doi": "https://doi.org/10.1000/abc", "year": 2020},
]
PAGES = [{"title": "Toronto canopy", "url": "https://example.org/a"},
         {"title": "Street tree care", "url": "https://example.org/b"}]


def research_payload(corpus=CORPUS, quality=0.62, relevant=3, low=False, sources=SOURCES,
                     passages=PASSAGES):
    return {
        "corpus": corpus, "pages": PAGES, "quality": quality, "relevant_pages": relevant,
        "low_research": low, "sources": sources, "passages": passages,
        "evidence": {"pdf_sources": 1, "source_count": len(sources), "passage_count": len(passages)},
    }


# ---------------------------------------------------------------------------
# Unit cases
# ---------------------------------------------------------------------------

def fragments_text(n=1):
    pieces = [
        "In 1923 the council met.", "About 2.5 m of soil, 3,400 kg of stone.", "It cost $5 million.",
        "Dr. Ana Pop of Oxford University said so.", "Professor Smith wrote \"quoted words here\" twice.",
        "Oxford University Press printed it.", "See the Journal of Urban Forestry for 45 % more.",
        "The grant of €200,000 was awarded in 2004 AD.", "A budget allocation of 12 percent followed.",
        "Roughly 1500 trees, 1,500 trees and 15.0 trees.", "Exactly 0.6 m and 1.5 km apart.",
        "Plain sentence without numbers or names.", "The value 12,345.67 kg stayed constant.",
        "Visit the site in 2024 CE, or 300 BC.", "Numbers like 7 and 42 are small.",
        "Trees grew 30 cm. They grew 30 cm again.", "Mr. Ben Okafor, Ms. Lee and Mrs. Gray agreed.",
        "Transactions of Royal Society Letters was cited.", "\"ab\" and \"1234\" and \"A phrase\".",
        "A 5 m wall; 5 tonnes of ore; 5 tons of grain.",
    ]
    return " ".join(RNG.choice(pieces) for _ in range(RNG.randint(1, 5 * n)))


def case_pairs(fn, inputs):
    return [{"in": i, "out": fn(i)} for i in inputs]


def claim_dicts(text, profile):
    return [c.to_dict() for c in grounding.extract_claims(text, profile)]


PROFILES = {
    "general": grounding.Profile(),
    "historical": grounding.Profile(name="historical", decimal_precision_is_signal=True,
                                    round_specificity_is_signal=True),
    "engineering": grounding.Profile(name="engineering"),
}


def verify_out(text, corpus, profile):
    claims = grounding.extract_claims(text, profile)
    result = grounding.verify(claims, corpus, profile)
    return result


def strip_out(text, corpus, profile):
    claims = grounding.extract_claims(text, profile)
    if claims:
        grounding.verify(claims, corpus, profile)
    unverified = [c for c in claims if c.signal != "corroborated"]
    stripped, dropped = grounding.strip_unverified(text, unverified)
    full_stripped, full_dropped = grounding.strip_unverified(text, claims)
    return {"unverified": [stripped, dropped], "all": [full_stripped, full_dropped]}


def unit_cases():
    e = engine()
    cases = {}

    plan_inputs = [
        {"sections": [{"title": "A", "claim": "b"}]},
        {"plan": '{"sections": [{"title": "Intro", "claim": "Why"}]}'},
        {"plan": '  \n {"sections": [{"title": "Intro", "claim": "Why"}], "extra": 1}'},
        {"plan": '{"other": 1}'},
        {"plan": '{"sections": [{"title": "Intro", "claim": "Why",}'},
        {"plan": '[{"title": "x"}]'},
        {"plan": '[1, 2]'},
        {"plan": '{"sections": "nope"}'},
        {"plan": '{"Sections": [ {"Title": "Cap \\"quoted\\" one", "CLAIM": "Line\\nbreak\\tand \\/ slash \\\\ end"},'
                 ' {"title": "Second", "claim": ""}, {"title": "Third"}, {"claim": "orphan claim"}',
         "confidence": 0.5},
        {"plan": '{"sections": [{"title": "Alpha", "claim": "One", "chapters": [{"title": "Beta", "claim": "Two"}]}'},
        {"plan": '{"title": "Only", "claim": "first", "claim": "second"'},
        {"plan": "# Heading\n\nSome text"},
        {"plan": ""},
        {"plan": "{"},
        {"sections": [], "plan": '{"sections": [{"title": "S"}]}'},
        {},
        {"plan": 12},
    ]
    cases["normalise_plan"] = case_pairs(WritingEngine._normalise_plan, plan_inputs)
    cases["salvage_sections"] = case_pairs(
        WritingEngine._salvage_sections, [i.get("plan") for i in plan_inputs if isinstance(i.get("plan"), str)]
    )

    outline_inputs = [
        {"sections": {"sections": [
            {"title": "Intro", "claim": "Define it", "chapters": [
                {"title": "Scope", "question": "What is in scope?", "subsections": [
                    {"title": "Edge", "focus": "Edges"}, {"title": "More", "description": "More detail"}]},
                {"title": "Other", "claim": "  "}]},
            {"title": "Intro again", "claim": "Define it"},
            {"title": "", "claim": ""},
            {"title": "Define it?", "claim": "Define it"},
            {"claim": "Only a claim"},
        ]}, "topic": "street trees"},
        {"sections": {"sections": []}, "topic": ""},
        {"sections": {}, "topic": "the Colosseum"},
        {"sections": {"plan": "# One\nSome guidance here.\n## Two\nTitle: x\nTitle: y\n### Three\n"}, "topic": "t"},
        {"sections": {"plan": "no headings, only prose\nmore prose"}, "topic": "heat"},
        {"sections": {"plan": "preamble line\n# A\n\n# A\nsame\n####### seven hashes\n#NoSpace\n#  Spaced title  \n"}, "topic": ""},
        {"sections": {"plan": "# Only Title:\nTitle: a\nTitle: b"}, "topic": ""},
        {"sections": {"sections": [{"title": "A", "claim": "same claim"}, {"title": "B", "claim": "same claim"},
                                    {"title": "C", "claim": "same claim"}]}, "topic": ""},
        {"sections": {"sections": [{"title": "Plan wins", "claim": "x"}], "plan": "# Ignored"}, "topic": ""},
    ]
    cases["outline"] = [
        {"in": i, "out": e._outline(i["sections"], i["topic"])} for i in outline_inputs
    ]

    texts = [
        "", "   ", "Plain text.", "- bullet one\n- bullet two\n\n* star\n• dot item\n-notabullet",
        "  \n\n- after blank lines\ntext", "a  b\t\tc   d", "x\n\n\n\n\ny\n\n\nz",
        "the the cat sat on on the mat", "Cats and cats purr. Dogs AND dogs bark. dog and Dog",
        "bread and  bread\nand\nbread", "word word word word", "A and a and a", "Mixed Case case CASE",
        "unicode ünï ünï and ünï ünï", "\u0661\u0662 \u0661\u0662", "end and end", "and and",
        "tabs\t\tand  spaces   and\u00a0nbsp\u00a0nbsp", "- ", "-\n- x", "—— dash", "1 1 2 2 3 and 3",
    ]
    texts += [fragments_text() for _ in range(40)]
    fuzz_alphabet = ["the ", "and ", "AND ", "cat ", "Cat ", "\n", "\n\n", "- ", "* ", "• ", "  ", "\t", "x", ". "]
    texts += ["".join(RNG.choice(fuzz_alphabet) for _ in range(RNG.randint(1, 30))) for _ in range(60)]
    cases["clean"] = case_pairs(WritingEngine._clean, texts)
    cases["normalise"] = case_pairs(WritingEngine._normalise, texts + ["Ünï-côdé 42!", "A.B,C;D"])

    echoes = [
        "# Title\n\nBody text here.", "\n\n  \n## Heading\nBody", "Title: Something\nBody line",
        "Chapter 3: The Heat\nBody", "Section 2\nOnly line", "Section\nBody", "Phase it\nBody",
        "Part VI of the plan\nBody", "Part of the plan\nBody", "part x\nBody", "    # indented four\nBody",
        "   # indented three\nBody", "####### seven\nBody", "###### six\nBody", "#NoSpace\nBody",
        "Title: one\nChapter 2\n## Sub\nReal body.\nMore", "Chapter 2", "Title:\n", "section is here\ntext",
        "SECTION 4 - Heat\r\nBody\r\nmore", "Phase\u00a01\nBody", "Body first\n# Title later",
        "title\n\nchapter ix\n\nbody", "# \nBody", "\t# tab indent\nBody", "Titles are nice\nBody",
        "Title\u2028Body after separator", "Chapter 12 - Roots\nSection 3\nPhase 2\nBody starts",
    ]
    cases["strip_heading_echo"] = case_pairs(WritingEngine._strip_heading_echo, echoes)

    long_body = " ".join(f"Word{i}." if i % 7 else f"Word{i}!" for i in range(60))
    lengths = [
        ("short body here", 5), ("one two three four five six seven", 5),
        (long_body, 30), (long_body, 59), (long_body, 12),
        ("First sentence is here. Second sentence follows now. Third runs on a bit longer than most. Fourth ends it.", 12),
        ("First sentence is here. Second sentence follows now. Third runs on a bit longer than most. Fourth ends it.", 14),
        ("A. B. C. D. E. F. G. H. I. J. K. L.", 8), ("x " * 30, 10),
        ("Why? Because. Really! Yes. " * 6, 15), ("tabs\tand\nnewlines\nmixed " * 8, 9),
    ]
    cases["enforce_length"] = [
        {"in": {"body": b, "ceiling": c}, "out": e._enforce_length(b, c)} for b, c in lengths
    ]
    digests = [
        ("Title", "Claim", "body " * 60), ("", "Claim only", ""), ("Title", "", "Some body text here"),
        ("", "", "just body"), ("T" * 300, "C" * 200, "b" * 10), ("", "", ""),
        ("Ünï", "çlaim", "bödy ünï " * 30),
    ]
    cases["digest"] = [
        {"in": {"title": t, "claim": c, "body": b}, "out": WritingEngine._digest(t, c, b)} for t, c, b in digests
    ]

    meta_texts = [
        "In this essay we will explore the heat. The trees cool streets. As we have seen, shade matters.",
        "This paper aims to show things.\nLet's now dive into costs. Let us turn to maintenance.\nPlain line.",
        "It is important to note that roots spread. Remember that water helps. Dive deep into data. Delving deeply is bad.",
        "We will begin by looking. We now discuss it. We shall now delve in. Serves as a call to action.",
        "IN THIS SECTION we go on. In order to proceed, we wait. In order to measure we count.",
        "Nothing here is meta. Just facts about trees.", "", "\n\n", "Dives deep. diving deeply. DELVES DEEP",
        "Furthermore, moreover and in addition: additionally in conclusion.",
        "Para one in this chapter we look at it.\n\nPara two: this thesis will argue it.",
    ]
    cases["strip_meta"] = case_pairs(WritingEngine._strip_meta, meta_texts)
    cases["meta_hits"] = case_pairs(WritingEngine.meta_hits, meta_texts)
    cases["filler_hits"] = case_pairs(WritingEngine.filler_hits, meta_texts)

    sequences = [
        ["The roots spread wide under the street. The roots spread wide under the street.",
         "A new sentence appears here today.\nThe roots spread wide under the street. Short one.",
         "Short one. Short one. And another long sentence appears for fun."],
        ["> **⚠ INSUFFICIENT EVIDENCE — NOT GENERATED CONTENT.**\n> This section was skipped.\n> No claim is made here.",
         "> No claim is made here.\n> No claim is made here."],
        ["", "   ", "One two three four five six. one TWO three four five SIX!"],
    ]
    cases["drop_repeated_sentences"] = []
    for seq in sequences:
        seen = set()
        cases["drop_repeated_sentences"].append(
            {"in": seq, "out": [WritingEngine._drop_repeated_sentences(b, seen) for b in seq]}
        )

    a = PARAGRAPHS[0]
    docs = [
        f"# Heat\n\n{a}\n\n{a}\n\n# Heat\n\n{PARAGRAPHS[1]}\n\n## Other\n\n{PARAGRAPHS[1].replace('Young', 'Old')}",
        "# A\n\n> **⚠ INSUFFICIENT EVIDENCE — NOT GENERATED CONTENT.**\n> This section was skipped.\n> No claim is made here.\n\n# B\n\n> **⚠ INSUFFICIENT EVIDENCE — NOT GENERATED CONTENT.**\n> This section was skipped.\n> No claim is made here.",
        f"In this essay we will explore everything.\n\n{PARAGRAPHS[3]}\n\nShort para.\n\n{PARAGRAPHS[3]}",
        "\n\n\n   \n\n", "", "# Only a heading", f"{PARAGRAPHS[4]}\n\n{PARAGRAPHS[4]} Extra tail words added to the end here.",
        f"{PARAGRAPHS[5]}\n\n{PARAGRAPHS[5].replace('Air', 'The')}\n\n{PARAGRAPHS[6]}",
    ]
    cases["dedupe"] = []
    for d in docs:
        ee = engine()
        cases["dedupe"].append({"in": d, "out": ee.dedupe(d)})
    ee = engine(dedup_threshold=0.5)
    cases["dedupe_low_threshold"] = [{"in": d, "out": ee.dedupe(d)} for d in docs[:3] + docs[6:]]

    # --- prompt assembly -------------------------------------------------
    big = "\n\n".join(PARAGRAPHS * 6)
    sparse = "x" * 3000 + "\n\n" + ("short para.\n\n" * 5) + "y" * 4000
    prompt_cases = [
        {"context": "Topic\n\nRESEARCH:\nshort corpus", "title": "Heat", "claim": " Trees cool streets. ",
         "digests": [], "note": "", "style": "", "citations": "", "passages": []},
        {"context": "Topic\n\nRESEARCH:\nshort corpus", "title": "", "claim": "",
         "digests": [f"d{i}" for i in range(9)], "note": "RESEARCH WARNING: thin.",
         "style": "STYLE RULES\nline two", "citations": "1. A. (2019). V. https://doi.org/x\n2. B.", "passages": [],
         "words": 150, "maxw": 200},
        {"context": big, "title": "Cooling effect", "claim": "Shade lowers surface temperature",
         "digests": ["one", "two"], "note": "", "style": "", "citations": "", "passages": []},
        {"context": big, "title": "Cooling effect", "claim": "Shade lowers surface temperature",
         "digests": [], "note": "", "style": "", "citations": "", "passages": PASSAGES},
        {"context": big, "title": "Maintenance", "claim": "Care determines survival",
         "digests": [], "note": "", "style": "", "citations": "", "passages": PASSAGES[-2:]},
        {"context": sparse, "title": "Sparse", "claim": "x", "digests": [], "note": "", "style": "",
         "citations": "", "passages": []},
        {"context": "p" * 7000, "title": "One block", "claim": "", "digests": [], "note": "", "style": "",
         "citations": "", "passages": []},
        {"context": LONG_CORPUS, "title": "Costs", "claim": "Costs of care", "digests": [], "note": "",
         "style": "", "citations": "", "passages": []},
    ]
    cases["build_body_prompt"] = []
    for c in prompt_cases:
        ee = engine(words_per_section=c.get("words", 220), max_words_per_section=c.get("maxw", 320),
                    style=c["style"])
        ee._passages = c["passages"]
        out = ee._build_body_prompt(c["context"], c["title"], c["claim"], c["digests"], c["note"],
                                    citations=c["citations"])
        cases["build_body_prompt"].append({"in": c, "out": out})

    supports = [
        ("Heat", "Trees cool streets", "Topic\n\nRESEARCH:\n" + CORPUS),
        ("", "", "Topic\n\nRESEARCH:\n" + CORPUS), ("Heat", "x", "Topic only no corpus"),
        ("Heat", "x", "Topic\n\nRESEARCH:\n   "), ("Cost", "Budget", LONG_CORPUS),
        ("Zebra", "Quagga crossing", "Topic\n\nRESEARCH:\n" + CORPUS),
    ]
    cases["section_support"] = [
        {"in": {"title": t, "claim": c, "context": ctx}, "out": e._section_support(t, c, ctx)}
        for t, c, ctx in supports
    ]

    # --- grounding -------------------------------------------------------
    gtexts = [
        PARAGRAPHS[0], PARAGRAPHS[2], PARAGRAPHS[6],
        "Built in 1349 AD and again in AD 1700 CE, the wall stood 189 m tall, 1,500 m long and 2.5 m thick.",
        "The 12.5 % rise, 3.0 °C shift and $1,200,000 budget surprised Prof. John Hale of Rice Institute.",
        "Numbers: 12 apples, 123 pears, 1234 plums, 1,234 figs, 12,345.678 dates, 0.6 m, 5 mm2 and 7 m².",
        "A 1234abc id, x1234 and 1234.5.6 are not clean numbers; 2024-05-06 is a date.",
        "\"Quoted claim text\" appears. \"1234\" and \"Ab\" and “curly quoted phrase” also.",
        "Cambridge University Press and the Journal of Urban Forestry and Transactions of Learned Societies.",
        "He saw 5 tonnes, 5 tons, 5 tonne and 5 ton of ore, plus 3 KG and 4 Km.",
        "Years: 1999, 2001, 999, 99, 12345, 0999, AD 1066, 1066 AD, 1066 CE, 1066CE and 1066 BC.",
        "1234 m and 123 km long; 12\u00a0345 kg; 1 500 kg.",
        "The grant, award, funding and budget were allocated; allocation: 12. Grant of €5 m and £7bn.",
        "", "No claims at all in this sentence.",
    ]
    gtexts += [fragments_text(2) for _ in range(40)]
    cases["extract_claims"] = [
        {"in": {"text": t, "profile": name}, "out": claim_dicts(t, p)}
        for t in gtexts for name, p in PROFILES.items()
    ]
    corpora = [
        CORPUS, "", LONG_CORPUS, "1500 trees stood 189 m tall in 1349 near Rice Institute with Prof. John Hale.",
        "Quoted claim text and curly quoted phrase appear. The 1,234 figs and 12345.678 dates sold. 2.5 m thick walls.",
        "12 345 kg and 1.5e3 and 1 500. In the year 1066 the walls rose 5 tonnes of ore.",
        "1234 and 5 tons and 1066 and 999 and 189 and 600000 and 2019 and 4 million.",
    ]
    cases["verify"] = []
    for t in gtexts[:20] + gtexts[-12:]:
        for corpus in corpora:
            for name, p in PROFILES.items():
                if RNG.random() < 0.13:
                    cases["verify"].append(
                        {"in": {"text": t, "corpus": corpus, "profile": name},
                         "out": verify_out(t, corpus, p)}
                    )
    cases["strip_unverified"] = []
    for t in gtexts[:20] + gtexts[-12:]:
        for corpus in (CORPUS, "", corpora[3], corpora[4]):
            p = PROFILES["general"]
            cases["strip_unverified"].append(
                {"in": {"text": t, "corpus": corpus, "profile": "general"}, "out": strip_out(t, corpus, p)}
            )
    cases["profile_detect"] = [
        {"in": {"concept": c, "prompt": p},
         "out": (lambda pr: [pr.name, pr.decimal_precision_is_signal, pr.round_specificity_is_signal])(
             grounding.Profile.detect(c, p))}
        for c, p in [("", ""), ("The Colosseum", "history"), ("Firmware latency model", "x"),
                     ("Roman circuit sensor", ""), ("A MODEL of Ancient Rome", ""), ("street trees", "cooling"),
                     ("Archaeology", "protocol")]
    ]

    # --- orchestrator helpers --------------------------------------------
    docs_plan = [
        ({"sections": [
            {"title": "Introduction", "blocks": [{"content": "A long enough paragraph of real prose that is over forty characters."}],
             "children": [{"title": "Background", "blocks": ["short"],
                           "children": [{"title": "Deep", "blocks": [{"content": ""}]}, {"title": "New section"}]}]},
            {"title": "Method", "blocks": []}, {"title": "Untitled thing"}, {"title": "section 4"},
            {"title": "Preamble"}, {"title": "Heading 2"}, {"title": ""}, {"title": "  Results  ", "blocks": [None, {"content": 5}]},
        ]}, "Write about trees"),
        ({"sections": [{"title": "Only one"}]}, "p"),
        ({"sections": []}, ""), ({}, "x"),
        ({"sections": [{"title": "A"}, {"title": "B", "children": [{"title": "C"}]}]},
         "   spaced   out   prompt " + "word " * 80),
    ]
    cases["source_plan"] = [
        {"in": {"document": d, "prompt": p}, "out": orch.Task._source_plan(d, p)} for d, p in docs_plan
    ]
    outlines = [
        "# Abstract\n## Aims\n# Method\n", "## **Bold** and __under__ ##\n# C# ##\n#  \n####### x\n# ![img](a.png) Title\n",
        "plain\n# One\nmore\n   ## Indented  \n#NoSpace\n# Trailing hashes ###  \n# ###\n# a # b #",
        "", "# \u00e9t\u00e9 \u2013 Intro\r\n# Next\r\n",
    ]
    cases["template_outline_lines"] = case_pairs(orch._template_outline_lines, outlines)
    cases["template_headings"] = case_pairs(orch._template_headings, outlines)
    cases["planning_prompt"] = []

    class Recorder:
        def __init__(self):
            self.prompts = []

        def atlas(self, prompt):
            self.prompts.append(prompt)
            return {"sections": []}

    for topic, req in [("street trees", ""), ("heat", "DOCUMENT TYPE — REPORT: x\nline two")]:
        rec = Recorder()
        w = WritingEngine(model=rec, embedder=FakeEmbedder(), plan_requirements=req)
        w.planner(topic)
        cases["planning_prompt"].append({"in": {"topic": topic, "requirements": req}, "out": rec.prompts[0]})
    cases["constants"] = {
        "planning_prompt": e._PLANNING_PROMPT, "rules_text": WritingEngine.RULES_TEXT,
        "natural_voice": we.NATURAL_VOICE_STYLE, "grounding_rules": grounding.GROUNDING_RULES,
        "template_style_rules": orch.TEMPLATE_STYLE_RULES,
    }
    return cases


# ---------------------------------------------------------------------------
# Whole runs
# ---------------------------------------------------------------------------

class Scripted:
    """The Agent as the writer sees it, with the model's answers scripted.

    `Quill` repeats `Agent.model`'s loop: a checkpoint before every attempt, and a failed
    attempt holds the run on the control until the reader resumes it.
    """

    def __init__(self, scn):
        self.scn = scn
        self.by_title = {k: list(v) for k, v in scn["replies_by_title"].items()}
        self.planner = list(scn.get("planner", []))
        self.fail_at = scn.get("fail_quill_call")
        self.calls = []
        self.replies = []
        self.quill_attempts = 0
        self.default = 0

    def atlas(self, prompt):
        reply = self.planner.pop(0)
        self.calls.append({"kind": "atlas", "prompt": prompt, "temperature": None, "failed": False})
        self.replies.append({"text": reply})
        try:
            return json.loads(reply)
        except json.JSONDecodeError:
            return reply

    def Quill(self, prompt, skill="", temperature=None):
        while True:
            checkpoint()
            self.quill_attempts += 1
            failing = self.fail_at is not None and self.quill_attempts == self.fail_at
            self.calls.append({"kind": "quill", "prompt": prompt, "temperature": temperature, "failed": failing})
            if failing:
                self.replies.append({"error": "boom"})
                control = current_control()
                if control is None:
                    raise RuntimeError("test-model: boom")
                control.interrupt("RuntimeError: test-model: boom", stage="model", model="test-model")
                continue
            title = re.search(r"SECTION TITLE: (.*)", prompt)
            queue = self.by_title.get(title.group(1) if title else "", None)
            if queue:
                reply = queue.pop(0)
            else:
                reply = GENERIC[self.default % len(GENERIC)]
                self.default += 1
            self.replies.append({"text": reply})
            return reply


GENERIC = [PARAGRAPHS[3], PARAGRAPHS[4], PARAGRAPHS[5], PARAGRAPHS[1], PARAGRAPHS[0]]
PLAN_REPLY = json.dumps({"sections": [
    {"title": "Summary", "claim": "Street trees cool Toronto pavement."},
    {"title": "Findings", "claim": "What canopy does to heat, cost and air.", "chapters": [
        {"title": "Measured surface temperatures", "claim": "Canopy lowers asphalt temperature."},
        {"title": "Costs and maintenance", "claim": "Care costs decide survival."},
    ]},
    {"title": "Policy implications", "claim": "What the city should fund."},
]})


def template_options(**kw):
    base = {"prompt": "Write a report on street trees", "document_type": "auto", "template_outline": "",
            "natural_voice": False, "writing_profile": "", "token_saving": False}
    base.update(kw)
    return base


SCENARIOS = [
    {
        "name": "report_with_retry_and_placeholder",
        "document": {"title": "Heat", "kind": "report", "sections": []},
        "concept": {"concept": "Urban heat islands and street trees in Toronto"},
        "research": research_payload(),
        "options": template_options(document_type="report", natural_voice=True,
                                    writing_profile="Write plainly. Prefer short words."),
        "planner": [PLAN_REPLY],
        "replies_by_title": {
            "Summary": [PARAGRAPHS[0]],
            "Measured surface temperatures": [PARAGRAPHS[2]],
            "Costs and maintenance": ["Trees help.", PARAGRAPHS[4]],
            "Policy implications": [REFUSAL, REFUSAL, REFUSAL],
            "Findings": [PARAGRAPHS[6]],
        },
    },
    {
        "name": "paper_cites_references",
        "document": {"title": "Heat", "kind": "paper", "sections": []},
        "concept": {"concept": "Urban heat islands and street trees in Toronto"},
        "research": research_payload(corpus=LONG_CORPUS),
        "options": template_options(document_type="paper"),
        "planner": [json.dumps({"sections": [
            {"title": "Abstract", "claim": "What the study shows."},
            {"title": "Introduction", "claim": "Why street trees matter."},
            {"title": "Discussion of results", "claim": "What canopy results mean."},
        ]})],
        "replies_by_title": {},
    },
    {
        "name": "template_outline_token_saving",
        "document": {"title": "Notes", "kind": "notes", "sections": []},
        "concept": {"concept": "Street trees"},
        "research": research_payload(),
        "options": template_options(
            template_outline="# Abstract\n## Aims\n# Method\n## Data collection\n",
            natural_voice=True, token_saving=True, writing_profile="British English."),
        "planner": [],
        "replies_by_title": {},
    },
    {
        "name": "thin_evidence_halts",
        "document": {"title": "Notes", "kind": "essay", "sections": []},
        "concept": {"concept": "Street trees"},
        "research": research_payload(corpus="too short", quality=0.2, relevant=0, low=True),
        "options": template_options(document_type="essay"),
        "planner": [json.dumps({"plan": "# Heat\nTrees cool streets.\n## Cost\nCare is dear.\n"})],
        "replies_by_title": {},
    },
    {
        "name": "readers_own_headings_win",
        "document": {"title": "Trees", "kind": "notes", "sections": [
            {"title": "Why trees", "blocks": [{"content": "Trees cool streets and clean the air in cities."}]},
            {"title": "What to plant", "blocks": []},
            {"title": "New section", "blocks": []},
        ]},
        "concept": {"concept": "Street trees"},
        "research": research_payload(),
        "options": template_options(document_type="meeting", prompt="Write notes on street trees"),
        "planner": ["not json at all, only prose"],
        "replies_by_title": {},
    },
    {
        "name": "planner_markdown_and_relevance_gate",
        "document": {"title": "Trees", "kind": "", "sections": []},
        "concept": {"concept": "Street trees"},
        "research": research_payload(),
        "options": template_options(document_type="essay"),
        "min_section_support": 0.97,
        "planner": ['{"plan": "# Heat\\nTrees cool streets.\\n## Cost\\nCare is dear.\\n"}'],
        "replies_by_title": {},
    },
    {
        "name": "cancel_after_first_draft",
        "document": {"title": "Heat", "kind": "report", "sections": []},
        "concept": {"concept": "Street trees"},
        "research": research_payload(),
        "options": template_options(document_type="report"),
        "planner": [PLAN_REPLY],
        "replies_by_title": {"Summary": [PARAGRAPHS[0]]},
        "cancel_after_drafts": 1,
    },
    {
        "name": "held_error_resumes_same_call",
        "document": {"title": "Heat", "kind": "report", "sections": []},
        "concept": {"concept": "Street trees"},
        "research": research_payload(),
        "options": template_options(document_type="meeting"),
        "planner": [json.dumps({"sections": [
            {"title": "One", "claim": "First claim about trees."},
            {"title": "Two", "claim": "Second claim about roots."},
        ]})],
        "replies_by_title": {"One": [PARAGRAPHS[0]], "Two": [PARAGRAPHS[1]]},
        "fail_quill_call": 2,
    },
    {
        "name": "gap_pass_rewrites_placeholders",
        "document": {"title": "Heat", "kind": "report", "sections": []},
        "concept": {"concept": "Street trees"},
        "research": research_payload(),
        "options": template_options(document_type="meeting"),
        "planner": [json.dumps({"sections": [
            {"title": "One", "claim": "First claim about trees."},
            {"title": "Two", "claim": "Second claim about roots."},
            {"title": "Three", "claim": "Third claim about air."},
        ]})],
        "replies_by_title": {
            "One": [PARAGRAPHS[0]], "Two": [REFUSAL, REFUSAL, REFUSAL],
            "Three": [PARAGRAPHS[5]],
        },
        "gap": {"research": research_payload(corpus=LONG_CORPUS), "replies": [PARAGRAPHS[4]]},
    },
]


def scrub_event(event):
    event = {k: v for k, v in event.items() if k not in ("seq", "t", "took")}
    return event


def run_python(scn):
    """`Task._write` around the writer, with the real engine and a scripted agent."""
    opts = scn["options"]
    document, concept, research = scn["document"], scn["concept"], scn["research"]
    prompt = opts["prompt"]
    agent = Scripted(scn)
    turn = api.ChatTurn()
    api._CURRENT.turn = turn
    sink = logger.add(api._sink, level="INFO")
    control_events = []
    drafts = []

    def on_change(payload):
        control_events.append(payload)
        if payload.get("state") == "error":
            control.resume()

    control = GenerationControl(on_change)
    cancelled = False
    result = {}
    try:
        template_outline = "\n".join(orch._template_outline_lines(opts["template_outline"]))
        style_parts = []
        type_style = (orch.TEMPLATE_STYLE_RULES if template_outline
                      else orch.document_type_style(opts["document_type"], str(document.get("kind") or ""), prompt))
        if type_style:
            style_parts.append(type_style)
        if opts["natural_voice"]:
            style_parts.append(we.NATURAL_VOICE_STYLE)
        profile = opts["writing_profile"].strip() or default_writing_profile(
            opts["document_type"], str(document.get("kind") or ""))
        if profile:
            style_parts.append(
                "Where the writing profile below conflicts with the rules above, "
                "follow the writing profile.\n" + profile)
        writer = WritingEngine(model=agent, embedder=FakeEmbedder(), style="\n".join(style_parts),
                               plan_requirements=type_style)
        if scn.get("min_section_support") is not None:
            writer.MIN_SECTION_SUPPORT = scn["min_section_support"]
        resolved = str(opts["document_type"] or "").strip().lower()
        if template_outline:
            resolved = "template"
        elif resolved in ("", "auto"):
            resolved = orch.infer_document_type(prompt) or orch._KIND_TO_TYPE.get(
                str(document.get("kind") or "").strip().lower(), "")
        with use_control(control):
            if template_outline:
                plan = {"plan": template_outline}
                source_plan = {"sections": [{"title": t, "claim": ""} for t in orch._template_headings(template_outline)]}
            else:
                plan = writer.planner(concept["concept"])
                source_plan = orch.Task._source_plan(document, prompt)
                if source_plan:
                    plan = source_plan
            if resolved in ("report", "thesis", "paper"):
                plan = ensure_sections(plan, resolved, concept["concept"])
            context = (f"{concept['concept']}\n\nRESEARCH:\n{research['corpus']}"
                       if research.get("corpus") else concept["concept"])
            note = orch._research_note(research)
            evidence = orch._evidence_of(research)
            entries = []
            if resolved in ("report", "thesis", "paper"):
                entries = build_references(research.get("sources") or [])
                writer._citations = citation_guide(entries)

            def on_draft(text):
                drafts.append(text)
                if scn.get("cancel_after_drafts") and len(drafts) >= scn["cancel_after_drafts"]:
                    control.cancel()

            written = writer.writer(plan, context, note, evidence=evidence, on_draft=on_draft,
                                    passages=research.get("passages") or [])
            gap = None
            if scn.get("gap"):
                gap_research = scn["gap"]["research"]
                agent.by_title = {}
                agent.default = 0
                agent.by_title = {s["title"]: [r] for s, r in zip(
                    [s for s in writer.last_sections if s["status"] != "written"], scn["gap"]["replies"])}
                targets = [s for s in writer.last_sections if s["status"] != "written"]
                gap_context = f"{concept['concept']}\n\nRESEARCH:\n{gap_research['corpus']}"
                rewritten = writer.rewrite_sections(
                    gap_context, targets, orch._research_note(gap_research),
                    evidence=orch._evidence_of(gap_research))
                replacements = {k: v["block"] for k, v in rewritten["outcomes"].items() if v["status"] == "written"}
                gap = {"rewritten": rewritten, "document": writer.splice_document(replacements)}
                written = gap["document"]
            gate = dict(writer.last_gate or {})
            finalized, references = append_references(
                written, research.get("sources") or [], resolved, entries=entries) \
                if resolved in ("report", "thesis", "paper") and written.strip() else (written, None)
            structure = None
            if resolved in ("report", "thesis", "paper") and written.strip():
                structure = validate(finalized, resolved)
                structure["references_missing"] = "References" in structure["missing"]
                gate["structure_ok"] = structure["ok"]
                gate["structure_missing"] = list(structure["missing"])
                gate["references_appended"] = int((references or {}).get("appended") or 0)
        result = {
            "markdown": written, "plan": plan, "resolved_type": resolved, "write_gate": gate,
            "sections": writer.last_sections, "entries": entries, "evidence": evidence, "note": note,
            "style": writer.style, "finalized": finalized, "references": references,
            "structure": structure, "gap": gap,
            "source_structure": [str(s.get("title") or "") for s in (source_plan.get("sections") or [])]
            if source_plan else [],
        }
    except GenerationCancelled:
        cancelled = True
    finally:
        logger.remove(sink)
        api._CURRENT.turn = None
    events = [scrub_event(e) for e in turn.events if e["event"] != "control"]
    return {
        "calls": agent.calls, "replies": agent.replies, "drafts": drafts, "events": events,
        "control": control_events, "cancelled": cancelled, "result": result,
    }


def runs():
    out = []
    for scn in SCENARIOS:
        recorded = run_python(scn)
        spec = {k: v for k, v in scn.items()}
        out.append({"scenario": spec, "expected": recorded})
    return out


# ---------------------------------------------------------------------------
# Ledger
# ---------------------------------------------------------------------------

class FakeStore(dict):
    pass


def ledger_cases():
    cases = []
    captured = []
    real = generations.record_generation

    def capture(**metrics):
        payload = real(**metrics)
        captured.append(payload)
        return payload

    orch.record_generation = capture
    generations._post_to_convex = lambda payload: None

    class FakeAgent:
        protocol = "openai_chat"
        _model = "test-model"

    task = orch.Task.__new__(orch.Task)
    task.agent = FakeAgent()

    markdown = "# Title\n\nSome words here, and more. Ünï words 123 too.\n"
    payloads = [
        ("done", {"markdown": markdown, "write_gate": {"written": 3, "placeholder": 1}, "session_id": "sess-1",
                  "title": "T", "timings": {"research_ms": 10, "writing_ms": 20},
                  "research_corpus": "x" * 40, "research_pages": [1, 2, 3], "research_relevant_pages": 2,
                  "research_quality": 0.6666666, "low_research": True,
                  "research_evidence": {"pdf_sources": 1, "source_count": 4, "passage_count": 9},
                  "claim_audit": {"summary": {"claims": 5, "consensus": 2, "single_source": 2, "unsupported": 1,
                                              "contradicted": 0}},
                  "citations": {"summary": {"total": 3, "verified": 2, "probable": 1, "not_found": 0,
                                            "retracted": 0, "high_impact": 1, "dangling_citations": [4, 5]}}},
         None, None),
        ("halted", {"markdown": "# Generation Halted — Insufficient Research Evidence\n\nx",
                    "write_gate": {"written": 0, "placeholder": 2}, "session_id": "s2"}, None, None),
        ("halted-gate", {"markdown": "plain", "write_gate": {"written": 0, "placeholder": 0, "quality": 0.1}}, None, None),
        ("blocked", {"error": "Prompt and source document are unrelated", "blocked": "prompt_document_mismatch",
                     "session_id": "s3"}, None, None),
        ("blocked-only", {"blocked": "survey_limit"}, None, None),
        ("error", None, "the provider refused: " + "x" * 1100, "error"),
        ("empty", {}, None, None),
        ("no-gate", {"markdown": "words only"}, None, None),
    ]
    for name, payload, error, status in payloads:
        captured.clear()
        started = __import__("time").monotonic()
        task.database = FakeStore({f"usage:{__import__('time').strftime('%Y-%m-%d')}": {"m": {"prompt": 11, "completion": 7}}})
        usage_before = {"m": {"prompt": 1, "completion": 2}}
        task._record_generation(
            "the reader's prompt", "doc-1", payload, started, usage_before, error=error, status=status
        )
        record = dict(captured[-1])
        record.pop("createdAt")
        record["totalMs"] = 0
        if "runId" in record and not (payload or {}).get("session_id"):
            record["runId"] = "<random>"
        cases.append({"name": name, "payload": payload, "error": error, "status": status, "record": record})

    metrics_cases = []
    for metrics, prompt in [
        ({"run_id": "r1", "status": "done", "quality": 0.123456, "corpus_chars": 5, "extra": None,
          "citations_total": 2, "dangling_citations": 1, "weird": [1, 2]}, "p"),
        ({}, ""), ({"prompt_tokens": 3, "totalMs": 9, "title": "t", "lowResearch": True}, "ünï prompt"),
    ]:
        record = generations.record_generation(prompt=prompt, **metrics)
        record.pop("createdAt")
        if "run_id" not in metrics:
            record["runId"] = "<random>"
        metrics_cases.append({"prompt": prompt, "metrics": metrics, "record": record})
    return {"write": cases, "record": metrics_cases}


def main():
    dump("unit.json", unit_cases())
    dump("runs.json", runs())
    dump("ledger.json", ledger_cases())


if __name__ == "__main__":
    main()
