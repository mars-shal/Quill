"""Regenerates parity_cases.json and prompts.json: what the real Python helpers in
components/researchEngine.py, utilis/passages.py, utilis/coverage.py,
utilis/drift.py and utilis/grounding.py make of the inputs below.

The Rust port in gui/quill-core/src/research/ compares its own results with these,
so a change to the Python shows up as a diff here and a failing Rust test.
Pure functions only: no network, no model, no database.

Run from the repository root:
    .venv/bin/python -I gui/quill-core/tests/fixtures/research/gen_cases.py
"""

import ast
import json
import os
import pathlib
import random
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(HERE))
os.chdir(tempfile.mkdtemp(prefix="research-gen-"))  # the timing module writes logs under cwd

from components import researchEngine as RE  # noqa: E402
from components.researchEngine import ResearchEngine as R  # noqa: E402
from utilis import coverage as C  # noqa: E402
from utilis import drift as D  # noqa: E402
from utilis import grounding as G  # noqa: E402
from utilis import passages as P  # noqa: E402

from loguru import logger  # noqa: E402

logger.remove()
rng = random.Random(20261226)

WORDS = (
    "arena stadium amphitheatre demolition construction history heritage seats concrete "
    "marble spectators foundation excavation restoration committee council decision budget "
    "tourism visitors archaeology emperor senate games festival engineering structure "
    "collapse earthquake renovation preservation museum exhibition records survey report"
).split()


def sentence(min_words=6, max_words=16):
    words = [rng.choice(WORDS) for _ in range(rng.randint(min_words, max_words))]
    return words[0].capitalize() + " " + " ".join(words[1:]) + "."


def paragraph(sentences=4):
    return " ".join(sentence() for _ in range(sentences))


def text_of(paragraphs, sentences=4):
    return "\n\n".join(paragraph(sentences) for _ in range(paragraphs))


def err(fn, *args, **kwargs):
    try:
        return {"ok": fn(*args, **kwargs)}
    except Exception as exc:  # noqa: BLE001
        return {"error": type(exc).__name__}


# --------------------------------------------------------------------------
# passages
# --------------------------------------------------------------------------

def passages_cases():
    ids = []
    for url, doi in [
        ("https://a.example/x", ""), ("  https://a.example/x  ", ""), ("https://A.example/X", ""),
        ("https://a.example/x", "10.1000/ABC"), ("https://b.example", " 10.1000/abc "),
        ("", "10.1/é"), ("", ""), ("   ", "  "), ("https://ünï.example/ç", ""),
        ("https://a.example/x?q=1&r=2#frag", ""),
    ]:
        ids.append({"url": url, "doi": doi, "result": err(P.source_id, url=url, doi=doi)})

    texts = {
        "empty": "",
        "blank": "  \n\t \n",
        "short": "A short passage about the arena.",
        "crlf": "First line.\r\nSecond line.\r\n\r\nNext paragraph here.\rLast.",
        "blanks": "Spaced   out \t words.\n\n\n\n\nAfter many blank lines.",
        "unicode": "Café société — naïve résumé. " * 6 + "\n\n" + "日本語のテキスト。" * 10 + " 🏛 emoji.",
        "paragraphs": text_of(6),
        "long": text_of(12, 6),
        "one_long_paragraph": paragraph(40),
        "one_giant_sentence": " ".join(rng.choice(WORDS) for _ in range(400)) + ".",
        "unbroken": "x" * 3100,
        "mixed": text_of(3) + "\n\n" + "y" * 1500 + "\n\n" + paragraph(30),
        "whitespace_tail": "Ends with space. \n\n  \n",
    }
    chunks = []
    for name, text in texts.items():
        for max_chars in (1200, 300, 80):
            chunks.append({"name": name, "max_chars": max_chars, "text": text,
                           "chunks": P.chunk_text(text, max_chars=max_chars)})

    built = []
    for name, text in texts.items():
        for (url, doi), max_chars in (((f"https://x.example/{name}", ""), 1200), (("", f"10.5/{name}"), 200)):
            src = P.Source.build(url=url, doi=doi, title=name.title(), kind="web", text=text,
                                 venue="V", year=2020)
            for max_chars in (max_chars,):
                built.append({
                    "name": name, "url": url, "doi": doi, "max_chars": max_chars, "text": text,
                    "source": src.to_dict(include_text=True),
                    "passages": [p.to_dict() for p in P.build_passages(src, max_chars=max_chars)],
                })

    pages = [
        {"url": "https://example.org/paper.pdf", "title": "Paper on the arena", "text": "A" * 300,
         "is_pdf": True, "ocr": True, "snippet": "s", "doi": "10.1/a", "year": "2020", "venue": "J"},
        {"url": "https://mirror.org/paper.pdf", "title": "Paper on the arena", "text": "A" * 300,
         "is_pdf": True, "snippet": "s", "doi": "10.1/A", "year": 2020},
        {"url": "https://example.org/page", "title": "Page", "text": "B" * 300, "is_pdf": False},
        {"url": "https://example.org/other", "title": "A long enough title to be a key here",
         "text": text_of(2), "year": "n/a"},
        {"url": "https://other.example/copy", "title": "A long enough title to be a key here!",
         "text": text_of(2), "year": None},
        {"url": "", "title": "No identity", "text": "C" * 50},
        {"url": "https://example.org/short.pdf", "title": "Short", "text": "tiny", "is_pdf": True},
        {"url": "https://example.org/pdf2", "title": "Second", "text": "D" * 250, "is_pdf": True, "year": 1999.0},
    ]
    sources, passage_rows = R._source_rows(pages)
    keys = [R._source_key(p) for p in pages]
    return {
        "source_ids": ids, "chunks": chunks, "built": built,
        "source_rows": {"pages": pages, "sources": sources, "passages": passage_rows,
                        "keys": keys, "usable_pdf": [R._usable_pdf(p) for p in pages],
                        "unique_pdfs": R._unique_pdf_count(pages)},
    }


