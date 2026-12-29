"""Regenerates chunks.json, builds.json, graphs.json, queries.json and vectors.json: what the
real utilis/knowledgeGraph.py (networkx included, with the real MiniLM `Embedder` and a
scripted `Agent.model`) makes of the inputs below.

The Rust port in gui/quill-core/src/knowledge_graph.rs compares its own results with these.

  chunks.json   `_chunk` on texts of every shape (see CHUNKING below)
  builds.json   `build` / `to_json` / `central_nodes` / `communities` / `query` on graphs
                built from scripted extraction replies, with the model calls made
  graphs.json   `load` + analytics on hand-made and random graphs
  vectors.json  text -> the MiniLM vector the Python embedder gave it

CHUNKING: the Python `_chunk` never returns for a text over 1200 characters (after the
chunk that reaches the end it re-appends the last 150 characters forever). Its slicing is
spied on here, and the loop is stopped once a slice reaches the end of the text; the pieces
sliced up to then are what the Rust `chunk` must return. `build` runs on these chunks.

Offline: no provider, no network (HF_HUB_OFFLINE, the repo's local fastembed cache).
Run from anywhere (the output must not depend on PYTHONHASHSEED):
    .venv/bin/python -I gui/quill-core/tests/fixtures/knowledge_graph/gen_cases.py
"""

import json
import os
import pathlib
import random
import re
import sys
import tempfile
import types

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(ROOT))
os.chdir(tempfile.mkdtemp(prefix="graph-gen-"))  # the timing module writes logs under cwd
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["FASTEMBED_CACHE_DIR"] = str(ROOT / "build" / "fastembed-cache")

import numpy as np  # noqa: E402
from loguru import logger  # noqa: E402

logger.remove()

from utilis import knowledgeGraph as KG  # noqa: E402
from utilis.embeddings import Embedder  # noqa: E402
from utilis.knowledgeGraph import KnowledgeGraph  # noqa: E402
from utilis.model import Agent  # noqa: E402


class ScriptedAgent(Agent):
    """`Agent.model` answers from a queue; an `{"error": ...}` item raises."""

    def __init__(self, replies):
        self.replies = list(replies)
        self.calls = []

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

    @staticmethod
    def cosine(a, b):
        return Embedder.cosine(a, b)


EMBEDDER = Recorder()


class Db:
    def __init__(self, rows=None):
        self.rows = dict(rows or {})

    def set(self, key, value):
        self.rows[key] = value

    def get(self, key):
        return self.rows.get(key)


# --- chunking ---------------------------------------------------------------------------

REAL_CHUNK = KnowledgeGraph._chunk


class Stop(Exception):
    pass


class Spy(str):
    pieces = []
    done = False

    def __getitem__(self, key):
        if Spy.done:
            raise Stop()
        piece = str.__getitem__(self, key)
        if isinstance(key, slice):
            Spy.pieces.append(piece.strip())
            if key.stop is not None and key.stop >= len(self):
                Spy.done = True
        return piece


def chunks_of(text):
    """The real `_chunk`, stopped after the slice that reaches the end of the text."""
    Spy.pieces, Spy.done = [], False
    original = KG.re
    KG.re = types.SimpleNamespace(sub=lambda p, r, t: Spy(re.sub(p, r, t)))
    try:
        return [str(c) for c in REAL_CHUNK(text)]
    except Stop:
        return [c for c in Spy.pieces if c]
    finally:
        KG.re = original


KnowledgeGraph._chunk = staticmethod(chunks_of)  # what `build` chunks with, finitely

WATER = ("Water ice on Mars is mixed into the regolith and can be extracted by heating the soil. "
         "Microwave heating drives the vapour out, and a cold trap condenses it into liquid water. "
         "The water supports drinking, farming and rocket propellant for settlers on the surface. ")
POLES = ("Subsurface ice deposits near the poles are reached by drilling, and the ice is melted in place. "
         "Insulated tanks store the extracted water so that it does not freeze again at night. ")


