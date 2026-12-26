import json
import os
import re
import shlex
import subprocess
import time

from dotenv import load_dotenv

# Load the variables from the .env file into the system environment
# Must run before importing utilis.ratelimit, which builds its budget at import.
load_dotenv()

import httpx
import openai

from utilis.pydanticModels import (
    AtlasPlan,
    NousResponse,
    OracleDecision,
    SageConcept,
    ScoutReport,
    WardenReport,
)
from utilis.ratelimit import LIMITER, _reasoning_kwargs, estimate_tokens, run_with_retry
from utilis.generationControl import checkpoint, current_control
from loguru import logger

# Providers reject a 400 when a model emits a tool call while tool_choice is
# "none". gpt-oss-20b does this for prompts that mention searching.
_TOOL_USE_ERRORS = (
    "tool choice is none",
    "tool_use_failed",
    "but model called a tool",
    "no tools available",
)


def _telemetry_model_attempt(
    provider: str,
    persona: str,
    model_name: str,
    prompt: str,
    instructions: str,
    result,
    started: float,
    error: BaseException | None = None,
    tool_calls: list[str] | None = None,
) -> None:
    """Record metadata for one provider call (never prompt/response text by default)."""
    try:
        from utilis import generations as telemetry

        if not telemetry.tracking_enabled():
            return
        input_text = f"{instructions}\n\n{prompt}"
        output_text = "" if result is None else str(result)
        meta: dict = {"persona": persona}
        calls = [str(name)[:80] for name in (tool_calls or []) if str(name)]
        if calls:
            meta["toolCalls"] = calls[:20]
            meta["toolCallCount"] = len(calls)
        if telemetry.prompt_preview_enabled():
            meta["inputPreview"] = telemetry.sanitize_text(prompt, 280)
        if telemetry.content_preview_enabled() and output_text:
            meta["outputPreview"] = telemetry.sanitize_text(output_text, 1000)
        fields = {
            "name": "Agent.model",
            "task": persona,
            "provider": provider,
            "model": model_name,
            "status": "error" if error is not None else "ok",
            "durationMs": round((time.monotonic() - started) * 1000, 1),
            "inputChars": len(input_text),
            "inputSha256": telemetry.hash_text(input_text),
            "meta": meta,
        }
        if output_text:
            fields["outputChars"] = len(output_text)
            fields["outputSha256"] = telemetry.hash_text(output_text)
        if error is not None:
            fields["error"] = f"{type(error).__name__}: {error}"
            fields["errorType"] = type(error).__name__
        telemetry.record_event("llm", **fields)
    except Exception:  # noqa: BLE001 - telemetry must never break a model call
        pass


def _is_tool_use_error(exc: BaseException) -> bool:
    text = str(exc).lower()
    return any(marker in text for marker in _TOOL_USE_ERRORS)


_CREDIT_MARKERS = (
    "requires more credits",
    "insufficient credits",
    "openrouter_credits",
    "can only afford",
)

# A provider that caps output tokens per minute refuses a request whose
# *expected* output exceeds the cap. Retrying it unchanged fails the same
# way, so the request has to be made smaller instead.
_OUTPUT_CAP_MARKERS = (
    "request too large",
    "exceed the enforced limit",
    "reduce max_tokens",
)


def _is_credit_error(exc: BaseException) -> bool:
    text = str(exc).lower()
    return any(marker in text for marker in _CREDIT_MARKERS)


def _is_output_cap_error(exc: BaseException) -> bool:
    """True when the provider refused the request for being too large.

    Groq answers this with the limit it enforced, which is the ceiling the
    next attempt has to fit under.
    """
    text = str(exc).lower()
    return any(marker in text for marker in _OUTPUT_CAP_MARKERS)


def _output_cap_tokens(exc: BaseException) -> int:
    """The output ceiling the provider enforced, from its own message."""
    match = re.search(
        r"limit[:\s]+(\d+)", str(exc), re.IGNORECASE
    )
    if not match:
        return 0
    try:
        return int(match.group(1))
    except ValueError:
        return 0


def _affordable_tokens(exc: BaseException) -> int:
    match = re.search(r"can only afford\s+(\d+)", str(exc), re.IGNORECASE)
    return int(match.group(1)) if match else 0


def _credit_message(exc: BaseException, model_name: str) -> str:
    affordable = _affordable_tokens(exc)
    balance = (
        f" Your balance covers about {affordable:,} output tokens."
        if affordable else ""
    )
    return (
        f"OpenRouter needs more credit for {model_name}.{balance} "
        "Add credits at https://openrouter.ai/settings/credits, choose a "
        "cheaper model, or lower QUILL_OPENROUTER_MAX_TOKENS."
    )


def _is_missing_model_error(exc: BaseException) -> bool:
    """True when the provider says the configured model id does not exist.

    Groq/Gateway can return 404 `model ... not found` for a model that has been
    retired on one account or endpoint. That is a configuration problem, not a
    reason to retry the same id forever.
    """
    text = str(exc).lower()
    if "model" not in text:
        return False
    return any(marker in text for marker in (
        "not found", "model_not_found", "does not exist", "decommissioned",
    ))

from utilis.timing import log_block, timed

# --- Caveman Compression (https://github.com/wilpel/caveman-compression) ---
# Lossless semantic compression for LLM contexts: strip predictable grammar,
# keep the unpredictable facts. The LLM-based path is reproduced here and
# routed through ``Agent.model`` so it reuses the configured provider (Groq).

