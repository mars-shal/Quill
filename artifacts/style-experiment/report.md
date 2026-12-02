# Green-roof style experiment — generation vs source papers

Date: 2026-12-02. Topic: **Green roofs as urban heat island mitigation**.

Source baseline: **10 open-access papers**, mean SlopTotal 25.39, mean human score **74.61** (range 70.5–77.5).

Detector: SlopTotal `POST /api/quick-score` (hosted, no key; 0–100, higher = more AI). Human = 100 − slop.

## Headline

| Arm | Style profile | Humaniser | Words | Slop | Human | vs papers | Loss | Reward | Time |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A baseline | none | off | 1,071 | 38.1 | 61.9 | −12.7 | 26.33% | 0.7367 | 625 s |
| B styled | papers | on (skipped) | 861 | 80.9 | 19.1 | −55.5 | 52.52% | 0.4748 | 716 s |
| Papers | — | — | 3,413–14,165 | 25.4 | 74.6 | — | — | — | — |

**Result: the style card made the prose worse, not better.** Copying the papers' surface metrics (0 contractions, 83.5 punctuation marks per 1,000 words, 17-word sentences) pushed the writer into dense academic register; SlopTotal moved from 38.1 to 80.9. The natural-voice baseline stayed closer to the papers.

## Timings, throughput and the longest stage

| Arm | Research | Writing | Total | Longest stage | RX avg | TX avg | Corpus | Pages | Quality | Coverage |
| --- | ---: | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 362 s | 253 s | 625 s | **research** (58%) | 1.132 Mbps | 0.124 Mbps | 87,093 chars | 15 | 0.855 | 8/8 |
| B | 403 s | 298 s | 716 s | **research** (56%) | 1.001 Mbps | 0.112 Mbps | 61,621 chars | 14 | 0.826 | 8/8 |

- Research was the longest phase in both arms. Writing was second, and the single longest model call was **112 s** (one section); the rest sat between 19 s and 80 s.
- Groq's on-demand tier is **8,000 TPM**, not the 6,000 in `.env`. Rate-limit backoffs of 28 s, 16 s, 9 s and 1 s added roughly **54 s** to the writing phase.
- RX is low because most wall time is LLM latency and local embedding, not page downloads. The largest download burst is the research phase (1.1 Mbps average over the whole run).

## Loss and the bandit update

```
reward = 0.60 * human/100 + 0.30 * coverage + 0.10 * (1 - min(1, seconds/1800))
loss   = 1 - reward
```

- A: reward 0.7367, **loss 26.33%**.
- B: reward 0.4748, **loss 52.52%**.
- Regret of choosing B over A: **26.19 reward points** (26.19%).
- Next arm to spend a run on: **A baseline**.

With one observation per arm the two-armed bandit's expected policy gradient is zero by construction (`mean advantage = 0`, `p = 0.5`); the useful number is the regret above, not a policy-gradient loss. Two samples cannot support a stronger RL claim.

## Why B's humaniser did not run

- B's local screen said **0.414** (threshold 0.5) → `skipped: below threshold`, 0 rounds, 0 paragraphs.
- SlopTotal scored the same text **80.9**. The local heuristic and the hosted detector disagree by 67 points, so the correction pass that was supposed to help never fired.

## Source papers

| Paper | Words | Slop | Human |
| --- | ---: | ---: | ---: |
| The role of evapotranspiration in green roofs: a review of modelling | 14,165 | 23.5 | 76.5 |
| Thermal performance of green roofs | 3,413 | 23.2 | 76.8 |
| Evapotranspiration evaluation using three protocols on a large green | 7,447 | 28.1 | 71.9 |
| Temperature and cooling demand reduction by green-roof types | 5,981 | 23.1 | 76.9 |
| Investigation of thermal benefits of an extensive green roof | 5,597 | 24.1 | 75.9 |
| Quantifying the Benefits and Ecosystem Services Provided by Green Ro | 10,862 | 29.5 | 70.5 |
| A comprehensive study of the impact of green roofs on building energ | 4,814 | 29.5 | 70.5 |
| Simulation-Based Study on the Effect of Green Roofs on Summer Energy | 10,555 | 27.1 | 72.9 |
| Systematic review of the climatic and non-climatic benefits of green | 12,879 | 23.3 | 76.7 |
| Economic comparison of white, green, and black flat roofs in the Uni | 8,900 | 22.5 | 77.5 |

## Notes

- Budget: `variant=fast` (8-page research cap), gap research off, 8 sections. A deep run would use ~32 pages and take longer.
- Detector scores move with text length and chunking; the two generated reports are 861–1,071 words, the papers 3.4k–14k.
- The style card is included verbatim in `style_profile.txt` next to this report.


## Post-hoc: forcing the humaniser on B

The run's local screen said 0.414, under the 0.5 threshold, so B's humaniser skipped. Re-running it on B with threshold 0.35:

- local risk **0.414 → 0.281**, one round, 3 paragraphs rewritten, 2.9–8.6 s.
- SlopTotal could not be re-scored: the hosted API returned **429** on five retries after the experiment's request volume.

So the humaniser does what it says on the local measure — it just never fired in the arm, and the local measure disagrees with the hosted detector by 67 points on this text.

## Interpretation

- **Copying aggregate style metrics did not transfer.** The card asked for 17-word sentences, zero contractions and 83.5 punctuation marks per 1,000 words. The writer produced dense, dash-and-semicolon-heavy academic prose that SlopTotal scored at 80.9. The baseline's natural-voice prompt (short sentences, contractions, varied rhythm) scored 38.1.
- **Both arms are below the papers.** Baseline 61.9 vs papers 74.6 (−12.7); styled 19.1 (−55.5). The fast research budget (8 pages) and 861–1,071-word outputs are part of that gap; the papers are 3.4k–14k words.
- **The detector screen needs recalibration.** The humaniser's 0.5 threshold is above the 0.414 it assigns to text SlopTotal calls 80.9. A threshold near 0.3 would have fired.

## What to try next

1. Run arm A again (the bandit's choice) with the full `balanced` research budget and 8 sections; compare at equal length.
2. Replace the numeric style card with **2–3 short excerpts** from the papers plus the natural-voice rules, rather than aggregate punctuation/length targets.
3. Lower `QUILL_HUMANIZE_THRESHOLD` to ~0.3, or calibrate it against SlopTotal on a labelled set, before trusting the humaniser.
4. Re-score with `/api/analyze` (23 engines) once the queue clears, not only `quick-score`.