def chunk_cases():
    long_words = (WATER + POLES) * 3
    texts = {
        "empty": "",
        "blank": "  \n\t \n",
        "short": "One short paragraph.\n\nAnother one.",
        "newlines collapse": "a\n\n\n\n\nb\n\n\nc",
        "exactly 1200": ("word " * 240)[:1200],
        "1201": ("word " * 241)[:1201],
        "1201 padded": " " + "x" * 1198 + " ",
        "words over two chunks": long_words,
        "no spaces": "x" * 2500,
        "a space at the half": "y" * 599 + " " + "y" * 1000,
        "a space exactly at the end of the window": "z" * 1200 + " " + "z" * 300,
        "multibyte": ("caf\u00e9 \u2014 na\u00efve \u65e5\u672c\u8a9e " * 200)[:3100],
        "a short tail": ("alpha " * 220)[:1300],
        "a tail inside the overlap": ("beta " * 242)[:1210],
        "triple newlines inside windows": ("line one\n\n\nline two\n\n\n\n" * 150),
        "leading spaces": " " * 700 + "q" * 700,
    }
    return [{"name": n, "text": t, "expect": chunks_of(t)} for n, t in texts.items()]


# --- builds -----------------------------------------------------------------------------

def reply(concepts, relations=()):
    return json.dumps({"concepts": concepts, "relations": [
        {"source": s, "target": t, "relation": r} for s, t, r in relations]})


def snapshot(graph, summary):
    """The summary with each embedding replaced by whether there is one (the vectors are in
    vectors.json)."""
    return {
        "nodes": [{"name": n["name"], "weight": n["weight"], "embedding": n["embedding"] is not None}
                  for n in summary["nodes"]],
        "edges": summary["edges"],
    }


QUESTIONS = [
    ("How is water extracted from the Martian soil?", 8),
    ("How is water extracted from the Martian soil?", 2),
    ("Which tanks store the water?", 5),
    ("What did the medieval poet write about knights?", 8),
    ("Rocket propellant for settlers", 3),
]


def build_scenario(name, corpora, replies, questions=QUESTIONS):
    agent = ScriptedAgent(replies)
    db = Db()
    graph = KnowledgeGraph(agent=agent, embedder=EMBEDDER, db=db)
    summaries = [graph.build(corpus, unique_id="doc-1") for corpus in corpora]
    summary = summaries[-1]
    sizes = {"nodes": graph.nodes_count(), "edges": graph.edges_count()}
    queries = []
    for question, top_k in questions:
        qa = ScriptedAgent([f"Answer to: {question}"])
        graph.agent = qa
        result = graph.query(question, top_k=top_k)
        result["edges"] = sorted(result["edges"], key=lambda e: (e["source"], e["target"]))
        queries.append({"question": question, "top_k": top_k, "calls": qa.calls, "expect": result})
    graph.agent = agent
    return {
        "name": name,
        "corpora": corpora,
        "chunks": [chunks_of(c) for c in corpora],
        "calls": agent.calls,
        "sizes": sizes,
        "stored": sorted(db.rows),
        "expect": snapshot(graph, summary),
        "central": {str(k): graph.central_nodes(k) for k in (10, 3, 1)},
        "communities": [graph.communities()[i] for i in range(len(graph.communities()))],
        "queries": queries,
    }


