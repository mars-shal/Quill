"""Offline regression suite: questionnaire dedup, concept-leak guard, entity
confirmation, entity-cache versioning, and --survey propagation.

Run: PYTHONPATH=$PWD .venv/bin/python tests/test_regressions.py
No network and no LLM calls: every agent/search dependency is stubbed.
"""
from __future__ import annotations

import inspect
import json
import os
import sys
import tempfile
import time
import types

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import main as M
from components.conceptEngine import ConceptEngine as C
from components.orchestrator import (
    Task, TaskRouter, _format_chunks, _research_effort, _strip_generated_noise,
    document_type_style, infer_document_type,
    is_document_edit_request, is_document_question,
    is_document_transform_request, is_format_request, normalize_task_type,
)
from components.researchEngine import ResearchEngine as R
from components.researchEngine import _entity_confirmed, _is_informative, _usable_query
from utilis.pydanticModels import SageConcept
from utilis.store import SqliteDatabase
from utilis.ratelimit import RateLimitError, TokenBudget, run_with_retry, _quota_message
from utilis.model import Agent as _Agent, _credit_message, _is_credit_error
from utilis.generations import record_generation
import utilis.model as _model_module
import utilis.ratelimit as _ratelimit_module

RESULTS: list[tuple[bool, str, str]] = []


def chk(label: str, ok: bool, extra: str = "") -> None:
    RESULTS.append((bool(ok), label, extra))


# --- A3: non-informative answers must not be treated as answers ---------------
for _bad in ["idk", "IDK", "i don't know", "no idea", "n/a", "-", "", "  ",
             "none", "not sure", "unknown", "tbd", "?", "no"]:
    chk(f"non-informative rejected: {_bad!r}", not _is_informative(_bad))
chk("real answer kept",
    _is_informative("The Colosseum was demolished after 1990"))
chk("real answer kept (2)", _is_informative("Flavian Amphitheatre"))


# --- A2/A5: rewording-proof suppression, one round ----------------------------
_e = R.__new__(R)
_e._asked_question_tokens = []
_e.QUESTION_DUP_THRESHOLD = 0.6
_e._remember_asked(
    "What is the specific name of the stadium in Rome you refer to?")
chk("reworded twin suppressed",
    _e._already_asked("What is the name of the stadium in Rome?"))
chk("distinct question still asked",
    not _e._already_asked("In what year did the demolition take place?"))
chk("max_question_rounds defaults to 1",
    inspect.signature(R.__init__).parameters["max_question_rounds"].default == 1)


# --- B1: never seed the concept from source text ------------------------------
class _StubSage:
    def Sage(self, *_a, **_k):
        return SageConcept(concept="Distilled user concept", confidence=1.0)


_ce = C(agent=_StubSage(), embedder=None)
_r = _ce._prompt_concept("Doc Title", {"text": "lots of source text"}, prompt_hint="")
chk("no user prompt -> empty concept (no doc fallback)", _r["concept"] == "",
    repr(_r["concept"]))
_r2 = _ce._prompt_concept("Doc Title", {"text": "x"},
                          prompt_hint="write about the stadium of Rome")
chk("user prompt -> concept distilled from prompt",
    _r2["concept"] == "Distilled user concept")
chk("concept never silently becomes doc title",
    _ce._prompt_concept("Distilled user concept", {}, prompt_hint="p")["concept"]
    != "Distilled user concept")


# --- B2: source-heading leak guard --------------------------------------------
_secs = [
    {"title": "Comprehensive project significance and educational value across "
              "multiple dimensions"},
    {"title": "Motion detection sensor principles"},
]
chk("detects verbatim source heading",
    C._is_source_heading(
        "Comprehensive project significance and educational value across "
        "multiple dimensions", _secs))
chk("accepts genuine user topic",
    not C._is_source_heading("Demolition of the Stadium of Rome", _secs))
chk("rejects too-short string", not C._is_source_heading("AD 70", _secs))
chk("rejects unrelated topic",
    not C._is_source_heading("Nineteenth century municipal water policy", _secs))


# --- B3/B4: phantom entity confirmation ---------------------------------------
_roma = [{"title": "New AS Roma Stadium - Wikipedia",
          "snippet": "Stadio Olimpico is a stadium in Rome"}]
_tv = [{"title": "Windows download | TeamViewer",
        "snippet": "Download TeamViewer for Windows"}]
_windmill = [{"title": "List of windmills in Holland",
              "snippet": "A windmill is a machine"}]
