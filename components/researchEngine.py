"""Research engine: planner -> crawler -> validate loop.

- planner(concept): LLM produces a nested research plan of search queries
  (level 1 main -> level 2 sub-search -> level 3 second sub-search).
- crawl(plan): lightweight HTTP crawler (Bing RSS with DuckDuckGo HTML
  fallback, BeautifulSoup text extraction, dedupe + depth/count bounds).
  ScrapeGraphAI can be added later as a pluggable backend behind a key check.
- validate(concept, pages): embedding coverage + the Scout agent decides
  done vs needs_user_input vs keep going; the Oracle agent reasons between
  iterations and proposes the next queries.
- Questionary freezes and asks the user when input is required.
"""

import json
import os
import re
import signal
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import warnings
from typing import Iterable
from xml.etree import ElementTree

from bs4 import BeautifulSoup, XMLParsedAsHTMLWarning
from loguru import logger

warnings.filterwarnings("ignore", category=XMLParsedAsHTMLWarning)

from utilis.store import SqliteDatabase
from utilis.coverage import (
    gap_research_enabled,
    gap_research_pages_budget,
    gap_research_queries_budget,
    page_blocks,
    ranked_missing_terms,
)
from utilis.embeddings import Embedder
from utilis.ocr import OCRUnavailable, extract_pdf_text
from utilis.passages import Source, build_passages
from utilis.drift import detect_drift
from utilis.model import Agent
from utilis.pydanticModels import OracleDecision, ResearchPlan, ResearchStrategy, ScoutReport
from utilis.timing import timed

try:
    import json_repair
except ImportError:  # pragma: no cover
    json_repair = None

_NON_INFORMATIVE = {
    "idk", "i dont know", "idont know", "dont know", "no idea", "not sure",
    "n/a", "na", "none", "nothing", "-", "--", "no", "nope", "skip", "?",
    "unknown", "unclear", "not known", "no comment", "tbd",
}


def _is_informative(value: str) -> bool:
    """False for blanks and placeholder refusals like 'idk'."""
    text = re.sub(r"[^a-z0-9/ ]+", "", str(value or "").lower()).strip()
    if not text or len(text) < 2:
        return False
    return text not in _NON_INFORMATIVE


_QUERY_STOP = {
    "the", "of", "and", "for", "with", "from", "into", "that", "this", "their",
    "was", "were", "are", "not", "but", "its", "his", "her", "how", "why",
    "what", "when", "who", "can", "may", "did", "does", "new", "old", "top",
    "di", "dei", "della", "delle", "del", "degli", "un", "una", "che", "per",
}


def _content_tokens(text: str) -> set[str]:
    return {
        t for t in re.findall(r"[a-z0-9]{3,}", (text or "").lower())
        if t not in _QUERY_STOP
    }


def _entity_tokens(entity: str) -> list[str]:
    stop = {"the","of","and","stadium","amphitheatre","amphitheater","arena",
            "park","national","site","official","rome","roma","di","dei","della","delle"}
    toks = [t.lower() for t in re.findall(r"[A-Za-z][A-Za-z\-']{2,}", entity or "")]
    return [t for t in toks if t not in stop]


