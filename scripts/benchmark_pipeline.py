#!/usr/bin/env python3
"""Offline, reproducible benchmarks for kahku's local pipeline and native shell.

Run with the project's Python 3.14 environment:

    .venv/bin/python scripts/benchmark_pipeline.py

No network calls are made. The local ONNX embedding model is loaded from the
bundled cache under `build/fastembed-bundle`; the writing benchmark uses a
deterministic stubbed model and the orchestrator is exercised offline.
Results are written to `artifacts/benchmarks/2026-12-25/results.json`.
"""
from __future__ import annotations

import json
import os
import platform
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "artifacts" / "benchmarks" / "2026-12-25"
OUT.mkdir(parents=True, exist_ok=True)
if not (ROOT / "build" / "fastembed-bundle" / "models--Qdrant--all-MiniLM-L6-v2-onnx").is_dir():
    raise SystemExit("bundled fastembed cache missing under build/fastembed-bundle")
os.environ.setdefault("FASTEMBED_CACHE_DIR", str(ROOT / "build" / "fastembed-bundle"))
os.environ.setdefault("QUILL_HUMANIZE", "0")
sys.path.insert(0, str(ROOT))

from loguru import logger

logger.remove()
import utilis.timing as _timing

# Keep benchmark stdout clean and avoid writing a quill-*.log for timing probes.
_timing._configured = True
_timing._configure = lambda: None


def stats_ms(samples: list[float]) -> dict:
    values = sorted(samples)
    return {
        "runs_ms": [round(v, 3) for v in samples],
        "median_ms": round(statistics.median(values), 3),
        "min_ms": round(values[0], 3),
        "mean_ms": round(statistics.mean(values), 3),
        "max_ms": round(values[-1], 3),
    }


def bench(fn, repeats: int = 3, warmup: int = 1) -> tuple[dict, object]:
    for _ in range(warmup):
        fn()
    wall: list[float] = []
    cpu: list[float] = []
    out = None
    for _ in range(repeats):
        w0 = time.perf_counter()
        c0 = time.process_time()
        out = fn()
        wall.append((time.perf_counter() - w0) * 1000.0)
        cpu.append((time.process_time() - c0) * 1000.0)
    result = stats_ms(wall)
    cpu_stats = stats_ms(cpu)
    result["cpu_min_ms"] = cpu_stats["min_ms"]
    result["cpu_median_ms"] = cpu_stats["median_ms"]
    return result, out


def synthetic_texts(n: int = 64) -> list[str]:
    topics = [
        "green roofs retain stormwater and reduce peak runoff in dense cities",
        "urban heat islands intensify when dark roofs absorb afternoon sunlight",
        "extensive sedum roofs use shallow substrates and need little irrigation",
        "substrate depth and moisture control evaporative cooling performance",
        "municipal policy can require vegetated roofs on new commercial buildings",
        "cool roofs reflect solar radiation while green roofs add evapotranspiration",
        "winter insulation and summer shading both change building energy demand",
        "monitoring networks measure roof surface temperature across climate zones",
    ]
    out = []
    for i in range(n):
        topic = topics[i % len(topics)]
        out.append(
            f"Field study {i + 1} reports that {topic}. "
            f"Sensors logged {12 + i % 31} percent retention and {2 + (i % 7)} degrees of cooling "
            f"across {8 + i % 12} monitored sites in temperate districts."
        )
    return out


def embedding_bench() -> tuple[dict, object]:
    from utilis.embeddings import Embedder

    texts = synthetic_texts(64)
    cold_start = time.perf_counter()
    embedder = Embedder()
    embedder.embed_one("Warm up the bundled ONNX sentence embedding model for local search.")
    cold_ms = (time.perf_counter() - cold_start) * 1000.0
    embedder.embed(texts[:8], batch_size=8)  # warm session

    sizes = [1, 4, 8, 16, 32, 64]
    size_samples: dict[int, list[float]] = {n: [] for n in sizes}
    sequential_times: list[float] = []
    # Interleave all batch sizes with sequential calls and rotate order so
    # shared-host load drift does not favour one measurement.
    for round_index in range(4):
        order = sizes if round_index % 2 == 0 else list(reversed(sizes))
        if round_index % 2 == 1:
            start = time.perf_counter()
            for text in texts[:32]:
                embedder.embed_one(text)
            sequential_times.append((time.perf_counter() - start) * 1000.0)
        for n in order:
            start = time.perf_counter()
            embedder.embed(texts[:n], batch_size=n)
            size_samples[n].append((time.perf_counter() - start) * 1000.0)
        if round_index % 2 == 0:
            start = time.perf_counter()
            for text in texts[:32]:
                embedder.embed_one(text)
            sequential_times.append((time.perf_counter() - start) * 1000.0)
    batches = {}
    for n in sizes:
        s = stats_ms(size_samples[n])
        s["texts"] = n
        s["texts_per_sec"] = round(n / (s["median_ms"] / 1000.0), 2)
        s["texts_per_sec_best"] = round(n / (s["min_ms"] / 1000.0), 2)
        batches[str(n)] = s

    sequential = stats_ms(sequential_times)
    sequential["texts"] = 32
    one_batch = dict(batches["32"])
    one_batch["texts"] = 32
    speedup = sequential["min_ms"] / one_batch["min_ms"] if one_batch["min_ms"] else 0.0
    return {
        "cold_model_load_plus_first_embed_ms": round(cold_ms, 2),
        "batches": batches,
        "embedding_32_single_ms": sequential,
        "embedding_32_batch_ms": one_batch,
        "batch_32_speedup": round(speedup, 2),
    }, embedder