def builds():
    short = "Microwave heating drives water vapour out of Martian regolith, and a cold trap condenses it."
    long_text = (WATER + POLES) * 6
    n_long = len(chunks_of(long_text))
    out = [
        build_scenario("one chunk", [short], [reply(
            ["microwave heating", "water vapour", "Martian regolith", "cold trap"],
            [("microwave heating", "water vapour", "drives out"), ("cold trap", "water vapour", "condenses"),
             ("Martian regolith", "water vapour", "contains")])]),
        build_scenario("relations outside the concept list, reversed and repeated", [short], [reply(
            ["microwave heating", "cold trap", "microwave heating"],
            [("  cold trap ", "liquid water", " produces "), ("liquid water", "cold trap", "feeds"),
             ("cold trap", "liquid water", "produces"), ("cold trap", "liquid water", "stores"),
             ("cold trap", "cold trap", "is itself"), ("", "cold trap", "dropped"), ("cold trap", "  ", "dropped"),
             ("microwave heating", "cold trap", "   ")])]),
        build_scenario("concepts without relations, extra keys ignored", [short], [json.dumps(
            {"concepts": ["only", "concepts"], "extra": {"ignored": True}})]),
        build_scenario("several chunks accumulate weights", [long_text], [
            reply(["water ice", "regolith", "heating"], [("heating", "water ice", "melts"), ("water ice", "regolith", "is in")]),
            reply(["water ice", "heating", "cold trap", "propellant"], [("heating", "water ice", "melts"), ("cold trap", "water ice", "condenses")]),
            reply(["water ice", "storage tanks", "regolith"], [("water ice", "storage tanks", "is kept in")]),
        ][:n_long] + [reply(["water ice"])] * max(0, n_long - 3)),
        build_scenario("two builds on one graph", [short, short + " Insulated tanks keep it from freezing."], [
            reply(["a1", "a2", "a3"], [("a1", "a2", "r1")]),
            reply(["a2", "a3", "a4"], [("a1", "a2", "r2"), ("a3", "a4", "r1")]),
        ]),
        build_scenario("replies that are a list, prose and an empty fence, then a good one", [long_text], (
            ['["not", "an", "object"]', "I could not find any concepts.", '```\nnot json at all\n```'] + [reply(["y1", "y2"], [("y1", "y2", "z")])] * 10)[:n_long]),
        build_scenario("fenced and repaired replies", [long_text], (
            ['```json\n{"concepts": ["f1", "f2"], "relations": [{"source": "f1", "target": "f2", "relation": "fenced"}]}\n```',
             'Here you go: {"concepts": ["g1", "g2"], "relations": []} enjoy',
             '{"concepts": ["h1", "h2",], "relations": [{"source": "h1", "target": "h2", "relation": "comma"},]}'] + [reply(["k1"])] * 10)[:n_long]),
        build_scenario("a corpus that is blank", ["  \n "], []),
    ]
    return out


# --- graphs -----------------------------------------------------------------------------

def graph_case(name, nodes, edges):
    """A stored summary, loaded: the analytics of the real class."""
    summary = {"nodes": [{"name": n} for n in nodes],
               "edges": [{"source": s, "target": t, "weight": w, "relations": []} for s, t, w in edges]}
    graph = KnowledgeGraph(agent=object(), embedder=object(), db=Db({"graph:g": summary}))
    graph.load("g")
    communities = graph.communities()
    return {
        "name": name,
        "summary": summary,
        "sizes": {"nodes": graph.nodes_count(), "edges": graph.edges_count()},
        "degrees": {n: graph.graph.degree(n) for n in graph.graph.nodes},
        "central": {str(k): graph.central_nodes(k) for k in (10, 3)} if graph.graph.number_of_edges() else None,
        "communities": [communities[i] for i in range(len(communities))],
    }


def ring(names):
    return [(names[i], names[(i + 1) % len(names)], 1) for i in range(len(names))]


