import json, os, sys, time
from pathlib import Path

# Run from anywhere: the package root is one level above this script.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
os.makedirs("/tmp/opencode", exist_ok=True)
os.environ["QUILL_DB_PATH"] = "/tmp/opencode/quill-smoke.db"
os.environ["QUILL_GENERATIONS_PATH"] = "/tmp/opencode/generations.jsonl"
os.environ["QUILL_CITATION_CHECK"] = "1"
os.environ["QUILL_CLAIM_JUDGE"] = "0"

from dotenv import load_dotenv
load_dotenv(Path(__file__).resolve().parent.parent / ".env", override=True)

from components.orchestrator import Task
from utilis.model import Agent

# The models come from the environment, the way the API builds a provider
# block: the thinking model for the reasoning personas, the writing model for
# the prose, and LLM_MODEL as the fallback for both. Hardcoding one model here
# quietly ran every stage on the largest one, which is what spent the daily
# allowance on the previous run.
cfg = {
    "protocol": "openai_chat",
    "base_url": os.environ.get("OPENAI_BASE_URL", ""),
    "model": os.environ.get("LLM_MODEL", ""),
    "thinking_model": os.environ.get("QUILL_THINKING_MODEL", ""),
    "writing_model": os.environ.get("QUILL_WRITING_MODEL", ""),
    # Groq allows 1000 output tokens per minute on the writing model, and a
    # request that does not name its own ceiling is charged for the model's
    # whole window. A section is 220-320 words, which fits well inside 900.
    "max_output_tokens": int(os.environ.get("QUILL_SMOKE_MAX_TOKENS", "900")),
}

doc_id = "e2e-smoke"
prompt = ("Write a technical report on green roofs as a strategy for urban heat "
          "island mitigation. Cover the mechanism, measured performance, design, "
          "co-benefits, costs, policy and research gaps.")

task = Task(agent=Agent(cfg))
task.database.set(doc_id, {
    "unique_id": doc_id,
    "title": "Green roofs as urban heat island mitigation",
    "kind": "report",
    "markdown": "# Green roofs as urban heat island mitigation\n\nGreen roofs cool buildings and cities.",
    "sections": [],
})

started = time.time()
# The default budget, not the `fast` shortcut. The evidence floor (six PDF
# sources) is an academic acceptance metric, and `fast` caps the run at eight
# pages in total -- two per query -- which cannot meet it. A smoke run that
# fails a floor the variant was never meant to reach tests nothing.
result = task.Write(
    prompt, doc_id, concept_mode="reference", token_saving=False,
    natural_voice=False, writing_profile="", variant=os.environ.get("QUILL_SMOKE_VARIANT", "balanced"),
    document_type="report", humanize=True, clarify=False,
)
elapsed = round(time.time() - started, 1)

if result.get("error") and not result.get("markdown"):
    print(json.dumps({"error": result.get("error"), "blocked": result.get("blocked")}, indent=2))
    raise SystemExit(1)

markdown = str(result.get("markdown") or "")
words = len(markdown.split())
claim = (result.get("claim_audit") or {}).get("summary") or {}
citations = (result.get("citations") or {}).get("summary") or {}
plagiarism = result.get("plagiarism") or {}
evidence = result.get("research_evidence") or {}
gate = result.get("write_gate") or {}
references = result.get("references") or {}
structure = result.get("structure") or {}
summary = {
    "elapsed_s": elapsed,
    "words": words,
    "sections": gate.get("written"),
    "placeholders": gate.get("placeholder"),
    "research_quality": result.get("research_quality"),
    "evidence": evidence,
    "claim_audit": claim,
    "citations": citations,
    "references": references,
    "structure": {
        "ok": structure.get("ok"),
        "missing": structure.get("missing"),
        "references_missing": structure.get("references_missing"),
    },
    "plagiarism": {
        "score": plagiarism.get("score"),
        "verdict": plagiarism.get("verdict"),
        "flagged": len(plagiarism.get("flagged") or []),
    },
    "title": result.get("title"),
}
print(json.dumps(summary, indent=2))
out = "/tmp/opencode"
os.makedirs(out, exist_ok=True)
open(f"{out}/e2e_smoke_claim_audit.json", "w", encoding="utf-8").write(
    json.dumps(result.get("claim_audit") or {}, indent=2)
)
open(f"{out}/e2e_smoke_markdown.md", "w", encoding="utf-8").write(markdown)
print(f"markdown -> {out}/e2e_smoke_markdown.md")

# A run is only a pass if the pipeline produced prose and the evidence floor
# held. Claim/citation counts are reported but vary by topic and genre.
if not words:
    raise SystemExit("smoke failed: no words")
if int(evidence.get("pdf_sources") or 0) < int(evidence.get("min_pdf_sources") or 1):
    raise SystemExit("smoke failed: PDF evidence below the configured floor")
if not references.get("appended") and references.get("reason") != "already_present":
    raise SystemExit(
        f"smoke failed: no reference list appended ({references.get('reason') or 'unknown'})"
    )
if structure and not structure.get("ok"):
    raise SystemExit(f"smoke failed: structure incomplete: {structure.get('missing')}")
# A body that cites a number the reference list does not carry is a citation
# the reader cannot follow, so it fails the run rather than being reported.
dangling = citations.get("dangling_citations") or []
if dangling:
    raise SystemExit(
        f"smoke failed: {len(dangling)} inline citation(s) point at a number "
        f"the reference list does not carry: {dangling}"
    )
