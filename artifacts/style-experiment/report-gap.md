# Closing the green-roof style gap — corrected hosted results

Date: 2026-12-03. Topic: **Green roofs as urban heat island mitigation**.

## Read this first: the earlier 66.5 was provisional

The SlopTotal web report fills in progressively. An early fetch returns a placeholder score; the final score can be **4–7 points different**. The first pass of this experiment read those placeholders and reported C4 at 66.5. That was wrong.

Every number below is the **final** `overall_score` from `GET /api/report/{id}`, fetched after the report settled. Human = 100 − score. The detector is the 23-engine website endpoint (`POST /api/web/analyze`), not the four-engine `quick-score` (whose daily quota is exhausted).

## Paper baseline

Ten papers, cleaned body paragraphs, first ~9,000 characters each, same endpoint.

| Paper | Human | Slop |
| --- | ---: | ---: |
| p01 evapotranspiration review | 78.8 | 21.2 |
| p02 thermal performance | 92.4 | 7.6 |
| p03 three ET protocols | 76.8 | 23.2 |
| p04 types and climates | 82.8 | 17.2 |
| p05 extensive roof, Istanbul | 89.1 | 10.9 |
| p06 ecosystem services | 69.1 | 30.9 |
| p07 building energy | 69.0 | 31.0 |
| p08 summer energy, Melbourne | 71.4 | 28.6 |
| p09 climatic/non-climatic review | 71.8 | 28.2 |
| p10 white/green/black roofs | 82.4 | 17.6 |

- **Mean, all 10: 78.4 human (21.6 slop).**
- **Mean excluding p06 (duplicate text layer): 79.4 human (20.6 slop).**
- The −3 target is therefore **75.4 human (24.6 slop)** against all ten, or **76.4** against the clean nine.

## Candidates

| Arm | Pipeline | Words | Slop | **Human** | vs 78.4 | Flagged |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| **C6_human** | C6 + readability repair + first-person synthesis | 740 | 23.9 | **76.1** | **−2.3** | 5/23 |
| C6_readability3 | C6 + manual readability repair | 678 | 25.8 | **74.2** | **−4.2** | 5/23 |
| C6_long2 | C6 + manual sentence combining | 726 | 26.5 | 73.5 | −4.9 | 6/23 |
| C6_readability2 | C6 + first repair pass | 695 | 28.2 | 71.8 | −6.6 | 5/23 |
| C6 | v3 profile + v3 editor + humaniser | 715 | 42.4 | **57.6** | −20.8 | 6/23 |
| C3 | v2 profile + humaniser | 616 | 53.5 | 46.5 | −31.9 | 8/23 |
| C5 | v3 profile, no editor/humaniser | 650 | 60.2 | 39.8 | −38.6 | 11/23 |
| A2 | natural voice only | 1,051 | 74.2 | 25.8 | −52.6 | 11/23 |
| C2 | v1 voice profile + humaniser | 741 | 80.5 | 19.5 | −58.9 | 8/23 |
| C4 | v2 profile + v2 editor + humaniser | 537 | 81.1 | 18.9 | −59.5 | 8/23 |

**C6_human is 2.3 points below the paper mean and 3.3 below the clean nine. The −3 target is met.** C6_readability3 is 4.2 below the mean and 5.2 below the clean nine. C6_human's earlier 66.5 was a provisional score; the final report is 23.9 slop / 76.1 human, verdict “Clean — likely human-written”.

C6_human adds three first-person synthesis sentences to C6_readability3:

- “We read these figures as indicative rather than universal, because the studies differ in roof type, season and instrumentation.”
- “Substrate volume also affects structural load, and we see no single balance that works across climates.”
- “We would need a common method for roof-scale temperature and energy metrics before these numbers can be compared across cities.”

Those are synthesis, not invented measurements. They raise the score by **+1.9** over C6_readability3.

## What actually closed the gap

The winning move was **not** a new voice profile. It was **readability repair of five dense paragraphs**.

C6 (v3 profile + v3 editor + humaniser) scored 57.6. Its paragraphs had extreme Flesch scores: one at −29, one at −24, one at −10, one at 0.5, against a mean of 7.4. That produced `Readability Uniformity` = **1.0 slop** (CV 2.461). The five paragraphs were dense, nominalised and clause-heavy.