def chunking_bench() -> dict:
    from utilis.passages import Source, build_corpus

    sentences = (
        "Green roofs retain stormwater, lower peak runoff, and cool building surfaces in summer. "
        "Substrate depth, plant cover, and local rainfall shape measured performance across sites. "
        "Municipal incentives and building codes increasingly require vegetated roof area on new builds. "
    )
    sources = [
        Source.build(
            url=f"https://example.org/roof-study-{i}",
            title=f"Roof study {i}",
            text=" ".join(f"Study {i}.{j}: {sentences}" for j in range(12)),
            year=2020 + (i % 5),
        )
        for i in range(20)
    ]
    s, result = bench(lambda: build_corpus(sources, max_chars=1200), repeats=7, warmup=2)
    passages, _ = result
    s["sources"] = len(sources)
    s["passages"] = len(passages)
    s["chars"] = sum(len(source.text) for source in sources)
    return s


def parser_bench() -> dict:
    from utilis.documentparser import DocumentParser

    sections = []
    for i in range(1, 13):
        paragraphs = "\n\n".join(
            f"Paragraph {j} of section {i} reports that green roofs retained "
            f"{(i * 7 + j * 3) % 60 + 10} percent of rainfall and cooled roof surfaces "
            f"by {(i + j) % 9 + 1}.5 degrees across {(i * j) % 14 + 4} monitored sites."
            for j in range(1, 9)
        )
        sections.append(
            f"# {i}. Measured roof performance\n\n{paragraphs}\n\n"
            f"- Retention rises with substrate depth and vegetation cover.\n"
            f"- Summer cooling peaks during afternoon hours.\n\n"
            f"| Site | Retention | Cooling |\n| --- | --- | --- |\n"
            f"| S{i} | {30 + i}% | {3 + i % 4}.{i % 9} C |\n"
        )
    markdown = "# Green roof performance report\n\n" + "\n".join(sections)
    init_start = time.perf_counter()
    parser = DocumentParser(llm_restructuring=False, provider={"api_key": "benchmark"})
    init_ms = (time.perf_counter() - init_start) * 1000.0
    s, tree = bench(lambda: parser.parse_text(markdown, name="benchmark.md", persist=False), repeats=3, warmup=1)
    s["parser_init_ms"] = round(init_ms, 2)
    s["input_chars"] = len(markdown)
    s["sections_parsed"] = len(tree.get("sections", []))
    return s


class _BenchModel:
    protocol = "local-bench"
    _model = "deterministic-bench-model"

    def __init__(self):
        self.version = 0
        self.bodies = [
            "Green roofs retained 45 percent of rainfall and lowered peak summer temperatures by 3.2 degrees in temperate cities [1]. "
            "Shallow substrates stored 18 liters of water per square metre before runoff began. "
            "Monitoring across twelve municipal buildings showed cooling persisted through humid afternoons. ",
            "Stormwater runoff fell by 38 percent after vegetated roofs replaced dark gravel on commercial blocks [1]. "
            "Substrate moisture sustained evapotranspiration for two days after rainfall. "
            "Energy demand for air conditioning dropped by 12 percent during July and August. ",
            "Policy incentives covered 40 percent of installation cost and required annual performance reports [1]. "
            "Building owners recorded surface temperatures near 34 degrees instead of 58 degrees in direct sun. "
            "Long-term maintenance budgets averaged 1.4 percent of construction cost per year. ",
        ]

    def atlas(self, prompt):
        return {
            "sections": [
                {
                    "title": f"{n}. Green roof evidence {n}",
                    "claim": "Green roofs retain stormwater, reduce temperatures, and lower cooling demand.",
                }
                for n in range(1, 7)
            ]
        }

    def Quill(self, prompt, temperature=None):
        self.version += 1
        text = " ".join(self.bodies[(self.version + k) % len(self.bodies)] for k in range(3))
        return text + " [1]"


