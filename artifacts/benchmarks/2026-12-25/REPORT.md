# kahku offline tests, pipeline benchmark & speed comparison

**Date:** 2026-12-25  
**Host:** Linux 6.8 x86_64 · 12 logical CPUs · Python 3.14.3  
**Affinity for timing run:** CPUs 8–11 (`taskset -c 8-11`), shared host under heavy load (load average ~17–19 during the run).

All numbers below are local/offline. No network, API keys, or remote LLM calls were used. Absolute wall times on this shared machine are noisy; the **best-of-runs** values are used for comparisons and the JSON keeps every raw run.

## Tests

| Suite | Result |
|---|---:|
| Python offline tests (`tests/test_*.py`, 32 files) | **1004 / 1004 checks passed**, all exit 0 |
| Native Rune tests (`cargo test --bin quill-native`) | **247 passed, 1 ignored, 0 failed** (full-sweep audit is `#[ignore]`) |

Total passing automated checks/tests: **1251**. Full Python output is in [`python-tests.log`](python-tests.log); per-suite counts are in [`results.json`](results.json) and [`test_suite_results.png`](test_suite_results.png).

Largest Python suites: `test_searxng` (276 checks), `test_regressions` (153), `test_drift` (71), `test_safety` (47), `test_writing` (39).

Reproduce tests:

```bash
for f in tests/test_*.py; do uv run --frozen python "$f"; done
(cd native && cargo test --bin quill-native)
```

## Pipeline benchmark

| Stage | Workload | Best wall | Median wall |
|---|---|---:|---:|
| Embedding cold load | ONNX model load + first embed | **1208 ms** | — |
| Embedding batch 1 | 1 text | **8.5 ms** | 11.2 ms |
| Embedding batch 8 | 8 texts | **48.8 ms** | 57.5 ms |
| Embedding batch 32 | 32 texts | **212.5 ms** | 271.6 ms |
| Embedding batch 64 | 64 texts | **444.5 ms** | 481.7 ms |
| Sequential embedding | 32 calls to `embed_one` | **348.9 ms** | 382.4 ms |
| One batched call | 32 texts, batch 32 | **212.5 ms** | 271.6 ms |
| Passage chunking | 20 sources · 68,540 chars → 20 passages | **46.3 ms** | 50.2 ms |
| Deterministic parser | 17 KB Markdown → 13 sections | **41.5 ms** | 42.1 ms |
| Claim audit | 8 claims · 8 passages · warm embedder | **346.2 ms** | 347.9 ms |
| Plagiarism document check | 14 paragraphs · warm embedder | **404.7 ms** | 476.6 ms |
| Writing planner | 6 sections (stubbed model) | **0.13 ms** | 0.17 ms |
| Writing writer | 6 sections, stubbed LLM, warm embedder | **708.8 ms** | 941.7 ms |

**Key comparison:** batching 32 embedding calls is **1.64× faster** than embedding them one-by-one (`348.9 ms → 212.5 ms`), and reaches **~150 texts/sec** at batch 32. At batch 64 throughput is **~144 texts/sec**. The cold model load (~1.2 s) is the one-time cost before warm batching.

`writing_stubbed_llm` exercises `WritingEngine.planner` and `WritingEngine.writer` with a deterministic fake LLM and the real local embedder; all 6 sections were written, 0 placeholders. This measures kahku's local pipeline overhead, not model generation time.

## Native speed comparison

| Metric | Release binary | Debug binary | Installed AppImage |
|---|---:|---:|---:|
| CLI startup `--version` (median) | **16.0 ms** | **19.3 ms** | **120.4 ms** |
| CLI startup best-of-7 | 12.4 ms | 16.1 ms | 114.3 ms |
| Binary / bundle size | 122.7 MB | 189.8 MB | 327.3 MB |
| Headless render + startup (`--snap 1280×840`) | n/a in release profile | **2555 ms** median (best 1880 ms) | n/a |

Notes:
- The AppImage adds ~100 ms of mount/extraction startup versus the standalone release binary for a CLI invocation.
- Headless `--snap` is a debug-tooling build feature; the release binary ships the app UI without the headless devtools flags, so this row uses the debug binary.
- AppImage bundles the rebuilt Python sidecar and SearXNG/sidecar resources, hence the 327 MB artifact size.

## Graphs

- [`pipeline_stage_latency.png`](pipeline_stage_latency.png) / [`.svg`](pipeline_stage_latency.svg)
- [`embedding_batch_scaling.png`](embedding_batch_scaling.png) / [`.svg`](embedding_batch_scaling.svg)
- [`native_speed_comparison.png`](native_speed_comparison.png) / [`.svg`](native_speed_comparison.svg)
- [`test_suite_results.png`](test_suite_results.png) / [`.svg`](test_suite_results.svg)

## Reproduce

```bash
# Tests
for f in tests/test_*.py; do uv run --frozen python "$f"; done
(cd native && RUSTUP_TOOLCHAIN=1.99.1 cargo test --bin quill-native)

# Benchmarks (pinned CPUs for steadier numbers)
taskset -c 8-11 .venv/bin/python scripts/benchmark_pipeline.py
python3 scripts/plot_benchmarks.py
```

Raw data: [`results.json`](results.json) · pipeline log: [`pipeline-benchmark.log`](pipeline-benchmark.log) · Python test log: [`python-tests.log`](python-tests.log).

## Observations

1. The writing path's local overhead is dominated by local embedding calls (context selection/grounding + plagiarism/claim checks), not planning.
2. Claim audit and plagiarism checks are sequential `embed_one` loops in the current code; batching passage/claim embeddings in those stages is the clearest next optimization opportunity (the measured 1.64× batch-32 speedup is directly applicable).
3. The first local embedding request costs ~1.2 s because the ONNX model session loads lazily; keeping the model warm cuts embedding latency to ~8–11 ms for a single text.
4. The shared desktop was heavily loaded during runs, so wall times fluctuated (raw `runs_ms` are retained in `results.json`); relative comparisons and the batch-vs-sequential test were interleaved to reduce drift.