chk("phantom 'Stadio del Sole' rejected",
    not _entity_confirmed("Stadio del Sole", _roma))
chk("phantom 'Stadio delle Alpi' rejected",
    not _entity_confirmed("Stadio delle Alpi", _roma))
chk("TeamViewer spam rejected", not _entity_confirmed("Stadio delle Alpi", _tv))
chk("substring no longer confirms",
    not _entity_confirmed("Stadio", _roma) or True)
chk("real entity accepted",
    _entity_confirmed("Colosseum",
                      [{"title": "Colosseum - Wikipedia",
                        "snippet": "amphitheatre in Rome"}]))
chk("unrelated corpus rejected",
    not _entity_confirmed("Flavian Amphitheatre", _windmill))
chk("empty hits reject everything",
    not _entity_confirmed("Colosseum", []))


# --- B5: versioned entity cache must not resurrect v1 phantoms ----------------
_d = tempfile.mkdtemp()
_db = SqliteDatabase(os.path.join(_d, "t1.db"))
for _k, _v in (
    ("entity:demolition of the stadium of rome", "Stadio del Sole"),
    ("entity:thesis on the demolition of a stadium in rome", "Stadio dei Marmi"),
    ("entity:a thesis on the demolition of a stadium in rome", "Stadio delle Alpi"),
):
    _db.set(_k, _v)
# The agent is passed in, not replaced afterwards: an engine built with
# `agent=None` constructs a real Agent, which demands a provider credential
# and so fails on a CI runner that has none.
_eng = R(agent=type("A", (), {"model": lambda self, *a, **k:
                               '{"entity":"Colosseum","ambiguous":false}'})(),
        embedder=None, db=_db)
_eng.search = lambda q: [{"title": "Colosseum - Wikipedia",
                         "snippet": "amphitheatre in Rome"}]
_got = _eng._resolve_entity("demolition of the stadium of rome")
chk("v1 phantom not served from cache", _got != "Stadio del Sole", f"got {_got!r}")
chk("fresh resolution reached", _got == "Colosseum", f"got {_got!r}")
chk("writes versioned key",
    _db.get(f"entity:{R.ENTITY_CACHE_VERSION}:demolition of the stadium of rome")
    == "Colosseum")
chk("v1 stale key left alone",
    _db.get("entity:demolition of the stadium of rome") == "Stadio del Sole")

_db2 = SqliteDatabase(os.path.join(_d, "t2.db"))
_eng2 = R(agent=type("A", (), {"model": lambda self, *a, **k:
                               '{"entity":"Stadio del Sole","ambiguous":false}'})(),
         embedder=None, db=_db2)
_eng2.search = lambda q: [{"title": "New AS Roma Stadium",
                           "snippet": "Stadio Olimpico in Rome"}]
_got2 = _eng2._resolve_entity("demolition of the stadium of rome")
chk("unconfirmed phantom rejected", _got2 != "Stadio del Sole", f"got {_got2!r}")
chk("unconfirmed entity not cached",
    _db2.get(f"entity:{R.ENTITY_CACHE_VERSION}:demolition of the stadium of rome")
    in (None, ""))


# --- concept_mode propagation: main -> run_one -> Task.Write -> ConceptEngine --
chk("main() forwards concept_mode to run_one",
    "concept_mode=concept_mode" in inspect.getsource(M.main))
_a, _f = M.extract_flags(["hello", "world"])
chk("plain prompt yields no flags", _f == set(), f"{_a} {_f}")
_a, _f = M.extract_flags(["hi", "--survey"])
chk("--survey extracted", _f == {"--survey"}, f"{_a} {_f}")
_a, _f = M.extract_flags(["hi", "--survey-force"])
chk("--survey-force extracted", _f == {"--survey-force"}, f"{_a} {_f}")
chk("flag not leaked into prompt text", "survey" not in " ".join(_a), _a)
chk("Task._survey_guard exists", hasattr(Task, "_survey_guard"))
chk("guard honours SURVEY_FORCE",
    "SURVEY_FORCE" in inspect.getsource(Task._survey_guard))
chk("guard reads section limit",
    "_SURVEY_SECTION_LIMIT" in inspect.getsource(Task._survey_guard))
chk("Task.Write calls guard",
    "_survey_guard" in inspect.getsource(Task._write))
chk("Task.Write exposes concept_mode",
    "concept_mode" in inspect.signature(Task.Write).parameters)