# --------------------------------------------------------------------------
# coverage
# --------------------------------------------------------------------------

def corpus_of(pages):
    return R.corpus_from_pages(pages)


def coverage_cases():
    def page(title, text):
        return {"title": title, "snippet": text[:40], "text": text}

    pages_a = [
        page("Stadium history", "The stadium was built of concrete and marble. History of the stadium and legacy."),
        page("Legacy and redevelopment", "Legacy of the stadium, redevelopment of the district and urban legacy."),
        page("Deterioration", "Physical deterioration of the structure and legacy issues in redevelopment."),
        page("Students", "Students attended; the student body and student engagement grew."),
        page("Rare", "A hypogeum with a subterranean network of corridors."),
    ]
    pages_b = [page(f"Page {i}", paragraph(3)) for i in range(8)]
    corpora = {"a": corpus_of(pages_a), "b": corpus_of(pages_b), "empty": "", "one": corpus_of(pages_a[:1])}
    sections = [
        "Legacy and Urban Redevelopment", "Physical Deterioration Leading to Demolition",
        "Student Engagement", "Hypogeum and subterranean corridors",
        "Establish what the research shows about the requested topic",
        "Funding, governance and the planning committee decision", "", "pre law gio",
        "Concrete marble stadium arena structure history",
    ]
    eng = R.__new__(R)
    ranked = []
    for cname, corpus in corpora.items():
        for sec in sections:
            for limit in (None, 2):
                ranked.append({
                    "corpus": cname, "section": sec, "limit": limit,
                    "terms": R.missing_terms(eng, sec, corpus, limit),
                    "plain": C.ranked_missing_terms(sec, C.page_blocks(corpus), limit=limit),
                })
    blocks = [{"corpus": corpus, "blocks": C.page_blocks(corpus)} for corpus in list(corpora.values())
              + ["A\n\n\n  \nB\n \n\nC", "\n\nlead", "x\x1c\x1dy\n\x1c\nz"]]
    covers = []
    for cname, corpus in corpora.items():
        for terms in (["stadium", "hypogeum", "hypogeum", "arena", "of", "Concrete"], [], ["zzzz"] * 3,
                      [f"term{i}x" for i in range(30)]):
            covers.append({"corpus": cname, "terms": terms, "result": R.coverage(eng, corpus, terms)})
    budgets = []
    for raw in (None, "", "3", " 7 ", "99", "0", "-4", "abc", "2.5", "+2"):
        row = {"raw": raw}
        for name, fn in (("queries", C.gap_research_queries_budget), ("pages", C.gap_research_pages_budget),
                         ("sections", C.gap_research_sections_budget), ("rounds", C.gap_research_rounds)):
            env_name = {"queries": "QUILL_GAP_RESEARCH_QUERIES", "pages": "QUILL_GAP_RESEARCH_PAGES",
                        "sections": "QUILL_GAP_RESEARCH_SECTIONS", "rounds": "QUILL_GAP_RESEARCH_ROUNDS"}[name]
            os.environ.pop(env_name, None)
            if raw is not None:
                os.environ[env_name] = raw
            row[name] = fn()
            os.environ.pop(env_name, None)
        budgets.append(row)
    flags = []
    for raw in (None, "", "1", "0", "false", " No ", "OFF", "disabled", "none", "yes", "banana"):
        os.environ.pop("QUILL_GAP_RESEARCH", None)
        if raw is not None:
            os.environ["QUILL_GAP_RESEARCH"] = raw
        flags.append({"raw": raw, "enabled": C.gap_research_enabled()})
        os.environ.pop("QUILL_GAP_RESEARCH", None)
    return {"corpora": corpora, "ranked": ranked, "blocks": blocks, "coverage": covers,
            "budgets": budgets, "flags": flags}


# --------------------------------------------------------------------------
# drift
# --------------------------------------------------------------------------

ENTITIES = ["Foro Italico", "Enrico Del Debbio", "Carrara", "Stadio Olimpico", "AS Roma", "Parc des Princes",
            "Lazio's", "Stadio dei Marmi", "Rome", "Mussolini", "Colosseum"]


def drift_corpus(years, entities, filler=10):
    parts = []
    for year, count in years:
        parts += [f"In {year} the committee met and decided on the plans." for _ in range(count)]
    for name, count in entities:
        parts += [f"Reports say that {name} was central to the debate about the site." for _ in range(count)]
    parts += [sentence() for _ in range(filler)]
    return " ".join(parts)


