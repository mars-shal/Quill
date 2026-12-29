"""Generate the parity fixtures for `quill_core::prose` from the real Python modules.

Run from the repo root (no network, no model: only pure functions and a scripted agent):

    .venv/bin/python -I gui/quill-core/tests/fixtures/prose/gen_cases.py

Writes one `<module>.json` per ported module next to this file. Each maps a Python function to
a list of cases (`args` and the exact `out` the Python returned), and the two functions that
call a model (`readability.repair_paragraphs`, `Humanizer.run`) also record the `trace` of
prompts, temperatures and scripted replies. Inputs are fixed texts plus a seeded fuzz, so
re-running reproduces the same files.
"""

from __future__ import annotations

import json
import random
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT))

from loguru import logger  # noqa: E402

logger.remove()

from components import humanizer, readability, references, structure  # noqa: E402
from utilis import aidetect, coherence  # noqa: E402

OUT = Path(__file__).resolve().parent
RNG = random.Random(20261226)

# ---------------------------------------------------------------------------
# Corpus
# ---------------------------------------------------------------------------

HUMAN = (
    "I didn't expect the harbour to be so quiet that morning. We'd walked down from the "
    "station, three of us, and the only sound was gulls; nothing else moved. By eight "
    "o'clock the fog had lifted (mostly), and the ferry, which usually runs late, was "
    "already loading. Was it luck? Maybe. Tickets cost 14.50 each, and Marta paid for all "
    "of them because she'd lost a bet."
)
ROBOT = (
    "Furthermore, the framework provides a comprehensive foundation for the analysis of "
    "complex organisational data. Moreover, the system plays a crucial role in the delivery "
    "of reliable and scalable services. Additionally, the platform enables teams to "
    "coordinate effectively across multiple regions and time zones. Therefore, the approach "
    "offers a robust framework for long term planning and sustainable growth. Thus, the "
    "organisation can deliver consistent outcomes for every stakeholder in the network."
)
ROBOT_PLAIN = (
    "The framework provides a stable foundation for the analysis of complex data. The "
    "system provides a reliable service for the teams in every region. The platform "
    "provides a clear view of the work for the people in the group. The approach provides "
    "a steady path for the plans of the whole company. The model provides a simple way to "
    "compare the results of the tests in the lab."
)
ACADEMIC = (
    "Previous studies of urban heat have relied on sparse station records (Smith, 2019), "
    "although satellite products now resolve surface temperature at 30 m [1]. We compare "
    "both sources across 12 cities, because the two disagree most where tree cover is "
    "lowest; the gap reaches 4.2 degrees in some districts. Reported effects differ by "
    "method, which complicates any single estimate. See also Jones et al. (2021) and "
    "doi:10.1000/xyz123 for the full protocol."
)
DENSE_SENTENCES = [
    "The institutionalisation of intergovernmental coordination mechanisms necessitates "
    "comprehensive reconsideration of administrative responsibilities, which generates "
    "considerable organisational uncertainty.",
    "Notwithstanding methodological heterogeneity, the quantification of socioeconomic "
    "vulnerabilities demonstrates substantial interdependencies between infrastructural "
    "investments and demographic transformations of 12% across 2010 and 2020.",
    "Contemporary epistemological considerations regarding interdisciplinary collaboration "
    "underscore the multidimensional characteristics of environmental sustainability "
    "assessments.",
    "The operationalisation of probabilistic classification algorithms presupposes "
    "representative annotation procedures, notwithstanding considerable computational "
    "limitations.",
]
FLAT_SENTENCES = [
    "The cat sat on the mat and the dog ran to the park.",
    "A man had a big red car and we all got in it.",
    "It is a fun day for us all to go and see the sea.",
    "The sun is up and the sky is blue and we see 3 birds.",
]


def dense(n: int, offset: int = 0) -> str:
    return " ".join(DENSE_SENTENCES[(offset + i) % 4] for i in range(n))


def flat(n: int, offset: int = 0) -> str:
    return " ".join(FLAT_SENTENCES[(offset + i) % 4] for i in range(n))


TEXTS = [
    "",
    "   \n\n  ",
    "\n",
    "Hello world.",
    "Hello there. How are you? Fine!",
    "No terminator here but plenty of words to fill the space for a few more words",
    "...!?",
    HUMAN,
    ROBOT,
    ROBOT_PLAIN,
    ACADEMIC,
    dense(4),
    flat(4),
    f"# Title\n\n{HUMAN}\n\n## Methods\n\n{ROBOT}\n\n- item one\n- item two\n\n{ACADEMIC}\n",
    f"{ROBOT}\n\n{ROBOT_PLAIN}\n\n{HUMAN}",
    f"{ROBOT}\r\n\r\n{HUMAN}\r\n\r\n{ACADEMIC}\r\n",
    f"{HUMAN}\n \n{ROBOT}\n\t\n\n{ACADEMIC}",
    f"{HUMAN}\x0b{ROBOT}\x0c{ACADEMIC}\x1c{HUMAN}\x1d{ROBOT_PLAIN}\x85{HUMAN}\u2028{ROBOT}\u2029{HUMAN}",
    f"{HUMAN}\u00a0\u3000{ROBOT}\u2003{ACADEMIC}",
    "1. First item with several words in it, and then more.\n2. Second item here.\n\n"
    "* bullet one\n* bullet two\n\n+ plus item\n\n10) tenth item here\n\n3. third",
    "> A quoted line that goes on for a while, because quotes are long.\n> And another.\n\n"
    "| a | b |\n|---|---|\n| 1 | 2 |\n\n```python\nx = 1\n\n\ny = 2\n```\n\nAfter the fence we "
    "continue with a plain paragraph of reasonable length, and a clause; and a closing remark.",
    "```\nunterminated fence\n\nstill inside\n\n" + HUMAN,
    "    indented code looks like a paragraph\n\n   # not a heading with three spaces\n\n"
    "    # four spaces then hash\n\n#NoSpaceHeading is prose\n\n####### seven hashes\n\n###### six",
    "#\tTab heading\n\n#\n\n# \n\n##   Spaced   ##\n\n### Title ###   \n\n#### x #### y\n",
    "Caf\u00e9 na\u00efve r\u00e9sum\u00e9 Z\u00fcrich: the d\u00e9j\u00e0 vu was strong, and the "
    "\u201ccurly quotes\u201d stayed \u2018curly\u2019 too \u2014 even the em dash. "
    "Don\u2019t split this. It isn\u2019t ASCII at all, we\u2019re sure.",
    "\u65e5\u672c\u8a9e\u306e\u6587\u7ae0\u3067\u3059\u3002\u3053\u308c\u306f\u30c6\u30b9\u30c8\u3067\u3059\u3002 "
    "Mixed with English words that fill the sentence out nicely. And more of them here!",
    "\u0647\u0630\u0627 \u0646\u0635 \u0639\u0631\u0628\u064a \u0642\u0635\u064a\u0631. "
    "Then English follows with enough words to count properly in this test sentence. "
    "\u0662\u0660\u0662\u0666 and 3.14 and 1,000 and 45% and 2020-2021.",
    "Emoji \U0001f600 appear here, and \U0001f680 there; the text keeps going for a while so "
    "that the word count passes the minimum. Even so, the \U0001f9ea tests must hold.",
    "We think we can. We know we will. We believe we should, and we're certain we must, "
    "so we say we do. Were we wrong? We weren't. We'd said so; we've shown it.",
    "Red, green, and blue are colours. State-of-the-art, well-known, or high-tech tools help. "
    "Apples, pears and plums; cats, dogs, or birds. Ham, eggs, and ham again. a, b, and c d.",
    "Don't stop. It's fine, they're here, we've won, I'll go, he'd say, I'm sure, O'Brien's cat. "
    "Dont, isn\u2019t, 'tis, ''s, x's, y'z, rock'n'roll, it'sx, we'dn't.",
    "Numbers: 3.14, 1,000, 45%, 2020-2021, 1.2.3, 10,5, 7%%, ,5 and .5 and 5. and 12,345.67%.",
    "The ratio was 3.5 in 2019 and 4.1 in 2020; by 2021 it reached 12%. We measured 30 m "
    "tiles across 5 sites: 1,200 samples each, ranging from 0.5 to 9.75 units.",
    "A. First point is lettered here.\n\nb) second point has a paren.\n\nIV. Roman numeral "
    "heading text goes here for a while to make a paragraph.\n\n"
    "Chapter 3: Methods and materials for the long-form study of prose.",
    "Short.\n\nAlso short.\n\nNot much here at all.\n\nBut enough paragraphs to count them.",
    "A very long sentence that never really stops because it keeps adding clauses and "
    "subclauses and then more clauses until the reader runs out of breath and the grammar "
    "gives way under the weight of all those conjunctions and commas and the like, so that "
    "nobody could possibly call it readable by any measure at all anywhere",
    "Term. Another term. Yet another term. Still more terms. Final term. " * 8,
    "the the the the the the the the the the the the the the the the",
    "I'm sorry, but I cannot help with that. As an AI language model, I was designed to "
    "answer questions. Please provide more information so I can try again.",
    "Click the button to confirm, cancel, save or delete. Sign in to subscribe to the "
    "newsletter; accept cookies and the privacy policy. Download items from your inbox.",
    "\u00d7 \u2715 \u2716 \u2714 \u2611 close \u00d7 the dialog and \u2714 accept this long sentence that has enough words",
]

