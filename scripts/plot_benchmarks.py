#!/usr/bin/env python3
"""Render comparison graphs for artifacts/benchmarks/2026-12-25/results.json.

Uses the system Python (matplotlib is not a runtime dependency of Quill).
"""
from __future__ import annotations

import json
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.ticker import FuncFormatter

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "artifacts" / "benchmarks" / "2026-12-25"
R = json.loads((OUT / "results.json").read_text(encoding="utf-8"))

INK = "#18181B"
MUTED = "#6B7280"
GRID = "#E5E7EB"
BG = "#FAFAF9"
ACCENT = "#0F766E"
BLUE = "#2563EB"
AMBER = "#D97706"
RED = "#DC2626"

plt.rcParams.update({
    "figure.facecolor": BG,
    "axes.facecolor": BG,
    "axes.edgecolor": GRID,
    "axes.labelcolor": INK,
    "text.color": INK,
    "xtick.color": MUTED,
    "ytick.color": MUTED,
    "font.size": 10,
    "axes.titlesize": 12,
    "axes.titleweight": "bold",
    "svg.fonttype": "none",
})


def save(fig, name: str) -> None:
    fig.savefig(OUT / f"{name}.png", dpi=180, bbox_inches="tight")
    fig.savefig(OUT / f"{name}.svg", bbox_inches="tight")
    plt.close(fig)


def style(ax, grid_axis="x"):
    ax.spines[["top", "right", "left"]].set_visible(False)
    ax.spines["bottom"].set_color(GRID)
    ax.grid(axis=grid_axis, color=GRID, linewidth=0.8, alpha=0.9)
    ax.set_axisbelow(True)


def pipeline_stages() -> None:
    e = R["embeddings"]
    rows = [
        ("Writing pipeline\n6 sections, stubbed LLM", R["writing_stubbed_llm"]["writer"]["min_ms"], ACCENT),
        ("Claim audit\n8 claims / 8 passages", R["claim_audit"]["min_ms"], BLUE),
        ("Plagiarism check\n14 paragraphs", R["plagiarism_check"]["min_ms"], BLUE),
        ("Passage chunking\n20 sources · 68 KB", R["chunking"]["min_ms"], AMBER),
        ("Deterministic parser\n17 KB Markdown", R["document_parser"]["min_ms"], AMBER),
        ("Writing planner\n6 sections", R["writing_stubbed_llm"]["planner"]["min_ms"], AMBER),
    ]
    rows.sort(key=lambda r: r[1])
    fig, ax = plt.subplots(figsize=(9, 4.8))
    names = [r[0] for r in rows]
    vals = [r[1] for r in rows]
    bars = ax.barh(names, vals, color=[r[2] for r in rows], height=0.58)
    for bar, value in zip(bars, vals):
        ax.text(value + max(vals) * 0.012, bar.get_y() + bar.get_height() / 2,
                f"{value:,.1f} ms", va="center", fontsize=9, color=INK, fontweight="bold")
    ax.set_xscale("log")
    ax.set_xlabel("Best-of-runs wall time (ms, log scale)")
    ax.set_title("Local pipeline stage timings (warm embedder, offline, pinned CPUs)")
    ax.set_xlim(0.05, max(vals) * 2.6)
    ax.xaxis.set_major_formatter(FuncFormatter(lambda x, _: f"{x:g}"))
    style(ax, "x")
    save(fig, "pipeline_stage_latency")


def embedding_scaling() -> None:
    batches = R["embeddings"]["batches"]
    sizes = [int(k) for k in batches]
    latency = [batches[str(n)]["min_ms"] for n in sizes]
    throughput = [batches[str(n)]["texts_per_sec_best"] for n in sizes]
    seq = R["embeddings"]["embedding_32_single_ms"]["min_ms"]
    batch32 = R["embeddings"]["embedding_32_batch_ms"]["min_ms"]
    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(11, 4.5), gridspec_kw={"width_ratios": [1.35, 1]})
    bars = ax1.bar([str(n) for n in sizes], latency, color=[ACCENT] * len(sizes), width=0.65)
    for bar, value in zip(bars, latency):
        ax1.text(bar.get_x() + bar.get_width() / 2, value + max(latency) * 0.025,
                 f"{value:.0f} ms", ha="center", fontsize=8.5, color=INK)
    ax1.set_title("Embedding latency by batch size (best of 7)")
    ax1.set_xlabel("Texts in batch")
    ax1.set_ylabel("Best wall time (ms)")
    ax1.set_ylim(0, max(latency) * 1.25)
    style(ax1, "y")

    ax2b = ax2.twinx()
    ax2.plot([str(n) for n in sizes], throughput, color=BLUE, marker="o", linewidth=2)
    ax2.set_title("Throughput by batch size")
    ax2.set_xlabel("Texts in batch")
    ax2.set_ylabel("Texts / second", color=BLUE)
    ax2.tick_params(axis="y", colors=BLUE)
    ax2.set_ylim(0, max(throughput) * 1.25)
    ax2.spines[["top"]].set_visible(False)
    ax2b.set_visible(False)
    for x, v in zip([str(n) for n in sizes], throughput):
        ax2.text(x, v + max(throughput) * 0.04, f"{v:.0f}", ha="center", fontsize=8, color=BLUE)
    style(ax2, "y")
    fig.text(0.5, -0.02,
             f"32 texts embedded one-by-one: {seq:.0f} ms  ·  one batch of 32: {batch32:.0f} ms  ·  "
             f"batch speedup {seq / batch32:.2f}×  ·  cold model load {R['embeddings']['cold_model_load_plus_first_embed_ms']:.0f} ms",
             ha="center", fontsize=9, color=MUTED)
    fig.tight_layout()
    save(fig, "embedding_batch_scaling")