def pages_for(corpus):
    return [{"title": "Page one", "snippet": "s", "text": corpus[:3000]},
            {"title": "Other", "snippet": "", "text": "Foro Italico and Carrara are mentioned here."},
            {"title": None, "snippet": None, "text": None}, "not a dict"]


def drift_cases():
    specs = [
        ("recent news", "the demolition of the stadium in Rome", "", drift_corpus([(2024, 18), (2025, 40), (2026, 20), (1968, 1)], [("AS Roma", 12)])),
        ("healthy history", "the Stadio dei Marmi in Rome", "history of the stadium", drift_corpus([(1928, 20), (1932, 22), (1968, 12), (1990, 5), (2010, 4)], [("Stadio dei Marmi", 14), ("Foro Italico", 9)])),
        ("named year", "the 2025 stadium plan", "", drift_corpus([(2024, 18), (2025, 40), (2026, 20)], [])),
        ("named other year", "the 2019 stadium plan", "1968 demolition", drift_corpus([(2024, 18), (2025, 40), (2026, 20)], [])),
        ("thin", "stadium", "", drift_corpus([(2024, 3)], [])),
        ("spread", "stadium", "", drift_corpus([(1900 + 10 * i, 4) for i in range(10)], [])),
        ("alien entities", "the Colosseum arena", "", drift_corpus([], [("Foro Italico", 20), ("Enrico Del Debbio", 15), ("Carrara", 12), ("Stadio Olimpico", 9), ("Colosseum", 2)])),
        ("request entity wins", "the Colosseum arena", "", drift_corpus([], [("Foro Italico", 8), ("Colosseum", 30)])),
        ("no request entity", "the old arena", "", drift_corpus([], [("Foro Italico", 20), ("Carrara", 12)])),
        ("all named", "Foro Italico and Carrara", "", drift_corpus([], [("Foro Italico", 20), ("Carrara", 12)])),
        ("possessive and phrases", "stadium", "", drift_corpus([], [("Lazio's", 10), ("Lazio", 5), ("Parc des Princes", 9), ("Stadio del Sole", 8)])),
        ("empty", "x", "y", ""),
        ("blank", "x", "y", "  \n "),
        ("no digits", "x", "", "No digits at all in this corpus, just words about Rome."),
        ("mojibake", "x", "", "caf\u00e9 \u2019 20xx 999 0000 \ufffd\ufffd 1968s 19689"),
        ("window boundary", "stadium", "", drift_corpus([(1990, 10), (1992, 10), (1994, 10), (1996, 10), (2010, 25)], [])),
        ("tie years", "stadium", "", drift_corpus([(1950, 20), (1951, 20), (2000, 40)], [])),
        ("sentence starts", "arena", "", ". ".join(f"Rome built Arena Nova number {i}. Rome" for i in range(10)) * 2),
        ("accents", "arena", "", " ".join("Visit Caf\u00e9 \u00c9cole Normale in Paris" for _ in range(12))),
    ]
    out = []
    for name, concept, prompt, corpus in specs:
        out.append({"name": name, "concept": concept, "prompt": prompt, "corpus": corpus,
                    "pages": pages_for(corpus), "result": D.detect_drift(concept, prompt, corpus, pages_for(corpus))})
        out.append({"name": name + " (no pages)", "concept": concept, "prompt": prompt, "corpus": corpus,
                    "pages": None, "result": D.detect_drift(concept, prompt, corpus, None)})
    return out


# --------------------------------------------------------------------------
# grounding
# --------------------------------------------------------------------------

CLAIM_TEXTS = [
    "The arena held 50,000 spectators; it was 189 m tall and 156 m long, built in AD 80 and finished by 1968.",
    "Costs reached $2.5 million, then €1,250,000 and £3,000 in 2014. See 12 notes, 5 apples and 100 people.",
    "Dr. Maria Rossi and Prof Anna Bianchi of Sapienza University and the Rome Institute of Archaeology reported.",
    "The Oxford University Press published it; also Journal of Roman Studies and Transactions of the Royal Society.",
    "A grant of €2 million funded it. The budget was allocated by the council. Award announced.",
    'He said "the stone was quarried nearby" and "2014" and "ab" and “curly quotes here” too.',
    "Measures: 0.6 m displacement, 0.3% drift, 1.5 km, 12.5 kg, 3.14, 45°C, 98.6°F, 2,500.75 m2 and 7 tonnes, 9 tons.",
    "Years: 80 AD, AD 79, 410 CE, 1349, 2001, 999, 100, 12345, 1,234, 1.234.5 and 2020s, 1960s.",
    "5 apples, 12 m, 50 km2, 20 mm, 10 cm, 30 kg, 4 g, 6%, 7 BC, 8 BCE, 1000 AD, 33 CE.",
    "Newlines\n1,000 here;\n200 m there. 1 000 spaced and 3,5 comma. 7.5.",
    "Nothing checkable in this sentence at all.",
    "",
    "Numbers glued: 50m, 50 m, 50m2, 50 M, 50 KM, 50 Km², 1,234,567 and 1,234,56 and 12,34.",
    "Café Zoë reported 1,500 visitors in 1990 at Ünïversity Institute. Mrs. Åsa Öhman agreed.",
]