WORD_POOL = (
    "system data model result method analysis theory study design process policy market "
    "network energy cell language memory climate budget signal pattern survey sample trial "
    "framework measure outcome factor region season figure account claim source record "
    "district harbour engine ledger garden bridge letter window orchard compass margin"
).split()
FUNC_POOL = (
    "the a of to in and that is for with as on by from at or which when because although "
    "while if since after before though who unless whereas this these it there we are was"
).split()
SPECIAL = [
    "don't", "isn't", "we're", "they've", "I'll", "he'd", "it's", "I'm", "O'Brien's",
    "3", "42", "3.14", "1,000", "45%", "2020", "na\u00efve", "Z\u00fcrich", "caf\u00e9",
    "\u65e5\u672c\u8a9e", "state-of-the-art", "well-known", "We", "we", "(see below)",
    "furthermore", "Moreover,", "plays a crucial role", "in the realm of", "red, green, and blue",
    "alpha, beta, or gamma", "thus", "therefore", "delve into", "a testament to",
    "x;", "y:", "\u2014", "\u2013", "really?", "wow!", "[1]", "(Smith, 2019)",
]
ENDINGS = [".", ".", ".", ".", "!", "?", "...", '."', ".)", ".\u201d", ".\u2019", ".]", "?!", ". "]


def fuzz_sentence() -> str:
    count = RNG.randint(3, 24)
    words = []
    for _ in range(count):
        roll = RNG.random()
        if roll < 0.12:
            words.append(RNG.choice(SPECIAL))
        elif roll < 0.5:
            words.append(RNG.choice(FUNC_POOL))
        else:
            words.append(RNG.choice(WORD_POOL))
    words[0] = words[0][:1].upper() + words[0][1:]
    return " ".join(words) + RNG.choice(ENDINGS)


def fuzz_paragraph() -> str:
    joiner = RNG.choice([" ", " ", " ", "  ", " \t", "\n"])
    return joiner.join(fuzz_sentence() for _ in range(RNG.randint(1, 6)))


def fuzz_block() -> str:
    roll = RNG.random()
    if roll < 0.72:
        return fuzz_paragraph()
    if roll < 0.80:
        return RNG.choice(["#", "##", "###", "######"]) + " " + " ".join(RNG.sample(WORD_POOL, 3))
    if roll < 0.88:
        marker = RNG.choice(["- ", "* ", "+ ", "1. ", "2) "])
        return "\n".join(marker + fuzz_sentence() for _ in range(RNG.randint(1, 3)))
    if roll < 0.92:
        return "> " + fuzz_sentence()
    if roll < 0.95:
        return "| a | b |\n|---|---|\n| 1 | 2 |"
    return "```\ncode line\n\nmore code\n```"


def fuzz_doc() -> str:
    separator = RNG.choice(["\n\n", "\n\n", "\n\n", "\n\n\n", "\n \n", "\r\n\r\n"])
    return separator.join(fuzz_block() for _ in range(RNG.randint(1, 5))) + RNG.choice(["", "\n", "\n\n"])


FUZZ_DOCS = [fuzz_doc() for _ in range(32)]
FUZZ_PARAS = [fuzz_paragraph() for _ in range(30)]
DOCS = TEXTS + FUZZ_DOCS
PARAS = [t for t in TEXTS if t.strip()] + FUZZ_PARAS


def blocks_of(doc: str) -> list[str]:
    return [b.strip() for b in re.split(r"\n\s*\n", doc)]


def case(*args, out):
    return {"args": list(args), "out": out}


FILES: dict[str, dict[str, list]] = {
    name: {} for name in ("readability", "structure", "references", "coherence", "aidetect", "humanizer")
}


def put(module: str, function: str, cases: list) -> None:
    FILES[module][function] = cases
    print(f"{module}.{function}: {len(cases)} cases")


# ---------------------------------------------------------------------------
# A scripted agent: the same calls the real Agent.Quill receives, recorded.
# ---------------------------------------------------------------------------