_COMPRESSION_PROMPT = """You are a caveman compression expert. Aggressively remove all stop words and grammatical scaffolding while preserving meaning.

CORE STRATEGY:
1. Remove articles, auxiliary verbs, and redundant words. Keep only content words that carry semantic meaning.
2. Use simple, common words. If there's a simpler word, use it. Think like a caveman.

ALWAYS REMOVE:
- Articles: a, an, the
- Auxiliary verbs: is, are, was, were, am, be, been, being, have, has, had, do, does, did
- Common prepositions when meaning stays clear: of, for, to, in, on, at
- Pronouns when context is clear: it, this, that, these, those
- Pure intensifiers: very, quite, rather, somewhat, really, extremely

ALWAYS KEEP:
- All nouns (people, places, things, concepts)
- All main verbs (actions, not auxiliaries)
- All adjectives that add meaning
- All numbers and quantifiers (at least, approximately, more than, 15, many)
- Uncertainty qualifiers (what sounded like, appears to be, seems, might)
- Critical prepositions that change meaning (from, with, without, stuck to)
- Time/frequency words (every Tuesday, weekly, daily, always, never)
- Names, titles (Dr., Mr., Senator)
- Technical terms and domain-specific language

BE SMART ABOUT:
- Keep prepositions when they define relationships: "made from wood" (keep from), "system for processing" (remove for)
- Keep "in/on/at" when they specify location/position, remove when just grammatical
- Remove "is/are/was/were" unless part of passive voice that matters
- Keep negations (not, no, never, without)

EXAMPLES:

"Caveman Compression is a semantic compression method for LLM contexts"
→ "Caveman Compression semantic compression method LLM contexts."
(Remove: is, a, for)

"It removes predictable grammar while preserving the unpredictable content"
→ "Removes predictable grammar preserving unpredictable content."
(Remove: It, the, while → keep main meaning)

"The system was designed to process data efficiently"
→ "System designed process data efficiently."
(Remove: The, was, to)

"There were at least 20 people"
→ "At least 20 people."
(Keep: at least - quantifier matters)

"Made from wood and metal"
→ "Made from wood and metal."
(Keep: from - shows material relationship)

Output ONLY the caveman compressed text, nothing else.

TEXT TO COMPRESS:
{text}"""

_DECOMPRESSION_PROMPT = """You are a language expansion expert. Convert the following caveman-compressed text back into proper, fluent English while preserving ALL semantic information.

The caveman text uses:
- Very short sentences (2-5 words)
- No connectives
- Active voice
- Concrete language
- Minimal articles

Your task:
1. Expand sentences to natural English length
2. Add appropriate connectives (because, therefore, however, etc.)
3. Add articles (a, an, the) where natural
4. Ensure smooth flow between sentences
5. Maintain all facts, constraints, and logical steps
6. Use proper grammar and style

Output ONLY the expanded English text, nothing else.

CAVEMAN TEXT TO EXPAND:
{text}"""

_COMPRESSION_SYSTEM = (
    "You are an expert at caveman compression. Always compress the provided "
    "text, never ask for clarification."
)
_DECOMPRESSION_SYSTEM = "You are an expert at expanding compressed text."


def count_tokens(text: str) -> int:
    """Estimate tokens using character count / 4."""
    return len(text.strip()) // 4


def is_text_content(text: str) -> bool:
    """Detect if content is natural language text vs code/structured data."""
    code_indicators = [
        "def ", "class ", "function ", "import ", "const ", "let ", "var ",
        "public ", "private ", "protected ", "#include", "package ",
        "=>", "->", "::", "!=", "==", "<=", ">=", "&&", "||",
    ]
    code_score = sum(1 for indicator in code_indicators if indicator in text)
    brace_count = text.count("{") + text.count("}") + text.count("[") + text.count("]")
    words = text.split()
    if len(words) < 5:
        return True
    if code_score >= 2 or brace_count > len(words) * 0.2:
        return False
    return True


def split_sentences(text: str) -> list[str]:
    """Split text into sentences (regex fallback; spaCy-free)."""
    return [
        s.strip()
        for s in re.split(r"(?<=[.!?])\s+(?=[A-Z0-9\"'`])", text)
        if s.strip()
    ]


def _is_local_endpoint(base_url: str) -> bool:
    """Whether a base URL names a server on this machine.

    The same rule as `secrets::is_loopback_endpoint` in the Rust core and
    `api._is_local_endpoint`, because all three decide whether a missing key is a
    mistake or the correct state for the endpoint.
    """
    from urllib.parse import urlsplit

    try:
        host = urlsplit(base_url.strip()).hostname or ""
    except ValueError:
        return False
    return host in {"localhost", "::1", "0.0.0.0"} or host.startswith("127.")


def _usage_counts(response) -> dict | None:
    """Prompt/completion/total tokens the provider reported, or None.

    Providers disagree about which fields they expose: some send only a total,
    some send input/output aliases, and a local server may send nothing at all.
    The normalised shape is what the usage dashboard consumes.
    """
    usage = getattr(response, "usage", None)
    if usage is None:
        return None

    def pick(*names: str) -> int | None:
        for name in names:
            value = getattr(usage, name, None)
            if value is not None:
                try:
                    return int(value)
                except (TypeError, ValueError):
                    continue
        return None

    prompt = pick("prompt_tokens", "input_tokens")
    completion = pick("completion_tokens", "output_tokens")
    total = pick("total_tokens")
    if total is None:
        if prompt is None and completion is None:
            return None
        total = int(prompt or 0) + int(completion or 0)
    return {
        "prompt": int(prompt or 0),
        "completion": int(completion or 0),
        "total": int(total or 0),
        "estimated": False,
    }