GROUND_CORPUS = (
    "The amphitheatre arena had seats for 50,000 spectators and stood 189 m tall in AD 80. "
    "Restoration finished in 1968 under Dr. Maria Rossi of Sapienza University. "
    "The council set a budget of $2.5 million for the arena restoration project. "
    "The stone was quarried nearby according to the Oxford University Press survey. "
    "Visitors reached 1,500 in 1990 and the displacement was 0.6 m at the arena base."
)


def grounding_cases():
    profiles = {
        "general": G.Profile(),
        "historical": G.Profile.detect("the Roman colosseum", ""),
        "engineering": G.Profile.detect("a firmware sensor", ""),
    }
    detect = []
    for concept, prompt in [("", ""), ("The Colosseum", ""), ("an embedded firmware project", "latency"),
                            ("a firmware model of a roman ruin", ""), ("a sensor", "ancient"), ("cooking", "pasta")]:
        prof = G.Profile.detect(concept, prompt)
        detect.append({"concept": concept, "prompt": prompt, "profile": prof.__dict__})
    forced = []
    for raw in (None, "", "historical", " Engineering ", "GENERAL", "other"):
        os.environ.pop("GROUNDING_PROFILE", None)
        if raw is not None:
            os.environ["GROUNDING_PROFILE"] = raw
        forced.append({"raw": raw, "profile": G.Profile.from_env(G.Profile(name="fallback")).__dict__})
        os.environ.pop("GROUNDING_PROFILE", None)
    extract = []
    for text in CLAIM_TEXTS:
        for pname, profile in profiles.items():
            claims = G.extract_claims(text, profile)
            extract.append({"text": text, "profile": pname, "claims": [c.to_dict() for c in claims]})
    verified = []
    corpora = {"match": GROUND_CORPUS, "empty": "", "other": "Entirely different words about cooking pasta and sauce."}
    for text in CLAIM_TEXTS + [CLAIM_TEXTS[0] + " " + CLAIM_TEXTS[2] + " " + CLAIM_TEXTS[5]]:
        for cname, corpus in corpora.items():
            for pname in ("general", "historical"):
                claims = G.extract_claims(text, profiles[pname])
                report = G.verify(claims, corpus, profiles[pname])
                stripped, dropped = G.strip_unverified(text, claims)
                verified.append({"text": text, "corpus": cname, "profile": pname,
                                 "report": report, "stripped": stripped, "dropped": dropped})
    return {"detect": detect, "forced": forced, "extract": extract, "verify": verified,
            "corpora": corpora, "rules": G.GROUNDING_RULES}


# --------------------------------------------------------------------------
# the engine's deterministic helpers
# --------------------------------------------------------------------------

def hit_of(title, snippet="", url="https://example.org/x"):
    return {"title": title, "url": url, "snippet": snippet}