class ScriptedAgent:
    def __init__(self, replies):
        self.replies = list(replies)
        self.calls = []

    def Quill(self, prompt, skill="", temperature=None):
        index = len(self.calls)
        reply = self.replies[index] if index < len(self.replies) else None
        self.calls.append({"prompt": prompt, "temperature": temperature, "reply": reply})
        if reply is None:
            raise RuntimeError("scripted failure")
        return reply


# ---------------------------------------------------------------------------
# readability
# ---------------------------------------------------------------------------

WORDS = (
    "the cat sat quietly simplification rhythm e ye queue UPPER don't co-operate na\u00efve "
    "beautiful create idea area science fire hour people every different evening maybe "
    "yellow rhyme eye you queued Quill 3rd x-ray state-of-the-art o'clock it's we\u2019re "
    "ae ee aeiouy bcd bcde ee-e eee the\u2019 a quietly table apple bye cafe cafe\u0301 "
    "ONE one-e thee threee rye rhythmic quantification institutionalisation".split()
)
put("readability", "syllables", [case(w, out=readability.syllables(w)) for w in WORDS + ["", "123", "'", "-"]])
put("readability", "flesch_reading_ease", [case(t, out=readability.flesch_reading_ease(t)) for t in PARAS])
put("readability", "prose_paragraphs", [case(t, out=[list(p) for p in readability.prose_paragraphs(t)]) for t in DOCS])

IS_PROSE = [b for doc in DOCS for b in blocks_of(doc)][:160] + [
    "# Heading with many words in it so that it would otherwise count as prose text here ok",
    "#\tTab heading with many words in it so that it would otherwise count as prose text ok",
    "####### seven hashes with many words in it so that it would count as prose text for sure",
    "#NoSpace with many words in it so that it would count as prose text for sure here",
    "1. numbered with many words in it so that it would otherwise count as prose text here",
    "4. numbered four with many words in it so that it would count as prose text for sure",
    "- dash item with many words in it so that it would otherwise count as prose text here",
    "-no space dash with many words in it so that it would count as prose text for sure ok",
    "|table with many words in it so that it would otherwise count as prose text for sure",
    "```code with many words in it so that it would otherwise count as prose text for sure",
    "> quote with many words in it so that it would otherwise count as prose text for sure",
    "one two three four five six seven eight nine ten eleven",
    "one two three four five six seven eight nine ten eleven twelve",
    "# \u00e9 one two three four five six seven eight nine ten eleven twelve",
]
put("readability", "_is_prose", [case(t, out=readability._is_prose(t)) for t in IS_PROSE])

OUTLIER_PARAMS = [(8.0, 45.0, 20), (20.0, 30.0, 5), (-100.0, 150.0, 1), (8.0, 45.0, 60), (50.0, 60.0, 12)]
special_docs = [f"{dense(4)}\n\n{HUMAN}\n\n{flat(5)}\n\n# Head\n\n{dense(3, 1)}", f"{flat(6)}\n\n{flat(3, 2)}"]
put(
    "readability",
    "outliers",
    [
        case(doc, *params, out=readability.outliers(doc, low=params[0], high=params[1], min_words=params[2]))
        for doc, all_params in [(d, True) for d in special_docs] + [(d, False) for d in TEXTS + FUZZ_DOCS[:12]]
        for params in (OUTLIER_PARAMS if all_params else OUTLIER_PARAMS[:1])
    ],
)

SIMPLE = {
    "institutionalisation": "setup", "intergovernmental": "joint", "coordination": "planning",
    "mechanisms": "tools", "necessitates": "needs", "comprehensive": "full",
    "reconsideration": "review", "administrative": "office", "responsibilities": "duties",
    "considerable": "real", "organisational": "team", "uncertainty": "doubt",
}


def simplify(text: str) -> str:
    def swap(match):
        word = match.group(0)
        if word.lower() in SIMPLE:
            return SIMPLE[word.lower()]
        return "idea" if len(word) >= 9 else word

    text = re.sub(r"[A-Za-z]+", swap, text)
    text = re.sub(r", (\w)", lambda m: ". " + m.group(1).upper(), text)
    return text


def complexify(text: str) -> str:
    text = text.replace(" and ", ", notwithstanding the considerable interdependencies, and ")
    return text.replace(". ", ", whereas the institutionalisation of it demonstrates substantial transformations. ")