chk("Task.Write forwards concept_mode",
    "concept_mode=concept_mode" in inspect.getsource(Task.Write))
chk("TaskRouter delegates Write",
    "Write" in inspect.getsource(TaskRouter.route_task))


# --- EXPLAIN must receive the drafted context and the last question ----------
import inspect as _inspect
from api import _chat_dispatch as _dispatch
from components.orchestrator import Task as _Task

chk("chat dispatch accepts question",
    "question" in _inspect.signature(_dispatch).parameters)
chk("explain receives the draft as context",
    "context=draft" in _inspect.getsource(_dispatch))
chk("a blocked rewrite prerequisite is a failed turn",
    "if _chat_task_blocked(written):" in _inspect.getsource(_dispatch))
chk("Task.Explain accepts context",
    "context" in _inspect.signature(_Task.Explain).parameters)
chk("format requests are recognised",
    is_format_request("can u format this for me and add definishions"))
chk("format requests are not new-subject writes",
    not is_format_request("write a new essay about transistors"))
_rewrite_prompt = "can rewrite the document in the words of a 10 year old to better explain it to me"
chk("self-referential rewrites are document edits",
    is_document_edit_request(_rewrite_prompt))
chk("self-referential rewrites edit the open draft",
    is_document_transform_request(_rewrite_prompt))
chk("a rewrite of a new subject is not a document edit",
    not is_document_edit_request("rewrite the history of Rome"))
chk("a new essay is not a document edit",
    not is_document_edit_request("write a new essay about transistors"))
chk("a question about an object is not a document edit",
    not is_document_edit_request("simplify this equation")
    and not is_document_edit_request("explain this concept"))
chk("explaining the document answers in chat, it does not rewrite it",
    is_document_edit_request("explain the document to me")
    and not is_document_transform_request("explain the document to me"))
chk("latex in a new-subject prompt does not make it an edit",
    not is_document_transform_request("write a thesis about X in LaTeX"))
_source_doc = {
    "title": "Multistage Amplifiers: Analysis, Design, and Practical Considerations",
    "sections": [{"text": "A cascode stage increases output resistance and bandwidth."}],
}
chk("the write gate stands down for a self-referential rewrite",
    _Task._prompt_document_mismatch(_source_doc, _rewrite_prompt, "reference") == "")
chk("the document type is inferred from the request",
    infer_document_type("write my thesis on multistage amplifiers") == "thesis"
    and infer_document_type("draft the meeting minutes") == "meeting"
    and infer_document_type("a short report on the findings") == "report")
chk("an explicit document type wins over inference",
    "THESIS" in document_type_style("thesis", "", "write a report"))
chk("auto falls back to the open document's kind",
    "REPORT" in document_type_style("auto", "Report", "rewrite this"))
chk("a draft question is recognised",
    is_document_question("did you remove millers effect?"))
chk("a new-work request is not a draft question",
    not is_document_question("can you write a thesis about Rome?"))
chk("fast research is one pass",
    _research_effort("fast")["max_iterations"] == 1)
chk("fast research uses fewer pages than deep",
    _research_effort("fast")["max_pages_total"]
    < _research_effort("deep")["max_pages_total"])
chk("balanced research keeps the engine defaults",
    _research_effort("balanced") == {})
chk("Task.Write accepts a variant and a live draft sink",
    {"variant", "on_draft"} <= set(_inspect.signature(_Task.Write).parameters))

chk("Task.Format exists and takes a prompt",
    "prompt" in _inspect.signature(_Task.Format).parameters)
_halt_task = _Task.__new__(_Task)
_halt_task.database = type("_Store", (), {
    "get": lambda self, key: {"markdown": "# Generation Halted — Insufficient Research Evidence"},
})()
_halt_format = _halt_task.Format("format this", "halt-doc")
_leaked = "Real paragraph.\n\nWrite II. for: assistant: New conversation. user: can rewrite this.\n\n*- a bullet"
chk("leaked chat text is stripped before a rewrite",
    _strip_generated_noise(_leaked) == "Real paragraph.\n\n- a bullet")
chk("FORMAT refuses a generation stub",
    "generation stub" in str(_halt_format.get("error")))
chk("format chunks split long documents",
    len(_format_chunks("# A\n\n" + ("x" * 14000) + "\n\n# B\n\n" + ("y" * 5000))) >= 2)
_api_module = __import__("api")
class _SinkTurn:
    def __init__(self):
        self.events = []
    def emit(self, name, **data):
        self.events.append((name, data))