def engine_cases():
    from bag import BagEmbedder

    eng = R.__new__(R)
    eng.last_entity = ""
    eng.dork = True
    eng.dork_queries = 2
    eng._plan_queries = []
    eng.embedder = BagEmbedder()
    eng.min_hit_relevance = 0.15
    eng.pages_per_query = 4
    out = {}

    out["usable_query"] = [{"query": q, "result": RE._usable_query(q)} for q in [
        "", "  ", "Colosseum seating", "<key milestone event> Unified or Extracted Concept:",
        "the extracted  concept of x", "a < b and c > d", "unified or extracted concept", None, 5]]

    anchors = []
    for query, entity in [
            ("history of the arena", "Stadio dei Marmi"), ("Stadio dei Marmi history", "Stadio dei Marmi"),
            ("history", "The demolition of the stadium in Rome today"), (" history ", ""), ("", "Foro Italico"),
            ("stadio history", "Stadio dei Marmi"), ("Marmi", "stadio dei marmi"), ("x", "  "),
            ("arena history", " Colosseum "), ("dei history", "Stadio dei Marmi"), ("History of Rome", "rome")]:
        eng.last_entity = ""
        anchors.append({"query": query, "entity": entity, "result": R._anchor(eng, query, entity)})
    out["anchor"] = anchors

    entity_hits = {
        "olimpico": [hit_of("Stadio Olimpico", "AS Roma home ground")],
        "domitian": [hit_of("Stadium of Domitian - Wikipedia"), hit_of("Stadium of Domitian | Rome Guide"),
                     hit_of("Random Page")],
        "marmi": [hit_of("Stadio dei Marmi - Foro Italico", "A marble stadium in Rome"),
                  hit_of("Stadio dei Marmi, Rome", "marble statues"), hit_of("Stadio Olimpico Rome")],
        "junk": [hit_of("TeamViewer download for Windows"), hit_of("How to Write a Report - Guide"),
                 hit_of("How to Write a Report | Handbook")],
        "accents": [hit_of("Caf\u00e9 \u00c9cole Normale Paris", "\u00c9cole Normale"),
                    hit_of("Caf\u00e9 \u00c9cole Normale Sup\u00e9rieure")],
        "empty": [],
        "hyphen": [hit_of("Jean-Luc Picard's ship", "o'brien-smith Jean-Luc"), hit_of("Jean-Luc Picard's ship II")],
    }
    entities = ["Stadio del Sole", "Stadio Olimpico", "Stadium of Domitian", "Stadio dei Marmi", "Acuverian Drive",
                "How to Write a Report", "Caf\u00e9 \u00c9cole Normale", "Jean-Luc Picard", "", "the", "Rome Park",
                "o'brien-smith"]
    out["entity"] = {
        "tokens": [{"entity": e, "result": RE._entity_tokens(e)} for e in entities],
        "confirmed": [{"entity": e, "hits": name, "hit_rows": rows, "result": RE._entity_confirmed(e, rows)}
                      for e in entities for name, rows in entity_hits.items()],
        "attested": [{"hits": name, "hit_rows": rows, "result": R._attested_entity(rows)}
                     for name, rows in entity_hits.items()],
        "proper_name": [{"entity": e, "result": RE._is_proper_name(e)} for e in entities + [" a b c d e ", "a b c d e f"]],
        "usable": [{"text": t, "result": RE._usable_entity(t)} for t in [
            "Stadium of Domitian", "How to Write a", "Report Writing Guide", "Foro Italico", "stadium of rome",
            "A", "Port Verdana Harbour", "x" * 70, "The Colosseum Arena", "Caf\u00e9 Zo\u00eb", ""]],
        "in_text": [{"entity": e, "text": t, "result": RE._entity_in_text(e, t)} for e, t in [
            ("Stadio dei Marmi", "The Stadio dei Marmi in Rome"), ("Stadio dei Mar", "Stadio dei Marmi"),
            ("marmi", "STADIO DEI MARMI"), ("", "x"), ("x", ""), ("Fo\u00df", "FOSS and fo\u00df"),
            ("rome", "Romeo and Rome."), ("a b", "a   b\n\tc"), ("Caf\u00e9", "caf\u00e9s and Caf\u00e9")]],
        "shares": [{"phrase": p, "texts": t, "result": RE._shares_subject(p, *t)} for p, t in [
            ("YouTube TV", ["a distributed student records system", "records"]),
            ("Student Records System", ["a distributed student records system"]),
            ("", ["x"]), ("the of and", ["the of"]), ("Port Verdana", ["Verdana cranes", ""])]],
        "comparison": [{"entity": e, "concept": c, "prompt": p, "result": RE._prompt_comparison(e, c, p)} for e, c, p in [
            ("Stadio dei Marmi", "stadium in Rome", "the stadium in Rome"),
            ("Stadio dei Marmi", "Stadio dei Marmi demolition", "demolition"),
            ("Stadio dei Marmi", "stadium", "stadium"), ("Foro", "x", ""), ("Foro", "x", "  ")]],
    }

    questions = [
        "When was it demolished?", "What was the primary reason for its demolition?",
        "What is the name of the stadium?", "Which specific stadium in Rome are you referring to?",
        "Who is the intended audience for this thesis?", "How much detail do you want on the demolition?",
        "How long should the essay be?", "Should the essay focus on the demolition or the aftermath?",
        "Is there anything I should avoid including?", "What should the thesis argue about the demolition?",
        "How should I structure the demolition chapter?", "In what year was it demolished?",
        "What mechanism was used to demolish it?", "How many seats did it have?", "Who designed the stadium?",
        "Where is it located?", "Which city should the essay cover?", "Which city was affected by the quake?",
        "What period matters most to you?", "Is it good?", "", "Tell me about the stadium.",
        "Where was the stadium built and who built it?", "How old is it? What angle do you want?",
    ]
    out["questions"] = {
        "rule": [{"question": q, "result": RE._is_research_fact_question(q)} for q in questions],
        "informative": [{"value": v, "result": RE._is_informative(v)} for v in [
            "idk", " N/A ", "?", "the 1968 one", "", "x", "No!", "nope", "I don't know", "unknown.", None, "tbd", "42"]],
        "first": [{"text": t, "result": R._first_question(t)} for t in [
            "One? Two? Three?", "No question mark.", "Is it? yes. Really?", "", "  ?  ", "What? \n Next?"]],
        "key": [{"question": q, "result": R._question_key(q)} for q in questions + [
            "Can you provide more specific details about the name of the stadium?",
            "What is the specific name of the stadium in Rome you refer to?"]],
        "clean": [{"questions": qs, "result": R._clean_questions(qs)} for qs in [
            questions, questions[:6], ["  Which   lighthouse do you mean, the old one? Or the new?  ",
                                       "Which lighthouse do you mean exactly, the old or the new?", "short?", "x" * 170 + "?",
                                       "No ending mark here at all", "Which period interests you most.",
                                       "Who is it for? What angle do you want?"], [], [""]]],
    }

    def page_row(title, snippet="", text=""):
        return {"title": title, "snippet": snippet, "text": text}

    facet_pages = {
        "none": [],
        "history": [page_row("History", "", "The history and background of the stadium")],
        "all": [page_row("A", "evidence data study", "mechanism process criticism limitations recent history")],
        "accents": [page_row("Caf\u00e9", "", "history_x process-y method.")],
    }
    queries = []
    for pname, pages_ in facet_pages.items():
        for concept, prompt, entity, limit in [
                ("the demolition of the stadium", "", "", 3), ("harbour cranes", "recent work in 2024", "Port Verdana", 3),
                ("harbour cranes", "", "Port Verdana", 1), ("x " * 120, "current", "Port Verdana", 5),
                ("harbour cranes", "", "", 0), ("the history of cranes", "future of ports", "The long restated clause here today", 4)]:
            eng.last_entity = entity
            queries.append({"pages": pname, "concept": concept, "prompt": prompt, "entity": entity, "limit": limit,
                            "result": R._coverage_queries(eng, concept, pages_, prompt, limit=limit)})
    out["coverage_queries"] = {"pages": facet_pages, "cases": queries}

    dorks = []
    for plan, concept, enabled, cap in [
            (["Port Verdana cranes filetype:pdf", "site:example.org cranes history", "short"], "the harbour cranes of Port Verdana", True, 2),
            (["\"Port Verdana\" (cranes) [history]", "port verdana cranes", "PORT VERDANA CRANES"], "x", True, 3),
            ([], "the harbour cranes of Port Verdana", True, 2), ([], "tiny", True, 2),
            (["a long enough query here"], "concept text here", False, 2), (["a long enough query here"], "c", True, 0),
            (["x" * 200], "", True, 1), (["inurl:foo related:bar cranes harbour"], "", True, 2)]:
        eng.dork, eng.dork_queries = enabled, cap
        dorks.append({"queries": plan, "concept": concept, "enabled": enabled, "cap": cap,
                      "result": R._dork_queries(eng, plan, concept)})
    out["dork"] = dorks
    rescues = []
    for plan, entity, concept in [
            (["Port Verdana cranes history", "Port Verdana crane statistics filetype:pdf", "short"], "Port Verdana",
             "the harbour cranes"), ([], "", "Technical report detailing green roofs as a strategy for mitigating heat"),
            ([], "", "tiny"), (["same query here", "SAME query here", "other query here", "third query here",
                                "fourth query here"], "same query here", "c")]:
        eng._plan_queries, eng.last_entity = plan, entity
        for attempt in range(0, 8):
            rescues.append({"plan": plan, "entity": entity, "concept": concept, "attempt": attempt,
                            "result": R._pdf_rescue_queries(eng, concept, "", attempt=attempt)})
    out["pdf_rescue"] = rescues

    terms = [["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta"], ["Alpha", "alpha", " ALPHA ", "beta"], [],
             ["", "  ", None], ["x" * 100, "two  words\nhere"], ["a"] * 10]
    out["gap"] = {
        "ranked": [{"terms": t, "result": R._ranked_terms(t)} for t in terms],
        "queries": [{"terms": t, "entity": e, "limit": l, "per": p, "result": R.gap_queries(eng, t, e, limit=l, per_query=p)}
                    for t in terms for e, l, p in [("Port Verdana", 3, None), ("", 2, 2), ("Port Verdana", 0, None),
                                                   ("Port Verdana", 5, 1), ("a b c d e f", 3, None)]],
    }

    docs = [
        {"url": "https://example.org/a.pdf"}, {"url": "https://example.org/a.PDF?x=1"}, {"url": "https://example.org/a.pdf#p"},
        {"url": "https://example.org/page", "title": "Reducing Urban Heat Islands: Compendium of Strategies"},
        {"url": "https://example.org/page", "title": "Blog post"}, {"url": "https://example.org/page", "snippet": "A PDF of it"},
        {"url": "https://example.org/page", "title": "Study of x"}, {}, {"url": None, "title": None},
        {"url": "https://example.org/page", "snippet": "journal article"}, {"url": "https://example.org/page", "title": "White Paper"},
    ]
    out["documents"] = [{"hit": d, "result": R._looks_like_document(d)} for d in docs]

    # Page extraction: `_fetch` over canned bytes, then the text it keeps.
    htmls = [
        "<html><head><title>T</title><style>p{}</style></head><body><nav>Menu <a>Home</a></nav><h1>Heading</h1><p>One &amp; two.</p><script>var x = 1;</script><aside>side</aside><p>Last<br>line</p><footer>foot</footer></body></html>",
        "<div><nav>menu</div><p>after</p>", "<div><nav><div>deep</div></nav>kept</div>",
        "<p>Caf\u00e9 &copy; &#233; &#x41; &nbsp;x &unknown; &lt;tag&gt;</p>",
        "<!-- comment --><p>Text<!-- inner --> more</p><?php echo 1 ?><!DOCTYPE html>",
        "<P>Upper</P><SCRIPT>bad()</SCRIPT><Nav>gone</Nav>kept", "<a href=\"x>y\">link</a> after",
        "<table><tr><td>a</td><td>b</td></tr></table>", "plain text, no markup at all", "", "   \n\t ",
        "<noscript>no</noscript><p>yes</p><footer><p>no</p></footer>after", "<p>unclosed <b>bold <i>italic",
        "<ul><li>one<li>two</ul>", "<p>a</p>\n\n<p>b   c</p>", "<script>var a = '</p>';</script><p>ok</p>",
        "<title>Only title</title>", "<p>x" + "yz " * 4000 + "</p>", "<br><br/><hr>text<img src=a.png>more",
        "<p>text </p> <p> more</p>", "<div>\u00a0nbsp\u2003em\u3000ideographic</div>",
        "<p>emoji \U0001f3db and \u65e5\u672c\u8a9e</p>",
    ]
    pages_out = []
    for body in htmls:
        for path in ("/page", "/doc.pdf"):
            fe = R.__new__(R)
            fe._http_get = lambda url, _b=body, **kw: _b.encode("utf-8")
            fe._http_get_pdf = lambda url, _b=body, deadline=None: _b.encode("utf-8")
            text = R._fetch(fe, "https://example.org" + path)
            pages_out.append({"html": body, "path": path, "text": text, "fetch": fe._last_fetch})
    out["page_text"] = pages_out

    # Hit filtering with the shared embedder.
    hit_sets = {
        "ontopic": [hit_of("Port Verdana harbour cranes", "The harbour cranes of Port Verdana", "https://a.example/1"),
                    hit_of("Crane rental offers", "Cheap crane rental near you", "https://a.example/2"),
                    hit_of("Port Verdana history", "", "https://a.example/3"), hit_of("", "", "https://a.example/4"),
                    hit_of("Weather", "Sunny today in town", "https://a.example/5")],
        "weak": [hit_of("Demolition (2015 film)", "A film about demolition", "https://b.example/1"),
                 hit_of("Demolition of Stadio dei Marmi Rome", "history", "https://b.example/2"),
                 hit_of("Stadio dei Marmi", "Rome marble stadium demolition plans", "https://b.example/3")],
    }
    filters = []
    for query in ["harbour cranes of Port Verdana", "Port Verdana", "Demolition of Stadio dei Marmi Rome", "", "x y z w q v"]:
        for name, hits_ in hit_sets.items():
            for relevance in (0.15, 0.5):
                eng.min_hit_relevance = relevance
                filters.append({"query": query, "hits": name, "hit_rows": hits_, "relevance": relevance,
                                "result": R._filter_hits(eng, query, hits_)})
    out["filter"] = filters
    eng.min_hit_relevance = 0.15

    # Needs-rescue, evidence, the merged payload and the writer's note.
    assessments = [{"quality": q, "relevant_pages": r, "scored": sc} for q, r, sc in [
        (0.9, 0, 10), (0.2, 3, 10), (0.9, 1, 10), (0.9, 2, 10), (0.9, 1, 7), (0.35, 1, 5), (0.349, 2, 5), (0.5, 8, 40)]]
    out["needs_rescue"] = [{"assessment": a, "min_quality": m, "result": R._needs_rescue(a, m)}
                           for a in assessments for m in (0.35, 0.6)]
    try:
        from components import orchestrator as O
        merged_pages = [
            {"level": 1, "query": "q", "title": "A", "url": "https://a.example/x", "snippet": "s", "text": "alpha",
             "is_pdf": False},
            {"level": 2, "query": "q2", "title": "B paper", "url": "https://b.example/p.pdf", "snippet": "", "text": "b" * 300,
             "is_pdf": True, "ocr": True, "doi": "10.1/B", "year": 2020, "venue": "J"},
            {"level": 1, "query": "q", "title": "Mirror of B paper", "url": "https://c.example/p.pdf", "snippet": "",
             "text": "b" * 300, "is_pdf": True, "doi": "10.1/b", "year": 2020},
        ]
        research = {"concept": "c", "low_research": True, "quality": 0.1, "keep": 1, "pages": [], "corpus": ""}
        assessment = {"quality": 0.5, "relevant_pages": 3, "scored": 4}
        merged = O._merge_gap_research(research, merged_pages, "the corpus", assessment, 0.35, 6)
        out["merge"] = {
            "pages": merged_pages, "research": research, "assessment": assessment, "merged": merged,
            "evidence": O._evidence_of(merged),
            "evidence_empty": O._evidence_of({}),
            "notes": [{"research": r, "result": O._research_note(r)} for r in [
                {}, {"low_research": False}, {"low_research": True}, {"low_research": True, "quality": 0.12},
                {"low_research": True, "quality": 1.0}, {"low_research": True, "quality": 0.0}]],
            "effort": [{"variant": v, "result": O._research_effort(v)} for v in
                       ["fast", "FAST", " deep ", "balanced", "", None, "other"]],
        }
    except Exception as exc:  # noqa: BLE001
        print("orchestrator unavailable:", type(exc).__name__, exc, file=sys.stderr)

    # What the planner and the personas make of a model reply.
    plans = [
        '{"strategies": [{"level": 1, "query": "a", "goal": "g", "sub_queries": [{"level": 2, "query": "b"}]}]}',
        '{"strategies": []}', '{"strategies": "no"}', '{"strategies": [{"query": null}]}', '{"strategies": [{"level": "3", "query": "q"}]}',
        '{"strategies": [{"level": 2.0, "query": "q"}]}', '{"strategies": [{"level": 2.5, "query": "q"}]}',
        '{"strategies": [{"query": "q", "sub_queries": null}]}', '{"strategies": [{"query": "q", "extra": 1}]}',
        '```json\n{"strategies": [{"query": "fenced"}]}\n```', '{"strategies": [{"query": "q",}]}', "not json", "", "[]",
        '{"strategies": [{"query": 5}]}', '{"strategies": [3]}',
    ]
    plan_rows = []
    for reply in plans:
        parsed = RE.ResearchEngine._parse_json_like(reply)
        row = {"reply": reply, "result": None}
        if isinstance(parsed, dict) and isinstance(parsed.get("strategies"), list):
            try:
                row["result"] = RE.ResearchPlan.model_validate(parsed).model_dump(mode="json")
            except (TypeError, ValueError):
                pass
        plan_rows.append(row)
    out["plans"] = plan_rows
    scouts, oracles = [], []
    from utilis.model import Agent

    class Canned(Agent):
        def __init__(self, reply):
            self.reply, self._thinking_model, self.prompts = reply, "", []

        def _resolve_model(self, name):
            return "m"

        def model(self, prompt, model_name=None, system_prompt="", temperature=None):
            self.prompts.append(prompt)
            return self.reply

    class NeedsEngine:
        _parse_json_like = staticmethod(R._parse_json_like)

        def __init__(self, reply):
            self.agent = Canned(reply)

    needs = []
    try:
        from components import orchestrator as O
        section_sets = [
            [{"title": "The bid", "claim": "Establish the bid."}, {"title": "Empty"}, {"title": "Blank claim", "claim": ""}],
            [{"title": "Only", "claim": "x" * 30}], []]
        replies = [
            '{"needs": [{"section": "The bid", "must_establish": ["the 1962 bid", " ", "the planning decision"]},'
            ' {"section": "Empty", "must_establish": []}, "junk", {"section": "Dup", "must_establish": ["the 1962 bid"]},'
            ' {"must_establish": [7, "a fact"]}]}',
            '```json\n{"needs": [{"section": "S", "must_establish": ["f"]}]}\n```', '{"needs": "no"}', "prose", ""]
        for sections in section_sets:
            for reply in replies:
                engine = NeedsEngine(reply)
                result = O.Task._section_research_needs(engine, sections, "Rome 1962")
                needs.append({"sections": sections, "reply": reply, "prompts": engine.agent.prompts, "result": result})
    except Exception as exc:  # noqa: BLE001
        print("needs unavailable:", type(exc).__name__, exc, file=sys.stderr)
    out["needs"] = needs

    for reply in ['{"status": "needs_user_input", "questionnaire": ["Q one?", "Q two?"]}', '{"status": "done", "summary": "S"}',
                  '{"status": "continue"}', '{}', "plain prose answer", "", '{"questionnaire": [1]}', '{"summary": null}',
                  '{"status": 3}', '[1]', '{"status": "done", "extra": true}']:
        scouts.append({"reply": reply, "result": Canned(reply).Scout("c", "r").model_dump()})
    for reply in ['{"thoughts": "t", "decision": "continue_research", "next_queries": ["a", "b"], "confidence": 0.9}',
                  '{"next_queries": []}', '{}', "prose", '{"next_queries": [1]}', '{"next_queries": "a"}', '{"thoughts": 5}',
                  '{"confidence": "high"}', '{"confidence": "0.7", "next_queries": ["x"]}', '{"decision": null}', '[]', ""]:
        oracles.append({"reply": reply, "result": Canned(reply).Oracle("p").model_dump()})
    out["scout"], out["oracle"] = scouts, oracles
    return out