KEEP_PAIRS = []
for original in [dense(4), dense(3, 1), dense(2, 2), flat(4), flat(2, 1), HUMAN, ROBOT, ACADEMIC, "Short one. Two."]:
    variants = [
        original,
        simplify(original),
        complexify(original),
        " ".join(original.split()[: max(5, len(original.split()) // 2)]),
        original.replace(". ", "; "),
        re.sub(r"\d+%?", "", original),
        simplify(original) + " Added: 99 new facts.",
        simplify(original).replace(". ", " "),
        "x" * 39,
        simplify(" ".join(original.split()[: int(len(original.split()) * 0.85)])),
    ]
    KEEP_PAIRS += [(original, v) for v in variants]
put(
    "readability",
    "_keep_rewrite",
    [
        case(o, c, low, high, out=readability._keep_rewrite(o, c, low=low, high=high))
        for o, c in KEEP_PAIRS
        for low, high in ((8.0, 45.0), (20.0, 30.0))
    ],
)

NUMBER_TEXTS = [t for t in TEXTS if re.search(r"\d", t)] + ["", "1", "1.", "1,", "1.2.3,4", "%", "5%%", "\u0662\u0660 and \uff11\uff12%", "1.5.", "a1b22c333"]
put("readability", "_NUMBER", [case(t, out=sorted(set(readability._NUMBER.findall(t)))) for t in NUMBER_TEXTS])

REPLACE_DOCS = [
    (f"# H\n\n{dense(2)}\n\n- a list item\n\n{flat(3)}\n\n{HUMAN}\n", {0: "FIRST NEW", 2: "THIRD NEW"}),
    (f"{dense(2)}\n\n\n\n{flat(3)}\n \n{HUMAN}", {1: "SECOND NEW"}),
    (f"  {dense(2)}  \n\n{flat(3)}", {0: "A", 1: "B", 5: "C"}),
    (f"{dense(2)}\n\n{flat(3)}", {}),
    ("", {0: "x"}),
    ("\n\n\n", {0: "x"}),
    (f"{dense(2)}\r\n\r\n{flat(3)}\r\n", {0: "ONE", 1: "TWO"}),
    (f"```\ncode\n\nmore\n```\n\n{HUMAN}", {0: "R0", 1: "R1", 2: "R2"}),
    (f"{HUMAN}\n\n\n\n\n{ROBOT}\n\n", {1: "tail"}),
]
put(
    "readability",
    "_replace_paragraphs",
    [case(d, {str(k): v for k, v in r.items()}, out=readability._replace_paragraphs(d, r)) for d, r in REPLACE_DOCS],
)

MARK_REPLIES = [
    "[[1]] one\n\n[[2]] two\n\n[[3]] three",
    "[[1]] one\n[[2]] two",
    "preamble\n[[1]] one\n\n[[2]]   two with   spaces\n  \n [[3]] three\n",
    "[[1]]one",
    "[[1]]\n[[2]] two",
    "[[1]] inline [[2]] still inline\n[[3]] third",
    "[[10]] ten\n[[0]] zero\n[[2]] two",
    "[[1]] multi\nline\nbody\n\n\n[[2]] next",
    "no markers at all",
    "",
    "[[1]]",
    "[[1]] [[2]] [[3]]",
    "[[ 1 ]] spaced\n[[a]] letter\n[1] single",
    "[[1]] one\n\t\n\t[[2]] two",
    "[[1]] caf\u00e9 \u00fcber\n\n[[2]] \u65e5\u672c\n",
    "[[001]] zeros\n[[99999999999999999999999]] huge",
    "[[1]] one \n[[1]] repeated",
    "[[1]] trailing newline\n",
    "[[1]] a\r\n[[2]] b\r\n",
    "text [[1]] a\n\n[[2]] b [[3]]",
]
# The marker number is capped at u64::MAX, which is where the Rust port saturates.
put(
    "readability",
    "_MARK",
    [case(r, out=[[min(int(n), 2**64 - 1), body] for n, body in readability._MARK.findall(r)]) for r in MARK_REPLIES],
)


def repair_case(name, markdown, replies, *, agent=True, low=8.0, high=45.0, min_words=20, max_paragraphs=8, temperature=0.4):
    scripted = ScriptedAgent(replies)
    text, report = readability.repair_paragraphs(
        markdown,
        scripted if agent else None,
        low=low,
        high=high,
        min_words=min_words,
        max_paragraphs=max_paragraphs,
        temperature=temperature,
    )
    return {
        "name": name,
        "args": {
            "markdown": markdown,
            "agent": agent,
            "low": low,
            "high": high,
            "min_words": min_words,
            "max_paragraphs": max_paragraphs,
            "temperature": temperature,
        },
        "trace": scripted.calls,
        "out": {"text": text, "report": report},
    }


def numbered(rows):
    return "\n\n".join(f"[[{i + 1}]] {r}" for i, r in enumerate(rows))


dense_doc = f"# Report\n\n{dense(3)}\n\n{HUMAN}\n\n{flat(5)}\n\n- keep this list\n\n{dense(2, 2)}\n"
flagged = readability.outliers(dense_doc)
simplified = [simplify(row["text"]) for row in flagged]
six_dense = "\n\n".join(dense(3, i) for i in range(6)) + "\n\n" + HUMAN
six_flagged = readability.outliers(six_dense)
repairs = [
    repair_case("rewrites accepted", dense_doc, [numbered(simplified)]),
    repair_case("one rewrite rejected as a summary", dense_doc, [numbered([simplified[0], "Too short.", simplified[2]] + simplified[3:])]),
    repair_case("batch failure keeps the original", dense_doc, [None]),
    repair_case("no provider", dense_doc, [], agent=False),
    repair_case("nothing flagged", HUMAN + "\n\n" + ACADEMIC, ["unused"]),
    repair_case("empty document", "", ["unused"]),
    repair_case(
        "six paragraphs go out in two batches",
        six_dense,
        [numbered([simplify(r["text"]) for r in six_flagged[:4]]), numbered([simplify(r["text"]) for r in six_flagged[4:]])],
    ),
    repair_case(
        "second batch fails",
        six_dense,
        [numbered([simplify(r["text"]) for r in six_flagged[:4]]), None],
    ),
    repair_case("cap on paragraphs", six_dense, [numbered([simplify(r["text"]) for r in six_flagged[:2]])], max_paragraphs=2),
    repair_case("markers out of range and a missing one", dense_doc, ["[[9]] " + simplified[0] + "\n\n[[0]] x\n\n[[2]] " + simplified[1]]),
    repair_case("empty reply", dense_doc, [""]),
    repair_case("wide band flags the flat paragraphs", f"{flat(5)}\n\n{flat(4, 1)}", [numbered([complexify(flat(5)), complexify(flat(4, 1))])], low=0.0, high=40.0, temperature=0.9),
    repair_case("figures dropped", dense_doc, [numbered([re.sub(r"\d+%?", "", s) for s in simplified])]),
    repair_case("reply with prose around the markers", dense_doc, ["Here you go:\n\n" + numbered(simplified) + "\n\nHope that helps!"]),
]
put("readability", "repair_paragraphs", repairs)

# ---------------------------------------------------------------------------
# structure
# ---------------------------------------------------------------------------

HEADING_DOCS = TEXTS + FUZZ_DOCS[:8] + [
    "# Title\n## Sub\n### Third ###\n#### Fourth #### \n##### Fifth\n###### Sixth\n####### Seventh\n",
    "#Title\n# \n#\n##\n### \t\n#  x  \n#\ty\n# a # b\n# # \n# ##\n######\n###### #\n",
    "# Title\r\n## With CR\r\n",
    "no headings at all\nnot even one",
    "  # indented\n\t# tabbed\n#heading\n# real\n",
    "# **Bold** `code` _under_ ~~strike~~\n# 1. Introduction\n# Chapter 2: Methods\n",
    "# Caf\u00e9 \u00fcber\n## \u65e5\u672c\u8a9e\n",
    "# Abstract\n# Introduction\n# Literature Review\n# Methodology\n# Results\n# Discussion\n# Conclusion\n# References\n",
    "# Summary\n# Context\n# Findings\n# Recommendations\n# Next steps\n# References\n",
    "# executive summary\n## Background and context\n## Key findings\n",
]
put("structure", "headings", [case(d, out=structure.headings(d)) for d in HEADING_DOCS])

NORMALISE = [
    "1. Introduction", "Chapter 3: Methods", "II. Background", "a) intro", "(1) x", "1) y",
    "1.2.3 Results", "**Bold** `code` _x_ ~y~", "Section 4 \u2013 Findings", "Part 2.", "INTRODUCTION",
    "i. Foo", "c. Foo", "A. Foo", "R\u00e9sum\u00e9", "\u0391\u0392\u0393 greek",
    "\uff11. fullwidth digit", "\u0663. arabic digit", "chapter  \t 3.  Spaced", "Chapter x", "Part", "part 1",
    "section 12.", "vi) conclusion", "mix. Not", "d.Foo", "1.Foo", "1 Foo", "1. 2. Foo", "(a) lettered",
    "(12)Closed", "12)Closed", "Chapter 3 Methods", "chapter3 methods", "CHAPTER 3:", "Part IV: Foo",
    "xv. Fifteenth", "ix) Ninth", "m. Thousand", "mm. Two thousand", "q. Quest", "I. Roman one",
    "  leading spaces", "", "   ", "***", "1.", "1. ", "A.", "a)", "1.1 Scope", "2024 Review",
    "3 Results and 4 Discussion", "Methods & Materials", "Related Work / Background", "Next-steps",
    "Section\u00a05: nbsp", "\u017fection 5 long s", "\u212aelvin sign", "caf\u00e9 ii. x", "Works Cited",
    "I) i) one", "1.2. x", "1.2.) x", "1.) x", ".1 x", "(1.2) x", "[1] bracket", "# nested #",
    "Chapter 1.2: x", "Chapter 1.2 x", "Section 3: \u201cQuoted\u201d", "a. b. c. d.",
    "\u0130stanbul", "\u0131 dotless", "Introduction\u00a0", "\tTabbed Chapter 7 - x",
]
put("structure", "_normalise", [case(h, out=structure._normalise(h)) for h in NORMALISE])

VALIDATE_TYPES = ["thesis", "Paper", "report", "Lab Report", "  Thesis ", "white-paper", "", "case-study", "THESIS", "paper ", "re-port", "essay", "\u00e9tude"]
VALIDATE_DOCS = HEADING_DOCS[-10:] + HEADING_DOCS[:6] + [
    "# 1. Abstract\n# 2. Introduction\n# 3. Related Work\n# 4. Approach\n# 5. Findings\n# 6. Discussion\n# 7. Limitations\n# 8. Conclusions\n# 9. Bibliography\n",
    "# EXECUTIVE SUMMARY\n# Background\n# Results\n# Recommendation\n# Next Step\n# Works Cited\n",
    "# Chapter 1: Introduction\n# Chapter 2: Literature\n# Chapter 3: Methods\n# Chapter 4: Findings\n# Discussion\n# Conclusions\n",
    "## **Abstract**\n## _Introduction_\n## `Methodology`\n",
    "# Methods and Materials\n# Results and Discussion\n",
]
validate_cases = []
for doc in VALIDATE_DOCS:
    for kind in VALIDATE_TYPES if doc in VALIDATE_DOCS[:3] else VALIDATE_TYPES[:3]:
        try:
            out = structure.validate(doc, kind)
        except ValueError as exc:
            out = {"error": str(exc)}
        validate_cases.append(case(doc, kind, out=out))
put("structure", "validate", validate_cases)

SEC = lambda title, **extra: {"title": title, "claim": f"claim for {title}", "chapters": ["c1"], **extra}  # noqa: E731
PLANS = [
    None,
    {},
    {"sections": []},
    {"sections": None},
    {"title": "Plan", "sections": []},
    {"title": "Plan", "sections": [SEC("Summary"), SEC("Key Outcomes")]},
    {"sections": [SEC("1. Introduction"), SEC("Methods"), SEC("Findings"), SEC("Conclusions")]},
    {"sections": [SEC("Abstract"), SEC("Introduction"), SEC("Literature review"), SEC("Methodology"), SEC("Results"), SEC("Discussion"), SEC("Conclusion"), SEC("References")]},
    {"sections": [SEC("Extra A"), SEC("Introduction"), SEC("Extra B"), SEC("Results and discussion")]},
    {"sections": [SEC("Introduction"), SEC("Introduction"), SEC("Discussion")]},
    {"sections": ["Introduction", 5, None, SEC("Methods")]},
    {"sections": [{"claim": "no title"}, {"title": None}, {"title": ""}, {"title": 5}, {"title": ["Introduction"]}, {"title": True}, {"title": 0}]},
    {"sections": [{"title": ["Results"]}, {"title": {"k": "Discussion"}}, {"title": 2.5}]},
    {"sections": [SEC("Related Work"), SEC("Approach"), SEC("Limitations")], "extra": {"nested": [1, 2]}},
    {"sections": [SEC("Summary"), SEC("Background"), SEC("Results"), SEC("Recommendation"), SEC("Next step")]},
    {"sections": [SEC("CHAPTER 2: Literature"), SEC("a) Method"), SEC("iv. Conclusion")]},
    {"sections": "not a list"},
]
ensure_cases = []
for plan in PLANS:
    for kind, topic in (("thesis", ""), ("paper", "urban heat"), ("report", "Q3 sales"), ("Lab Report", "x"), ("white-paper", "")):
        if plan is not None and not isinstance(plan, dict):
            continue
        try:
            out = structure.ensure_sections(plan, kind, topic)
        except Exception:  # sections that are not a list: Python iterates a string
            continue
        ensure_cases.append(case(plan, kind, topic, out=out))
put("structure", "ensure_sections", ensure_cases)

# ---------------------------------------------------------------------------
# references
# ---------------------------------------------------------------------------

REF_HEADINGS = [
    "# References", "## Bibliography ##", "### Works Cited", "#References", "####### References",
    "# REFERENCES  ", "# Reference", "References", "# 12) Works cited", "#\tReferences",
    "# 3 References", "# 3.2 References", "# 7. References", "# 7.References", "# 7) Bibliography #",
    "###### References ######", "# References and Notes", "# My References", "text\n# References\nmore",
    "text\n#References", "# References\r\n", "# References #x", "#  #References", "# \u017fources",
    "# Works  Cited", "# works cited", "# WORKS CITED ##  ##", "# Bibliograph\u0131 x", "# Bibliography\u00a0",
    "# 1 2 References", "# \u0663. References", "", "\n\n# References\n\n", "intro\n\n## Works Cited\n\n[1] x",
    "# References # #", "# References\t#\t", "#\t7.\tBibliography",
]
put("references", "has_reference_section", [case(t, out=references.has_reference_section(t)) for t in REF_HEADINGS + FUZZ_DOCS[:10]])

TITLE_KEYS = ["", "Full Text", "view PDF", "A Study of Cities", "  spaced   out  ", "Caf\u00e9: \u00e9tude", "ABC-123", "x", "\u65e5\u672c\u8a9e", "Untitled", "10.1000/XYZ", "Hello, World!"]
put("references", "_title_key", [case(t, out=references._title_key(t)) for t in TITLE_KEYS])

URLS = [
    "", "https://www.Example.com/a/b/", "http://example.com", "example.com/path", "//cdn.x.org/y/",
    "ftp://u:p@host:21/p?q#f", "https://[::1]/x", "https://[::1/x", "https://::1]/x", "https://[v1.x]/p",
    "https://[v1]/p", "http://[1.2.3.4]/", "https://[fe80::1%25eth0]/p", "https://[fe80::1%eth0]/p",
    "https://[not-an-ip]/p", "https://doi.org/10.1/x", "mailto:a@b.c", "javascript:alert(1)",
    "C:\\path\\file", "www.example.com:8080/a", "  \t https://x.com/a  ", "HTTPS://WWW.EXAMPLE.COM/PATH/",
    "https://example.com/a?b=c#d", "https://example.com/a/b//", "https://example.com?x=1", "https://example.com#frag",
    "https://www.", "https://www.www.x.com/p", "http://user@www.x.com/p", "1http://x.com/p", "ht+tp-1.x://y.org/z",
    "://x.com/p", "a:b", "x:/y/z/", "/relative/path/", "../up/down", "https:///nohost/p", "https://x.com:80/",
    "https://caf\u00e9.com/\u00fcber/", "https://\u65e5\u672c.jp/\u30da\u30fc\u30b8", "HTTP://X.COM/A%20B/",
    "https://arxiv.org/pdf/2101.00001.pdf", "https://example.com/a b/c", "   ", "https://[::1]:8080/p/", "https://[1::2::3]/",
    "https://x.com/a\x01b/", "\x01\x02https://x.com/p", "https://[v1.x", "https://v1.x]/", "//[::1]/p",
]
put("references", "_url_key", [case(u, out=references._url_key(u)) for u in URLS])

SOURCES = [
    {"title": "Urban heat islands in 30 cities", "year": 2021, "venue": "Nature Climate.", "doi": "10.1000/abc", "url": "https://nature.com/a"},
    {"title": "Urban heat islands in 30 cities", "year": 2021, "doi": "https://doi.org/10.1000/ABC"},
    {"title": "Urban Heat Islands in 30 Cities!", "url": "https://www.repo.org/papers/1/"},
    {"title": "Urban heat islands in 30 cities", "url": "http://repo.org/papers/1", "is_pdf": True},
    {"title": "Satellite surface temperature", "year": "2019", "doi": "doi:10.2000/def", "is_pdf": True},
    {"title": "Satellite surface temperature", "year": 2019, "url": "https://x.org/s.pdf", "is_pdf": 1},
    {"title": "untitled", "doi": "10.1/x"},
    {"title": "Full Text", "url": "https://x.org/f"},
    {"title": "abc", "url": "https://x.org/abc"},
    {"title": "A title with no link"},
    {"title": "   ", "doi": "10.1/y"},
    {"title": "Tree cover and cooling", "year": 0, "url": "https://trees.org/cooling"},
    {"title": "Tree cover and cooling.", "year": 2020.0, "venue": "Journal of Trees", "url": "https://trees.org/cooling/"},
    {"title": "Caf\u00e9 \u00e9tude", "year": 2018.5, "venue": 12, "url": "https://caf\u00e9.com/e"},
    {"title": "\u65e5\u672c\u8a9e\u306e\u8ad6\u6587", "url": "https://x.jp/a"},
    {"title": "\u65e5\u672c\u8a9e\u306e\u7814\u7a76", "url": "https://x.jp/b"},
    {"title": "Spaced   title\n with newline", "year": " 2022 ", "venue": " Venue  Name ... ", "doi": " DOI:10.3000/G "},
    {"title": "Doi prefixes stack", "doi": "https://doi.org/doi:10.4000/H"},
    {"title": "Doi http prefix", "doi": "http://doi.org/10.5000/I"},
    {"title": "Only a url here", "url": "ftp://files.example.com/paper.pdf"},
    {"title": "Weird fields", "year": True, "venue": ["a", "b"], "doi": None, "url": "https://w.org/x"},
    {"title": "Falsy fields", "year": None, "venue": "", "doi": 0, "url": "https://w.org/y", "is_pdf": 0},
    {"title": "Mirror one", "url": "https://www.m.org/p/"},
    {"title": "Mirror two", "url": "http://m.org/p"},
    {"title": "Broken bracket", "url": "https://[::1/x"},
    {"title": "Broken bracket again", "url": "https://[::1/x"},
]
NON_DICTS = ["text", 5, None, ["a"], 1.5, True]
dict_sources = [s for s in SOURCES]
put(
    "references",
    "_source",
    [
        case(s, out={"usable": references._usable(s), "doi": references._doi(s), "entry": references._entry(s, 7), "keys": sorted(references._source_keys(s))})
        for s in dict_sources
    ],
)

SOURCE_SETS = [
    [],
    SOURCES,
    SOURCES[:5],
    list(reversed(SOURCES[5:14])),
    SOURCES[:9] + NON_DICTS,
    NON_DICTS,
    [SOURCES[2], SOURCES[3], SOURCES[0], SOURCES[1]],
    [{"title": f"Paper number {i} on cities", "url": f"https://x.org/{i}", **({"doi": f"10.9/{i}"} if i % 3 == 0 else {}), **({"is_pdf": True} if i % 2 == 0 else {})} for i in range(30)],
]
build_cases = []
for sset in SOURCE_SETS:
    for limit in (25, 3, 0):
        build_cases.append(
            case(
                sset,
                limit,
                out={"selected": references.select_sources(sset, limit), "entries": references.build_references(sset, limit)},
            )
        )
put("references", "build_references", build_cases)

extend_cases = []
base_entries = references.build_references(SOURCES[:5])
for entries in ([], base_entries, base_entries[:1], ["1. Weird entry without a year https://x.org/abc.pdf.", "2. Another one. (n.d.). https://nature.com/a", "no number here"], ["3. only a title"]):
    for sset in (SOURCES[3:10], [], NON_DICTS, SOURCE_SETS[-1]):
        for limit in (25, 4):
            got = references.extend_references(entries, sset, limit)
            extend_cases.append(case(entries, sset, limit, out={"entries": got, "guide": references.citation_guide(got)}))
put("references", "extend_references", extend_cases)

APPEND_DOCS = ["", "Body text here.\n\n", "# Intro\n\nText.\n\n# References\n\n1. x", "Text\n\n## Bibliography\n"]
APPEND_SOURCES = SOURCES[:7]
append_cases = []
given_entries = [references.build_references(SOURCES[:4]), []]
for doc in APPEND_DOCS:
    for kind in ("thesis", "Paper", "report", "essay", "Lab-Report", "  report  ", "white-paper", ""):
        for sset in (APPEND_SOURCES, [], NON_DICTS):
            for entries in (None,) if sset is not APPEND_SOURCES else (None, given_entries[0], given_entries[1]):
                append_cases.append(case(doc, sset, kind, 25, entries, out=list(references.append_references(doc, sset, kind, limit=25, entries=entries))))
for limit in (2, 100):
    append_cases.append(case("Body", APPEND_SOURCES, "paper", limit, None, out=list(references.append_references("Body", APPEND_SOURCES, "paper", limit=limit))))
put("references", "append_references", [{"args": c["args"], "out": {"text": c["out"][0], "report": c["out"][1]}} for c in append_cases])

# ---------------------------------------------------------------------------
# coherence
# ---------------------------------------------------------------------------

TEMPLATES = [
    "",
    ROBOT,
    "Write a clear and well structured section about the topic using the research provided and keep every claim tied to a source the reader can check later on",
]
score_cases = []
for text in PARAS:
    score_cases.append(case(text, "", out=coherence.score_text(text)))
for text in PARAS[:10]:
    score_cases.append(case(text, TEMPLATES[2], out=coherence.score_text(text, TEMPLATES[2])))
for template in TEMPLATES[1:]:
    echoed = " ".join(template.split()[:40])
    for text in (echoed, template, echoed + " plus some extra original words of its own to dilute it a little more", " ".join(template.split()[3:30])):
        score_cases.append(case(text, template, out=coherence.score_text(text, template)))
put("coherence", "score_text", score_cases)

put("coherence", "echo_overlap", [case(t, tpl, out=coherence.echo_overlap(t, tpl)) for t in PARAS[:12] + [ROBOT, ROBOT[:200]] for tpl in TEMPLATES] + [case("", ROBOT, out=coherence.echo_overlap("", ROBOT))])
put("coherence", "chrome_density", [case(t, out=coherence.chrome_density(t)) for t in PARAS + TEXTS[-4:]] + [case("", out=coherence.chrome_density(""))])

SENT_TEXTS = [
    "Hello. World! Is it? Yes... Done.", "No terminator", "", "   ", "...", "a.b.c. d", "End with space. ", "Trailing newline.\n",
    "Wait?! Really?? Yes!!!  Ok.", "Mid.dle no space", "Sentence one.\n\nSentence two.\tTabbed.", ". Leading dot. Next",
    "Ellipsis... then more. And!", "caf\u00e9. \u00fcber! \u65e5\u672c?", "x.\u00a0y.\u3000z.", "Abbrev. e.g. i.e. etc. and so on",
]
put("coherence", "_SENTENCE", [case(t, out=len([s for s in coherence._SENTENCE.split(t) if s.strip()])) for t in SENT_TEXTS + PARAS[:20]])

REFUSAL_TEXTS = [
    "I'm sorry, but I can't help.", "I am sorry about that.", "We are so sorry for the delay.", "I'm very afraid of it.",
    "I was unable to finish", "We're unable to comply", "I cannot do that", "I can't do that", "I can not do that",
    "I am unable to say", "I am not able to say", "As an AI, I know.", "as a language model", "As an assistant I can",
    "As a chatbot", "As an LLM", "I do not have the ability to", "I don't have access to files", "I don't have the access",
    "It's not possible", "its beyond my scope", "It's outside my remit", "it's not within my powers", "It's beyond my means",
    "I was trained to help", "I was designed to answer", "I was programmed to obey", "I tried my hardest", "I attempted it",
    "I struggled with it", "I will try again", "I hope this helps", "I think this works", "I believe that makes sense",
    "I guess it is helpful", "I hope it is helpful", "Please provide more information", "provide additional context",
    "Clarify the details", "specify a perspective", "Please share more insight", "supply the details",
    "The weather was lovely and the harbour was quiet all morning long.", "sorry", "I sorry", "Isorry", "i'msorry",
    "I\u2019m sorry", "We\u2019re unable", "I tried", "I'd tried", "she tried hard", "I thinks this works",
    "I hope this help", "provide more informational", "Provide More Information", "I  CANNOT", "the afraid i am",
    "\u017fORRY I am so \u017forry", "i\u0307 cannot", "I can\u2019t", "ICANNOT", "I cannot,",
]
put("coherence", "_REFUSAL", [case(t, out=bool(coherence._REFUSAL.search(t))) for t in REFUSAL_TEXTS + PARAS[:15]])

WORST_LISTS = [[], ["coherent"], ["degraded"], ["incoherent"], ["coherent", "degraded"], ["degraded", "incoherent", "coherent"], ["incoherent", "degraded"], ["unknown"], ["unknown", "coherent"], ["coherent", "unknown", "degraded"], ["weird", "odd"], ["degraded", "degraded"]]
put("coherence", "worst", [case(v, out=coherence.worst(v)) for v in WORST_LISTS])

# ---------------------------------------------------------------------------
# aidetect
# ---------------------------------------------------------------------------

put("aidetect", "split_prose_blocks", [case(t, out=aidetect.split_prose_blocks(t)) for t in DOCS + ["```", "  ```\ncode\n  ```", "   - three spaces\n    - four spaces", "1)x\n\n1) x\n\n12.  x", "-\n\n- \n\n* x", "  # x\n\n   # y\n\n    # z"]])
put("aidetect", "_sentences", [case(t, out={"sentences": aidetect._sentences(t), "words": aidetect._words(t)}) for t in PARAS[:60]])
put(
    "aidetect",
    "_counts",
    [
        case(t, out={"contractions": len(aidetect._CONTRACTION.findall(t)), "triads": len(aidetect._TRIAD.findall(t)), "we": len(aidetect._WE.findall(t))})
        for t in TEXTS + FUZZ_PARAS
        + ["a, b, and c", "a, b, or c-", "x, y, and z--q", "x, y, and  z", "x,y, and z", "a, b, and", "-a, b, and c", "A, B, AND C", "a, b, And C", "a, b,\nand\nc", "I'd've", "don't't", "9don't", "don't9", "_don't", "caf\u00e9don't", "don'T", "DON'T", "\u017f'd", "\u212a'd", "\u0131'd", "we, We, WE, wE, wee, we're"]
    ],
)
put("aidetect", "_score_text", [case(t, out=aidetect._score_text(t)) for t in PARAS + FUZZ_DOCS[:10]])
put("aidetect", "detect", [case(t, out=aidetect.detect(t)) for t in TEXTS + FUZZ_DOCS[:20] + [f"{ROBOT}\n\n{ROBOT_PLAIN}\n\n{ROBOT}", f"{ROBOT_PLAIN}\n\n{ROBOT_PLAIN}\n\n{ROBOT_PLAIN}\n\n{ROBOT_PLAIN}"]])
put("aidetect", "_verdict", [case(r, out=aidetect._verdict(r)) for r in (0.0, 0.1, 0.3499, 0.35, 0.36, 0.5499, 0.55, 0.7499, 0.75, 0.9, 1.0)])

# ---------------------------------------------------------------------------
# humanizer
# ---------------------------------------------------------------------------

ROBOT_PARAS = [
    " ".join(
        f"The {noun} provides a stable foundation for the analysis of complex {thing} in every {place}."
        for noun, thing, place in zip(nouns, things, places)
    )
    for nouns, things, places in [
        (["framework", "system", "platform", "approach", "model", "method"], ["data", "systems", "records", "trials", "markets", "cases"], ["region", "team", "office", "study", "group", "year"]),
        (["engine", "network", "process", "design", "policy", "tool"], ["flows", "signals", "claims", "plans", "costs", "risks"], ["sector", "city", "lab", "term", "stage", "round"]),
        (["scheme", "outline", "program", "service", "module", "layer"], ["tasks", "needs", "rules", "goals", "terms", "sets"], ["unit", "field", "site", "phase", "area", "step"]),
        (["board", "panel", "forum", "agency", "bureau", "centre"], ["works", "views", "plans", "aims", "bids", "uses"], ["state", "town", "ward", "zone", "block", "line"]),
        (["factor", "metric", "index", "scale", "score", "range"], ["gains", "losses", "shifts", "gaps", "peaks", "dips"], ["month", "week", "day", "hour", "shift", "slot"]),
    ]
]
HUMAN_PARAS = [
    "I didn't plan it. The tool broke; we fixed it (twice). Nobody minded, really, because the 3 of us had lunch while it ran, and the results came in 40 minutes early. Odd, isn't it? Still, it's done.",
    "We'd argued for weeks about the budget. Then 12 people showed up and it was settled in an hour! Strange how that works; it doesn't always. Here's the thing: we won't know until March.",
    "It wasn't what they'd expected. Half the staff left by 5, and the rest stayed (grudgingly) until the lights went out. Who knows why? Nobody said, though everyone's got a theory about the 9 o'clock meeting.",
    "They've changed the rules again. I can't say I'm surprised; the last version lasted 18 months. Fair enough. We'll adapt, as we always do, and move on to the 2025 plan.",
    "She didn't answer. The phone rang 4 times; then it stopped. Was that it? Maybe so. He'd waited long enough, and the 6 o'clock train wasn't going to hold itself.",
]


def human_for(paragraph: str, shift: int = 0) -> str:
    return HUMAN_PARAS[shift % len(HUMAN_PARAS)] + " " + HUMAN_PARAS[(shift + 1) % len(HUMAN_PARAS)]


def humanize_case(name, markdown, replies, **kwargs):
    scripted = ScriptedAgent(replies)
    options = {key: kwargs.get(key) for key in ("threshold", "max_paragraphs", "rounds")}
    options["batch_size"] = kwargs.get("batch_size", 4)
    options["temperature"] = kwargs.get("temperature", 0.75)
    text, report = humanizer.Humanizer(scripted, **{k: v for k, v in options.items() if v is not None}).run(markdown)
    return {
        "name": name,
        "args": {"markdown": markdown, **options},
        "trace": scripted.calls,
        "out": {"text": text, "report": report},
    }


three = "\n\n".join(ROBOT_PARAS[:3])
five = "\n\n".join(ROBOT_PARAS)
mixed = f"# Title\n\n{ROBOT_PARAS[0]}\n\n- keep\n- these\n\n{HUMAN_PARAS[0]}\n\n> quoted\n\n{ROBOT_PARAS[1]}\n"


def flagged_paragraphs(markdown, threshold=0.5):
    return [row for row in aidetect.detect(markdown)["paragraphs"] if row["risk"] >= threshold]


def good_reply(markdown, threshold=0.5, limit=12, start=0):
    rows = flagged_paragraphs(markdown, threshold)[:limit]
    return numbered([human_for(r["text"], start + i) for i, r in enumerate(rows)])


runs = [
    humanize_case("disabled by max_paragraphs", three, ["unused"], max_paragraphs=0),
    humanize_case("disabled by rounds", three, ["unused"], rounds=0),
    humanize_case("below threshold", HUMAN_PARAS[0] + "\n\n" + HUMAN_PARAS[1], ["unused"]),
    humanize_case("empty document", "", ["unused"]),
    humanize_case("a good rewrite is kept", three, [good_reply(three)]),
    humanize_case("a good rewrite over two rounds", five, [good_reply(five), good_reply(five)]),
    humanize_case("mixed markdown keeps its non-prose blocks", mixed, [good_reply(mixed)]),
    humanize_case("failed batch keeps the original", three, [None, None]),
    humanize_case("failure then success", three, [None, good_reply(three)]),
    humanize_case("empty reply", three, ["", ""]),
    humanize_case("reply without markers", three, ["Sure, here are the rewrites.", "No."]),
    humanize_case("compressed rewrite is rejected", three, [numbered(["Short but long enough to pass the forty character floor ok."] * 3)]),
    humanize_case(
        "collapsed sentences are rejected",
        three,
        [numbered([" ".join(flagged_paragraphs(three)[i]["text"].replace(".", ",").split()) + "." for i in range(3)])],
    ),
    humanize_case("a rewrite that is not lower risk is discarded", three, [numbered([flagged_paragraphs(three)[i]["text"] + " " + ROBOT_PARAS[0] for i in range(3)])]),
    humanize_case("markers out of range are ignored", three, ["[[7]] " + HUMAN_PARAS[0] + " " + HUMAN_PARAS[1] + "\n\n[[0]] " + HUMAN_PARAS[2] + " " + HUMAN_PARAS[3]]),
    humanize_case("batches of two", five, [good_reply(five)] * 3, batch_size=2),
    humanize_case("batch of one, the second call fails", five, [numbered([human_for("", 0)]), None, None, None, None, None], batch_size=1, rounds=1),
    humanize_case("paragraph cap and a custom temperature", five, [good_reply(five, limit=2)], max_paragraphs=2, temperature=0.3),
    humanize_case("a high threshold flags nothing", five, ["unused"], threshold=0.99),
    humanize_case("a low threshold flags every paragraph", mixed, [good_reply(mixed, threshold=0.0)], threshold=0.0),
    humanize_case("one round only", five, [good_reply(five)], rounds=1),
    humanize_case("reply with prose around the markers", three, ["Here:\n\n" + good_reply(three) + "\n\nDone!"]),
]
for run in runs:
    print(f"  {run['name']}: calls={len(run['trace'])} rounds={run['out']['report']['rounds']} "
          f"{run['out']['report']['before']} -> {run['out']['report']['after']} {run['out']['report'].get('skipped', '')}")
put("humanizer", "run", runs)

for run in repairs:
    print(f"  {run['name']}: calls={len(run['trace'])} {run['out']['report']}")

# ---------------------------------------------------------------------------

for module, functions in FILES.items():
    lines = []
    for function, cases in functions.items():
        body = ",\n".join("    " + json.dumps(c, ensure_ascii=True, allow_nan=False, separators=(",", ":")) for c in cases)
        lines.append(f'  {json.dumps(function)}: [\n{body}\n  ]')
    (OUT / f"{module}.json").write_text("{\n" + ",\n".join(lines) + "\n}\n")
    print("wrote", f"{module}.json")