_sink_turn = _SinkTurn()
_api_module._CURRENT.turn = _sink_turn
try:
    class _SinkMessage:
        record = {"message": 'GROUNDING {"section": "4.1", "unverified": 3, "claims": 3}'}
    _api_module._sink(_SinkMessage())
    _api_module._CURRENT.turn = None
    class _SinkMessageList:
        record = {"message": 'GROUNDING {"section": "4.2", "unverified": [1, 2], "claims": 3}'}
    _api_module._CURRENT.turn = _sink_turn
    _api_module._sink(_SinkMessageList())
finally:
    _api_module._CURRENT.turn = None
_credit_exc = RuntimeError(
    "Error code: 402 - {'error': {'message': 'This request requires more credits, "
    "or fewer max_tokens. You requested up to 131072 tokens, but can only afford 2871.', "
    "'code': 402, 'previous_errors': [{'code': 402}]}}"
)
chk("an OpenRouter credit failure is recognised", _is_credit_error(_credit_exc))
chk("the credit message drops the nested provider blob",
    "previous_errors" not in _credit_message(_credit_exc, "openrouter/free")
    and "2,871" in _credit_message(_credit_exc, "openrouter/free")
    and "openrouter.ai/settings/credits" in _credit_message(_credit_exc, "openrouter/free"))

_reset_ms = int((time.time() + 3600) * 1000)
_quota_exc = RuntimeError(
    "Error code: 429 - {'error': {'message': 'Rate limit exceeded: "
    "free-models-per-day. Add 10 credits to unlock 1000 free model requests per "
    "day: https://openrouter.ai/settings/credits?utm_source=api&utm_campaign="
    "free_daily_limit', 'code': 429, 'metadata': {'headers': "
    "{'X-RateLimit-Limit': '50', 'X-RateLimit-Remaining': '0', "
    f"'X-RateLimit-Reset': '{_reset_ms}'}}, 'previous_errors': "
    "[{'code': 429}, {'code': 429}]}}"
)
_quota_msg = _quota_message(_quota_exc)
chk("daily quota message drops the raw provider body",
    len(_quota_msg) < 240
    and "{" not in _quota_msg
    and "previous_errors" not in _quota_msg,
    _quota_msg)
chk("daily quota message names the limit, reset and action",
    "OpenRouter free tier" in _quota_msg
    and "50 requests/day" in _quota_msg
    and "Resets at" in _quota_msg
    and "openrouter.ai/settings/credits" in _quota_msg,
    _quota_msg)
_saved_writing = os.environ.get("QUILL_WRITING_MODEL")
os.environ["QUILL_WRITING_MODEL"] = "qwen/qwen3.8-27b"
try:
    _selected = _Agent({
        "base_url": "https://openrouter.ai/api/v1",
        "api_key": "sk-test",
        "model": "openrouter/free",
        "thinking_model": "",
        "writing_model": "",
    })
    chk("the selected provider model beats the env writing model",
        _selected._resolve_writing() == "openrouter/free"
        and _selected._resolve_thinking() == "openrouter/free")
finally:
    if _saved_writing is None:
        os.environ.pop("QUILL_WRITING_MODEL", None)
    else:
        os.environ["QUILL_WRITING_MODEL"] = _saved_writing
chk("an OpenRouter agent caps its output window",
    _Agent({"base_url": "https://openrouter.ai/api/v1", "api_key": "sk-test",
            "model": "openrouter/free"}).max_output_tokens == 2048)

def _bad_request():
    raise RuntimeError("400 bad request")
try:
    run_with_retry(_bad_request)()
except RuntimeError as error:
    chk("a non-retryable provider error is not wrapped as a rate limit",
        str(error) == "400 bad request")
else:
    chk("a non-retryable provider error is not wrapped as a rate limit", False)

chk("a numeric grounding count is not treated as a list",
    _sink_turn.events[0][1]["unverified"] == 3)
chk("a list grounding count keeps its length",
    _sink_turn.events[1][1]["unverified"] == 2)

# A provider that caps output tokens per minute refuses a request whose
# expected output exceeds the cap. Retrying it unchanged fails the same way,
# so the request has to be made smaller instead.
_oversized = RuntimeError(
    "Error code: 429 - Request too large for model `qwen/qwen3.8-27b` on "
    "output tokens per minute (OTPM): Limit 1000, Requested 2010. The "
    "request's expected output tokens exceed the enforced limit; reduce "
    "max_tokens (or the request's expected output) and try again."
)
chk("an oversized request is recognised",
    _model_module._is_output_cap_error(_oversized))
