"""Offline checks for the claim-judge and citation-check pipeline switches.

No network and no LLM calls: these tests only compile the orchestrator, inspect
the public signatures the pipeline depends on, and confirm the judge factory
returns a callable without touching the model.

Run: .venv/bin/python tests/test_pipeline_flags.py
"""
from __future__ import annotations

import inspect
import os
import py_compile
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def test_orchestrator_compiles():
    py_compile.compile(os.path.join(ROOT, "components", "orchestrator.py"), doraise=True)
    check("orchestrator compiles", True)


def test_claim_audit_exports():
    from components.claimAudit import audit, judge_with_agent

    params = inspect.signature(audit).parameters
    check("audit exposes judge kwarg", "judge" in params)
    check("judge defaults to None", params["judge"].default is None)
    check("judge is keyword-only", params["judge"].kind is inspect.Parameter.KEYWORD_ONLY)
    check("audit takes markdown first", list(params)[:2] == ["markdown", "passages"])

    sig = inspect.signature(judge_with_agent)
    check("judge_with_agent(agent, max_passages=3)",
          list(sig.parameters) == ["agent", "max_passages"]
          and sig.parameters["max_passages"].default == 3)

    class _Agent:
        def Quill(self, *args, **kwargs):  # pragma: no cover - must not run here
            raise AssertionError("building the judge must not call the model")

    check("judge_with_agent returns a callable", callable(judge_with_agent(_Agent())))


def test_annotate_references_signature():
    from utilis.verification import annotate_references

    sig = inspect.signature(annotate_references)
    check("annotate_references takes text", list(sig.parameters) == ["text"])


def test_env_flag_keys():
    from components.orchestrator import _env_flag

    name = "QUILL_PIPELINE_FLAGS_TEST"
    try:
        for value, expected in (("1", True), ("true", True), ("YES", True),
                                ("on", True), ("0", False), ("", False)):
            os.environ[name] = value
            check(f"_env_flag({value!r}) is {expected}", _env_flag(name) is expected)
        os.environ.pop(name, None)
        check("_env_flag(unset) is False", _env_flag(name) is False)
    finally:
        os.environ.pop(name, None)


def main():
    test_orchestrator_compiles()
    test_claim_audit_exports()
    test_annotate_references_signature()
    test_env_flag_keys()
    total = len(RESULTS)
    passed = sum(1 for ok in RESULTS if ok)
    print(f"\n{'ALL PASS' if passed == total else 'FAILURES'}: {passed}/{total}")
    return 0 if passed == total else 1


if __name__ == "__main__":
    raise SystemExit(main())