def _entity_confirmed(entity: str, hits: list[dict]) -> bool:
    """True only when results actually name the entity.

    Mere non-emptiness is worthless: searching "Stadio delle Alpi" returned
    TeamViewer Windows download pages, and a substring test then "confirmed"
    "Stadio del Sole" against an AS Roma page because "stadio" appeared inside
    "Stadio Olimpico". Matching is word-bounded and requires the full name or
    several *distinctive* tokens - never a generic one.
    """
    toks = _entity_tokens(entity)
    if not toks:
        return False
    full = re.sub(r"[^a-z0-9 ]+", "", (entity or "").lower())
    full = re.sub(r"\s+", " ", full).strip()
    for hit in hits:
        blob = f"{hit.get('title','')} {hit.get('snippet','')}".lower()
        blob_n = re.sub(r"[^a-z0-9 ]+", "", blob)
        blob_n = re.sub(r"\s+", " ", blob_n).strip()
        if full and full in blob_n:
            return True
        present = [
            t for t in toks
            if re.search(rf"\b{re.escape(t)}\b", blob)
        ]
        # A single-token name must match as that token; multi-token names need
        # at least half their distinctive tokens present.
        if len(toks) == 1 and present:
            return True
        if len(toks) > 1 and len(present) >= max(2, (len(toks) + 1) // 2):
            return True
    return False


# Cap on the query echoed into the searxng audit log line. 200 chars is long
# enough to show which entity a query anchored on (the thing you actually audit)
# and short enough that ~30 planner queries per run cannot bloat the log file.
# The untruncated query is still recorded by @timed's CALL line.
_SEARXNG_QUERY_LOG_CAP = 200

# Conventional local SearXNG address, used when QUILL_SEARXNG_URL is unset.
# Matches the published port in docs/searxng.md and the compose sidecar.
_SEARXNG_DEFAULT_URL = "http://localhost:8080"


# --- questionnaire guard -----------------------------------------------------
# 2026-10-10 15:23 incident (logs/quill-20261010-152259.log): Scout asked the
# user "When was it demolished?" and "What was the primary reason for its
# demolition?" during a run that had already retrieved 42 pages. The generator
# is openai/gpt-oss-20b and it is told not to do this (utilis/model.py, Scout),
# but a prompt is not a control: asking that same small model to also classify
# its own questions would add cost and a second failure mode to the component
# that is already failing. So the rule is a table of patterns, evaluated here,
# before any question reaches the user.
#
# _USER_ONLY_RULES is checked FIRST and wins. Only the user knows which of
# several candidates they meant, how deep they want it, or who it is for, so
# those survive even though they contain a fact word - "What is the name of the
# stadium?" is a naming request and the most valuable question in the incident
# set. _RESEARCH_FACT_RULES are the shapes a search settles by itself. A
# question matching neither is KEPT: silently losing a good question costs a
# round trip, while keeping a bad one costs the user one "I don't know".
#
# Every rule stores the question it exists to reject (or, for _USER_ONLY_RULES,
# the question it exists to protect) so the table is readable on its own and
# self-checking: tests assert each stored example against the real helper, so a
# pattern and its comment cannot drift apart. A banned-pattern list nobody can
# interpret gets deleted by the next reader.

_QuestionRule = tuple[str, "re.Pattern[str]", str]

_USER_ONLY_RULES: tuple[_QuestionRule, ...] = (
    ("disambiguation",
     re.compile(r"\b(?:referring to|do you mean|which one|or should i)\b", re.I),
     "Which specific stadium in Rome are you referring to?"),
    ("naming",
     re.compile(r"\b(?:the name of|what (?:do you|should i|would you) call)\b", re.I),
     "What is the name of the stadium?"),
    ("audience",
     re.compile(r"\b(?:audience|reader|readers|readership|intended for|writing for)\b", re.I),
     "Who is the intended audience for this thesis?"),
    ("depth",
     re.compile(r"\b(?:detail|granular|granularity|depth)\b", re.I),
     "How much detail do you want on the demolition?"),
    ("length",
     re.compile(r"\b(?:word count|page count|essay length|paper length|thesis length)\b"
                r"|\bhow (?:long|many words|many pages)\b[^?]{0,30}\b(?:should|want|need|prefer)\b",
                re.I),
     "How long should the essay be?"),
    ("scope",
     re.compile(r"\b(?:scope|angle|focus|focused|emphasi\w*|prioriti\w*|"
                r"which period|what period)\b", re.I),
     "Should the essay focus on the demolition or the aftermath?"),
    ("avoid",
     re.compile(r"\b(?:avoid|excluding|exclude|omit|omitting|leave out|keep out|skip|"
                r"do not include|don't include)\b", re.I),
     "Is there anything I should avoid including?"),
    ("stance",
     re.compile(r"\b(?:purpose|goal|argument|thesis statement|tone|perspective|opinion)\b", re.I),
     "What should the thesis argue about the demolition?"),
    # Catch-all for "how/who/where ... should you want me to", which is the shape
    # of every remaining preference question ("How should I structure this?").
    # "care about / matters" are here because the Scout prompt explicitly invites
    # "which period matters", and date/year must not swallow that.
    ("preference",
     re.compile(r"\b(?:how|what|which|who|where)\b[^?]{0,60}"
                r"\b(?:should|would you like|do you want|do you need|do you prefer|do you expect|"
                r"do you care|care about|matters? most|is important|are important)\b",
                re.I),
     "How should I structure the demolition chapter?"),
)

_RESEARCH_FACT_RULES: tuple[_QuestionRule, ...] = (
    ("date/year",
     re.compile(r"\b(?:what|which|in what|in which)\s+year\b"
                r"|\bwhen\b[^?]{0,40}\b(?:was|were|did|had|has|have|built|founded|opened|"
                r"closed|demolished|destroyed|constructed|completed|created|established|"
                r"released|published|occurred|happened|take place|date)\b", re.I),
     "In what year was it demolished?"),
    ("reason/cause",
     re.compile(r"\b(?:reasons?|causes?|rationale|motivation)\b"
                r"|\bwhy\b[^?]{0,40}\b(?:was|were|did|had|has|have|built|founded|"
                r"demolished|occurred|happened|constructed)\b", re.I),
     "What was the primary reason for its demolition?"),
    ("mechanism/process",
     re.compile(r"\b(?:mechanism\w*|methodolog\w*)\b"
                r"|\bhow\b[^?]{0,40}\b(?:work|worked|works|happen|happened|occurred|"
                r"take place|carried out|conducted|undertook|executed)\b", re.I),
     "What mechanism was used to demolish it?"),
    ("quantity/figure",
     re.compile(r"\bhow (?:many|much|long|old|tall|big|large|far|deep|wide|heavy|fast|often)\b"
                r"|\bwhat (?:percentage|proportion|number|amount)\b", re.I),
     "How many seats did it have?"),
    ("builder/author/owner",
     re.compile(r"\bwho\b[^?]{0,40}\b(?:designed|design|architect|built|constructed|"
                r"commissioned|funded|owner|owned|authored|author|wrote|written by|"
                r"developed|engineered|purchased|paid for)\b", re.I),
     "Who designed the stadium?"),
    ("location",
     re.compile(r"\bwhere\s+(?:is|are|was|were)\s+(?:it|they|this|that)\b"
                r"|\bwhere\b[^?]{0,40}\b(?:located|situated|built|stands?)\b"
                # "which <place>" needs a research verb, like every other branch
                # here: bare "Which city ..." is far more often a scope question
                # ("Which city should the essay cover?") than a lookup.
                r"|\bwhich (?:city|country|region|town|street)\b[^?]{0,40}"
                r"\b(?:was|were|did|does|is the|are the|hosted|affected|demolished|"
                r"located|built|stands?)\b", re.I),
     "Where is it located?"),
)


def _is_research_fact_question(question: str) -> str | None:
    """Name of the rule that makes ``question`` a fact only search can answer.

    ``None`` means the question is the user's to answer and must be kept. The
    rule NAME (not a bool) is returned so the caller can log why a question was
    dropped and so tests can pin the specific rule rather than "a filter ran".
    """
    text = (question or "").lower()
    for _name, pattern, _example in _USER_ONLY_RULES:
        if pattern.search(text):
            return None
    for name, pattern, _example in _RESEARCH_FACT_RULES:
        if pattern.search(text):
            return name
    return None


def _flat(value: str) -> str:
    """Single-line form of untrusted text: every whitespace run collapses to one
    space. A pasted passage (or a scraped title) carrying newlines must not be
    able to split one audit record into several - or forge one."""
    return " ".join(str(value or "").split())


def _audit_text(value: str, cap: int) -> str:
    """Flattened and length-capped text for a log line.

    Truncation carries an explicit "...(+N chars)" marker so a reader can tell
    a shortened value from a complete one; silently cutting would make a 4k
    query look like the whole story.
    """
    flat = _flat(value)
    if len(flat) <= cap:
        return flat
    return f"{flat[:cap]}...(+{len(flat) - cap} chars)"


# A resolved entity is a proper name, not a restated sentence. Entity resolution
# returns the concept itself when it falls back, and that clause must never be
# pasted onto a query - see _anchor. Multi-word proper names are common
# ("Stadio dei Marmi", "Foro Italico"), so the bound is on words, not on shape.
_MAX_ANCHOR_WORDS = 5


def _is_proper_name(entity: str) -> bool:
    """True when ``entity`` reads as a name rather than a clause of prose.

    Measures word count only. Trying to detect "sentence-ness" by punctuation or
    capitalisation was rejected: real names carry both ("Stadium of Domitian"),
    and a fallback concept is usually lowercase-led prose with no distinguishing
    mark. Word count is the one signal that separates the two reliably.
    """
    return 0 < len((entity or "").split()) <= _MAX_ANCHOR_WORDS


# Title fragments that are not entities. A search for "how to write a report"
# returns PDFs titled "How to Write a Report"; treating that phrase as the
# subject is how "Acuverian Drive" was once rewritten to "How to Write a".
_GENERIC_ENTITY_WORDS = {
    "how", "what", "why", "when", "where", "who", "which",
    "the", "a", "an", "this", "that", "these", "those",
    "write", "writing", "read", "reading", "guide", "handbook",
    "report", "reports", "paper", "papers", "pdf", "download",
    "best", "top", "free", "complete", "ultimate", "introduction",
    "overview", "summary", "examples", "template", "tips",
}


def _shares_subject(phrase: str, *texts: str) -> bool:
    """True when a title-derived phrase shares a content word with the request.

    The resolver may adopt a name it finds in result titles, and with an
    ambiguous concept it adopted *any* of them. A run about a distributed
    student records system came back anchored on "YouTube TV" because that was
    the only proper-looking phrase in a page of search junk, and every query
    after it searched the wrong subject. A phrase that shares no content word
    with the concept or the prompt is not an answer to the question, whatever
    its capital letters say.
    """
    wanted = _content_tokens(phrase)
    if not wanted:
        return False
    for text in texts:
        if wanted & _content_tokens(text):
            return True
    return False


def _usable_entity(text: str) -> bool:
    """Whether a title-derived phrase can stand in as a subject.

    Real entities are proper names or at least two content words. Generic
    title furniture ("How to Write a", "Report Writing Guide") is rejected:
    it is a description of the page, not the thing being researched.
    """
    words = re.findall(r"[A-Za-z][A-Za-z'’-]*", str(text or ""))
    if len(words) < 2 or len(" ".join(words)) > 60:
        return False
    if words[0].lower() in _GENERIC_ENTITY_WORDS:
        return False
    content = [word for word in words if word.lower() not in _GENERIC_ENTITY_WORDS]
    if len(content) < 2:
        return False
    return any(word[:1].isupper() for word in content)


def _entity_in_text(entity: str, text: str) -> bool:
    """True when ``entity`` occurs in ``text`` as a standalone phrase.

    Casefolded, whitespace-flattened, and word-bounded at both ends: a bare
    substring test would report "Stadio dei Mar" as named by a concept that says
    "Stadio dei Marmi", and the whole point of the provenance line is that it
    can be trusted at a glance.
    """
    needle = _flat(entity).casefold()
    hay = _flat(text).casefold()
    if not needle or not hay:
        return False
    start = hay.find(needle)
    while start != -1:
        end = start + len(needle)
        left = hay[start - 1] if start else " "
        right = hay[end] if end < len(hay) else " "
        if not left.isalnum() and not right.isalnum():
            return True
        start = hay.find(needle, start + 1)
    return False


def _prompt_comparison(entity: str, concept: str, prompt: str) -> dict:
    """Compare a resolved anchor against BOTH texts it could have come from.

    The provenance line can only see ``concept``, the LLM's distillation of the
    user's prompt: absence from a distillation does not prove absence from the
    prompt. Threading the raw prompt in makes the two questions separable - did
    the user type this name, or did the distiller keep it, or did neither?

    Returns ``{"in_prompt": str, "in_concept": str, "verdict": str}``. The
    prompt verdict is a pure word-bounded match against attacker-controlled
    text, so instruction-like words inside the prompt cannot change it; the
    untrusted string is only ever a haystack, never a rule.
    """
    in_prompt = _entity_in_text(entity, prompt)
    in_concept = _entity_in_text(entity, concept)
    if not prompt.strip():
        # Explicitly NOT a pass: an empty prompt means no comparison ran, and a
        # silent blank would read like "checked, nothing found".
        verdict = ("no-prompt (no user prompt supplied - the prompt comparison was "
                   "NOT performed, which is not the same as a match)")
    elif in_prompt:
        verdict = "in-prompt (entity occurs in the user's own prompt words)"
    elif in_concept:
        verdict = ("in-concept-only (entity is NOT in the user's prompt; it "
                   "survived only in the distilled concept)")
    else:
        verdict = ("model-invented (entity occurs in NEITHER the user's prompt "
                   "NOR the distilled concept - the resolver made this name up)")
    return {
        "in_prompt": "not-checked" if not prompt.strip() else str(in_prompt).lower(),
        "in_concept": str(in_concept).lower(),
        "verdict": verdict,
    }


_PLAN_SYSTEM = """You are a research planner. Build a nested search-query plan for researching a concept.
Return ONLY valid JSON in this exact shape:
{
  "strategies": [
    {
      "level": 1,
      "query": "<main search query>",
      "goal": "<what this query should establish>",
      "sub_queries": [
        {
          "level": 2,
          "query": "<first sub-search query>",
          "goal": "<what to go deeper on>",
          "sub_queries": [
            {"level": 3, "query": "<second sub-search query>", "goal": "<deepest detail>"}
          ]
        }
      ]
    }
  ]
}
Rules:
- 4-6 strategies. Together they MUST cover: definition/overview, historical or
  contextual background, mechanism/how it works, evidence or quantitative data,
  applications/impact, limitations/criticism, and recent developments. Skip a
  facet only when it is genuinely irrelevant to the subject.
- Each level drills one level deeper toward concrete facts. Give each strategy
  1-2 sub-queries; do not repeat the same query in different words.
- Queries must be specific, searchable strings. No prose, no fences."""


# A model that echoes the plan's JSON placeholders produces queries like
# "<key milestone event> Unified or Extracted Concept:". Those strings reliably
# return pages about something else, which then fail the relevance gate; the
# run looks as if the web had no evidence. Drop them and let the anchored query
# carry the plan.
_PLACEHOLDER_QUERY = re.compile(
    r"<[^<>]+>|\bunified\s+or\s+extracted\s+concept\b|\bextracted\s+concept\b",
    re.IGNORECASE,
)


# Operators the dork lane owns. A planner query may already carry one, and
# stacking `filetype:pdf filetype:pdf` narrows the engine to nothing.
_DORK_OPERATOR = re.compile(
    r"\b(?:filetype|site|intitle|inurl|allintext|related):\S+", re.IGNORECASE
)


def _usable_query(query: object) -> bool:
    """Whether a plan query is a real search string rather than template text."""
    text = str(query or "").strip()
    if not text:
        return False
    return _PLACEHOLDER_QUERY.search(text) is None


class ResearchEngine:
    # Bump to invalidate every cached entity anchor when confirmation changes.
    ENTITY_CACHE_VERSION = "v3"
    # Extra pages the rescue rounds may add beyond the normal ceiling. Bounded
    # so a full plan can still be corrected without making the run unbounded.
    RESCUE_PAGE_BUDGET = 16
    # A PDF is read with its own deadline and size cap. `urlopen`'s timeout is
    # per socket operation, so a slow document server can otherwise hold a
    # research run for minutes while the rest of the plan waits.
    MAX_PDF_BYTES = 12 * 1024 * 1024
    PDF_DEADLINE_SECONDS = 25
    # A PDF below this many extracted characters is treated as scanned and
    # handed to OCR. A short genuine PDF (a one-page brief) still qualifies.
    MIN_PDF_TEXT = 200
    # Extra pages the PDF rescue lane may add beyond the normal ceiling.
    PDF_RESCUE_PAGE_BUDGET = 12
    # Hits the rescue lane may look at per query. It is a targeted search for
    # documents, so it may look wider than the general lane does: most hits
    # are skipped because they do not look like documents.
    PDF_RESCUE_HITS_PER_QUERY = 12

    def __init__(
        self,
        agent: Agent | None = None,
        embedder: Embedder | None = None,
        db: SqliteDatabase | None = None,
        use_questionary: bool = True,
        max_iterations: int = 3,
        pages_per_query: int = 4,
        # A 24-page ceiling was reached by the first plan on broad subjects, and
        # the rescue round was then skipped because the list was already full -
        # even when the pages it held were the wrong ones. The ceiling is a
        # cost bound, not a target, and 32 leaves room for one focused round.
        max_pages_total: int = 32,
        relevance_threshold: float = 0.7,
        min_research_quality: float = 0.35,
        min_hit_relevance: float = 0.15,
        max_question_rounds: int = 1,
        dork: bool | None = None,
        dork_queries: int | None = None,
        min_pdf_sources: int | None = None,
    ):
        self.agent = agent if agent is not None else Agent()
        self.embedder = embedder if embedder is not None else Embedder.get()
        self.db = db if db is not None else SqliteDatabase()
        self.use_questionary = use_questionary
        self.max_iterations = max_iterations
        self.pages_per_query = pages_per_query
        self.max_pages_total = max_pages_total
        self.relevance_threshold = relevance_threshold
        self.min_research_quality = min_research_quality
        self.min_hit_relevance = min_hit_relevance
        # Prompting is bounded independently of the research loop: the loop
        # re-validates each iteration and regenerates the same questions.
        self.max_question_rounds = max_question_rounds
        # Google-style dorks are an extra lane, not a replacement: a PDF of a
        # report or thesis often carries data a web page summarises away. The
        # lane is capped and can be switched off for a run or a machine.
        if dork is None:
            dork = os.environ.get("QUILL_DORK", "1").strip().lower() not in (
                "0", "false", "no", "off",
            )
        self.dork = bool(dork)
        try:
            if dork_queries is None:
                dork_queries = int(os.environ.get("QUILL_DORK_QUERIES", "2"))
            self.dork_queries = max(0, int(dork_queries))
        except (TypeError, ValueError):
            self.dork_queries = 2
        if min_pdf_sources is None:
            try:
                min_pdf_sources = int(os.environ.get("QUILL_MIN_PDF_SOURCES", "6"))
            except (TypeError, ValueError):
                min_pdf_sources = 6
        self.min_pdf_sources = max(0, int(min_pdf_sources))
        # Set by _fetch, read by _crawl_node. Kept on the instance because the
        # fetch signature is shared by HTML and PDF paths and callers depend on
        # a plain string return.
        self._last_fetch: dict = {}
        self.QUESTION_DUP_THRESHOLD = 0.6
        self._asked_question_tokens: list[set[str]] = []
        self._question_rounds = 0
        # The crawled pages WITH their text, which the returned payload drops.
        # A gap round has to merge into these and re-assess, and a page without
        # its text cannot be re-scored; the corpus string cannot be parsed back
        # into pages without guessing.
        self.last_pages: list[dict] = []
        # The name the planner anchored on, so later coverage queries can use
        # the same entity without a second resolver call.
        self.last_entity = ""
        self.last_concept = ""
        # The anchored queries from the current plan, for the PDF rescue lane.
        self._plan_queries: list[str] = []
        # True while the rescue lane is hunting for documents. The crawl then
        # orders its hits so documents come first.
        self._document_hunt = False

    @staticmethod
    def corpus_from_pages(pages: Iterable[dict]) -> str:
        """Build a corpus from pages, in the format ``run`` builds one in.

        The block format is repeated here rather than shared with ``run`` on
        purpose: tests/test_drift.py asserts that ``run`` assembles the corpus
        inline, exactly once, so that the drift check cannot score a corpus
        different from the one the writer receives. That pin is worth more than
        the duplication, and this method exists so the gap round's merged
        corpus is assembled by the same shape.
        """
        return "\n\n".join(
            f"[{p['title']}] {p['snippet']}\n{p['text']}" for p in pages
        )

    @staticmethod
    def _source_key(page: dict) -> str:
        """Canonical identity for a source: DOI, then title, then URL.

        The same paper is routinely served from three mirrors; counting URLs
        would let one work satisfy the six-PDF target three times.
        """
        doi = str(page.get("doi") or "").strip().lower()
        if doi:
            return "doi:" + doi
        title = re.sub(r"[^a-z0-9]+", " ", str(page.get("title") or "").lower()).strip()
        if len(title) >= 20:
            return "title:" + title[:160]
        return "url:" + str(page.get("url") or "").strip().lower()

    @classmethod
    def _usable_pdf(cls, page: dict) -> bool:
        """A PDF counts only when it produced enough text to be evidence."""
        return bool(page.get("is_pdf")) and len(str(page.get("text") or "").strip()) >= cls.MIN_PDF_TEXT

    @classmethod
    def _unique_pdf_count(cls, pages: list[dict]) -> int:
        return len({cls._source_key(page) for page in pages if cls._usable_pdf(page)})

    @staticmethod
    def _source_rows(pages: list[dict]) -> tuple[list[dict], list[dict]]:
        """Build stable source and passage rows for verification."""
        sources: list[dict] = []
        passages: list[dict] = []
        seen: set[str] = set()
        for page in pages:
            try:
                year = page.get("year")
                year = int(year) if year not in (None, "") else None
            except (TypeError, ValueError):
                year = None
            try:
                source = Source.build(
                    url=str(page.get("url") or ""),
                    doi=str(page.get("doi") or ""),
                    title=str(page.get("title") or ""),
                    kind="pdf" if page.get("is_pdf") else "web",
                    is_pdf=bool(page.get("is_pdf")),
                    ocr=bool(page.get("ocr")),
                    venue=str(page.get("venue") or ""),
                    year=year,
                    text=str(page.get("text") or ""),
                )
            except ValueError:
                continue
            key = ResearchEngine._source_key(page)
            if key in seen:
                continue
            seen.add(key)
            sources.append(source.to_dict())
            passages.extend(p.to_dict() for p in build_passages(source))
        return sources, passages

    # --- run -----------------------------------------------------------------
    # --- quality gate ---------------------------------------------------------
    _NEUTRAL_REFERENCE = (
        "This is a general reference sentence used to estimate the similarity floor "
        "between two unrelated English passages written about any subject."
    )

    @timed("ResearchEngine.assess")
    def assess(self, concept: str, pages: list[dict]) -> dict:
        """Score how relevant the gathered pages are, relative to the embedder floor.

        Similarity between two English passages is never zero, so an absolute
        threshold would be tied to one model. Instead the score is normalised
        against this embedder's own off-topic baseline, giving 0.0 for pages that
        look no more related than random text and approaching 1.0 for pages that
        are squarely on topic.
        """
        result = {"quality": 0.0, "mean": 0.0, "top": 0.0, "floor": 0.0,
                  "relevant_pages": 0, "scored": 0, "breadth": 0.0}
        if not concept.strip():
            return result

        concept_vec = self.embedder.embed_one(concept)
        try:
            floor = self.embedder.similarity(
                concept_vec, self.embedder.embed_one(self._NEUTRAL_REFERENCE)
            )
        except Exception:
            floor = 0.0
        floor = max(0.0, min(floor, 0.95))
        result["floor"] = round(floor, 3)

        scores: list[float] = []
        for page in pages:
            text = f"{page.get('title', '')} {page.get('text', '')}".strip()
            if not text:
                continue
            try:
                scores.append(self.embedder.similarity(concept_vec, self.embedder.embed_one(text)))
            except Exception:
                continue
        if not scores:
            return result

        span = max(1e-6, 1.0 - floor)
        top = sorted(scores, reverse=True)[:5]
        top_mean = sum(top) / len(top)
        mean = sum(scores) / len(scores)
        # A page counts as relevant only if it clears the SAME bar the
        # whole corpus must clear (min_research_quality). The old factor
        # was 0.5 - stricter than the corpus bar itself, so quality passed
        # (0.383 >= 0.35) while relevant_pages stayed 0 and every live run
        # was blocked by a threshold its own quality metric contradicted.
        relevant = sum(
            1 for s in scores if s > floor + self.min_research_quality * span
        )
        result.update(
            {
                "quality": round(max(0.0, min(1.0, (top_mean - floor) / span)), 3),
                "mean": round(max(0.0, min(1.0, (mean - floor) / span)), 3),
                "top": round(top[0], 3),
                "relevant_pages": relevant,
                "scored": len(scores),
                # Breadth distinguishes "five good pages and twenty-seven
                # off-topic ones" from a corpus that is relevant throughout.
                # Top-5 quality alone cannot see that difference, and the
                # writer feels it section by section.
                "breadth": round(relevant / len(scores), 3),
            }
        )
        return result

    @staticmethod
    def _needs_rescue(assessment: dict, min_quality: float) -> bool:
        """Whether gathered research is too thin to write from.

        Both conditions are required: WritingEngine._evidence_ok blocks on
        ``relevant_pages >= 1`` regardless of quality, so a high-quality run
        with zero relevant pages still yields an all-placeholder document.
        """
        relevant = int(assessment.get("relevant_pages") or 0)
        if relevant < 1:
            return True
        if float(assessment.get("quality") or 0.0) < min_quality:
            return True
        # A high top-5 score can hide a corpus where most pages are off-topic.
        # One such corpus passed the old gate at quality=0.699 while the writer
        # emitted ten placeholders, because only the first few pages supported
        # the subject. Require a minimum breadth once there is enough evidence
        # for the ratio to mean something.
        scored = int(assessment.get("scored") or 0)
        if scored >= 8 and relevant / scored < 0.20:
            return True
        return False

    @timed("ResearchEngine.run")
    def run(self, concept: str, unique_id: str = "", prompt: str = "") -> dict:
        self.last_concept = concept
        plan = self.planner(concept, prompt=prompt)
        # The rescue lane asks for documents with the queries that already
        # worked, so it needs the anchored plan, not just the concept sentence.
        self._plan_queries = [
            strat.query for strat in plan.strategies if strat.query
        ]
        pages = self.crawl_plan(plan)

        # Dork lane: ask the search backends for documents rather than pages.
        # `filetype:pdf` is passed through SearXNG verbatim, and the same
        # operator works on the DuckDuckGo and Bing scrapers.
        if self.dork and len(pages) < self.max_pages_total:
            dork_queries = self._dork_queries(
                [strategy.query for strategy in plan.strategies], concept
            )
            if dork_queries:
                logger.info(
                    "dork queries: {}",
                    " | ".join(_audit_text(query, 120) for query in dork_queries),
                )
                remaining = max(0, self.max_pages_total - len(pages))
                pages.extend(
                    self._crawl_within(
                        dork_queries,
                        seen={page.get("url") for page in pages if page.get("url")},
                        page_cap=min(self.dork_queries * self.pages_per_query, remaining),
                    )
                )

        # The model's plan is the main map, but a four-strategy plan often
        # returns four versions of the opening question. Fill the structural
        # gaps deterministically before asking Scout whether research is done.
        coverage_queries = self._coverage_queries(concept, pages, prompt, limit=3)
        if coverage_queries and len(pages) < self.max_pages_total:
            logger.info(
                "coverage queries: {}",
                " | ".join(_audit_text(q, 120) for q in coverage_queries),
            )
            remaining = max(0, self.max_pages_total - len(pages))
            pages.extend(
                self._crawl_within(
                    coverage_queries,
                    seen={p.get("url") for p in pages if p.get("url")},
                    page_cap=remaining,
                )
            )

        # The dork lane is best-effort; this is the bounded top-up that makes
        # "at least six PDFs on the topic" a target instead of a hope.
        pages = self._ensure_pdf_sources(pages, concept, prompt)

        status, summary, coverage, answers = "continue", "", 0.0, {}
        used_iterations = 0
        for i in range(self.max_iterations):
            used_iterations = i + 1
            verdict = self.validate(concept, pages)
            status, summary, coverage = verdict["status"], verdict["summary"], verdict["coverage"]
            if status == "done":
                break
            if status == "needs_user_input":
                raw = self._clean_questions(verdict.get("questionnaire") or [])
                # A2: never re-ask. The loop re-validates every iteration and
                # Scout regenerates near-identical questions each time, so
                # filter against everything already put to the user.
                novel = [q for q in raw if not self._already_asked(q)]
                for q in raw:
                    self._remember_asked(q)

                suppressed = len(raw) - len(novel)
                rounds_left = self.max_question_rounds - self._question_rounds
                if not novel:
                    logger.info(
                        "questionnaire suppressed={} newly_asked=0 previously_asked={} "
                        "(nothing new; driving research forward instead)",
                        suppressed, len(raw),
                    )
                elif rounds_left <= 0:
                    logger.info(
                        "questionnaire suppressed={} newly_asked=0 previously_asked={} "
                        "(round limit {} reached)",
                        suppressed, len(raw), self.max_question_rounds,
                    )
                else:
                    self._question_rounds += 1
                    logger.info(
                        "questionnaire suppressed={} newly_asked={} previously_asked={} "
                        "(round {}/{})",
                        suppressed, len(novel), len(raw) - len(novel),
                        self._question_rounds, self.max_question_rounds,
                    )
                    # A4: merge, never overwrite - round 1 answers must survive.
                    answers.update(self._ask_user(novel))

                if answers:
                    extra = self._crawl_queries(self._refined_queries(concept, answers))
                    pages.extend(extra)
                    # Answers are consumed; clear so they are not re-applied.
                    answers = {}
                else:
                    # Nobody answered: drive research forward instead of re-asking.
                    decision = self._think(concept, pages)
                    if not decision.next_queries:
                        break
                    pages.extend(self._crawl_queries(decision.next_queries))
            else:  # continue_research
                decision = self._think(concept, pages)
                next_queries = decision.next_queries
                if not next_queries:
                    break
                pages.extend(self._crawl_queries(next_queries))

        assessment = self.assess(concept, pages)
        low_research = self._needs_rescue(assessment, self.min_research_quality)
        # Two bounded rescue rounds, not one. The first reformulates with the
        # model; the second fills the remaining structural facets without an LLM
        # call. A full page list is no longer a reason to skip: the pages already
        # held may be the wrong ones, and the cap is a cost bound, not a quota.
        rescue_rounds = 0
        while low_research and rescue_rounds < 2:
            rescue_rounds += 1
            seen_urls = {p.get("url") for p in pages if p.get("url")}
            queries: list[str] = []
            if rescue_rounds == 1:
                pre_corpus = self.corpus_from_pages(pages)
                pre_drift = detect_drift(concept, prompt, pre_corpus, pages)
                instruction = (
                    "The research gathered so far is off-topic or too thin. Propose"
                    " different search phrasings, using the subject's own terminology"
                    " rather than words from the original request."
                )
                if pre_drift.get("drift_detected"):
                    instruction += (
                        " The current corpus drifts: "
                        f"{pre_drift.get('summary', '')}. Re-anchor every query on the"
                        " requested subject and period; do not search for the alien"
                        " entities or the recent-news window."
                    )
                decision = self._think(concept, pages, extra_instruction=instruction)
                queries = [q for q in (decision.next_queries or []) if q.strip()][:4]
            if not queries:
                queries = self._coverage_queries(concept, pages, prompt, limit=3)
            if not queries:
                break
            remaining = max(
                0,
                self.max_pages_total + self.RESCUE_PAGE_BUDGET - len(pages),
            )
            added = self._crawl_within(queries, seen=seen_urls, page_cap=remaining)
            pages.extend(added)
            assessment = self.assess(concept, pages)
            low_research = self._needs_rescue(assessment, self.min_research_quality)
        # Gap/rescue rounds can add web pages without adding PDFs; top up once
        # more and re-assess against the final page set.
        pages = self._ensure_pdf_sources(pages, concept, prompt)
        assessment = self.assess(concept, pages)
        low_research = self._needs_rescue(assessment, self.min_research_quality)
        if low_research:
            logger.warning(
                "research gate: quality={} relevant_pages={} after rescue round "
                "for {!r}; writer will emit placeholders for unsupported sections",
                assessment["quality"], assessment["relevant_pages"], concept[:80],
            )

        corpus_text = "\n\n".join(
            f"[{p['title']}] {p['snippet']}\n{p['text']}" for p in pages
        )
        self.last_pages = pages

        # Additive to the gate above, never a replacement: assess() cannot see
        # that a corpus is about the wrong decade. On 2026-10-10 the run for
        # "the demolition of the stadium in Rome" passed at quality=0.699 with
        # 50 relevant pages and still produced 10 of 19 sections as
        # placeholders, because every page was 2024-2026 Italian football
        # stadium news and the subject was demolished in 1968.
        drift = detect_drift(concept, prompt, corpus_text, pages)
        if drift.get("drift_detected"):
            logger.warning(
                "research gate: DRIFT ({}) for {!r}; the corpus may describe a "
                "different subject or period than the request and the writer "
                "will ground sections in it. {}",
                drift.get("signal"),
                concept[:80],
                drift.get("summary"),
            )
            if drift.get("signal") == "temporal":
                logger.warning(
                    "research gate: drift detail prompt={} request_years={} "
                    "corpus_years={} dominant_window={}-{} window_mentions={} "
                    "of {} year_mentions",
                    _audit_text(prompt, 120),
                    drift["temporal"].get("request_years"),
                    drift["temporal"].get("distinct_years"),
                    drift["temporal"].get("window_start"),
                    drift["temporal"].get("window_end"),
                    drift["temporal"].get("window_mentions"),
                    drift["temporal"].get("total_year_mentions"),
                )
            else:
                names = ", ".join(
                    f"{entry['entity']}x{entry['mentions']}"
                    for entry in drift["entity"].get("top_absent", [])[:3]
                )
                logger.warning(
                    "research gate: drift detail alien_entities=[{}] "
                    "alien_share={} head_advantage={}",
                    names,
                    drift["entity"].get("alien_share"),
                    drift["entity"].get("head_advantage"),
                )

        payload = {
            "concept": concept,
            "plan": plan.model_dump(mode="json"),
            "pages": [
                {
                    "level": p["level"],
                    "query": p["query"],
                    "title": p["title"],
                    "url": p["url"],
                    "snippet": p["snippet"],
                    "chars": len(p["text"]),
                    "is_pdf": bool(p.get("is_pdf")),
                    "ocr": bool(p.get("ocr")),
                    "ocr_error": str(p.get("ocr_error") or ""),
                    "content_type": str(p.get("content_type") or ""),
                }
                for p in pages
            ],
            "summary": summary,
            "coverage": round(coverage, 3),
            "status": status,
            "answers": answers,
            "quality": assessment["quality"],
            "relevant_pages": assessment["relevant_pages"],
            "breadth": assessment.get("breadth", 0.0),
            "rescue_rounds": rescue_rounds,
            "low_research": low_research,
            "iterations": used_iterations,
            "drift": drift,
            "corpus": corpus_text,
        }
        source_rows, passage_rows = self._source_rows(pages)
        payload["sources"] = source_rows
        payload["passages"] = passage_rows
        payload["evidence"] = {
            "pdf_sources": self._unique_pdf_count(pages),
            "pdf_pages": sum(1 for p in pages if p.get("is_pdf")),
            "source_count": len(source_rows),
            "passage_count": len(passage_rows),
            "min_pdf_sources": self.min_pdf_sources,
        }
        if unique_id:
            self.db.set(f"research:{unique_id}", payload)
        return payload

    # --- planner -------------------------------------------------------------
    @timed("ResearchEngine._resolve_entity")
    def _resolve_entity(self, concept: str, prompt: str = "") -> str:
        """Resolve a vague concept to a canonical named entity.

        A run asking about "the stadium of Rome" produced the plan query
        "history Stadium of Rome" - no monument named at all - and the corpus
        came back with stadium demolitions, windmill paintings and a sales
        platform called Seismic. Every downstream fabrication followed from that
        one unresolved anchor.

        ``prompt`` is the user's raw text, optional and additive: callers that
        predate it keep working, but the prompt-vs-anchor comparison it enables
        is the only check that can tell an invention apart from a distillation
        that merely dropped the name.
        """
        # Cache is versioned: v1 entries were written under substring matching
        # and hold three phantoms ("Stadio dei Marmi", "Stadio delle Alpi",
        # "Stadio del Sole"). A cache hit short-circuits BEFORE confirmation, so
        # leaving them would silently defeat the word-boundary check below.
        cached = self.db.get(f"entity:{ResearchEngine.ENTITY_CACHE_VERSION}:{concept.strip().lower()}")
        if isinstance(cached, str) and cached.strip():
            # Audited too: a cache hit short-circuits every confirmation below,
            # so without this line a re-run of the same concept emits no
            # provenance at all and the anchor looks unexamined.
            logger.info(
                "entity provenance: origin=cache-hit (not re-verified this run) "
                "entity='{}' concept='{}'",
                cached.strip()[:120], _audit_text(concept, 80),
            )
            return cached.strip()

        # Incident-driven rewrite (2026-10-10, logs/quill-20261008-171831.log).
        # The removed line was: "- Prefer the most famous specific referent."
        # It ordered invention above accuracy, so "the demolition of the stadium
        # of Rome" - which names no stadium at all - resolved to "Stadio dei
        # Marmi": 30 downstream queries and a 260k-char corpus anchored on a
        # different stadium in Carrara. A class description is now an explicit
        # branch whose correct answer is "return the class phrase, do not
        # guess", which the previous prompt never offered.
        system_prompt = """You are an entity resolver. Name the one entity a researcher should search for.

Rules:
- If the text NAMES a specific place, structure, work, person or thing, give its
  standard proper name only. No qualifiers.
- If the text DESCRIBES a class or role, or several distinct entities plausibly
  fit, do NOT invent a proper name: return the class phrase from the text with
  ambiguous=true. That is correct and safe - never guess.

Respond with JSON only:
{"entity": "<NAME OR CLASS PHRASE>", "ambiguous": <true|false>}
"""
        try:
            parsed = self._parse_json_like(self.agent.model(concept, system_prompt=system_prompt))
        except Exception:
            parsed = None
        entity = ""
        if isinstance(parsed, dict):
            entity = str(parsed.get("entity") or "").strip()
        if not entity:
            entity = concept.strip()
        entity = entity[:120]

        # Confirm before anchoring. The LLM alone resolved "demolition of a
        # stadium in Rome" to "Stadio dei Marmi", a marble stadium by the
        # Olympic Stadium - not the Colosseum. One confirming search catches
        # exactly this class of confident misidentification, and a wrong anchor
        # poisons every subsequent query.
        ambiguous = bool(parsed.get("ambiguous")) if isinstance(parsed, dict) else False
        hits = self.search(f"{entity} {concept}") if entity else []
        if not hits:
            logger.info(
                "entity resolution: {} -> FALLBACK (no search results; keeping concept)",
                concept[:80],
            )
            return concept.strip()

        attested = self._attested_entity(hits)
        if attested and not _shares_subject(attested, entity, concept, prompt):
            logger.info(
                "entity resolution: rejecting title phrase '{}' for {!r} "
                "(shares no subject with the request)",
                _audit_text(attested, 80), concept[:80],
            )
            attested = ""
        if attested and not _usable_entity(attested):
            logger.info(
                "entity resolution: rejecting generic title phrase '{}' (not an entity)",
                _audit_text(attested, 80),
            )
            attested = ""
        confirmed = _entity_confirmed(entity, hits)

        # Prompt-vs-anchor comparison. The provenance line can only test
        # `concept`, which is the distiller's output: absence there does not
        # prove absence from what the user typed. This record puts both texts
        # and the anchor on one line, so "the user never said this" is
        # answerable from the log alone instead of reconstructed later. It sits
        # above the fallback branches on purpose - an anchor the run refuses
        # below is exactly the one a reviewer needs to see judged - and an
        # empty prompt reports itself as not-checked rather than as a match.
        # Compared against the punctuation-stripped name, the same string the
        # provenance line and every query will use, so a trailing "." cannot
        # manufacture a false INVENTED verdict.
        _cmp_entity = entity.strip().rstrip(".,:;|").strip()
        _cmp = _prompt_comparison(_cmp_entity, concept, prompt)
        logger.info(
            "entity prompt comparison: prompt='{}' concept='{}' entity='{}' "
            "in_prompt={} in_concept={} verdict={}",
            _audit_text(prompt, 240) or "<none supplied>", _audit_text(concept, 120),
            _audit_text(_cmp_entity, 120),
            _cmp["in_prompt"], _cmp["in_concept"], _cmp["verdict"],
        )

        # Ambiguity fused several distinct monuments into one invented subject.
        # With no name in the titles there is nothing to anchor to, so keep the
        # concept instead of trusting a model paraphrase.
        if ambiguous and not attested:
            logger.info(
                "entity resolution: {} -> FALLBACK (ambiguous, no attested entity "
                "in titles; keeping concept unchanged)",
                concept[:80],
            )
            return concept.strip()

        # `from_titles` is provenance only: the reassignment below is unchanged,
        # the flag just records that the surviving name came from hit titles
        # rather than from the model or from the concept.
        from_titles = False
        if attested and (ambiguous or not confirmed):
            # A name the user typed outranks a phrase found in result titles.
            # The previous order did the opposite, so a real prompt subject
            # ("Acuverian Drive") was replaced by "How to Write a" from a PDF
            # title, and every downstream query searched the wrong thing.
            if not ambiguous and prompt.strip() and _entity_in_text(entity, prompt):
                logger.info(
                    "entity resolution: keeping user-named '{}' over title phrase '{}'",
                    _audit_text(entity, 80), _audit_text(attested, 80),
                )
            else:
                entity = attested
                from_titles = True
        elif not confirmed:
            logger.info(
                "entity resolution: {} -> FALLBACK (no result names it; top was '{}')",
                concept[:80], (hits[0].get("title", "") or "nothing")[:80],
            )
            return concept.strip()
        elif (prompt.strip()
              and not _entity_in_text(entity, prompt)
              and not _entity_in_text(entity, concept)):
            # Reaching FALLBACK for an invention. Confirmation cannot catch this
            # case - the invented name has its own Wikipedia page, so the search
            # "confirms" it and the anchor was accepted. Gated on a non-empty
            # prompt: with no prompt there is no evidence of an invention, and
            # the pre-existing behaviour (which callers and the suites pin)
            # stands. Fails safe: the concept survives as the subject.
            logger.info(
                "entity resolution: {} -> FALLBACK (anchor '{}' occurs in NEITHER the "
                "user prompt NOR the concept; keeping concept unchanged)",
                concept[:80], _audit_text(entity, 80),
            )
            return concept.strip()

        titles = " | ".join(h.get("title", "") for h in hits[:4])
        # Model answers and title-attested names inherit punctuation from
        # headlines ("Failure at Fidenae:") - harmless-looking, but the entity
        # is pasted verbatim into every plan prompt and query.
        entity = entity.strip().rstrip(".,:;|").strip()
        # Provenance audit. The incident this closes: a prompt that named no
        # stadium ("the stadium of Rome") was resolved by the model to
        # "Stadio dei Marmi", nothing in the log said that name was the model's
        # invention, and the whole run - 30 queries, corpus and all - anchored
        # on a different stadium in Tuscany. This line is what makes "the user
        # named this" distinguishable from "the model invented this" after the
        # fact. The existing `entity resolution:` line is kept verbatim right
        # below it because other tooling greps that wording.
        if from_titles:
            origin = "result-titles (attested in 2+ hit titles, not from the model or the concept)"
        elif _entity_in_text(entity, concept):
            origin = "user-supplied (the entity string occurs in the concept/user text)"
        else:
            origin = ("model-generated (INVENTED: the entity string does NOT occur "
                      "in the concept/user text)")
        logger.info(
            "entity provenance: origin={} entity='{}' concept='{}' confirmed_by='{}' "
            "ambiguous={}",
            origin, _audit_text(entity, 120), _audit_text(concept, 80),
            _audit_text(titles, 150), ambiguous,
        )
        if ambiguous:
            # `ambiguous=True` previously rode along inside the combined line,
            # where its consequence is invisible: the anchor is still applied and
            # every planner query inherits it, so a known-ambiguous subject
            # deserves to be named as a risk on its own line.
            logger.info(
                "entity anchor risk: ambiguous=true, downstream planner queries will be "
                "anchored on '{}' (titles admitting other referents: '{}')",
                _audit_text(entity, 120), _audit_text(titles, 150),
            )
        logger.info(
            "entity resolution: {} -> {} confirmed by '{}' ambiguous={}{}",
            concept[:80], entity, titles[:150], ambiguous,
            " (resolved from result titles)" if attested and ambiguous else "",
        )
        self.db.set(f"entity:{ResearchEngine.ENTITY_CACHE_VERSION}:{concept.strip().lower()}", entity)
        return entity

    @staticmethod
    def _attested_entity(hits: list[dict]) -> str:
        """Best entity name actually occurring in result titles.

        Real titles use lowercase connectors ("Stadium of Domitian"), so
        requiring two consecutive capitalised words finds nothing. Score
        contiguous n-grams by how many hits contain them, then keep only the
        ones the word-boundary confirmation accepts.
        """
        def titles() -> list[str]:
            out = []
            for hit in hits:
                title = str(hit.get("title") or "")
                for chunk in title.split("|"):
                    chunk = chunk.split(" - ")[0].strip()
                    if chunk:
                        out.append(chunk)
            return out

        rows = titles()
        if not rows:
            return ""

        grams: set[str] = set()
        for row in rows:
            words = row.split()
            if not words or not words[0][:1].isupper():
                continue
            for size in range(2, min(6, len(words)) + 1):
                for start in range(0, len(words) - size + 1):
                    window = words[start:start + size]
                    if not window[0][:1].isupper():
                        continue
                    if len(" ".join(window)) > 60:
                        continue
                    grams.add(" ".join(window))

        best, best_hits = "", 0
        for gram in sorted(grams, key=lambda g: (-len(g), g)):
            seen = sum(1 for row in rows if gram in row)
            # One title is not evidence of an entity: a lone result produced
            # "Some Random Page" and "New AS Roma Stadium" as candidate subjects.
            if seen < 2 or seen <= best_hits:
                continue
            if _entity_confirmed(gram, hits):
                best, best_hits = gram, seen
        return best

    def _anchor(self, query: str, entity: str) -> str:
        """Ensure a query names the resolved entity.

        Bare topical words drift to the wrong entity entirely: "seismic" pulls a
        sales platform rather than Roman earthquake history.

        But anchoring is only meaningful when the entity is a NAME. When entity
        resolution falls back it returns the concept itself, and pasting that
        clause onto every query is what produced "reason for demolition of Rome
        stadium The demolition of the stadium in Rome" - the same run5 poisoning
        that made DDG/Bing return pure junk. A resolved name ("Stadio dei Marmi")
        narrows a query; a restated sentence only dilutes it, so it is dropped.
        """
        query = (query or "").strip()
        if not entity:
            return query
        entity = entity.strip()
        if not _is_proper_name(entity):
            return query
        if entity.lower() in query.lower():
            return query
        # Avoid duplicating generic words already leading the query.
        lead = query.split()[0].lower() if query.split() else ""
        if lead and lead in entity.lower():
            return query
        return f"{query} {entity}".strip()

    # Facets an academic treatment is expected to cover. The planner is told to
    # cover them, but a model plan can still return four variations of the same
    # opening query; this deterministic pass notices a missing facet in the
    # corpus and buys one anchored query for it. Cost is bounded by the caller
    # and every query still goes through the normal relevance filter.
    _COVERAGE_FACETS: tuple[tuple[str, tuple[str, ...], str], ...] = (
        ("background", ("history", "historical", "origin", "origins", "background", "context", "founded", "built", "established"), "history background context"),
        ("mechanism", ("mechanism", "work", "works", "working", "process", "method", "how"), "process mechanism method"),
        ("evidence", ("evidence", "data", "study", "studies", "research", "statistics", "measurement", "results"), "evidence data studies analysis"),
        ("critique", ("criticism", "critique", "limitation", "limitations", "debate", "controversy", "risk", "risks", "challenge"), "criticism limitations debate"),
        ("recent", ("recent", "current", "modern", "today", "latest", "future"), "recent developments"),
    )

    def _coverage_queries(
        self, concept: str, pages: list[dict], prompt: str = "", limit: int = 3
    ) -> list[str]:
        """Anchored queries for facets the corpus does not yet mention.

        This is the part of coverage that does not need an LLM call. It reads
        the corpus only, so it is deterministic and cannot itself invent a
        subject. ``recent`` is added only when the request is about the present;
        a 1968 demolition asked for "recent developments" is exactly the drift
        the entity anchor and the temporal gate exist to prevent.
        """
        text = " ".join(
            f"{page.get('title', '')} {page.get('snippet', '')} {page.get('text', '')}"
            for page in pages
        ).lower()
        wants_recent = bool(
            re.search(r"\b(?:recent|current|modern|today|latest|future|20\d{2})\b", f"{concept} {prompt}", re.I)
        )
        queries: list[str] = []
        for name, keywords, phrase in self._COVERAGE_FACETS:
            if name == "recent" and not wants_recent:
                continue
            if any(re.search(rf"\b{re.escape(word)}\b", text) for word in keywords):
                continue
            query = self._anchor(f"{concept} {phrase}", getattr(self, "last_entity", ""))
            query = query[: self.GAP_QUERY_MAX_CHARS].strip()
            if query and query.lower() not in {q.lower() for q in queries}:
                queries.append(query)
            if len(queries) >= max(0, int(limit)):
                break
        return queries

    @timed("ResearchEngine.missing_terms")
    def missing_terms(self, section_text: str, corpus: str, limit: int | None = None) -> list[str]:
        """Section terms this corpus cannot support, rarest and longest first.

        ``_content_tokens`` is passed in rather than reimplemented so a section
        is tokenised exactly the way the planner and the hit filter already
        tokenise it. Empty list means "do not spend a query on this section".
        """
        return ranked_missing_terms(
            section_text, page_blocks(corpus), tokenize=_content_tokens, limit=limit
        )

    @timed("ResearchEngine.coverage")
    def coverage(self, corpus: str, claim_terms: list[str]) -> dict:
        """Report which topic terms the corpus actually supports.

        Aggregate quality can look healthy while the corpus omits the subject
        entirely - one run scored 0.544 on a corpus with zero mentions of the
        hypogeum, which is precisely what the document needed to discuss.
        """
        blob = re.sub(r"[^a-z0-9]+", " ", (corpus or "").lower())
        blob = f" {blob} "
        terms = [t for t in dict.fromkeys(claim_terms or []) if len(t) > 3][:24]
        present = [t for t in terms if f" {t.lower()} " in blob]
        missing = [t for t in terms if t not in present]
        return {
            "terms": len(terms),
            "present": len(present),
            "missing": missing,
            "ratio": round(len(present) / len(terms), 3) if terms else 1.0,
        }

    @timed("ResearchEngine.planner")
    def planner(self, concept: str, prompt: str = "") -> ResearchPlan:
        entity = self._resolve_entity(concept, prompt=prompt)
        self.last_entity = entity
        request = f"{concept}\n\nThe subject is: {entity}"
        if prompt.strip():
            # The distilled concept can drop a scope the reader actually named
            # ("focus on the 1968 demolition", "cover the economics"). The
            # planner sees the original request as well, so the query plan
            # covers what was asked rather than only the summary.
            request += f"\n\nOriginal request:\n{prompt.strip()}"
        response = self.agent.model(request, system_prompt=_PLAN_SYSTEM)
        parsed = self._parse_json_like(response)
        if not isinstance(parsed, dict) or not isinstance(parsed.get("strategies"), list):
            return ResearchPlan(
                strategies=[ResearchStrategy(query=self._anchor(concept, entity), goal="Main search")]
            )
        try:
            plan = ResearchPlan.model_validate(parsed)
        except (TypeError, ValueError):
            return ResearchPlan(
                strategies=[ResearchStrategy(query=self._anchor(concept, entity), goal="Main search")]
            )

        def anchor_all(strategies):
            for strat in strategies:
                strat.query = self._anchor(strat.query, entity)
                anchor_all(strat.sub_queries or [])

        anchor_all(plan.strategies)

        def prune(strategies):
            kept = []
            for strat in strategies:
                if not _usable_query(strat.query):
                    continue
                strat.sub_queries = prune(strat.sub_queries or [])
                kept.append(strat)
            return kept

        plan = ResearchPlan(strategies=prune(plan.strategies))
        if not plan.strategies:
            logger.warning(
                "research planner: every model query was template text; "
                "using the anchored query"
            )
            return ResearchPlan(
                strategies=[ResearchStrategy(query=self._anchor(concept, entity), goal="Main search")]
            )
        logger.info(
            "anchored plan for {}: {}",
            entity,
            [s.query for s in plan.strategies][:4],
        )
        return plan

    # --- crawler -------------------------------------------------------------
    @timed("ResearchEngine.crawl_plan")
    def crawl_plan(self, plan: ResearchPlan) -> list[dict]:
        pages, seen = [], set()
        for strategy in plan.strategies:
            if len(pages) >= self.max_pages_total:
                break
            self._crawl_node(strategy, pages, seen)
        return pages

    @timed("ResearchEngine._filter_hits")
    def _filter_hits(self, query: str, hits: list[dict]) -> list[dict]:
        """Drop search hits that are not actually about the query.

        The search backends intermittently answer with ads and unrelated pages
        (a Colosseum query can return used-car lots). Accepting those silently
        produces fake research, so every hit must clear a relevance bar measured
        against this embedder's own off-topic floor.
        """
        if not query or not hits:
            return hits
        try:
            query_vec = self.embedder.embed_one(query)
            floor = self.embedder.similarity(query_vec, self.embedder.embed_one(self._NEUTRAL_REFERENCE))
        except Exception:
            return hits
        floor = max(0.0, min(floor, 0.95))
        span = max(1e-6, 1.0 - floor)

        # Two failure modes, both observed live:
        # 1. Embedder similarity alone passed "Demolition (2015 film)" for
        #    "Demolition of Stadio dei Marmi Rome" - one shared word beat the
        #    floor.
        # 2. Requiring 2 shared tokens unconditionally dropped genuine hits
        #    whose short snippets omit query tokens, starving the corpus to
        #    376 chars from 27 searches.
        # So: corroborate with tokens, but only when the embedder is also
        # unconfident. Confident matches survive on embedding alone.
        q_tokens = _content_tokens(query)
        min_overlap = 2 if len(q_tokens) >= 4 else 0

        kept = []
        for hit in hits:
            text = f"{hit.get('title', '')} {hit.get('snippet', '')}".strip()
            if not text:
                continue
            try:
                score = self.embedder.similarity(query_vec, self.embedder.embed_one(text))
            except Exception:
                continue
            if score < floor + self.min_hit_relevance * span:
                logger.debug(
                    "dropping off-topic hit (score={:.3f} floor={:.3f}): {}",
                    score, floor, text[:80],
                )
                continue
            if min_overlap:
                overlap = len(q_tokens & _content_tokens(text))
                if overlap < min_overlap and score < floor + 0.6 * span:
                    logger.debug(
                        "dropping uncorroborated weak hit (overlap {}/{} score={:.3f}): {}",
                        overlap, min_overlap, score, text[:80],
                    )
                    continue
            kept.append(hit)
        return kept

    @staticmethod
    def _looks_like_document(hit: dict) -> bool:
        """True when a search hit points at a document rather than a page.

        A backend that ignores `filetype:pdf` answers a PDF query with web
        pages. Fetching those spends the document budget on the wrong thing,
        so the rescue lane recognises a document by its URL and its snippet.
        """
        url = str((hit or {}).get("url") or "").lower()
        if url.endswith(".pdf") or ".pdf?" in url or ".pdf#" in url:
            return True
        title = str((hit or {}).get("title") or "").lower()
        snippet = str((hit or {}).get("snippet") or "").lower()
        blob = f"{title} {snippet}"
        return any(
            marker in blob
            for marker in (".pdf", "pdf", "report", "compendium", "guidance",
                           "handbook", "white paper", "journal article", "study")
        )

    def _pdf_hits(self, query: str) -> list[dict]:
        """Search hits for a document query, documents first."""
        hits = self._filter_hits(query, self.search(query))
        documents = [hit for hit in hits if self._looks_like_document(hit)]
        others = [hit for hit in hits if not self._looks_like_document(hit)]
        return documents + others

    @timed("ResearchEngine._crawl_node")
    def _crawl_node(self, node: ResearchStrategy, pages: list[dict], seen: set, level: int | None = None):
        level = level or int(node.level or 1)
        query = (node.query or "").strip()
        if not query:
            return
        hits = (
            self._pdf_hits(query)
            if getattr(self, "_document_hunt", False)
            else self._filter_hits(query, self.search(query))
        )
        if not hits:
            logger.debug(f"no relevant results for query: {query!r}")
        # While hunting for documents, a hit that does not look like one is
        # skipped rather than fetched. The page budget is a document budget:
        # spending it on an HTML page leaves fewer pages for the PDFs the run
        # is short of. The fallback matters because a document is detected by
        # its bytes, not its URL -- a PDF served from a download endpoint has
        # no .pdf in its address, so a query with no document-looking hit at
        # all is still allowed to try its hits.
        documents_only = getattr(self, "_document_hunt", False)
        has_documents = bool(hits) and self._looks_like_document(hits[0])
        for hit in hits[: self.pages_per_query]:
            if len(pages) >= self.max_pages_total:
                return
            if documents_only and has_documents and not self._looks_like_document(hit):
                continue
            if hit["url"] in seen:
                continue
            seen.add(hit["url"])
            text = self._fetch(hit["url"])
            # Anchor discipline at the page level, not only the query level.
            # A search result can match the query's generic words and still be
            # about a different entity; if the resolved subject is a proper
            # name and the fetched page never mentions it, the page is the
            # drift the run later has to apologise for.
            entity = getattr(self, "last_entity", "")
            concept = getattr(self, "last_concept", "")
            # Only a genuinely resolved name is an anchor worth enforcing. A
            # fallback returns the concept unchanged, and requiring the whole
            # concept sentence in every page would starve an ordinary topic.
            resolved_name = bool(
                entity
                and entity.strip().casefold()
                != concept.strip().casefold()
                and _is_proper_name(entity)
            )
            haystack = f"{hit.get('title', '')} {hit.get('snippet', '')} {text}"
            if resolved_name and text and not _entity_in_text(entity, haystack):
                logger.debug(
                    "dropping page that never names the anchor entity '{}': {}",
                    entity[:80], hit["url"],
                )
                continue
            fetched = getattr(self, "_last_fetch", {}) or {}
            pages.append(
                {
                    "level": level,
                    "query": query,
                    "title": hit["title"],
                    "url": hit["url"],
                    "snippet": hit["snippet"],
                    "text": text,
                    "is_pdf": bool(fetched.get("is_pdf")),
                    "ocr": bool(fetched.get("ocr")),
                    "ocr_error": str(fetched.get("ocr_error") or ""),
                    "content_type": str(fetched.get("content_type") or ""),
                }
            )
        for sub in node.sub_queries:
            if len(pages) >= self.max_pages_total:
                return
            self._crawl_node(sub, pages, seen)

    @timed("ResearchEngine._crawl_queries")
    def _crawl_queries(
        self, queries: Iterable[str], seen: set[str] | None = None
    ) -> list[dict]:
        pages, used = [], (seen if seen is not None else set())
        for query in queries:
            if len(pages) >= self.max_pages_total:
                break
            self._crawl_node(ResearchStrategy(query=query), pages, used)
        return pages

    def _crawl_within(
        self, queries: Iterable[str], seen: set[str] | None, page_cap: int
    ) -> list[dict]:
        """Crawl no more than ``page_cap`` pages, without changing the ceiling."""
        if page_cap <= 0:
            return []
        previous = self.max_pages_total
        self.max_pages_total = min(previous, int(page_cap))
        try:
            return self._crawl_queries(queries, seen)
        finally:
            self.max_pages_total = previous

    # --- gap research (writer -> research feedback loop, default ON) -----------
    # The writer cannot invent a section the corpus has no material for, and
    # re-rolling the same section against the same corpus at a higher
    # temperature cannot help (three such re-rolls cost three LLM calls and
    # produced three placeholders on the 2026-10-10 run). This is the missing
    # half: buy more material, once, under a ceiling.
    #
    # Every constant below is a CEILING, not a target. Cost is in artifacts/
    # gap-research/cost-model.md; the short version is that the research half of
    # the loop costs no LLM calls at all, because the queries are built here
    # rather than asked for, and only the re-written sections cost anything.
    GAP_TERMS_PER_QUERY = 3
    GAP_TERM_MAX_CHARS = 40
    GAP_QUERY_MAX_CHARS = 200

    @staticmethod
    def _ranked_terms(terms: Iterable[str]) -> list[str]:
        """De-duplicate, trim and bound incoming terms, preserving their order.

        Order carries the rarity ranking the caller computed, so it is kept:
        sorting here would throw away the distinction between the most and the
        least distinctive term. Length is capped because terms arrive from
        section titles, and a 10k-character title must not become a query.
        """
        ranked, seen = [], set()
        for term in terms or []:
            clean = " ".join(str(term or "").split())[: ResearchEngine.GAP_TERM_MAX_CHARS]
            key = clean.lower()
            if not clean or key in seen:
                continue
            seen.add(key)
            ranked.append(clean)
        return ranked

    @timed("ResearchEngine.gap_queries")
    def gap_queries(
        self, terms: list[str], entity: str = "", limit: int = 3,
        per_query: int | None = None,
    ) -> list[str]:
        """Turn ranked missing terms into at most ``limit`` search queries.

        Built directly instead of asking the model for them, for three reasons
        in order of weight:

        1. Cost. ``_think`` and ``_refined_queries`` each spend one Oracle call.
           The query needed here is mechanical - join the most distinctive
           missing term with the next two and anchor it to the entity - and
           paying a model to produce it would add an LLM call to a loop that
           already exists because LLM calls were wasted.
        2. Determinism. Two runs of the same document must produce the same
           queries, or their corpora are not comparable.
        3. Boundedness. A model returns as many queries as it likes and no fixed
           length; here the count, the length and the terms in them are all
           fixed by the caller.

        ``_anchor`` is reused, not reimplemented, so these queries get the same
        entity anchoring every planner query gets: bare topical words drift to
        the wrong entity, which is how "the stadium of Rome" once resolved to a
        stadium in Carrara.
        """
        ranked = self._ranked_terms(terms)
        cap = max(0, int(limit))
        if not ranked or not cap:
            return []
        per = max(1, int(per_query or self.GAP_TERMS_PER_QUERY))
        # The tail beyond cap*per is dropped, not queued: there is exactly one
        # round, so a term that cannot reach a query cannot be researched. Empty
        # chunks are dropped BEFORE anchoring - anchoring "" yields the bare
        # entity, which would spend the whole query budget on one real query
        # plus two copies of the entity name.
        chunks = [ranked[start:start + per] for start in range(0, cap * per, per)]
        queries = [self._anchor(" ".join(chunk), entity) for chunk in chunks if chunk]
        return [q[: self.GAP_QUERY_MAX_CHARS].strip() for q in queries if q.strip()]

    @timed("ResearchEngine.targeted_research")
    def targeted_research(
        self,
        terms: list[str],
        entity: str = "",
        limit: int | None = None,
        *,
        page_cap: int | None = None,
        seen_urls: Iterable[str] | None = None,
    ) -> dict:
        """One budgeted research round aimed at the terms the corpus lacks.

        Returns ``{"queries", "pages", "terms", "query_budget", "page_budget",
        "skipped"}``. ``pages`` are in exactly the shape ``_crawl_queries``
        produces, so the caller merges them into its page list and re-assesses
        without translating anything. ``skipped`` is empty when the round ran
        and otherwise says why not - which is the difference between "searched
        and found nothing" and "never searched".

        Three hard ceilings, none of which the caller can raise: the query
        budget (``limit`` may only lower it), the page budget, and the fact that
        this runs at all. ``pages_per_query``/``max_pages_total`` are tightened
        for the duration of the crawl and restored in a ``finally``, so the
        ceiling is enforced before pages are FETCHED - bounding the result
        afterwards would still have paid for the extra downloads.
        """
        result = {
            "queries": [], "pages": [], "terms": [], "skipped": "",
            "query_budget": 0, "page_budget": 0,
        }
        if not gap_research_enabled():
            result["skipped"] = "disabled: QUILL_GAP_RESEARCH is off"
            return result

        query_budget = gap_research_queries_budget()
        page_budget = gap_research_pages_budget()
        if limit is not None:
            query_budget = max(0, min(int(limit), query_budget))
        if page_cap is not None:
            page_budget = max(0, min(int(page_cap), page_budget))
        result["query_budget"] = query_budget
        result["page_budget"] = page_budget

        ranked = self._ranked_terms(terms)
        result["terms"] = ranked[: query_budget * self.GAP_TERMS_PER_QUERY]
        result["queries"] = self.gap_queries(
            ranked, entity, limit=query_budget
        )
        if not result["queries"]:
            result["skipped"] = "no terms reached a query"
            return result

        known = {str(url) for url in (seen_urls or []) if url}
        previous = (self.pages_per_query, self.max_pages_total)
        try:
            self.pages_per_query = min(previous[0], page_budget)
            self.max_pages_total = min(previous[1], page_budget)
            pages = self._crawl_queries(result["queries"], seen=set(known))
        except Exception as exc:
            logger.warning(
                "gap research: crawl failed after {} quer(y/ies) ({})",
                len(result["queries"]), f"{type(exc).__name__}: {exc}",
            )
            pages = []
        finally:
            self.pages_per_query, self.max_pages_total = previous

        result["pages"] = pages[:page_budget]
        logger.info(
            "gap research: queries={} pages={} page_budget={} terms={}",
            len(result["queries"]), len(result["pages"]), page_budget,
            _audit_text(", ".join(result["terms"]), 200),
        )
        return result

    @timed("ResearchEngine.search")
    def search(self, query: str) -> list[dict]:
        # The scrapers stay in the chain even when SearXNG is configured: a
        # SearXNG instance that 403s or returns nothing must degrade to them,
        # not to zero results. Only the first non-empty list is used.
        results = self._searxng(query) or self._ddg(query) or self._bing(query)
        return results

    @timed("ResearchEngine._bing")
    def _bing(self, query: str) -> list[dict]:
        try:
            url = "https://www.bing.com/search?" + urllib.parse.urlencode({"q": query, "format": "rss"})
            data = self._http_get(url)
            # RSS is XML: <link> is a void element in HTML, so an HTML parser
            # silently discards every result URL.
            root = ElementTree.fromstring(data.decode("utf-8", "replace"))
            hits = []
            for item in root.iterfind(".//item"):
                title = (item.findtext("title") or "").strip()
                link = (item.findtext("link") or "").strip()
                desc = (item.findtext("description") or "").strip()
                if not title or not link:
                    continue
                if not link.lower().startswith(("http://", "https://")):
                    continue
                hits.append({"title": title, "url": link, "snippet": desc[:300]})
            return hits[:8]
        except Exception:
            return []

    @timed("ResearchEngine._ddg")
    def _ddg(self, query: str) -> list[dict]:
        try:
            url = "https://html.duckduckgo.com/html/?" + urllib.parse.urlencode({"q": query})
            data = self._http_get(url)
            soup = BeautifulSoup(data, "html.parser")
            hits = []
            for result in soup.select("div.result"):
                a = result.select_one("a.result__a")
                snippet = result.select_one("a.result__snippet")
                href = a.get("href") if a else ""
                href = self._resolve_ddg(href)
                if a and href:
                    hits.append(
                        {
                            "title": a.get_text(strip=True),
                            "url": href,
                            "snippet": (snippet.get_text(strip=True) if snippet else "")[:300],
                        }
                    )
            return hits[:8]
        except Exception:
            return []

    @staticmethod
    def _resolve_ddg(href: str) -> str:
        """Resolve DuckDuckGo's //duckduckgo.com/l/?uddg=<url> redirect links."""
        if not href:
            return ""
        if href.startswith("//"):
            href = "https:" + href
        parsed = urllib.parse.urlparse(href)
        if "duckduckgo.com" in (parsed.netloc or "") and parsed.path.startswith("/l/"):
            query = urllib.parse.parse_qs(parsed.query)
            target = query.get("uddg", [""])[0]
            if target:
                return target
        return href

    # Shared defaults; callers' headers merge OVER this, never replace it.
    _HTTP_DEFAULT_HEADERS: dict[str, str] = {
        "User-Agent": "Mozilla/5.0 (X11; Linux x86_64; rv:124.0) Gecko/20100101 Firefox/124.0",
        "Accept": "text/html,application/rss+xml",
        # urllib does not decompress by default, and a proxy that returns a
        # mislabelled gzip body otherwise fails deep in zlib. Ask for the bytes
        # as they are.
        "Accept-Encoding": "identity",
    }

    @timed("ResearchEngine._searxng")
    def _searxng(self, query: str) -> list[dict]:
        """Query a self-hosted SearXNG instance for JSON results.

        Read at call time, not import time: the pipeline must run unchanged on a
        machine with no instance configured, and a test (or a later lane adding
        a Docker instance) can point the engine at a different host between
        calls without restarting the process.
        """
        # Unset means "use the conventional local instance", NOT "no backend".
        # Requiring the export meant a default checkout silently fell through to
        # the scrapers - the exact failure this provider was added to end.
        # An EXPLICIT empty value stays a working opt-out for machines with no
        # instance and no wish to reach one.
        _configured = os.environ.get("QUILL_SEARXNG_URL")
        base = (
            _SEARXNG_DEFAULT_URL if _configured is None else _configured
        ).strip().rstrip("/")
        if not base:
            # Audited: an unconfigured instance and an instance that answered
            # nothing both surface as `searxng -> []` and a fallback to _ddg,
            # which is exactly how a wrong-anchor run hides in the log.
            logger.debug(
                "searxng skipped: QUILL_SEARXNG_URL set to empty (explicit opt-out), "
                "no request sent q='{}'",
                _audit_text(query, _SEARXNG_QUERY_LOG_CAP),
            )
            return []
        try:
            cats = os.environ.get("QUILL_SEARXNG_CATEGORIES") or "general"
            params = {"q": query, "format": "json", "categories": cats, "language": "en"}
            url = f"{base}/search?" + urllib.parse.urlencode(params)
            # Audit line. Until now the log recorded only `search query=<text>`,
            # so nothing showed the host, the path, or the categories asked for
            # - the three things that explain a wrong or empty answer. `params`
            # is the single source of truth: the URL echoed below is re-encoded
            # from the same dict with only `q` shortened, so the log cannot drift
            # from the request it describes. The raw `url` is deliberately NOT
            # echoed - it carries the untruncated query back in.
            q_log = _audit_text(query, _SEARXNG_QUERY_LOG_CAP)
            logger.debug(
                "searxng request: base={} url={} params: q='{}' format={} categories={} "
                "language={}",
                base,
                f"{base}/search?" + urllib.parse.urlencode(dict(params, q=q_log)),
                q_log, params["format"], params["categories"], params["language"],
            )
            try:
                data = self._http_get(url, timeout=30, headers={"Accept": "application/json"})
            except urllib.error.HTTPError as exc:
                # SearXNG answers 403 for format=json unless `json` is listed in
                # search.formats in settings.yml. Name that, or the operator
                # spends an hour blaming the network.
                if exc.code == 403:
                    logger.warning(
                        "searxng 403 from {}: add 'json' to search.formats in settings.yml",
                        base,
                    )
                raise
            body = data.decode("utf-8", "replace") if isinstance(data, (bytes, bytearray)) else str(data)
            payload = json.loads(body)
            results = payload.get("results") if isinstance(payload, dict) else None
            if not isinstance(results, list):
                # A dict here means the instance answered something else (an
                # error page, a proxy body). Iterating it would yield keys.
                logger.warning("searxng: 'results' is {}, expected list", type(results).__name__)
                return []
            stalled = payload.get("unresponsive_engines") or []
            if stalled:
                logger.debug("searxng: {} unresponsive engine(s): {}", len(stalled), stalled)
            hits = []
            for item in results:
                if not isinstance(item, dict):
                    continue
                title = str(item.get("title") or "").strip()
                link = str(item.get("url") or "").strip()
                if not title or not link:
                    continue
                parsed_link = urllib.parse.urlparse(link)
                if parsed_link.scheme not in ("http", "https") or not parsed_link.netloc:
                    # SearXNG's Brave engine can return `http:///go/v1/<token>`
                    # with no host. It is not a redirect we can follow; keeping
                    # it burns a crawl slot and then fails as "no-host".
                    logger.debug("searxng: dropping malformed url={}", link[:120])
                    continue
                hits.append({"title": title, "url": link,
                             "snippet": str(item.get("content") or "").strip()[:300]})
            kept = hits[:8]
            # Audit line. `instance_returned` is what separates "the instance
            # had nothing for this query" (0) from "the instance returned plenty
            # and every hit was dropped here" (usable=0). Both look identical in
            # a zero-result run but are different failures with different fixes,
            # so the count the backend actually produced is logged explicitly.
            logger.debug(
                "searxng response: instance_returned={} usable={} kept={} dropped={}",
                len(results), len(hits), len(kept), len(hits) - len(kept),
            )
            return kept
        except Exception as exc:
            logger.warning("searxng failed: {}: {}", type(exc).__name__, exc)
            return []

    @timed("ResearchEngine._http_get")
    def _http_get(
        self,
        url: str,
        *,
        timeout: float = 12,
        headers: dict[str, str] | None = None,
    ) -> bytes:
        """Fetch ``url`` over the one and only outbound HTTP path.

        ``timeout`` and ``headers`` are keyword-only with the historical values
        as defaults, so _ddg / _bing / _fetch are byte-for-byte unaffected.
        Supplied ``headers`` are merged *over* the defaults rather than
        replacing them: a provider that only needs a different ``Accept``
        (SearXNG JSON) must not silently lose the Firefox ``User-Agent`` and
        start getting bot-blocked.
        """
        from utilis.safety import is_blocked_url
        blocked, reason = is_blocked_url(url)
        if blocked:
            logger.info("BLOCKED url={} reason={}", (url or "")[:120], reason)
            raise ValueError(f"blocked url ({reason}): {url!r}")
        if not url or not url.lower().startswith(("http://", "https://")):
            raise ValueError(f"unusable url: {url!r}")
        merged = dict(self._HTTP_DEFAULT_HEADERS)
        if headers:
            merged.update(headers)
        req = urllib.request.Request(url, headers=merged)
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.read()

    # --- scholarly lane --------------------------------------------------------
    @timed("ResearchEngine._openalex_hits")
    def _openalex_hits(self, query: str, limit: int = 8) -> list[dict]:
        """Open-access papers for a query, from an API rather than a scraper.

        The web-search backends are the fragile half of research: when an
        engine is rate-limited every lane that depends on it returns nothing,
        and a run reports that the subject has no sources even though the
        papers exist. OpenAlex answers the same question over a documented
        JSON API, carries the open-access PDF link, and is the service the
        citation check already trusts.
        """
        try:
            params = urllib.parse.urlencode({
                "search": query,
                "filter": "is_oa:true",
                "per-page": max(1, min(25, int(limit))),
                "mailto": "quill@example.com",
            })
            data = self._http_get(
                f"https://api.openalex.org/works?{params}",
                timeout=20,
                headers={"Accept": "application/json"},
            )
            payload = json.loads(data.decode("utf-8", "replace"))
        except Exception as exc:  # noqa: BLE001 - a dead lane is not a failed run
            logger.debug("openalex lane failed: {}: {}", type(exc).__name__, exc)
            return []

        hits: list[dict] = []
        for work in payload.get("results") or []:
            primary = work.get("primary_location") or {}
            best = work.get("best_oa_location") or {}
            pdf = str(best.get("pdf_url") or primary.get("pdf_url") or "").strip()
            landing = str(primary.get("landing_page_url") or "").strip()
            url = pdf or landing
            title = " ".join(str(work.get("title") or "").split())
            if not url or not title:
                continue
            source = primary.get("source") or {}
            venue = str(source.get("display_name") or "")
            year = work.get("publication_year")
            hits.append({
                "title": title,
                "url": url,
                "snippet": " ".join(part for part in (venue, str(year or "")) if part),
                "is_pdf": bool(pdf),
                "doi": str(work.get("doi") or "").replace("https://doi.org/", ""),
                "year": year,
                "venue": venue,
            })
        return hits

    @timed("ResearchEngine._scholarly")
    def _scholarly(self, queries: Iterable[str], seen: set[str], page_cap: int) -> list[dict]:
        """Fetch open-access papers for the run's own queries."""
        pages: list[dict] = []
        if page_cap <= 0:
            return pages
        for query in list(queries)[:3]:
            if not str(query or "").strip():
                continue
            for hit in self._openalex_hits(query, limit=max(4, page_cap)):
                if len(pages) >= page_cap:
                    return pages
                if hit["url"] in seen:
                    continue
                seen.add(hit["url"])
                text = self._fetch(hit["url"])
                fetched = getattr(self, "_last_fetch", {}) or {}
                if not str(text or "").strip():
                    continue
                pages.append({
                    "level": 1,
                    "query": query,
                    "title": hit["title"],
                    "url": hit["url"],
                    "snippet": hit["snippet"],
                    "text": text,
                    "is_pdf": bool(fetched.get("is_pdf")),
                    "ocr": bool(fetched.get("ocr")),
                    "ocr_error": str(fetched.get("ocr_error") or ""),
                    "content_type": str(fetched.get("content_type") or ""),
                    "doi": hit["doi"],
                    "year": hit["year"],
                    "venue": hit["venue"],
                })
        return pages

    def _pdf_rescue_queries(self, concept: str, prompt: str = "", attempt: int = 0) -> list[str]:
        """`filetype:pdf` queries for one rescue attempt.

        The bases are the queries that already worked -- the plan's own
        anchored strategies and the resolved entity -- not the distilled
        concept sentence. "Technical report detailing green roofs as a
        strategy for mitigating urban heat islands" is a paragraph, and a
        paragraph with `filetype:pdf` appended matches nothing; the anchored
        plan queries and the entity name match documents.
        """
        bases: list[str] = []
        for raw in [*getattr(self, "_plan_queries", []), getattr(self, "last_entity", "")]:
            base = _DORK_OPERATOR.sub(" ", str(raw or ""))
            base = re.sub(r"[\"()\[\]]", " ", base)
            base = " ".join(base.split())
            if len(base) < 8:
                continue
            if any(base.lower() == existing.lower() for existing in bases):
                continue
            bases.append(base[:90])
            if len(bases) >= 3:
                break
        if not bases:
            base = _DORK_OPERATOR.sub(" ", str(concept or ""))
            base = re.sub(r"[\"()\[\]]", " ", base)
            base = " ".join(base.split())
            if len(base) < 8:
                return []
            bases.append(base[:90])

        qualifiers = ("review", "study", "report", "assessment", "journal article")
        qualifier = qualifiers[attempt % len(qualifiers)]
        queries = [f"{base} {qualifier} filetype:pdf" for base in bases]
        # A second round asks for the plain document, without a qualifier:
        # "green roofs report filetype:pdf" and "green roofs filetype:pdf"
        # return different documents.
        if attempt >= len(qualifiers):
            queries.append(f"{bases[0]} filetype:pdf")
        return queries

    def _ensure_pdf_sources(self, pages: list[dict], concept: str, prompt: str = "") -> list[dict]:
        """Best-effort lane that adds PDF sources until the target is met.

        The page ceiling is a cost bound, not a promise that the first plan
        found documents. Each round is capped, the overflow is bounded by
        `PDF_RESCUE_PAGE_BUDGET`, and a shortfall is logged rather than hidden.
        """
        # The target is the reason to run; the dork switch only governs the
        # scraping half. The scholarly lane is an API and is available either
        # way, so turning dorking off must not turn off document search.
        if getattr(self, "min_pdf_sources", 0) <= 0:
            return pages
        target = int(getattr(self, "min_pdf_sources", 0))
        current = self._unique_pdf_count(pages)
        if current >= target:
            return pages
        seen = {page.get("url") for page in pages if page.get("url")}
        previous_ceiling = int(getattr(self, "max_pages_total", 32))
        previous_per_query = int(getattr(self, "pages_per_query", 4))
        budget = int(getattr(self, "PDF_RESCUE_PAGE_BUDGET", 12))
        hard_ceiling = previous_ceiling + budget
        self.max_pages_total = hard_ceiling
        # The rescue lane is a targeted search for documents, so it may look at
        # more hits per query than the general lane does. The page cap still
        # bounds how many are actually fetched.
        self.pages_per_query = max(previous_per_query, int(self.PDF_RESCUE_HITS_PER_QUERY))
        # The scholarly lane runs first. An API that hands back the open-access
        # PDF is a better bet than asking a search backend that may be
        # rate-limited, and a paper is still valid evidence when the web lane
        # answers nothing.
        self._document_hunt = True
        try:
            scholarly = self._scholarly(
                list(getattr(self, "_plan_queries", []) or []) or [concept],
                seen,
                page_cap=max(2, (target - current) * 2),
            )
        finally:
            self._document_hunt = False
        if scholarly:
            pages.extend(scholarly)
            current = self._unique_pdf_count(pages)
            logger.info(
                "scholarly lane added {} page(s): pdf_sources={}/{}",
                len(scholarly), current, target,
            )
        attempts = 0
        try:
            while current < target and attempts < 4 and len(pages) < hard_ceiling:
                # Only the scraping half is optional; without dorking there are
                # no filetype: queries to run, so the loop has nothing to do.
                if not getattr(self, "dork", False):
                    break
                queries = self._pdf_rescue_queries(concept, prompt, attempt=attempts)
                if not queries:
                    break
                remaining = max(0, hard_ceiling - len(pages))
                if remaining <= 0:
                    break
                cap = min(remaining, max(4, (target - current) * 3))
                self._document_hunt = True
                added = self._crawl_within(queries, seen=seen, page_cap=cap)
                pages.extend(added)
                seen.update(page.get("url") for page in added if page.get("url"))
                current = self._unique_pdf_count(pages)
                logger.info(
                    "pdf rescue attempt={} pdf_sources={}/{} pages={}",
                    attempts + 1, current, target, len(pages),
                )
                # Every round counts against the budget: a round that added
                # nothing and a round that added a page both cost a query, and
                # the qualifier only changes with the attempt number.
                attempts += 1
        finally:
            self.max_pages_total = previous_ceiling
            self.pages_per_query = previous_per_query
            self._document_hunt = False
        if current < target:
            logger.warning(
                "pdf shortfall: {}/{} PDF sources for {!r}; web pages still used",
                current, target, concept[:80],
            )
        return pages

    def _dork_queries(self, queries: list[str], concept: str) -> list[str]:
        """Build capped `filetype:pdf` variants of the plan's best queries.

        The longest queries are dropped first: dork operators consume characters
        and engines truncate long strings, which turns a precise query into a
        vague one. The first `dork_queries` distinct bases win.
        """
        if not self.dork or self.dork_queries <= 0:
            return []
        bases: list[str] = []
        for raw in [*queries, concept]:
            base = _DORK_OPERATOR.sub(" ", str(raw or ""))
            base = re.sub(r"[\"()\[\]]", " ", base)
            base = " ".join(base.split())
            if len(base) < 8:
                continue
            if any(base.lower() == existing.lower() for existing in bases):
                continue
            bases.append(base[:120])
            if len(bases) >= self.dork_queries:
                break
        return [f"{base} filetype:pdf" for base in bases][: self.dork_queries]

    def _http_get_pdf(self, url: str, deadline: float | None = None) -> bytes:
        """Fetch a PDF with a total deadline and a hard byte cap."""
        from utilis.safety import is_blocked_url

        blocked, reason = is_blocked_url(url)
        if blocked:
            logger.info("BLOCKED url={} reason={}", (url or "")[:120], reason)
            raise ValueError(f"blocked url ({reason}): {url!r}")
        if not url or not url.lower().startswith(("http://", "https://")):
            raise ValueError(f"unusable url: {url!r}")
        request = urllib.request.Request(url, headers=dict(self._HTTP_DEFAULT_HEADERS))
        limit = time.monotonic() + (deadline or self.PDF_DEADLINE_SECONDS)
        chunks: list[bytes] = []
        total = 0
        # A shorter socket timeout than the HTML path: a stalled document server
        # should fail this page, not hold the run. The outer deadline still
        # bounds the whole read because `read` can block for one timeout period.
        with urllib.request.urlopen(request, timeout=6) as response:
            try:
                while total < self.MAX_PDF_BYTES and time.monotonic() < limit:
                    chunk = response.read(min(65536, self.MAX_PDF_BYTES - total))
                    if not chunk:
                        break
                    chunks.append(chunk)
                    total += len(chunk)
            except (TimeoutError, OSError) as exc:
                # Keep what arrived: a PDF cut in the middle fails in the
                # parser, but the caller can decide to retry with more time.
                logger.debug("pdf read stopped after {} bytes: {}", total, exc)
        return b"".join(chunks)

    def _pdf_text(self, data: bytes) -> str:
        """Extract readable text from a PDF, or '' when it cannot be read."""
        if not data.startswith(b"%PDF"):
            return ""
        try:
            import io

            from markitdown import MarkItDown

            result = MarkItDown().convert_stream(io.BytesIO(data), file_extension=".pdf")
            return re.sub(r"\s+", " ", str(getattr(result, "text_content", "") or "")).strip()
        except Exception as exc:  # a bad PDF must not fail the research run
            logger.debug("pdf extraction failed: {}: {}", type(exc).__name__, exc)
            return ""

    def _ocr_if_needed(self, data: bytes, text: str) -> str:
        """Use OCR only when the PDF text layer is missing or too thin."""
        if len((text or "").strip()) >= self.MIN_PDF_TEXT:
            return text
        try:
            result = extract_pdf_text(data)
        except OCRUnavailable:
            self._last_fetch["ocr_error"] = "ocr_unavailable"
            return text
        except Exception as exc:  # a bad scan must not fail the research run
            self._last_fetch["ocr_error"] = f"{type(exc).__name__}: {exc}"[:120]
            logger.debug("ocr failed: {}: {}", type(exc).__name__, exc)
            return text
        if result.get("text"):
            self._last_fetch["ocr"] = True
            return str(result["text"])
        self._last_fetch["ocr_error"] = "ocr_empty"
        return text

    @timed("ResearchEngine._fetch")
    def _fetch(self, url: str, max_chars: int = 8000) -> str:
        self._last_fetch = {"is_pdf": False, "ocr": False, "ocr_error": "", "content_type": ""}
        try:
            # A `.pdf` path gets the bounded reader up front; anything else is
            # read normally and still checked for the magic bytes, because a PDF
            # can sit at a URL with no extension.
            if urllib.parse.urlparse(url).path.lower().endswith(".pdf"):
                data = self._http_get_pdf(url)
                if not data.startswith(b"%PDF"):
                    self._last_fetch["content_type"] = "text/html"
                    soup = BeautifulSoup(data, "html.parser")
                    for tag in soup(["script", "style", "nav", "footer", "aside", "noscript"]):
                        tag.decompose()
                    return re.sub(r"\s+", " ", soup.get_text(" ", strip=True))[:max_chars]
                self._last_fetch.update(is_pdf=True, content_type="application/pdf")
                text = self._pdf_text(data)
                # A PDF's xref usually sits at the end, so a body cut by the
                # deadline cannot be read even when most of it arrived. One
                # slower retry recovers those documents; a scan with no text
                # layer still returns nothing.
                if not text and not data.rstrip().endswith(b"%%EOF"):
                    logger.debug("pdf was truncated at {} bytes; retrying slower", len(data))
                    data = self._http_get_pdf(url, deadline=self.PDF_DEADLINE_SECONDS * 3)
                    text = self._pdf_text(data)
                return self._ocr_if_needed(data, text)[:max_chars]
            data = self._http_get(url)
            if data.startswith(b"%PDF"):
                self._last_fetch.update(is_pdf=True, content_type="application/pdf")
                return self._ocr_if_needed(data, self._pdf_text(data))[:max_chars]
            self._last_fetch["content_type"] = "text/html"
            soup = BeautifulSoup(data, "html.parser")
            for tag in soup(["script", "style", "nav", "footer", "aside", "noscript"]):
                tag.decompose()
            text = re.sub(r"\s+", " ", soup.get_text(" ", strip=True))
            return text[:max_chars]
        except Exception as exc:
            logger.debug("fetch failed: {}: {}", type(exc).__name__, exc)
            return ""

    # --- validate + think ----------------------------------------------------
    @timed("ResearchEngine.validate")
    def validate(self, concept: str, pages: list[dict]) -> dict:
        corpus = " ".join(p["text"] for p in pages if p.get("text"))
        coverage = round(self.embedder.similarity(self.embedder.embed_one(concept), self.embedder.embed_one(corpus)), 3) if corpus else 0.0

        brief = "\n".join(f"- [{p['level']}] {p['title']}: {p['snippet'][:140]}" for p in pages[:24])
        scout: ScoutReport = self.agent.Scout(concept, brief)

        status = scout.status
        summary = (scout.summary or "").strip() if scout.status == "done" else ""
        if not summary:
            # Never leave the artifact empty. A 0-byte .research.md previously
            # looked like the corpus was empty when it was actually a
            # reporting bug: summary was only written on status == "done".
            summary = self._fallback_summary(concept, pages, coverage)
        questionnaire = self._clean_questions(scout.questionnaire)

        if status == "needs_user_input" and not questionnaire:
            status = "continue"  # no usable questions -> let Oracle drive
        if status == "done" and coverage < 0.3:
            status = "continue"  # low coverage but scout happy - push deeper
        return {"status": status, "coverage": coverage, "summary": summary, "questionnaire": questionnaire}

    @staticmethod
    def _fallback_summary(concept: str, pages: list[dict], coverage: float) -> str:
        """Deterministic stand-in so the research artifact is never blank."""
        if not pages:
            return (
                f"No research pages were retrieved for '{concept}'. "
                "Search returned no usable results; see the run log for query "
                "and filter decisions."
            )
        lines = [
            f"Research summary for '{concept}' (coverage {coverage:.3f}).",
            "Scout did not return a done-state summary; listing retrieved sources.",
            "",
        ]
        for page in pages[:24]:
            lines.append(
                f"- [{page['level']}] {page['title']}\n  {page['url']}\n  {page['snippet'][:200]}"
            )
        return "\n".join(lines)

    @timed("ResearchEngine._think")
    def _think(self, concept: str, pages: list[dict], extra_instruction: str = "") -> OracleDecision:
        brief = "\n".join(
            f"- [{p['level']}] {p['title']} ({p['url']}): {p['snippet'][:100]}"
            for p in pages[-16:]
        )
        prompt = (
            f"CONCEPT:\n{concept}\n\nRESEARCH GATHERED SO FAR ({len(pages)} pages):\n{brief}\n\n"
            "Decide whether research is complete or what to search next."
        )
        if extra_instruction:
            prompt += f"\n\n{extra_instruction}"
        return self.agent.Oracle(prompt)

    @timed("ResearchEngine._refined_queries")
    def _refined_queries(self, concept: str, answers: dict) -> list[str]:
        joined = "\n".join(f"- {q}: {a}" for q, a in answers.items())
        prompt = f"CONCEPT:\n{concept}\n\nUSER CLARIFICATIONS:\n{joined}\n\nGenerate 3 new focused research queries covering the clarified areas."
        decision: OracleDecision = self.agent.Oracle(prompt)
        if decision.next_queries:
            return decision.next_queries[:3]
        split = [p.strip() for p in joined.splitlines() if p.strip()]
        return split[:3] or [concept.strip()]

    @staticmethod
    def _first_question(text: str) -> str:
        """Keep only the first question when an item packs several into one string."""
        parts = [p.strip() for p in re.split(r"(?<=\?)\s+", text or "") if p.strip()]
        for part in parts:
            if part.endswith("?"):
                return part
        return parts[0] if parts else text

    @staticmethod
    def _clean_questions(questionnaire: list[str], limit: int = 3) -> list[str]:
        """Drop truncated items, near-duplicates and search-answerable questions."""
        cleaned: list[str] = []
        seen: set[str] = set()
        for raw in questionnaire or []:
            question = " ".join(str(raw).split()).strip()
            if "?" in question:
                question = ResearchEngine._first_question(question)
            if len(question) < 12 or len(question) > 160:
                continue
            if not question.endswith(("?", ".")):
                continue
            rule = _is_research_fact_question(question)
            if rule:
                logger.info(
                    "questionnaire dropped: rule={} question={!r} (search answers this, "
                    "not the user; an all-dropped set falls through to Oracle research)",
                    rule, question[:120],
                )
                continue
            key = ResearchEngine._question_key(question)
            if key in seen:
                continue
            seen.add(key)
            cleaned.append(question)
            if len(cleaned) >= limit:
                break
        return cleaned

    def _already_asked(self, question: str) -> bool:
        """True when this question, or a reworded twin, has been put to the user.

        Exact-key equality is too brittle: "What is the specific name of the
        stadium in Rome you refer to?" and "What is the name of the stadium in
        Rome?" are the same question but produce different keys. Token-set
        overlap survives rewording while still separating distinct questions.
        """
        tokens = set(self._question_tokens(question))
        if not tokens:
            return True
        for seen in self._asked_question_tokens:
            union = tokens | seen
            if union and len(tokens & seen) / len(union) >= self.QUESTION_DUP_THRESHOLD:
                return True
        return False

    def _remember_asked(self, question: str) -> None:
        tokens = set(self._question_tokens(question))
        if tokens:
            self._asked_question_tokens.append(tokens)

    @staticmethod
    def _question_tokens(question: str) -> list[str]:
        return ResearchEngine._question_key(question).split()

    @staticmethod
    def _question_key(question: str) -> str:
        """Comparison key that ignores wording noise and shared boilerplate."""
        stop = {
            "can", "you", "could", "would", "please", "provide", "share", "more",
            "specific", "details", "about", "the", "a", "an", "of", "on", "for",
            "and", "or", "in", "to", "what", "which", "how", "give", "is", "are",
            "be", "any", "that", "this", "with", "from", "it", "its", "we", "i",
            "your", "our", "us", "me", "considering", "important", "importance",
        }
        words = [w for w in re.findall(r"[a-z0-9]+", question.lower()) if w not in stop]
        return " ".join(words)

    @timed("ResearchEngine._ask_user")
    def _ask_user(self, questionnaire: list[str]) -> dict:
        answers = {}
        questionnaire = self._clean_questions(questionnaire)
        if not questionnaire:
            return answers
        if not self._interactive():
            print("\n[QUESTIONNAIRE] Skipped — no interactive terminal.")
            return answers

        try:
            import questionary
        except ImportError:  # pragma: no cover
            questionary = None

        print("\n[QUESTIONNAIRE] The research needs input from you.")
        print("Answer what you can; leave the rest blank to continue.\n")
        class _QuestionTimeout(Exception):
            pass

        def _on_alarm(_signum, _frame):
            raise _QuestionTimeout()

        limit = int(os.environ.get("QUILL_QUESTION_TIMEOUT", "60") or 60)
        # Windows has no SIGALRM. Guarding the attribute is the difference
        # between a timeout and an AttributeError that kills the whole turn.
        alarm_supported = hasattr(signal, "SIGALRM") and hasattr(signal, "alarm")
        prior_handler = None
        if alarm_supported:
            try:
                prior_handler = signal.signal(signal.SIGALRM, _on_alarm)
            except (ValueError, OSError):
                prior_handler = None
        if alarm_supported and prior_handler is not None:
            signal.alarm(max(1, limit))

        try:
            for index, question in enumerate(questionnaire, start=1):
                prompt = f"{index}. {question}"
                if questionary is not None and self.use_questionary:
                    reply = questionary.text(prompt).ask()
                else:
                    reply = input(f"{prompt}\n   -> ")
                if reply and str(reply).strip():
                    text = str(reply).strip()
                    # "idk" is not an answer. Feeding it into _refined_queries
                    # produced garbage follow-up queries and a re-ask loop.
                    if _is_informative(text):
                        answers[question] = text
                    else:
                        logger.info(
                            "questionnaire non-informative answer discarded: {!r}",
                            text[:40],
                        )
        except (EOFError, KeyboardInterrupt):
            print("\n[QUESTIONNAIRE] Cancelled.")
        except _QuestionTimeout:
            logger.info(
                "questionnaire timed out after {}s, proceeding with {} answer(s)",
                limit, len(answers),
            )
            print(f"\n[QUESTIONNAIRE] Timed out after {limit}s; "
                  f"continuing with {len(answers)} answer(s).")
        finally:
            if alarm_supported and prior_handler is not None:
                signal.alarm(0)
                try:
                    signal.signal(signal.SIGALRM, prior_handler)
                except (ValueError, OSError):
                    pass
        return answers
        return answers

    @staticmethod
    def _interactive() -> bool:
        """True only when there is a real terminal to read answers from."""
        # The desktop app launches the sidecar with no console on Windows.
        # Without this flag, a questionnaire would block forever on stdin even
        # though there is nobody to answer it.
        if os.environ.get("QUILL_NONINTERACTIVE", "").strip().lower() in (
            "1", "true", "yes",
        ):
            return False
        try:
            return bool(sys.stdin and sys.stdin.isatty())
        except (AttributeError, ValueError):
            return False

    @staticmethod
    def _parse_json_like(response: str) -> dict | None:
        candidate = response.strip()
        candidate = re.sub(r"^```[a-zA-Z]*\s*", "", candidate)
        candidate = re.sub(r"\s*```$", "", candidate)
        try:
            return json.loads(candidate)
        except json.JSONDecodeError:
            if json_repair is not None:
                try:
                    return json_repair.loads(candidate)
                except Exception:
                    return None
        return None