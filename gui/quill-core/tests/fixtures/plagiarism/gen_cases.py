"""Generates cases.json: what the real components/PlagiarismEngine.py makes of each document.

Run from the repository root:
    .venv/bin/python -I gui/quill-core/tests/fixtures/plagiarism/gen_cases.py

The embedder is a bag of words over integer counts (exact in both languages), the Oracle and the
Quill persona answer from the replies a case lists, in call order, and every prompt they were
sent is recorded for the Rust port to be held to.
"""
import json
import math
import pathlib
import re
import sys
import types

ROOT = pathlib.Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT))

from components.PlagiarismEngine import PlagiarismEngine  # noqa: E402
from utilis.pydanticModels import OracleDecision  # noqa: E402


class Bag:
    """Counts of hashed words: 64 buckets, the words of three letters or more."""

    def embed_one(self, text):
        vector = [0.0] * 64
        for token in re.split(r"[^a-z0-9]+", text.lower()):
            if len(token) > 2:
                h = 7
                for byte in token.encode():
                    h = (h * 31 + byte) % (1 << 32)
                vector[h % 64] += 1.0
        return vector

    def embed(self, texts):
        return [self.embed_one(t) for t in texts if t.strip()]

    def similarity(self, a, b):
        dot = sum(x * y for x, y in zip(a, b))
        na, nb = math.sqrt(sum(x * x for x in a)), math.sqrt(sum(y * y for y in b))
        cosine = 0.0 if na == 0 or nb == 0 else max(-1.0, min(1.0, dot / (na * nb)))
        return (cosine + 1.0) / 2.0


SOURCE = (
    "The harbour cranes of Port Verdana were first raised along the eastern quay in 1931, when the Harbour "
    "Authority ordered four steam jib cranes from a Clyde shipyard. Each crane lifted six tonnes, more than "
    "doubling the speed at which coasters were unloaded. By 1932 the Port Verdana berths handled almost twice "
    "the cargo of the year before, and the Harbour Authority published its first annual tonnage report."
)
OTHER = (
    "Zebra herds crossed the plain each spring while the lions waited in the long grass beside the river, "
    "and the vultures circled above the water holes until the herds had passed."
)

CASES = [
    {
        "name": "original prose",
        "document": "# Cranes\n\nA steam winch drove the luffing jib of each crane, and the driver watched the hook from a small cab at the foot of the jib. The signaller on the quay called every swing of the load.\n\n## Decline\n\nContainer ships arrived in the seventies and the old cranes could not keep a berth profitable, so the Authority sold the iron.",
        "sources": [SOURCE],
        "replies": [],
    },
    {
        "name": "mechanical problems",
        "document": "# Chapter 1 Origins\n\nThe cranes were raised in 1931 and the cranes were raised in 1931 again by the Authority, which is the the point of the story and also foo and foo.\n\n# Chapter 1 Origins\n\nThe cranes were raised in 1931 and the cranes were raised in 1931 again by the Authority, which is the the point of the story and also foo and foo.\n\n## 1.1 Mechanism\n\nIn this section we will discuss how the winch worked, and it is important to note that furthermore the jib moved.\n\n## Part Two\n\nI'm sorry, but I cannot help with that request as an AI language model.\n\nShort block.",
        "sources": [OTHER],
        "replies": [],
    },
    {
        "name": "copied from a source",
        "document": "The harbour cranes of Port Verdana were first raised along the eastern quay in 1931, when the Harbour Authority ordered four steam jib cranes from a Clyde shipyard.\n\nEach crane lifted six tonnes, more than doubling the speed at which coasters were unloaded.\n\nA winch and a jib moved the cargo between the ship and the quay each day of the year.",
        "sources": [SOURCE],
        "replies": [
            json.dumps({"thoughts": "Two passages are copied from the source.", "decision": "continue_research", "next_queries": [], "confidence": 0.9}),
            "Back in 1931 the Harbour Authority bought four steam jib cranes from a shipyard on the Clyde and put them on the eastern quay of Port Verdana.",
            "  ",
        ],
    },
    {
        "name": "no passages and no sources",
        "document": "",
        "sources": [],
        "replies": [],
    },
]

calls = []
out = []
for case in CASES:
    replies = list(case["replies"])
    served = []
    calls.clear()

    def oracle(prompt):
        calls.append({"persona": "oracle", "prompt": prompt})
        reply = replies.pop(0) if replies else json.dumps({"thoughts": "Reviewed.", "decision": "done", "next_queries": [], "confidence": 0.7})
        served.append(reply)
        return OracleDecision(**json.loads(reply))

    def quill(prompt, skill="", temperature=None):
        calls.append({"persona": "quill", "prompt": prompt, "skill": skill})
        reply = replies.pop(0) if replies else "A reworded passage that keeps the facts."
        served.append(reply)
        return reply

    agent = types.SimpleNamespace(Oracle=oracle, Quill=quill)
    store = types.SimpleNamespace(set=lambda key, value: None, get=lambda key: None)
    engine = PlagiarismEngine(agent=agent, embedder=Bag(), db=store)
    report = engine.run(case["document"], case["sources"], unique_id="")
    out.append({**{k: case[k] for k in ("name", "document", "sources")}, "served": served, "calls": list(calls), "report": report})

path = pathlib.Path(__file__).with_name("cases.json")
path.write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
print("wrote", path, len(out), "cases")