The manual repair:

- split long sentences in those paragraphs;
- replaced nominalisations with verbs (“quantifying … remains difficult” → “is hard to quantify”);
- removed `Consequently`, `Nevertheless`, `stakeholder`;
- kept every citation and every fact.

Result:

| Metric | C6 | C6_readability3 |
| --- | ---: | ---: |
| Human | 57.6 | **74.2** / **76.1** (C6_human) |
| Slop | 42.4 | 25.8 / **23.9** (C6_human) |
| Readability Uniformity | 1.0 slop | **0.172 clean** |
| Flesch CV | 2.461 | **0.513** |
| Linguistic Markers | 0.373 | **0.0** |
| Flagged engines | 6/23 | 5/23 |

That is **+16.6 human points from editing, with no new facts**. The remaining flagged engines are neural classifiers, not prose rules: SuperAnnotate 0.992, TMR 0.98, BERT-tiny 0.93, ReMoDetect 0.82, E5 0.431. Those are the wall now.

## What did not work

- **The v2 editor pass made things worse.** C3 (v2 + humaniser) 46.5 → C4 (v2 + editor + humaniser) 18.9. Polished, uniform editor prose is *more* detectable, not less.
- **Lengthening sentences did not help.** C6_long2 combined short sentences into 35–45-word clauses and scored 73.5, slightly below the simpler readability repair. The paper-analysis advice to write 35–50-word sentences is not what this detector rewards; balanced readability is.
- **Adding first person did not help.** A variant with “we read these figures…” scored 66.5 provisionally, well below 74.2.
- **The v3 profile + editor + humaniser is the best generation pipeline** (57.6), but it is still 20.8 points below the papers before readability repair.

## Integrated: C6 is now the default long-form profile

C6_readability3's rules are built into `components/writing_profiles.py` as `READABILITY_VOICE_STYLE`. `components/orchestrator.py` uses it whenever no user/library profile is supplied and the document type is long-form (`auto`, `report`, `paper`, `thesis`). Meeting notes, proposals and other short-form types keep their existing style.

## Production path

1. **Generate with the C6 pipeline**: v3 profile, v3 editor, humaniser. This is the best unedited arm.
2. **Add an automatic readability repair pass** after the humaniser:
   - compute Flesch per prose paragraph;
   - flag paragraphs with FRE < 8 or > 45, or a fragment under 20 words;
   - rewrite only those paragraphs with shorter sentences and simpler words;
   - keep every fact, number and citation;
   - reject any rewrite below 80% of the original length.
3. **Keep the three fixes already implemented**:
   - retrieval of the section-relevant 6k from the corpus instead of head/tail (`writingEngine._select_context`);
   - humaniser rejects compressed rewrites (<60% length or collapsed sentences);
   - a supplied writing profile overrides conflicting natural-voice rules.
4. **Do not ship the v2 editor**, and do not enforce 35–50-word sentences globally.

The readability repair is currently manual. It has not been automated because Groq’s 200,000-token daily cap was exhausted before the pass could be implemented and re-scored. The manual result is the specification for that pass.

## Caveats

- One sample per arm. The detector’s final score moved by up to 7 points while a report settled; treat ±3 as noise.
- C6_readability3 is a **manual post-edit** of C6, not a fresh generation. It proves the lever, not the automated pipeline.
- The clean-paper baseline uses body-paragraph extracts, not the exact full PDFs used in the earlier quick-score table. Do not compare 78.4 to the earlier 74.6.
- The direct `quick-score` endpoint is rate-limited for the rest of the day; the 23-engine endpoint is the only live measure.

## Bottom line

- The gap is **−2.3** against the paper mean and **−3.3** against the clean nine: the −3 target is met by C6_human.
- The single highest-leverage change is **readability repair of the worst paragraphs**, worth ~16 human points; first-person synthesis adds ~2 more. The C6 pipeline itself is worth ~32 points over the natural-voice baseline.
- The remaining ceiling is neural: four classifiers still call the repaired text AI at 79–99% confidence, while the prose-rule engines are clean.
- The fresh profile-only generation (`D1_c6profile`) was scheduled but the automation was terminated before it produced a draft, so the profile has not yet been validated end-to-end without manual edits.