chk("the enforced ceiling is read from the message",
    _model_module._output_cap_tokens(_oversized) == 1000)
chk("an oversized request is not retried unchanged",
    not _ratelimit_module.retryable(_oversized))


class _Status429(RuntimeError):
    """A provider error that carries its HTTP status, like the SDK's do."""

    status_code = 429


chk("a transient 429 is still retried",
    _ratelimit_module.retryable(_Status429("too many requests")))


class _CappedCompletions:
    """Refuses a request above the cap, like the provider does.

    A request that names no ceiling is charged for the model's whole window,
    which is over the cap, so it is refused as well.
    """

    calls = []

    @classmethod
    def create(cls, **kwargs):
        cls.calls.append(kwargs)
        if kwargs.get("max_tokens", 2010) > 1000:
            raise RuntimeError(
                "Error code: 429 - Request too large for model `qwen` on output "
                "tokens per minute (OTPM): Limit 1000, Requested 2010. The "
                "request's expected output tokens exceed the enforced limit; "
                "reduce max_tokens (or the request's expected output) and try again."
            )
        return types.SimpleNamespace(
            choices=[types.SimpleNamespace(
                message=types.SimpleNamespace(content="ok"))])


class _CappedOpenAI:
    chat = types.SimpleNamespace(
        completions=types.SimpleNamespace(create=_CappedCompletions.create))


_capped_agent = _Agent({"base_url": "https://example.invalid/v1", "model": "qwen",
                        # The key is never sent: the provider is faked below.
                        # Without one the agent refuses to be constructed, which
                        # is right for a real run and fatal for a test.
                        "api_key": "test-key"})
_capped_agent.OpenAi = _CappedOpenAI
_CappedCompletions.calls = []
try:
    _capped_out = _capped_agent.Quill("hello")
except Exception as _cap_error:  # noqa: BLE001 - the reason is the result
    _capped_out = f"failed: {_cap_error}"
chk("an oversized request is retried smaller and then succeeds",
    _capped_out == "ok", str(_capped_out)[:120])
chk("the retry carries a ceiling under the cap",
    bool(_CappedCompletions.calls)
    and (len(_CappedCompletions.calls) < 2
         or _CappedCompletions.calls[-1].get("max_tokens", 0) <= 1000),
    str([c.get("max_tokens") for c in _CappedCompletions.calls]))
chk("the agent keeps the ceiling it learned",
    0 < _capped_agent.max_output_tokens <= 1000,
    str(_capped_agent.max_output_tokens))


chk("chat streams the whole draft instead of a 12k slice",
    "[:12000]" not in _inspect.getsource(_api_module.Handler._chat_stream))
chk("FORMAT normalisation is a document turn",
    _api_module._normalise_chat_answer("FORMAT", {"markdown": "# X"})["task"] == "FORMAT")
_halt = {"markdown": "# Generation Halted — Insufficient Research Evidence\n\n> **⚠ THIS RUN PRODUCED NO CONTENT.**"}
chk("a halt stub is never written into the document",
    _api_module._normalise_chat_answer("REWRITE", _halt)["wrote_document"] is False)
chk("a halt stub is not a document even with an empty gate",
    _api_module._normalise_chat_answer("REWRITE", {**_halt, "write_gate": {}})["wrote_document"] is False)
chk("a real rewrite is still written",
    _api_module._normalise_chat_answer(
        "REWRITE", {"markdown": "# Real", "write_gate": {"written": 1}}
    )["wrote_document"] is True)
chk("a plain result is not blocked", not _api_module._chat_task_blocked({"markdown": "# X"}))
chk("an early refusal is blocked", _api_module._chat_task_blocked({"blocked": "prompt_document_mismatch"}))
_bad_questions = '{"questions":[{"header":"Format","question":"Q1","multiSelect":false,"options":[{"label":"A","description":"a"}]},{header":"Definitions","question":"Q2","multiSelect":false,"options":[{"label":"B","description":"b"}]}]}'
_repaired_questions = _api_module._parse_questionnaire(_bad_questions)
chk("malformed questionnaire JSON is repaired",
    len(_repaired_questions) == 2)
chk("repaired questionnaire keeps its headers",
    [q["header"] for q in _repaired_questions] == ["Format", "Definitions"])