def graphs():
    names = [f"n{i:02d}" for i in range(12)]
    out = [
        graph_case("empty", [], []),
        graph_case("one node", ["solo"], []),
        graph_case("two nodes, no edge", ["a", "b"], []),
        graph_case("one self-loop", ["a"], [("a", "a", 1)]),
        graph_case("one edge", ["a", "b"], [("a", "b", 1)]),
        graph_case("two nodes, both directions", ["a", "b"], [("a", "b", 1), ("b", "a", 2)]),
        graph_case("a path", names[:6], [(names[i], names[i + 1], 1) for i in range(5)]),
        graph_case("a ring", names[:8], ring(names[:8])),
        graph_case("a star", names[:7], [(names[0], n, 1) for n in names[1:7]]),
        graph_case("a complete graph", names[:5], [(a, b, 1) for a in names[:5] for b in names[:5] if a < b]),
        graph_case("two triangles apart", names[:6], [(names[0], names[1], 1), (names[1], names[2], 1), (names[0], names[2], 1),
                                                       (names[3], names[4], 1), (names[4], names[5], 1), (names[3], names[5], 1)]),
        graph_case("two cliques joined by a bridge", names[:8],
                   [(a, b, 1) for a in names[:4] for b in names[:4] if a < b] + [(a, b, 1) for a in names[4:8] for b in names[4:8] if a < b] + [(names[3], names[4], 1)]),
        graph_case("an isolated node among edges", names[:5], [(names[0], names[1], 1), (names[1], names[2], 1)]),
        graph_case("self-loops among edges", names[:4], [(names[0], names[0], 1), (names[0], names[1], 1), (names[1], names[2], 1), (names[2], names[2], 1), (names[2], names[3], 1)]),
        graph_case("parallel edges", names[:3], [(names[0], names[1], 1), (names[0], names[1], 3), (names[1], names[2], 1), (names[1], names[0], 1)]),
        graph_case("edge-only nodes come after the listed ones", ["b"], [("b", "z", 1), ("a", "b", 1), ("z", "a", 1)]),
        graph_case("names that sort unlike their order", ["Zeta", "alpha", "Beta", "\u00e9mile", "\u00f1and\u00fa", "10", "9", "a b", "A"],
                   [("Zeta", "alpha", 1), ("alpha", "Beta", 1), ("Beta", "\u00e9mile", 1), ("\u00e9mile", "\u00f1and\u00fa", 1), ("\u00f1and\u00fa", "10", 1), ("10", "9", 1), ("9", "a b", 1), ("a b", "A", 1), ("A", "Zeta", 1), ("Beta", "10", 1)]),
        graph_case("ties everywhere", names[:6], [(a, b, 1) for a in names[:6] for b in names[:6] if a < b and (int(a[1:]) + int(b[1:])) % 2 == 1]),
    ]
    rng = random.Random(20261226)
    for index in range(70):
        count = rng.randint(3, 40)
        labels = [f"c{rng.randint(0, 999):03d}-{i}" for i in range(count)]
        density = rng.choice([1.0, 1.5, 2.0, 3.0])
        edges = []
        for _ in range(int(count * density)):
            a, b = rng.choice(labels), rng.choice(labels)
            if rng.random() < 0.04:
                b = a
            edges.append((a, b, rng.randint(1, 3)))
        out.append(graph_case(f"random {index}", labels, edges))
    return out


def main():
    chunks, built, loaded = chunk_cases(), builds(), graphs()
    vectors = {}
    for text, vector in sorted(EMBEDDER.vectors.items()):
        wanted = np.asarray(vector, dtype=np.float32)
        compact = [float(str(x)) for x in wanted]
        assert np.array_equal(np.asarray(compact, dtype=np.float32), wanted), text
        vectors[text] = compact
    # A concept's cosine with the question must not sit on the 0.15 floor or on a tie.
    margins = []
    for run in built:
        for query in run["queries"]:
            qv = EMBEDDER.embed_one(query["question"])
            scores = [Embedder.cosine(EMBEDDER.embed_one(n["name"]), qv) for n in run["expect"]["nodes"] if n["name"].strip()]
            margins += [abs(s - 0.15) for s in scores]
            margins += [abs(a - b) for i, a in enumerate(scores) for b in scores[i + 1:]]
    print("closest cosine to the floor or to another:", min(margins))
    assert min(margins) > 1e-5
    for name, value in (("chunks.json", chunks), ("builds.json", built), ("graphs.json", loaded), ("vectors.json", vectors)):
        (HERE / name).write_text(json.dumps(value, indent=None if name == "vectors.json" else 1,
                                            ensure_ascii=False, sort_keys=True) + "\n")
    print("chunks:", len(chunks), "builds:", len(built), "graphs:", len(loaded), "vectors:", len(vectors))


if __name__ == "__main__":
    main()