# A small model can answer a schema question with the schema's own placeholder.
# The Sage prompt asks for {"concept": "<UNIFIED OR EXTRACTED CONCEPT>"}, and
# qwen2:0.5b returned that label verbatim. Accepted as a concept it became the
# anchor for every research query, so eight fetched pages were all off-topic and
# the writer correctly halted with relevant_pages=0. A label is not an answer.
_CONCEPT_PLACEHOLDERS = {
    "unifiedorextractedconcept",
    "extractedconcept",
    "unifiedconcept",
    "mergedconcept",
    "concept",
    "theconcept",
    "coreconcept",
    "primaryconcept",
    "conceptname",
    "na",
    "none",
    "null",
    "unknown",
    "tbd",
    "todo",
}


def _is_concept_placeholder(value: object) -> bool:
    """Whether a concept reply is empty or a verbatim schema placeholder."""
    text = str(value or "").strip()
    if not text:
        return True
    # The prompt's shape uses angle brackets; a model can return just the token.
    if text.startswith("<") and text.endswith(">"):
        return True
    normalized = re.sub(r"[^a-z0-9]+", "", text.lower())
    return normalized in _CONCEPT_PLACEHOLDERS


def _sage_concept(response: object, fallback: str = "", confidence: float = 0.0) -> SageConcept:
    """Parse a Sage reply and reject a schema echo.

    ``fallback`` is what the caller knows independently: the user's request in
    the concept engine, or the master concept in a merge. An echo must never
    become the thing the rest of the pipeline searches for.
    """
    try:
        concept = SageConcept(**json.loads(response))  # type: ignore[arg-type]
    except (json.JSONDecodeError, TypeError, ValueError):
        concept = SageConcept(concept=response)
    if _is_concept_placeholder(concept.concept):
        return SageConcept(concept=fallback, confidence=confidence if fallback else 0.0)
    return concept


def _estimated_usage(prompt: str, instructions: str, output: str = "") -> dict:
    """A best-effort split when the provider reports no usage at all."""
    prompt_tokens = estimate_tokens(prompt) + estimate_tokens(instructions)
    completion_tokens = estimate_tokens(output) if output else 0
    return {
        "prompt": int(prompt_tokens),
        "completion": int(completion_tokens),
        "total": int(prompt_tokens + completion_tokens),
        "estimated": True,
    }


def _record_usage(model: str, counts: dict | int | None) -> None:
    """Accumulate today's usage per model for the Settings dashboard.

    New rows carry the prompt/completion split and a call count. Legacy rows were
    a bare integer total; they are read as total-only so an existing profile does
    not lose its history when this shape changes.

    Telemetry: a failure here must never fail a turn, so every error is
    swallowed at debug level.
    """
    if isinstance(counts, int):
        counts = {"prompt": 0, "completion": 0, "total": counts, "estimated": False}
    if not isinstance(counts, dict):
        return
    try:
        total = int(counts.get("total") or 0)
    except (TypeError, ValueError):
        return
    if total <= 0:
        return
    try:
        from datetime import datetime, timezone
        from utilis.store import open_store

        key = f"usage:{datetime.now(timezone.utc).date().isoformat()}"
        db = open_store()
        usage = db.get(key)
        if not isinstance(usage, dict):
            usage = {}
        previous = usage.get(model)
        if isinstance(previous, int):
            previous = {"prompt": 0, "completion": 0, "total": previous, "calls": 1, "estimated_calls": 0}
        if not isinstance(previous, dict):
            previous = {"prompt": 0, "completion": 0, "total": 0, "calls": 0, "estimated_calls": 0}
        prompt = int(counts.get("prompt") or 0)
        completion = int(counts.get("completion") or 0)
        usage[model] = {
            "prompt": int(previous.get("prompt") or 0) + prompt,
            "completion": int(previous.get("completion") or 0) + completion,
            "total": int(previous.get("total") or 0) + total,
            "calls": int(previous.get("calls") or 0) + 1,
            "estimated_calls": int(previous.get("estimated_calls") or 0) + (1 if counts.get("estimated") else 0),
        }
        db.set(key, usage)
    except Exception:  # noqa: BLE001 - statistics, never fatal
        logger.debug("usage recording failed", exc_info=True)



def _model_error_text(exc: BaseException) -> str:
    """A concise, reader-readable reason for a failed model call."""
    message = re.sub(r"\s+", " ", str(exc)).strip()
    if len(message) > 400:
        message = message[:397].rstrip() + "..."
    name = type(exc).__name__
    if not message:
        return name
    return message if name.lower() in message.lower() else f"{name}: {message}"