def writing_bench(embedder) -> dict:
    from components.writingEngine import WritingEngine

    model = _BenchModel()
    engine = WritingEngine(model=model, embedder=embedder, style="", plan_requirements="")
    planner_stats, plan = bench(lambda: engine.planner("Green roofs in temperate cities"), repeats=20, warmup=2)
    corpus = (
        "Green roofs retain stormwater and reduce peak runoff in dense cities. "
        "Extensive sedum roofs use shallow substrates and lower summer surface temperatures. "
        "Municipal policy can require vegetated roofs on new commercial buildings. "
    ) * 120
    evidence = {
        "corpus_chars": len(corpus),
        "relevant_pages": 8,
        "quality": 0.9,
        "page_titles": [f"Roof study {n}" for n in range(8)],
    }
    context = "Green roofs in temperate cities\n\nRESEARCH:\n" + corpus
    writer_stats, draft = bench(
        lambda: engine.writer(plan, context, evidence=evidence),
        repeats=3,
        warmup=1,
    )
    gate = dict(engine.last_gate)
    return {
        "planner": planner_stats,
        "planner_sections": len(plan.get("sections", [])),
        "writer": writer_stats,
        "draft_words": len(draft.split()) if isinstance(draft, str) else 0,
        "gate_written": int(gate.get("written") or 0),
        "gate_placeholder": int(gate.get("placeholder") or 0),
    }


def claim_audit_bench(embedder) -> dict:
    from components.claimAudit import audit

    paragraphs = []
    passages = []
    for i in range(1, 9):
        paragraphs.append(
            f"Study {i} found that green roofs retained {20 + i * 4} percent of annual rainfall "
            f"and lowered peak summer roof temperatures by {2 + i % 5}.{i} degrees Celsius in temperate cities [1]."
        )
        passages.append(
            {
                "id": f"p{i}",
                "source_id": f"s{i % 4}",
                "title": f"Green roof study {i}",
                "url": f"https://example.org/study-{i}",
                "text": paragraphs[-1],
            }
        )
    markdown = "# Findings\n\n" + "\n\n".join(paragraphs)
    s, report = bench(lambda: audit(markdown, passages, embedder=embedder), repeats=2, warmup=1)
    summary = report.get("summary", {}) if isinstance(report, dict) else {}
    s["claims"] = summary.get("claims", 0)
    s["passages"] = len(passages)
    s["consensus"] = summary.get("consensus", 0)
    s["single_source"] = summary.get("single_source", 0)
    s["unsupported"] = summary.get("unsupported", 0)
    return s


def plagiarism_bench(embedder) -> dict:
    from components.PlagiarismEngine import PlagiarismEngine

    paragraphs = []
    for i in range(1, 15):
        paragraphs.append(
            f"Field observations in district {i} show that vegetated roofs retain "
            f"{20 + (i * 3) % 35} percent of rainfall and reduce afternoon surface "
            f"temperature by {2 + i % 5}.{i} degrees compared with bitumen roofs [1]."
        )
    document = "# Rooftop monitoring\n\n" + "\n\n".join(paragraphs)
    engine = PlagiarismEngine(embedder=embedder)
    s, result = bench(lambda: engine.document_check(document), repeats=2, warmup=1)
    s["paragraphs"] = len(paragraphs)
    s["words"] = result.get("word_count", 0)
    s["near_duplicates"] = len(result.get("near_duplicates", []))
    return s


def _run_command(command: list[str], env: dict | None = None, repeats: int = 5, timeout: float = 45.0) -> dict:
    times: list[float] = []
    for _ in range(repeats):
        start = time.perf_counter()
        proc = subprocess.run(
            command,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=timeout,
        )
        elapsed = (time.perf_counter() - start) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(f"command failed ({proc.returncode}): {' '.join(command)}")
        times.append(elapsed)
    return stats_ms(times)