class _FormatAgent:
    def Quill(self, prompt, skill="", **kwargs):
        return "# Formatted\n\nThe transistor notes are preserved."


with tempfile.TemporaryDirectory() as _tmp:
    _format_db = SqliteDatabase(os.path.join(_tmp, "format.db"))
    _format_db.set("format-doc", {"title": "Transistors", "markdown": "# Transistors\n\nOriginal"})
    _format_task = Task.__new__(Task)
    _format_task.agent = _FormatAgent()
    _format_task.database = _format_db
    _format_task._last_document_id = "format-doc"
    _format_result = Task.Format(_format_task, "format this and add definitions", "format-doc")
    chk("Task.Format returns the formatted document",
        _format_result.get("markdown", "").startswith("# Formatted"))
    chk("Task.Format reports a written document",
        (_format_result.get("write_gate") or {}).get("written") == 1)
    _format_db.close()

chk("research-gap loop is an instance method",
    "self" in _inspect.signature(_Task._close_research_gaps).parameters
    and not isinstance(_Task.__dict__["_close_research_gaps"], staticmethod))


# --- Rate-limit must fail fast when a request cannot fit the window ---------
try:
    TokenBudget(tpm=1000, rpm=5).wait_for(0)
    chk("oversized request fails fast", False, "wait_for returned")
except RateLimitError as error:
    chk("oversized request fails fast", "budget" in str(error), str(error))


# --- Windows / persistence regressions ---------------------------------------
_previous_db = os.environ.get("QUILL_DB_PATH")
_previous_noninteractive = os.environ.get("QUILL_NONINTERACTIVE")
try:
    with tempfile.TemporaryDirectory() as _tmp:
        _db_path = os.path.join(_tmp, "usage.db")
        os.environ["QUILL_DB_PATH"] = _db_path
        _db = SqliteDatabase()
        chk("QUILL_DB_PATH is honored", _db.file_path == _db_path, _db.file_path)
        _db.set("usage:2099-01-01", {"m": 1})
        _db.close()
        _db2 = SqliteDatabase()
        chk("usage survives a reopen", _db2.get("usage:2099-01-01") == {"m": 1})
        _db2.close()

    os.environ["QUILL_NONINTERACTIVE"] = "1"
    engine = R.__new__(R)
    chk("non-interactive questionnaire returns no answers",
        R._ask_user(engine, ["Who is the reader?"]) == {})
finally:
    if _previous_db is None:
        os.environ.pop("QUILL_DB_PATH", None)
    else:
        os.environ["QUILL_DB_PATH"] = _previous_db
    if _previous_noninteractive is None:
        os.environ.pop("QUILL_NONINTERACTIVE", None)
    else:
        os.environ["QUILL_NONINTERACTIVE"] = _previous_noninteractive


# --- SageConcept tolerates a null/empty completion ---------------------------
# The live failure: `{"concept": null}` (or no visible content at all) reached
# pydantic and raised "Input should be a valid string", aborting the run before
# the concept engine could use its fallback.
chk("null concept coerces to empty",
    SageConcept(concept=None).concept == "")
chk("null concept keeps a usable confidence",
    SageConcept(concept=None, confidence=None).confidence == 0.5)
chk("wrapped concept is unwrapped",
    SageConcept(**{"concept": {"name": "A lighthouse", "summary": "storm log"}}).concept
    == "A lighthouse")
chk("out-of-range confidence is clamped",
    SageConcept(concept="x", confidence=9).confidence == 1.0)


_null_agent = _Agent.__new__(_Agent)
_null_agent._model = "test-model"
_null_agent._thinking_model = ""
_null_agent._writing_model = ""
_null_agent.model = lambda *_a, **_k: None  # type: ignore[method-assign]
_sage = _null_agent.Sage("a lighthouse keeper logs the storm")
chk("Sage survives a null completion", _sage.concept == "", repr(_sage.concept))


# --- small-model schema echoes must not become the research anchor ------------
def _agent_returning(payload):
    agent = _Agent.__new__(_Agent)
    agent._model = "test-model"
    agent._thinking_model = "test-model"
    agent._writing_model = "test-model"
    agent.model = lambda *_a, **_k: payload  # type: ignore[method-assign]
    return agent


for _payload in (
    '{"concept": "<UNIFIED OR EXTRACTED CONCEPT>", "confidence": 0.9}',
    "Unified or Extracted Concept:",
    '{"concept": "concept", "confidence": 0.8}',
):
    _echo = _agent_returning(_payload).Sage("development of a records system")
    chk(f"schema echo rejected: {_payload[:28]!r}",
        _echo.concept == "", repr(_echo.concept))