class Agent:
    """One provider client, configured explicitly.

    ``config`` is the provider block the GUI resolved from its registry and
    credential store. When it is absent the process environment is still
    consulted, so the sidecar keeps working when launched on its own; that
    fallback is the thing this class is being migrated away from.

    Configuration is read once, here, instead of at every call site. The
    previous arrangement captured ``LLM_MODEL`` as a *default argument*, which
    Python evaluates once at import -- so an agent built for provider A could
    silently answer with provider B's model, with nothing in the logs to say so.
    """

    def __init__(self, config: dict | None = None) -> None:
        cfg = config or {}
        self.protocol = str(cfg.get("protocol") or "openai_chat")
        self._model = str(cfg.get("model") or "")

        # A run may want different models for thinking and writing (2026-10-30:
        # qwen writes the prose, gpt-oss does the reasoning -- gpt-oss bills its
        # hidden chain-of-thought as output, so spending it on prose is waste,
        # while the writer's system prompt already says "low-tier model").
        # The provider block is the GUI's explicit choice and must win. The
        # environment is only the standalone-sidecar fallback. Reading
        # QUILL_WRITING_MODEL first made a reader's selected OpenRouter model
        # irrelevant: every writing call silently went to the env model while
        # the picker still showed the selected one.
        self._thinking_model = str(cfg.get("thinking_model") or "").strip()
        self._writing_model = str(cfg.get("writing_model") or "").strip()
        if not cfg:
            self._thinking_model = os.environ.get("QUILL_THINKING_MODEL", "").strip()
            self._writing_model = os.environ.get("QUILL_WRITING_MODEL", "").strip()
        # A caller-set ceiling, used by token-saving mode. Zero means the
        # provider's own default, which is the normal path.
        try:
            self.max_output_tokens = int(cfg.get("max_output_tokens") or 0)
        except (TypeError, ValueError):
            self.max_output_tokens = 0
        self._model_fallback_used = False

        if self.protocol == "cli":
            # `base_url` carries the command prefix that receives the turn
            # (`opencode run --format json`, `codex exec --json`, ...). It must
            # NOT fall back to OPENAI_BASE_URL: an HTTP address is not an
            # executable, and a missing command should fail loudly here.
            self.base_url = str(cfg.get("base_url") or "").strip()
            if not self.base_url:
                raise RuntimeError(
                    "cli provider has no command: set base_url to the agent's "
                    "one-shot invocation, e.g. 'opencode run --format json'"
                )
            # The CLI authenticates through its own stored login (codex login,
            # opencode auth, ...); there is no key to read and no HTTP client to
            # build -- `_complete_cli` shells out instead.
            self.OpenAi = None
            return

        base_url = cfg.get("base_url") or os.environ.get("OPENAI_BASE_URL")
        self.base_url = str(base_url or "")
        # OpenRouter treats an omitted max_tokens as the model's whole output
        # window (often 131,072). With a small balance every call then fails
        # with 402 even though the answer is a few hundred words. Cap the
        # request at a normal section's size; a caller can still raise it.
        if self.max_output_tokens <= 0 and "openrouter.ai" in self.base_url.lower():
            try:
                self.max_output_tokens = int(
                    os.environ.get("QUILL_OPENROUTER_MAX_TOKENS", "2048")
                )
            except ValueError:
                self.max_output_tokens = 2048
        # An empty key in the provider block means the caller resolved a local
        # server, which genuinely has none -- Rust treats a loopback endpoint the
        # same way. It is not the same as "unset": unset still falls back to the
        # environment, so a standalone sidecar keeps working.
        declared_key = cfg.get("api_key")
        api_key = (
            declared_key
            if declared_key is not None
            else os.environ.get("OPENAI_API_KEY")
        )
        if not api_key and _is_local_endpoint(base_url or ""):
            # The SDK refuses to construct without a key and always sends the
            # header, so a local endpoint gets a placeholder it is documented to
            # ignore. Nothing is being authenticated; the address is the reason.
            api_key = "local-no-key"
        if not api_key:
            raise RuntimeError(
                "no provider credential: the GUI sends one with each request, "
                "and OPENAI_API_KEY is not set for a standalone run"
            )
        # A dedicated client, not just default_headers: httpx still advertises
        # gzip/deflate/zstd on the transport by default, and a CDN that returns a
        # mislabelled compressed body then fails inside zlib ("unknown
        # compression method" / "incorrect header check"). Identity is the one
        # header the provider cannot reinterpret.
        self.OpenAi = openai.OpenAI(
            api_key=api_key,
            base_url=base_url or None,
            http_client=httpx.Client(headers={"Accept-Encoding": "identity"}),
            default_headers={"Accept-Encoding": "identity"},
        )

    def _resolve_model(self, model_name: str | None) -> str:
        name = (model_name or self._model or "").strip()
        if not name:
            raise RuntimeError(
                "no model configured: set one on the provider before running"
            )
        return name

    def _resolve_thinking(self) -> str:
        """The model for reasoning personas (Nous/Oracle/Sage/Scout/Warden)."""
        return self._thinking_model or self._resolve_model(None)

    def _resolve_writing(self) -> str:
        """The model for writing personas (Quill)."""
        return self._writing_model or self._resolve_model(None)

    def _complete(self, name: str, prompt: str, instructions: str,
                  temperature: float | None) -> str:
        """Speaks whichever request shape the provider actually implements.

        ``/chat/completions`` is the near-universal denominator -- Groq, Ollama,
        vLLM, LM Studio, OpenRouter, Together, DeepSeek, LiteLLM all serve it --
        while the Responses API is OpenAI-shaped. Defaulting to the narrower one
        would fail most custom endpoints; defaulting to the wider one would fail
        here, so the provider says which it speaks.
        """
        self._last_tool_calls = []
        if self.protocol == "cli":
            return self._complete_cli(name, prompt, instructions)

        if self.protocol == "openai_responses":
            kwargs = {"model": name, "input": prompt, "instructions": instructions}
            if self.max_output_tokens:
                kwargs["max_output_tokens"] = self.max_output_tokens
            if temperature is not None:
                kwargs["temperature"] = temperature
            kwargs.update(_reasoning_kwargs(name))
            out = self.OpenAi.responses.create(**kwargs)
            try:
                for item in getattr(out, "output", None) or []:
                    item_type = str(getattr(item, "type", "") or "")
                    if "tool" in item_type or "function_call" in item_type:
                        self._last_tool_calls.append(
                            str(getattr(item, "name", "") or item_type)[:80]
                        )
            except Exception:  # noqa: BLE001 - capture must not fail the call
                pass
            # `output_text` is None when a reasoning model spent the whole turn
            # on hidden reasoning. Returning None here made every caller that
            # treats a reply as a string fail; an empty string is the honest
            # representation of "no visible answer".
            text = out.output_text or ""
            counts = _usage_counts(out) or _estimated_usage(prompt, instructions, text)
            if not counts["estimated"] and not counts["prompt"] and not counts["completion"]:
                counts["prompt"] = estimate_tokens(prompt) + estimate_tokens(instructions)
                counts["completion"] = max(0, counts["total"] - counts["prompt"])
                counts["estimated"] = True
            _record_usage(name, counts)
            return text

        messages = [
            {"role": "system", "content": instructions},
            {"role": "user", "content": prompt},
        ]
        kwargs = {"model": name, "messages": messages}
        if self.max_output_tokens:
            kwargs["max_tokens"] = self.max_output_tokens
        if temperature is not None:
            kwargs["temperature"] = temperature
        kwargs.update(_reasoning_kwargs(name))
        resp = self.OpenAi.chat.completions.create(**kwargs)
        try:
            message = resp.choices[0].message
            for call in getattr(message, "tool_calls", None) or []:
                fn = getattr(call, "function", None)
                self._last_tool_calls.append(
                    str(getattr(fn, "name", "") or getattr(call, "type", "") or "tool")[:80]
                )
        except Exception:  # noqa: BLE001 - capture must not fail the call
            pass
        # `message.content` is null for a completion that carried only hidden
        # reasoning or a refusal. Coercing at the transport keeps `Sage`,
        # `compress` and every other caller from calling `.strip()` on None.
        text = resp.choices[0].message.content or ""
        counts = _usage_counts(resp) or _estimated_usage(prompt, instructions, text)
        if not counts["estimated"] and not counts["prompt"] and not counts["completion"]:
            counts["prompt"] = estimate_tokens(prompt) + estimate_tokens(instructions)
            counts["completion"] = max(0, counts["total"] - counts["prompt"])
            counts["estimated"] = True
        _record_usage(name, counts)
        return text

    def _complete_cli(self, name: str, prompt: str, instructions: str) -> str:
        """Sends the turn to a CLI agent (``protocol: "cli"``).

        The provider's ``base_url`` is the command prefix -- ``opencode run
        --format json``, ``codex exec --json``, ``claude -p --output-format
        json``, ``llm`` -- and the composed text (instructions + prompt) rides
        as the final argv element. The answer comes back on stdout.

        Most of these CLIs print JSONL events rather than bare text, so stdout
        is parsed for text across the shapes the common tools emit
        (``part.text``, top-level ``text``, ``item.text``, ``result``).
        Anything unrecognised falls through to raw stdout with ANSI escapes
        stripped: a rough answer beats a crash, and no downstream code has to
        know which transport produced it.

        The CLI's own login is the credential -- Quill never passes a key.
        """
        message = f"{instructions}\n\n{prompt}".strip() if instructions else prompt
        argv = shlex.split(self.base_url)
        # The provider id is the transport ("opencode"), not a model. When the
        # reader picked one of the CLI's real ids, hand it over with the flag
        # these tools share. The old pseudo-model still runs with the CLI's own
        # configured default, so existing rows keep working unchanged.
        tool = os.path.basename(argv[0]).lower() if argv else ""
        if name and "--model" not in argv and name.lower() != tool:
            argv += ["--model", name]
        argv.append(message)
        timeout = int(os.environ.get("QUILL_CLI_TIMEOUT", "600"))
        logger.debug(f"[cli] exec: {argv[0]} (turn as {name})")
        proc = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
        out = proc.stdout or ""
        if proc.returncode != 0 and not out.strip():
            raise RuntimeError(
                f"{argv[0]} exited {proc.returncode}: "
                f"{(proc.stderr or '').strip()[:400]}"
            )

        texts: list[str] = []
        for line in out.splitlines():
            line = line.strip()
            if not line.startswith("{"):
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            if not isinstance(obj, dict):
                continue
            part = obj.get("part") if isinstance(obj.get("part"), dict) else None
            item = obj.get("item") if isinstance(obj.get("item"), dict) else None
            kind_text = str(
                (part or {}).get("type")
                or (item or {}).get("type")
                or obj.get("type")
                or ""
            ).lower()
            if "tool" in kind_text or "function_call" in kind_text:
                source = part or item or obj
                self._last_tool_calls.append(
                    str(source.get("tool") or source.get("name") or kind_text)[:80]
                )
            part = obj.get("part")
            if isinstance(part, dict) and isinstance(part.get("text"), str):
                texts.append(part["text"])
            elif isinstance(obj.get("text"), str):
                texts.append(obj["text"])
            elif isinstance(obj.get("item"), dict) and isinstance(obj["item"].get("text"), str):
                texts.append(obj["item"]["text"])
            elif isinstance(obj.get("result"), str):
                texts.append(obj["result"])
        if texts:
            answer = "\n".join(texts).strip()
            _record_usage(name, _estimated_usage(prompt, instructions, answer))
            return answer

        # Raw fallback: strip ANSI colour, drop the CLI's own chatter lines
        # (`> build · model` and friends) that print before the answer.
        clean = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", out)
        lines = [ln for ln in clean.splitlines() if not ln.lstrip().startswith("> ")]
        answer = "\n".join(lines).strip()
        _record_usage(name, _estimated_usage(prompt, instructions, answer))
        return answer

    _LANGUAGE_DIRECTIVE = (
        "\n\nLANGUAGE: Write every response in English only. Do not answer in"
        " Arabic or any other language, even if the request, the source"
        " material, or the surrounding text is in another language. Transliterate"
        " or translate foreign terms into English where a term is needed."
    )

    @timed("Agent.model")
    def model(
        self,
        prompt: str,
        model_name: str | None = None,
        system_prompt: str = "",
        temperature: float | None = None,
    ):
        """Run one model call, holding for resume when the provider fails.

        A timeout or provider error after the built-in retries pauses the whole
        turn at this exact call. Pressing play retries only this call, so the
        caller (a writer section, planner, research step) continues with all
        prior state intact instead of restarting the document.
        """
        model_name = self._resolve_model(model_name)
        while True:
            checkpoint()
            try:
                return self._model_attempt(
                    prompt, model_name, system_prompt, temperature
                )
            except Exception as exc:
                control = current_control()
                if control is None:
                    raise
                logger.warning(
                    "[model] {} failed: {}; holding for resume",
                    model_name, exc,
                )
                control.interrupt(
                    _model_error_text(exc), stage="model", model=model_name
                )

    def _model_attempt(
        self,
        prompt: str,
        model_name: str,
        system_prompt: str,
        temperature: float | None,
    ):
        instructions = f"{system_prompt}{self._LANGUAGE_DIRECTIVE}"
        estimated = estimate_tokens(prompt) + estimate_tokens(instructions)
        log_block(f"LLM REQUEST [{model_name}]", f"{system_prompt}\n\n{prompt}")
        logger.debug(f"LLM estimated_tokens={estimated}")

        def _call(
            instructions_override: str | None = None,
            model_override: str | None = None,
        ):
            checkpoint()
            LIMITER.wait_for(estimated)
            checkpoint()
            used_model = model_override or model_name
            sent_instructions = instructions_override or instructions
            started = time.monotonic()
            try:
                result = self._complete(
                    used_model,
                    prompt,
                    sent_instructions,
                    temperature,
                )
            except Exception as exc:
                _telemetry_model_attempt(
                    self.protocol, "model", used_model, prompt, sent_instructions,
                    None, started, exc, getattr(self, "_last_tool_calls", []),
                )
                raise
            _telemetry_model_attempt(
                self.protocol, "model", used_model, prompt, sent_instructions,
                result, started, None, getattr(self, "_last_tool_calls", []),
            )
            return result

        def _fallback_model(missing: str) -> str | None:
            if self._model_fallback_used:
                return None
            self._model_fallback_used = True
            candidates = [
                "openai/gpt-oss-120b",
                "qwen/qwen3.8-27b",
                "llama-3.3-70b-versatile",
                "llama-3.1-8b-instant",
            ]
            try:
                listed = [item.id for item in self.OpenAi.models.list().data]
            except Exception:  # noqa: BLE001 - the priority list is enough
                listed = []
            for candidate in candidates + listed:
                if candidate and candidate != missing and not any(
                    bad in candidate.lower()
                    for bad in ("whisper", "orpheus", "prompt-guard")
                ):
                    return candidate
            return None

        try:
            output = run_with_retry(_call)()
        except Exception as exc:
            if _is_output_cap_error(exc):
                # The provider refused the request for being too large, and
                # retrying it unchanged fails the same way. The message names
                # the ceiling it enforced, so the next attempt fits under it.
                cap = _output_cap_tokens(exc)
                current = self.max_output_tokens or 0
                target = min(current or cap, cap - 64) if cap else 1024
                target = max(256, target)
                if not current or target < current:
                    self.max_output_tokens = target
                    logger.warning(
                        "[model] provider output cap; retrying {} with "
                        "max_tokens={}", model_name, target,
                    )
                    output = run_with_retry(_call)()
                else:
                    raise
            elif _is_credit_error(exc):
                affordable = _affordable_tokens(exc)
                current = self.max_output_tokens or 0
                target = min(current or 2048, affordable - 128) if affordable else 1024
                target = max(256, target)
                if not current or target < current:
                    self.max_output_tokens = target
                    logger.warning(
                        "[model] OpenRouter credit limit; retrying {} with "
                        "max_tokens={}", model_name, target,
                    )
                    output = run_with_retry(_call)()
                else:
                    raise RuntimeError(_credit_message(exc, model_name)) from exc
            elif _is_missing_model_error(exc):
                fallback = _fallback_model(model_name)
                if fallback:
                    logger.warning(
                        "[model] configured model {} is unavailable; retrying with {}",
                        model_name, fallback,
                    )
                    output = run_with_retry(
                        lambda: _call(model_override=fallback)
                    )()
                else:
                    raise
            elif not _is_tool_use_error(exc):
                raise
            # Some models emit a tool call as output even though no tools were
            # offered, which the provider rejects with a 400. Correct the
            # instruction once rather than failing the whole run.
            logger.warning(
                "[model] model emitted a tool call with no tools configured; "
                "retrying with a corrective instruction"
            )
            corrective = (
                instructions
                + "\n\nIMPORTANT: You have NO tools available. Do not emit tool calls,"
                ' function calls, or JSON of the form {"name": ..., "arguments": ...}.'
                " Answer directly in the required format using only your own knowledge."
            )
            output = run_with_retry(lambda: _call(corrective))()
        if not isinstance(output, str):
            # A provider can omit the visible completion entirely (hidden
            # reasoning, refusal, tool-only turn). Downstream code treats this
            # as text; None would fail at the first `.strip()` or `json.loads`.
            output = ""
        log_block(f"LLM RESPONSE [{model_name}]", output)
        return output

    @timed("Agent.compress")
    def compress(
        self,
        text: str,
        bulk: bool = False,
        model_name: str | None = None,
    ) -> dict:
        """Compress normal English into caveman compression (token savings).

        Matches wilpel/caveman-compression's LLM path: code/structured content
        is compressed whole; prose is compressed sentence-by-sentence for
        better fidelity (pass ``bulk=True`` for a single call to save extra
        round-trips). Returns ``{"text", "original_tokens",
        "compressed_tokens", "reduction"}``.
        """
        if not text.strip():
            return {
                "text": text,
                "original_tokens": 0,
                "compressed_tokens": 0,
                "reduction": 0.0,
            }

        if is_text_content(text) and not bulk:
            sentences = split_sentences(text)
        else:
            sentences = [text]

        compressed_parts = []
        for sentence in sentences:
            prompt = _COMPRESSION_PROMPT.format(text=sentence)
            output = self.model(
                prompt, model_name=model_name, system_prompt=_COMPRESSION_SYSTEM
            )
            compressed_parts.append(output.strip())

        compressed = " ".join(compressed_parts).strip()
        original_tokens = count_tokens(text)
        compressed_tokens = count_tokens(compressed)
        reduction = (
            (original_tokens - compressed_tokens) / original_tokens * 100
            if original_tokens > 0
            else 0
        )
        return {
            "text": compressed,
            "original_tokens": original_tokens,
            "compressed_tokens": compressed_tokens,
            "reduction": reduction,
        }

    @timed("Agent.decompress")
    def decompress(self, text: str, model_name: str | None = None) -> dict:
        """Expand caveman-compressed text back to fluent English.

        Returns ``{"text", "caveman_tokens", "normal_tokens", "expansion"}``.
        """
        prompt = _DECOMPRESSION_PROMPT.format(text=text)
        decompressed = self.model(
            prompt, model_name=model_name, system_prompt=_DECOMPRESSION_SYSTEM
        ).strip()
        caveman_tokens = count_tokens(text)
        normal_tokens = count_tokens(decompressed)
        expansion = (
            (normal_tokens - caveman_tokens) / caveman_tokens * 100
            if caveman_tokens > 0
            else 0
        )
        return {
            "text": decompressed,
            "caveman_tokens": caveman_tokens,
            "normal_tokens": normal_tokens,
            "expansion": expansion,
        }

    @timed("Agent.Nous")
    def Nous(self, prompt: str) -> NousResponse:
        """Reasoning/Thinking"""

        system_prompt = """You are a reasoning agent responsible for routing tasks.

        Given a user prompt, decide which single task type best fits it, choosing from:
        WRITE, REWRITE, RESEARCH, CRITIQUE, SMALLTALK, EXPLAIN.
        Now If any Link is provied here add it to JSON response, if none add an empty list.

        Respond with valid JSON only, no other text, in this exact shape:
        {"task": "<TASK_TYPE>", "confidence": <float between 0 and 1>, "links": ["<LINK>", "<LINK>", ...]}
        """

        response = self.model(prompt, system_prompt=system_prompt, model_name=self._resolve_thinking())
        try:
            return NousResponse(**json.loads(response))
        except json.JSONDecodeError:
            return response

    @timed("Agent.Oracle")
    def Oracle(self, prompt: str) -> OracleDecision:
        """Reasoning/Thinking (deliberate reflection between research passes).

        Examines the current state, decides what to do next, and proposes the
        concrete set of follow-up search queries to run (empty if done).
        """

        system_prompt = """You are a reasoning agent (Oracle) that reflects on an ongoing research process.

        Given the current research state: the overall concept being researched, what
        has already been gathered, and its assessed coverage, think carefully about
        what is still missing and decide the best next action.

        Respond with valid JSON only, no other text, in this exact shape:
        {
            "thoughts": "<your reasoning about what is known, missing, and why>",
            "decision": "<one of: continue_research, ask_user, done>",
            "next_queries": ["<search query>", "<search query>", ...],
            "confidence": <float between 0 and 1>
        }

        RULES:
        - "next_queries" must be empty when decision is "done" or "ask_user".
        - Do not repeat queries that have already been run.
        - Keep queries concrete and searchable.
        """

        response = self.model(prompt, system_prompt=system_prompt, model_name=self._resolve_thinking())
        try:
            return OracleDecision(**json.loads(response))
        except (json.JSONDecodeError, TypeError, ValueError):
            return OracleDecision(thoughts=response)

    @timed("Agent.atlas")
    def atlas(self, prompt: str):
        """Planning"""

        system_prompt = """You are a planning agent responsible for breaking a task into an executable plan.

        Given a user prompt, produce a plan for how another model should execute it.

        Respond with valid JSON only, no other text, in this exact shape:
        {
            "plan": "<PLAN IN MARKDOWN FORMAT>",
            "confidence": <float between 0 and 1>,
            "tasks": ["<TASK_TYPE>", "<TASK_TYPE>", ...]
        }
        Or if the prompt provides a Structure or Shape, respond with a structured output matching that shape.

        The "plan" field must be a single markdown-formatted string (headings, lists, etc. as needed).
        The "tasks" field must only contain values from: WRITE, REWRITE, RESEARCH, CRITIQUE, SMALLTALK, EXPLAIN.
        """

        response = self.model(prompt, system_prompt=system_prompt)
        try:
            return json.loads(response)
        except json.JSONDecodeError:
            return response

    @timed("Agent.Sage")
    def Sage(self, prompt: str, comparison_prompt: str = "") -> SageConcept:
        """Conceptualizing"""

        system_prompt = """You are a concept-understanding agent.

        You are given a primary prompt, and optionally a second prompt to compare it against.
        If only one prompt is given, extract and explain its core concept clearly.
        If a second prompt is given, find the conceptual connection between the two prompts
        and merge them into a single unified concept that bridges both.

        Respond with valid JSON only, no other text, in this exact shape:
        {"concept": "<UNIFIED OR EXTRACTED CONCEPT>", "confidence": <float between 0 and 1>}
        """

        if comparison_prompt:
            combined_prompt = f"PROMPT 1:\n{prompt}\n\nPROMPT 2:\n{comparison_prompt}"
        else:
            combined_prompt = prompt

        response = self.model(combined_prompt, system_prompt=system_prompt, model_name=self._resolve_thinking())
        return _sage_concept(response)

    @timed("Agent.MergeConcepts")
    def MergeConcepts(self, master: str, concepts: list[str]) -> SageConcept:
        """Fold several concepts into one in a SINGLE call.

        Folding pairwise costs one call per concept; batching k concepts into one
        prompt costs 1 call for k, which is what makes merging cheap on large
        documents.
        """
        if not concepts:
            return SageConcept(concept=master, confidence=1.0)
        if len(concepts) == 1:
            return SageConcept(concept=concepts[0], confidence=1.0)

        system_prompt = """You are a concept-merging agent.

The master concept is the topic the user actually asked for and is the anchor.
Fold the supporting concepts below into the master. Keep the master topic as
the result. Use a supporting concept only for detail that is relevant to the
master; if a concept is about a different subject, ignore it.

Respond with valid JSON only, no other text, in this exact shape:
{"concept": "<MERGED CONCEPT>", "confidence": <float between 0 and 1>}
"""
        listing = "\n".join(f"- {c}" for c in concepts)
        prompt = f"MASTER CONCEPT:\n{master}\n\nSUPPORTING CONCEPTS:\n{listing}"
        response = self.model(prompt, system_prompt=system_prompt, model_name=self._resolve_thinking())
        return _sage_concept(response, fallback=master, confidence=1.0)

    @timed("Agent.Scout")
    def Scout(self, concept: str, research: str) -> ScoutReport:
        """Researching"""

        # 2026-10-10 15:23 incident (logs/quill-20261010-152259.log): the old rule
        # here read "ask for ONE specific thing (a name, a date, a mechanism, a
        # figure)". gpt-oss-20b obeyed it exactly - "When was it demolished?",
        # "What was the primary reason for its demolition?" - on a run that had
        # already retrieved 42 pages, so the user was asked to supply facts the
        # corpus held. "a date" and "a mechanism" are the two shapes research
        # exists to answer; never name them as things to request.
        # researchEngine._clean_questions drops these questions regardless, so
        # ignoring this rule costs an empty questionnaire (status "continue"),
        # never another round of the user.
        system_prompt = """You are a research agent.

        You are given a concept and the research that has already been gathered for it.
        Decide whether the existing research is sufficient, or whether more information
        is needed from the user before continuing.

        If you need input, ask at most 3 questions. Each question must:
        - cover a DIFFERENT aspect, with no overlap or repetition between questions;
        - ask ONLY what search cannot answer: which subject you mean, what angle,
          how deep, what to include or avoid, who it is for;
        - NEVER ask for a fact research can establish - dates, years, reasons,
          causes, mechanisms, quantities, builders, locations, or a known name;
        - be at most 100 characters and end in a question mark;
        - not restate the concept or mention "this document", "this essay" or "the topic".
        If the concept is specific enough to research, reply done instead.

        Respond with valid JSON only, no other text, in this exact shape:
        {"status": "needs_user_input", "questionnaire": ["<QUESTION>", "<QUESTION>"]}

        If no more information is needed, respond with valid JSON only, no other text, in this exact shape:
        {"status": "done", "summary": "<SUMMARY OF CONCEPT + RESEARCH + CONTEXT>"}
        """

        combined_prompt = f"CONCEPT:\n{concept}\n\nRESEARCH PROVIDED:\n{research}"

        response = self.model(combined_prompt, system_prompt=system_prompt, model_name=self._resolve_thinking())
        try:
            return ScoutReport(**json.loads(response))
        except (json.JSONDecodeError, TypeError, ValueError):
            return ScoutReport(summary=response)

    @timed("Agent.Quill")
    def Quill(self, prompt: str, skill: str = "", temperature: float | None = None):
        """Writing"""

        system_prompt = f"""You are a writing agent. Your job is to produce high-quality, effective writing
        even when running on a low-tier model.

        {skill}
        """

        response = self.model(prompt, system_prompt=system_prompt, temperature=temperature, model_name=self._resolve_writing())
        return response

    @timed("Agent.Warden")
    def Warden(self, research: str, document: str) -> WardenReport:
        """Fact checking / plagiarism"""

        system_prompt = """You are a fact-checking and plagiarism agent.

        You are given a piece of research and a document. Compare the document against the research
        and identify any factual inconsistencies or unoriginal/copied content.

        Respond with valid JSON only, no other text, in this exact shape:
        {"status": "clean" or "flagged", "issues": ["<ISSUE>", "<ISSUE>", ...]}
        """

        combined_prompt = f"RESEARCH:\n{research}\n\nDOCUMENT:\n{document}"

        response = self.model(combined_prompt, system_prompt=system_prompt, model_name=self._resolve_thinking())
        try:
            return WardenReport(**json.loads(response))
        except (json.JSONDecodeError, TypeError, ValueError):
            return WardenReport(issues=[response])