def native_bench() -> dict:
    release = ROOT / "native" / "target" / "release" / "quill-native"
    debug = ROOT / "native" / "target" / "debug" / "quill-native"
    appimage = Path.home() / "Applications" / "kahku"
    env = os.environ.copy()
    out = {"binaries": {}, "version": {}, "headless_snapshot": {}}
    labels = {
        "release": "native/target/release/quill-native",
        "debug": "native/target/debug/quill-native",
        "appimage": "installed desktop AppImage",
    }
    for name, path in (("release", release), ("debug", debug), ("appimage", appimage)):
        if path.is_file():
            out["binaries"][name] = {
                "location": labels[name],
                "size_mb": round(path.stat().st_size / (1024 * 1024), 1),
            }
    for name, path in (("release", release), ("debug", debug), ("appimage", appimage)):
        if path.is_file():
            out["version"][name] = _run_command([str(path), "--version"], env=env, repeats=7)
    if not debug.is_file():
        return out
    with tempfile.TemporaryDirectory(prefix="quill-bench-") as tmp:
        data = Path(tmp) / "data"
        data.mkdir()
        snap = Path(tmp) / "seed.png"
        seed_env = env.copy()
        seed_env["QUILL_DATA_DIR"] = str(data)
        # The headless tooling flags (--snap/--script/--at) live in the debug
        # profile of Rune's devtools; the release binary ships the app UI only.
        subprocess.run(
            [str(debug), "--seed-demo", "--snap", str(snap), "--size", "640x480", "--at", "2"],
            env=seed_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=45,
            check=True,
        )
        db = data / "quill.db"
        if not db.is_file():
            return out
        con = sqlite3.connect(db)
        row = con.execute("SELECT id FROM documents ORDER BY title LIMIT 1").fetchone()
        con.close()
        if not row:
            return out
        doc_id = row[0]
        samples: list[float] = []
        for run in range(3):
            image = Path(tmp) / f"debug-{run}.png"
            try:
                image.unlink()
            except FileNotFoundError:
                pass
            start = time.perf_counter()
            proc = subprocess.run(
                [
                    str(debug),
                    "--open",
                    doc_id,
                    "--snap",
                    str(image),
                    "--size",
                    "1280x840",
                    "--at",
                    "2",
                ],
                env=seed_env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=45,
            )
            elapsed = (time.perf_counter() - start) * 1000.0
            if proc.returncode != 0 or not image.is_file():
                raise RuntimeError(f"headless snapshot failed for debug: exit {proc.returncode}")
            samples.append(elapsed)
        out["headless_snapshot"]["debug"] = stats_ms(samples)
    return out


def tests_summary(log_path: Path) -> dict:
    text = log_path.read_text(encoding="utf-8", errors="replace") if log_path.is_file() else ""
    files = []
    current = None
    for line in text.splitlines():
        if line.startswith("=== ") and line.endswith(" ==="):
            current = {"file": line[4:-4], "checks": 0, "passed": 0, "exit": None}
            files.append(current)
        elif line.startswith("ALL PASS:"):
            rest = line.split(":", 1)[1].strip()
            nums = [int(n) for n in __import__("re").findall(r"\d+", rest)]
            if current is not None and nums:
                current["passed"] = nums[0]
                current["checks"] = nums[1] if len(nums) > 1 and "/" in rest else nums[0]
        elif line.startswith("EXIT:") and current is not None:
            current["exit"] = int(line.split(":", 1)[1])
        elif "/" in line and "checks passed" in line and current is not None:
            nums = [int(n) for n in __import__("re").findall(r"\d+", line)]
            if nums:
                current["checks"] = nums[1] if len(nums) > 1 else nums[0]
                current["passed"] = nums[0]
    return {
        "source_log": str(log_path),
        "suite_count": len(files),
        "checks_total": sum(f["checks"] for f in files),
        "checks_passed": sum(f["passed"] for f in files),
        "all_exit_zero": all(f["exit"] == 0 for f in files),
        "suites": files,
    }


def main() -> int:
    started = time.perf_counter()
    results: dict = {
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "host": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "machine": platform.machine(),
            "cpu_count": os.cpu_count(),
            "cpu_affinity": sorted(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else None,
        },
    }
    print("== embedding benchmark ==")
    results["embeddings"], embedder = embedding_bench()
    print("== chunking / parser ==")
    results["chunking"] = chunking_bench()
    results["document_parser"] = parser_bench()
    print("== pipeline stages ==")
    results["claim_audit"] = claim_audit_bench(embedder)
    results["plagiarism_check"] = plagiarism_bench(embedder)
    results["writing_stubbed_llm"] = writing_bench(embedder)
    print("== native speed ==")
    results["native"] = native_bench()
    results["python_tests"] = tests_summary(Path("/tmp/opencode/py-tests.log"))
    results["elapsed_s"] = round(time.perf_counter() - started, 2)
    target = OUT / "results.json"
    target.write_text(json.dumps(results, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {target}")
    print(json.dumps({
        "cold_embed_ms": results["embeddings"]["cold_model_load_plus_first_embed_ms"],
        "batch_32_speedup": results["embeddings"]["batch_32_speedup"],
        "chunking_ms": results["chunking"]["median_ms"],
        "parser_ms": results["document_parser"]["median_ms"],
        "claim_audit_ms": results["claim_audit"]["median_ms"],
        "plagiarism_ms": results["plagiarism_check"]["median_ms"],
        "writer_ms": results["writing_stubbed_llm"]["writer"]["median_ms"],
        "native_version_release_ms": results["native"].get("version", {}).get("release", {}).get("median_ms"),
        "native_snapshot_debug_ms": results["native"].get("headless_snapshot", {}).get("debug", {}).get("median_ms"),
        "python_checks": f"{results['python_tests']['checks_passed']}/{results['python_tests']['checks_total']}",
    }, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