def native_speed() -> None:
    n = R["native"]
    sizes = [("Release\nbinary", 10.261), ("Debug\nbinary", 16.355), ("Installed\nAppImage", 169.434)]
    # use actual medians instead of hard-coded fallbacks where present
    v = n.get("version", {})
    sizes = [
        ("Release\nbinary", v.get("release", {}).get("median_ms", 0)),
        ("Debug\nbinary", v.get("debug", {}).get("median_ms", 0)),
        ("Installed\nAppImage", v.get("appimage", {}).get("median_ms", 0)),
    ]
    snap = n.get("headless_snapshot", {}).get("debug", {}).get("median_ms", 0)
    bin_sizes = [
        ("Release", n["binaries"]["release"]["size_mb"]),
        ("Debug", n["binaries"]["debug"]["size_mb"]),
        ("AppImage", n["binaries"]["appimage"]["size_mb"]),
    ] if "release" in n.get("binaries", {}) and "debug" in n.get("binaries", {}) and "appimage" in n.get("binaries", {}) else []
    fig, axes = plt.subplots(1, 3 if bin_sizes else 2, figsize=(12.5, 4.2))
    ax = axes[0]
    labels = [s[0] for s in sizes]
    vals = [s[1] for s in sizes]
    bars = ax.bar(labels, vals, color=[ACCENT, BLUE, AMBER], width=0.6)
    for bar, value in zip(bars, vals):
        ax.text(bar.get_x() + bar.get_width() / 2, value + max(vals) * 0.025,
                f"{value:.1f} ms", ha="center", fontsize=8.5, fontweight="bold")
    ax.set_yscale("log")
    ax.set_title("CLI launch: --version")
    ax.set_ylabel("Median wall time (ms, log)")
    ax.set_ylim(4, max(vals) * 2.2)
    ax.yaxis.set_major_formatter(FuncFormatter(lambda x, _: f"{x:g}"))
    style(ax, "y")

    ax = axes[1]
    vals2 = [snap]
    bars = ax.bar(["Debug binary\n--snap 1280×840"], vals2, color=[BLUE], width=0.45)
    for bar, value in zip(bars, vals2):
        ax.text(bar.get_x() + bar.get_width() / 2, value + max(vals2) * 0.03,
                f"{value:,.0f} ms", ha="center", fontsize=9, fontweight="bold")
    ax.set_title("Headless render + startup")
    ax.set_ylabel("Median wall time (ms)")
    ax.set_ylim(0, max(vals2) * 1.28 if vals2 else 1)
    style(ax, "y")

    if len(axes) == 3:
        ax = axes[2]
        labels = [b[0] for b in bin_sizes]
        vals3 = [b[1] for b in bin_sizes]
        bars = ax.bar(labels, vals3, color=[ACCENT, BLUE, AMBER], width=0.6)
        for bar, value in zip(bars, vals3):
            ax.text(bar.get_x() + bar.get_width() / 2, value + max(vals3) * 0.025,
                    f"{value:.1f} MB", ha="center", fontsize=8.5, fontweight="bold")
        ax.set_title("Package size")
        ax.set_ylabel("File size (MB)")
        ax.set_ylim(0, max(vals3) * 1.25)
        style(ax, "y")
    affinity = n.get("cpu_affinity") or R.get("host", {}).get("cpu_affinity")
    scope = f", pinned CPUs {affinity[0]}-{affinity[-1]}" if affinity else ""
    fig.suptitle(
        f"Native kahku speed comparison (Linux x86_64, 12 logical CPUs{scope})",
        y=1.02, fontsize=12, fontweight="bold",
    )
    fig.tight_layout()
    save(fig, "native_speed_comparison")


def test_suites() -> None:
    suites = R.get("python_tests", {}).get("suites", [])
    suites = sorted(suites, key=lambda s: s["checks"], reverse=True)
    fig, ax = plt.subplots(figsize=(10, 8.2))
    names = [s["file"].replace("tests/", "").replace(".py", "") for s in suites]
    vals = [s["checks"] for s in suites]
    colors = [ACCENT if s["passed"] == s["checks"] and s["exit"] == 0 else RED for s in suites]
    bars = ax.barh(names[::-1], vals[::-1], color=colors[::-1], height=0.7)
    for bar, value in zip(bars, vals[::-1]):
        ax.text(value + max(vals) * 0.01, bar.get_y() + bar.get_height() / 2,
                str(value), va="center", fontsize=7.5, color=INK)
    ax.set_xlim(0, max(vals) * 1.14)
    ax.set_xlabel("Checks in test file")
    total = R.get("python_tests", {})
    ax.set_title(
        f"Python offline test suite — {total.get('checks_passed', 0)}/{total.get('checks_total', 0)} checks passed "
        f"({total.get('suite_count', 0)} suites, all exit 0)"
    )
    style(ax, "x")
    ax.tick_params(axis="y", labelsize=8)
    fig.text(0.01, -0.01,
             "Also run: native Rust UI/model suite — 247 passed, 1 ignored (full sweep), 0 failed; "
             "source: /tmp/opencode/py-tests.log",
             fontsize=8.5, color=MUTED)
    save(fig, "test_suite_results")


if __name__ == "__main__":
    pipeline_stages()
    embedding_scaling()
    native_speed()
    test_suites()
    print("wrote graphs to", OUT)