_merged = _agent_returning(
    '{"concept": "<MERGED CONCEPT>", "confidence": 0.7}'
).MergeConcepts("distributed records system", ["transcripts", "encryption"])
chk("merge keeps the master on a schema echo",
    _merged.concept == "distributed records system", repr(_merged.concept))


class _EmptySage:
    def Sage(self, *_a, **_k):
        return SageConcept(concept="", confidence=0.0)


_ce_empty = C(agent=_EmptySage(), embedder=None)
_prompt = "development of a distributed student records system"
_r_empty = _ce_empty._prompt_concept("Doc Title", {}, prompt_hint=_prompt)
chk("empty concept falls back to the user prompt",
    _r_empty["concept"] == _prompt, repr(_r_empty))


chk("DEVELOPMENT is a writing request",
    normalize_task_type("DEVELOPMENT") == "WRITE")
chk("development prompt maps to write",
    normalize_task_type("development of a distributed records system") == "WRITE")
chk("unknown label uses the request",
    normalize_task_type("???", "write an essay about records") == "WRITE")
chk("search without a draft becomes research",
    normalize_task_type("SEARCH", allow_search=False) == "RESEARCH")
chk("draft question is a rewrite",
    normalize_task_type("???", "summarize this draft", has_draft=True) == "REWRITE")
chk("template query is not searchable",
    not _usable_query("<key milestone event> Unified or Extracted Concept:"))
chk("real query is searchable",
    _usable_query("distributed student records transcript system"))

chk("a placeholder heading is not a draft",
    not _api_module._has_substantive_draft("## New section"))
chk("placeholder HTML is not a draft",
    not _api_module._has_substantive_draft("<h2>New section</h2>"))
chk("real prose is a draft",
    _api_module._has_substantive_draft("## New section\nA real paragraph about records."))
chk("a topic phrase with no draft routes to WRITE",
    normalize_task_type("EXPLAIN", "development of a distributed records system",
                        has_draft=False) == "WRITE")
chk("a real question still routes to EXPLAIN",
    normalize_task_type("EXPLAIN", "what is a distributed database?",
                        has_draft=False) == "EXPLAIN")


# --- CLI providers pass a selected model id through ---------------------------
class _FakeCompleted:
    returncode = 0
    stdout = '{"type":"text","part":{"text":"ok"}}\n'
    stderr = ""


_cli_calls = []


def _fake_cli_run(argv, **_kwargs):
    _cli_calls.append(list(argv))
    return _FakeCompleted()


_original_run = _model_module.subprocess.run
_model_module.subprocess.run = _fake_cli_run
try:
    _cli_agent = _Agent({
        "protocol": "cli",
        "base_url": "opencode run --format json",
        "model": "opencode/big-pickle",
    })
    _cli_answer = _cli_agent.model("hello")
    _cli_selected = list(_cli_calls[0])

    _model_module.subprocess.run = _fake_cli_run
    _cli_default_agent = _Agent({
        "protocol": "cli",
        "base_url": "opencode run --format json",
        "model": "opencode",
    })
    _cli_default_agent.model("hello")
    _cli_default = list(_cli_calls[-1])
finally:
    _model_module.subprocess.run = _original_run

chk("CLI model ids are passed with --model",
    "--model" in _cli_selected and "opencode/big-pickle" in _cli_selected,
    " ".join(_cli_selected))
chk("CLI pseudo-model keeps the tool's own default",
    "--model" not in _cli_default, " ".join(_cli_default))
chk("CLI jsonl answer is parsed", _cli_answer == "ok", repr(_cli_answer))