# --------------------------------------------------------------------------
# prompts
# --------------------------------------------------------------------------

def prompts():
    def system(path, funcs):
        out = {}
        for node in ast.walk(ast.parse((ROOT / path).read_text())):
            if isinstance(node, ast.FunctionDef) and node.name in funcs:
                for sub in ast.walk(node):
                    if (isinstance(sub, ast.Assign) and isinstance(sub.value, ast.Constant)
                            and any(isinstance(t, ast.Name) and t.id == "system_prompt" for t in sub.targets)):
                        out[node.name] = sub.value.value
        return out

    model = system("utilis/model.py", {"Scout", "Oracle"})
    return {"plan": RE._PLAN_SYSTEM, "entity": system("components/researchEngine.py", {"_resolve_entity"})["_resolve_entity"],
            "scout": model["Scout"], "oracle": model["Oracle"]}


def main():
    cases = {
        "passages": passages_cases(),
        "coverage": coverage_cases(),
        "drift": drift_cases(),
        "grounding": grounding_cases(),
        "engine": engine_cases(),
    }
    (HERE / "parity_cases.json").write_text(json.dumps(cases, ensure_ascii=False, indent=1))
    (HERE / "prompts.json").write_text(json.dumps(prompts(), ensure_ascii=False, indent=1))
    counts = {k: (len(v) if isinstance(v, list) else {kk: len(vv) if hasattr(vv, "__len__") else 1 for kk, vv in v.items()})
              for k, v in cases.items()}
    print(json.dumps(counts))


if __name__ == "__main__":
    main()
