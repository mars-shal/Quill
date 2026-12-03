# Green-roof voice experiment — hosted rescore

Date: 2026-12-03. Topic: **Green roofs as urban heat island mitigation**.

Detector: SlopTotal `POST /api/quick-score` (6 engines). Human = 100 − slop.
Source baseline: **10 papers**, mean human **74.61**.

Both arms used the same **131,222-character corpus**, 38 relevant pages, quality 0.927, same plan, same model (`openai/gpt-oss-120b`). The only difference is the style instruction.

| Arm | Style | Humaniser | Words | Slop | **Human** | vs papers | Coverage | Writing time | Reward | Loss |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **A2 natural** | natural voice only | off | 1,096 | 38.3 | **61.7** | −12.9 | 100% | 137 s | 0.755 | 24.5% |
| **C2 voice** | natural + LLM voice profile | on (0.3) | 771 | 35.2 | **64.8** | −9.8 | 100% | 312 s | 0.7542 | 24.58% |

## What the hosted numbers say

- The voice profile improves the detector score by **+3.1 human points** (61.7 → 64.8). That is the first hosted evidence in its favour.
- It closes part of the gap to the papers: −12.9 becomes −9.8. It does not close it.
- The gain is not free: C2 is **325 words shorter** (771 vs 1,096) and takes **2.3× longer** to write (312 s vs 137 s).
- On the speed-weighted reward the two are effectively tied (0.755 vs 0.7542); the human gain is offset by the extra time and shorter output.
- One sample per arm. A 3.1-point difference is not enough to call a trend; detector noise moves more than that with length and chunking.

## C2's humaniser

- local risk 0.46 → 0.37, one round, 5 paragraphs.
- The humaniser engaged this time (threshold 0.3) but only moved the local score by 0.09; the hosted score still sits at 35.2 slop.

## Earlier runs, for context

| Run | Words | Hosted human | Note |
| --- | ---: | ---: | --- |
| Papers | 3.4k–14k | 74.6 | source baseline |
| A baseline (full research) | 1,071 | 61.9 | natural voice |
| B numeric card | 861 | 19.1 | aggregate metric card |
| C voice, first attempt | — | — | research failed (0 pages), excluded |
| A2 natural (this run) | 1,096 | 61.7 | same corpus as C2 |
| C2 voice (this run) | 771 | 64.8 | same corpus as A2 |

## Conclusion

- **Numeric style cards are dead.** B's 19.1 makes that unambiguous.
- **The LLM voice profile is mildly positive** (+3.1 hosted), unlike the numeric card. It is the better style-transfer mechanism.
- It is not yet a clear product win: shorter output and 2.3× writing time offset the detector gain. The next test should hold length and time constant, or score per 1,000 words, before adopting it.

## Artifacts

- `A2_natural.md`, `C2_voice.md` — the scored texts
- `scores.json` — raw scores, word counts, timings, gates
- `corpus.json` — the shared research corpus
- `voice_profile.txt` — the profile used by C2