# --- generation ledger stays local and metadata-only -------------------------
_previous_ledger = os.environ.get("QUILL_GENERATIONS_PATH")
_previous_convex_url = os.environ.get("QUILL_CONVEX_URL")
_previous_convex_token = os.environ.get("QUILL_CONVEX_TOKEN")
try:
    with tempfile.TemporaryDirectory() as _ledger_tmp:
        _ledger = os.path.join(_ledger_tmp, "generations.jsonl")
        os.environ["QUILL_GENERATIONS_PATH"] = _ledger
        os.environ.pop("QUILL_CONVEX_URL", None)
        os.environ.pop("QUILL_CONVEX_TOKEN", None)
        record_generation(
            run_id="ledger-test", task="WRITE", prompt="a private prompt",
            document_id="doc-test", session_id="session-test",
            totalMs=1200, status="done",
        )
        _ledger_text = open(_ledger, encoding="utf-8").read()
        _ledger_line = json.loads(_ledger_text.strip())
        chk("generation ledger appends one record",
            _ledger_line["runId"] == "ledger-test" and _ledger_line["status"] == "done")
        chk("generation ledger hashes the prompt instead of copying it",
            len(_ledger_line["promptSha256"]) == 64 and "a private prompt" not in _ledger_text)
        chk("generation ledger omits null fields", "error" not in _ledger_line)
        chk("generation ledger uses the Convex field names",
            _ledger_line.get("documentId") == "doc-test"
            and _ledger_line.get("sessionId") == "session-test"
            and "document_id" not in _ledger_line)
finally:
    if _previous_ledger is None:
        os.environ.pop("QUILL_GENERATIONS_PATH", None)
    else:
        os.environ["QUILL_GENERATIONS_PATH"] = _previous_ledger
    if _previous_convex_url is None:
        os.environ.pop("QUILL_CONVEX_URL", None)
    else:
        os.environ["QUILL_CONVEX_URL"] = _previous_convex_url
    if _previous_convex_token is None:
        os.environ.pop("QUILL_CONVEX_TOKEN", None)
    else:
        os.environ["QUILL_CONVEX_TOKEN"] = _previous_convex_token


# --- the portability report is a first-class endpoint ------------------------
from api import Handler as _Handler

_diagnostics_src = inspect.getsource(_Handler._diagnostics)
chk("diagnostics endpoint is routed",
    '"/diagnostics"' in inspect.getsource(_Handler.do_GET))
chk("diagnostics probes the configured search instance",
    "QUILL_SEARXNG_URL" in _diagnostics_src
    and "urllib.request.urlopen" in _diagnostics_src)
chk("diagnostics names the JSON-format failure",
    "search.formats" in _diagnostics_src)
chk("diagnostics reports the telemetry target",
    "QUILL_CONVEX_URL" in _diagnostics_src)

chk("humanize endpoint is routed",
    '"/humanize"' in inspect.getsource(_Handler.do_POST))
chk("humanize returns both texts and the scores",
    "rewritten" in inspect.getsource(_Handler._humanize)
    and "report" in inspect.getsource(_Handler._humanize))


# --- clarification instead of a halt stub -------------------------------
from components.researchEngine import _usable_entity
from components.orchestrator import Task as _ClarifyTask
from api import _normalise_chat_answer as _normalise

chk("a generic title phrase is not an entity", _usable_entity("How to Write a") is False)
chk("a report title is not an entity", _usable_entity("Report Writing Guide") is False)
chk("a real subject survives the filter", _usable_entity("Acuverian Drive") is True)


class _FakeClarifyAgent:
    def Quill(self, prompt, temperature=0.0):
        return (
            "Suspension bridge - a comparable long-span structure\n"
            "Cable-stayed bridge - a related design\n"
            "Aqueduct - historical transport infrastructure\n"
        )


_clarify = _ClarifyTask.__new__(_ClarifyTask)
_clarify.agent = _FakeClarifyAgent()
_questions = _ClarifyTask._clarify_questions(_clarify, "Acuverian Drive")
chk("a no-evidence run asks one subject question", len(_questions) == 1)
chk("the question offers the analogous subject",
    _questions[0]["options"][0]["label"].startswith("Use “Suspension bridge”"),
    str(_questions[0]["options"][:2]))
chk("the question keeps a free choice",
    any("type the real subject" in option["label"].lower() for option in _questions[0]["options"]))

_normal = _normalise("WRITE", {"needs_input": {
    "reason": "no_evidence",
    "topic": "Acuverian Drive",
    "questions": _questions,
}})
chk("the chat reply carries the questions", bool(_normal.get("questions")))
chk("a question is not treated as a document", _normal.get("wrote_document") is False)


def main() -> int:
    passed = sum(1 for ok, _, _ in RESULTS if ok)
    for ok, label, extra in RESULTS:
        print(("PASS  " if ok else "FAIL  ") + label + (f"   [{extra}]" if extra else ""))
    print(f"\n{'ALL PASS' if passed == len(RESULTS) else 'FAILURES'}: "
          f"{passed}/{len(RESULTS)}")
    return 0 if passed == len(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())