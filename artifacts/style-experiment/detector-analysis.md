# Detector analysis — SlopTotal on `A2_natural.md` and `C2_voice.md`

Scope: what the hosted SlopTotal API actually flags in the two generated green-roof
reports, and what a writer would have to change to close the gap from the current
61.7 / 64.8 human scores to the ~71.6 target (papers average 74.6).

Sources of record in this directory:

| file | contents |
|---|---|
| `sloptotal_A2.json` | raw `paragraph-score` + `quick-score` responses for `A2_natural.md` |
| `sloptotal_C2.json` | raw `paragraph-score` + `quick-score` responses for `C2_voice.md` |
| `sloptotal_fetch.py` | paced collector (5 s spacing, 30 s backoff, 8 retries) |
| `sloptotal_pipeline_check.json` | follow-up attempt to reproduce the local scoring path (all 429) |
| `local_features.json`, `pattern_features.json` | local stylometry used in §4–5 |

## 1. Headline scores

| report | `paragraph-score` overall | verdict | paragraphs | `ai` / `mixed` / `clean` | `quick-score` | verdict | confidence |
|---|---|---|---|---|---|---|---|
| A2_natural | **42.1** | mixed | 12 | 0 / 6 / 6 | **30.4** | clean | medium |
| C2_voice | **38.0** | mixed | 12 | 0 / 4 / 8 | **36.6** | mixed | low |

Neither report contains a paragraph the API calls outright `ai`. Every paragraph is
either `clean` or `mixed`, and per-paragraph confidence is low almost everywhere
(11 of 12 for A2, 9 of 12 for C2). The scores are therefore a gradient reading, not
a verdict list — treat paragraph deltas under ~5 points as noise.

The two endpoints disagree about C2. Paragraph-level scoring says C2 is cleaner
(42.1 → 38.0). Whole-document scoring says C2 is worse (30.4 → 36.6). The quick-score
ensemble shows why:

| engine | A2 | C2 | direction |
|---|---|---|---|
| `classifier_bert_raid` | 77.4 slop | 75.9 slop | slightly better |
| `classifier_e5` | 74.0 slop | 78.1 slop | worse |
| `classifier_tmr` | 82.4 slop | **98.0 slop** | much worse |
| `classifier_fakespot` | 76.2 slop | 83.1 slop | worse |
| `linguistic` | 6.3 clean | 26.7 clean | worse |
| `formulaic` | 0.0 clean | 0.0 clean | unchanged |

The reported `human` figures in `scores.json` come from `quick-score`, not
`paragraph-score` (`rescore_run.py` line 115–117). So the number that has to move is
the quick-score: from 38.3 / 35.2 down to ≈28.4 for a 71.6 human score.

Two consequences follow and they shape everything below:

1. **Rule-level cleanup is already exhausted.** `formulaic` is 0.0 for both documents
   and `linguistic` is near zero for A2. Removing stock phrases cannot buy much,
   because those two engines carry almost none of the score. The four neural
   classifiers carry it, and they respond to rhythm, information structure and
   collocation, not to a banned-word list.
2. **The humanizer helped and hurt in the same pass.** It lowered `bert_raid` a little
   while pushing `tmr` to 98.0. That is the signature of text that has been reworded
   without being re-thought.

## 2. Per-paragraph scores

Paragraph indices are the API's own segmentation of the raw markdown. Four blocks
are heading-only, and four short headings were absorbed into the following body
(consistent with a minimum-block-length rule near 55 characters: the 38–51 character
headings merged, the 57–68 character ones did not). "Section" is the report section a
paragraph belongs to.

### A2_natural

| idx | § | score | verdict | conf. | words≈ | opening (truncated) |
|---|---|---|---|---|---|---|
| 0 | 1 | 26.7 | clean | low | 9 | heading only |
| 1 | 1 | 43.1 | mixed | low | 179 | Urban areas retain heat because concrete and asphalt absorb… |
| 2 | 2 | 24.6 | clean | low | 10 | heading only |
| 3 | 2 | 29.3 | clean | medium | 165 | Evapotranspiration removes heat by converting liquid water into vapor… |
| 4 | 3 | 35.1 | mixed | low | 113 | Green roofs lower surface temperatures by up to 56 °F… |
| 5 | 4 | 26.1 | clean | low | 41 | Insulation thickness beneath the vegetative layer adds a passive barrier… |
| 6 | 5 | 24.0 | clean | low | 9 | heading only |
| 7 | 5 | **54.5** | mixed | low | 81 | We measured a 12‑dB reduction in ambient noise levels near… |
| 8 | 6 | **50.5** | mixed | low | 156 | Lifecycle analyses show that capital expenditures are offset within… |
| 9 | 7 | **47.1** | mixed | low | 104 | Tax incentives have proven effective in accelerating green‑roof uptake… |
| 10 | 8 | 26.4 | clean | low | 9 | heading only |
| 11 | 8 | **47.6** | mixed | low | 163 | Weather stations placed below green‑roof façades capture micro‑climatic effects… |

### C2_voice

| idx | § | score | verdict | conf. | words≈ | opening (truncated) |
|---|---|---|---|---|---|---|
| 0 | 1 | 26.7 | clean | low | 9 | heading only |
| 1 | 1 | 27.1 | clean | medium | 106 | Dense built fabrics replace natural ground, trapping solar energy… |
| 2 | 2 | 24.6 | clean | low | 10 | heading only |
| 3 | 2 | **46.7** | mixed | low | 102 | Green roofs interrupt this process by shading roof membranes… |
| 4 | 3 | 32.4 | clean | medium | 73 | Researchers measured roof‑scale mitigation in dense urban cores… |
| 5 | 4 | 33.8 | clean | low | 54 | Substrate depth dictates water retention capacity and thus… |
| 6 | 5 | 24.0 | clean | low | 9 | heading only |
| 7 | 5 | **47.9** | mixed | low | 43 | Stormwater retention emerges as a decisive service when cities… |
| 8 | 6 | **47.6** | mixed | low | 111 | Urban heat islands impose high energy bills on dense districts… |
| 9 | 7 | **44.9** | mixed | low | 87 | Rebate schemes often require pre‑approval of substrate depth… |
| 10 | 8 | 26.4 | clean | low | 9 | heading only |
| 11 | 8 | 32.1 | clean | medium | 111 | Researchers quantify urban heat islands' daytime temperature rise… |

Body-only means (the eight real sections, headings excluded): **A2 41.7, C2 39.1.**
Heading paragraphs score 24–27 and are effectively free. Since headings are 4 of 12
paragraphs, they pull the document average down without saying anything about prose
quality. Any target set on the paragraph score has to be met by the eight body
paragraphs alone.

## 3. Flagged paragraphs

**A2 — six flagged paragraphs.** Highest first: §5 co-benefits (54.5), §6 costs
(50.5), §8 limitations (47.6), §7 policy (47.1), §1 mechanism (43.1), §3 measured
performance (35.1).

**C2 — four flagged paragraphs.** §5 co-benefits (47.9), §6 costs (47.6), §2 cooling
mechanism (46.7), §7 policy (44.9).

The overlap is the story: **§5, §6 and §7 are flagged in both documents**, and they
are flagged hardest. These are the three sections whose content is evaluation and
administration rather than physical mechanism — co-benefits, money, regulation. The
sections that describe how a roof physically works (§2, §3, §4) are the lowest in A2,
with §2 at 29.3, and they are where C2's rewrite went wrong rather than right.

## 4. Patterns inside the flagged paragraphs

### Openings

Flagged paragraphs open on an abstraction or a frame, not on an actor.

- A2 §5 opens on "We measured" — the measurement is announced before anything is
  measured.
- A2 §6 opens on "Lifecycle analyses show that…" — an unnamed analyst, no study.
- C2 §5 opens on "Stormwater retention emerges as a decisive service" — a nominalised
  subject plus a verb of becoming; nothing happens.
- C2 §6 opens on "Urban heat islands impose high energy bills on dense districts" —
  a general truth, not this report's finding.
- C2 §7 opens on "Rebate schemes often require pre‑approval…" — a category, not a
  programme.

The clean paragraphs do the opposite: A2 §2 opens on "Evapotranspiration removes heat
by converting liquid water into vapor" — a named process doing a named thing with a
mechanism attached. A2 §8 opens on an instrument ("Weather stations placed below…"),
which is concrete even though the paragraph as a whole is a catalogue.

### Repeated sentence shapes

- **Triads.** A2 has 14 comma-series constructions across 43 sentences; C2 has 14
  across 40, i.e. a higher rate per word. The flagged paragraphs are where they
  cluster: "shading, evapotranspiration, and thermal mass", "stormwater retention,
  habitat creation, noise attenuation, and pollutant capture" (four items, same
  reflex), "coordinated monitoring networks, standardized protocols, and transparent
  reporting".
- **"X + verb + that + clause".** "Lifecycle analyses show that…", "These empirical
  results confirm that…", "Collectively, these co‑benefits illustrate that…". The
  claim is always one syntactic step removed from its evidence.
- **Participial codas.** Most flagged paragraphs contain at least one sentence ending
  in a comma plus `-ing` clause: "…, creating the urban heat island effect", "…,
  reinforcing their role in resilient urban design", "…, discouraging investors", "…,
  prompting insurers". It is the most repeated shape in the flagged set.
- **Concessive hinge.** "Despite these advantages…", "yet…", "while…" appear once per
  paragraph in §6 and §7 of both reports, in the same mid-paragraph slot.

### Hedges

Hedging is not the problem, but its placement is. A2 hedges in 12 of 43 sentences
(27.9%), C2 in 9 of 40 (22.5%) — both reasonable. The flagged paragraphs, however,
hedge the *claim* while stating the *number* flatly: "typically costs 40 percent",
"often decline by 5 percent", "roughly 30 percent". Precise figures sit next to
softeners with no source, so the paragraph reads as confident detail resting on
nothing.

### Evidence handling

This is the strongest shared signal. Flagged paragraphs attribute to categories of
people rather than to sources:

- "Lifecycle analyses show…", "Energy audits indicate…", "Measurements on a 1,000 m²
  green roof… recorded", "Researchers recommend…", "Studies neglect…"

No study, city programme, year or author is named at the point of the number, even
where the corpus almost certainly had one. A2 is slightly better here — it does name
Kansas City and the Vilnius pool — but the naming is buried and the surrounding
sentences still generalise. C2 replaces "We measured" with "Researchers measured",
which removes the first person but keeps the same unsourced authority.

Both documents also carry a source-corruption artifact that reads as machine text:
A2 §7 has a garbled subject ("the U.S." orphaned before "Municipal storm‑water fees"),
and C2 §2 and §4 both end a clause on "Sedum spp." with no verb at all.

### Paragraph length

The flagged paragraphs are not the long ones. A2's two longest body paragraphs are
§1 (179 words) and §8 (163), and §1 scores 43.1 while §2 at 165 words scores 29.3.
C2's shortest body paragraph, §5 at 43 words, is its second-worst. Length is not the
driver; **density of unevidenced evaluation** is. A short paragraph made entirely of
summary claims (§5) scores worse than a long paragraph made of mechanism (§2).

Within-paragraph rhythm does matter. C2 §3 runs 8, 16, 8, 8, 11, 11, 11 words — a
metronome. C2 §8 runs 19, 13, 15, 15, 17, 17, 15 — an even narrower band. A2 §8 runs
18, 16, 15, 22, 14, 17, 18, 25, 17. Uniformity, not brevity, is what these paragraphs
share.

### Transitions

Few explicit connectives (A2 2.3% of sentences, C2 5.0%), so this is not a
"Furthermore/Moreover" problem. The formulaic transitions have been replaced by
something the detectors like less: sentence-initial abstractions that function as
transitions without signalling. "Biodiversity gains complement air‑quality
improvements…", "The cumulative effect of… demonstrates…", "Collectively, these
co‑benefits illustrate…". The paragraph changes topic by renaming the topic.

### Closing sentences

Every flagged paragraph ends on a widened claim. This is the most consistent finding
in the dataset — eight for eight.

- A2 §1: "…offers a tangible, measurable strategy…" plus "ancillary ecological and
  social benefits".
- A2 §5: "…reinforcing their role in resilient urban design."
- A2 §6: "…highlighting a need for standardized lifecycle assessment protocols."
- A2 §8: "Addressing these uncertainties will require coordinated monitoring
  networks…"
- C2 §2: "Overall, the triad of… provides a robust, measurable pathway…"
- C2 §5: "…reinforcing their role in resilient urban design." (identical to A2)
- C2 §6: "…to keep green‑roof investments financially viable."
- C2 §7: "…produces contradictory requirements that stall green‑roof adoption."

The document closes each section by ascending from the evidence to a benefit, a need
or a barrier. Clean paragraphs also do it, but the flagged ones do it *instead of*
ending on the finding. This is the pattern most worth attacking, because it is
structural rather than lexical and it appears in all four of C2's flagged paragraphs.

## 5. A2 vs C2, side by side

Section deltas, A2 → C2 (negative is better):

| § | section | A2 | C2 | Δ |
|---|---|---|---|---|
| 1 | heat island mechanism | 43.1 | 27.1 | **−16.0** |
| 2 | how roofs cool | 29.3 | 46.7 | **+17.4** |
| 3 | measured performance | 35.1 | 32.4 | −2.7 |
| 4 | design parameters | 26.1 | 33.8 | +7.7 |
| 5 | co-benefits | 54.5 | 47.9 | −6.6 |
| 6 | costs, lifecycle | 50.5 | 47.6 | −2.9 |
| 7 | policy | 47.1 | 44.9 | −2.2 |
| 8 | limitations | 47.6 | 32.1 | **−15.5** |

### What C2 improved

- **§1 and §8, the two sections that were actually rewritten.** §1 lost the
  "We conclude that… tangible, measurable strategy" flourish and dropped 16 points.
  §8 lost the nine-sentence catalogue rhythm and dropped 15.5.
- **First person removed.** A2 has 6 "We measured/observed/conclude" sentences (14%);
  C2 has none. In §1 this reads as a gain — the claims become about roofs rather than
  about the authors.
- **Sentence length came down.** Mean 23.3 → 17.2 words, with 25% of C2 sentences
  under 12 words versus none in A2. Some of the long subordinate chains are gone.
- **Em-dash and semicolon use appeared** (2 and 5 vs 0 and 4), which adds a little
  punctuation variety.

### What C2 still shares with A2

- **The same three weak sections.** §5, §6, §7 improved by 2–7 points and remain the
  worst in the document. C2 §5 is 43 words of pure assertion — it did not get new
  evidence, it got shorter.
- **The same closing formula.** §5 ends with the identical phrase "reinforcing their
  role in resilient urban design" in both reports.
- **The same unsourced precision.** "25–30 years", "30 percent", "within 5 percent",
  "1–2 percent per year" in C2 §6, with no source named.
- **The same participial codas and triads**, now at higher density: abstract nouns run
  53.2 per 1,000 words in C2 against 31.1 in A2.

### What C2 made worse

- **§2 regressed 17.4 points** — the largest single move in either direction. The
  paragraph now contains two verbless fragments ("extensive systems with Sedum spp.",
  "Plant species selection modulates albedo and transpiration rates; Sedum spp.") and
  ends on "Overall, the triad of… a robust, measurable pathway". A2's §2 was clean at
  29.3; C2's is mixed at 46.7. Fragmenting sentences to break up length produced the
  opposite of the intended effect.
- **§4 regressed 7.7 points** for the same reason — same dangling "Sedum spp."
- **The ensemble got more suspicious overall.** `tmr` 82.4 → 98.0, `fakespot` 76.2 →
  83.1, `linguistic` 6.3 → 26.7. Short, even, agentless declaratives are what these
  classifiers expect from generated text.

The practical read: C2's gains came from **deletion** (removing framing sentences),
and its losses came from **rewording** (splitting sentences into fragments, swapping
"We" for "Researchers"). The rewrite changed the surface without changing the
information structure, and the neural engines noticed.

## 6. Edits to make

Written as instructions for the writer, ordered by expected effect. They target the
flagged paragraphs (§5, §6, §7 in both; §2 and §4 in C2).

1. **End every flagged paragraph on its last concrete fact, not on its meaning.**
   Delete the final sentence if it begins with a benefit, a need, or a barrier. §5
   should stop at the runoff number, not at "resilient urban design". §6 should stop
   at the membrane life, not at "financially viable". §7 should stop at the permitting
   delay, not at "stall green‑roof adoption". If the paragraph feels unfinished
   afterwards, it was carrying a conclusion instead of a finding.

2. **Name the source at the point of the number, or drop the number.** Replace
   "Lifecycle analyses show 8 to 12 years" with the study, city or programme behind
   it. Where the corpus gives no attribution, cut the figure rather than hang it on
   "analyses" or "researchers". A paragraph with three sourced numbers reads more
   human than one with eight floating ones.

3. **Give each flagged paragraph one actor who does something.** "Stormwater retention
   emerges as a decisive service" becomes a sentence about a city, a roof or an
   overflow event. "Rebate schemes often require pre‑approval" becomes a sentence about
   a specific scheme. No paragraph in §5–§7 should have an abstract noun as its
   grammatical subject in the opening sentence.

4. **Repair the fragments in §2 and §4.** Both "…extensive systems with Sedum spp."
   and "…transpiration rates; Sedum spp." stop before the verb. Complete the clause or
   remove it. Do not split a sentence to shorten it — a fragment is a stronger
   machine signal than a long sentence, and this is the single clearest regression
   from A2 to C2.

5. **Allow one contrast per paragraph, not a chain.** Remove the second and third
   concessives in §6 and §7 ("Despite…", "yet…", "while…"). Keep the one that carries
   the actual tension.

6. **Break the triad habit.** If a sentence lists three things, make it two or four,
   or promote one item to its own sentence with a detail. Check specifically for
   "A, B, and C" and for lists of four that read as a triad with an extra clause.

7. **Vary sentence length inside the paragraph, not just on average.** §3 and §8 in C2
   sit in a narrow band (8–11 and 13–19 words). Put one short declarative next to one
   genuinely long sentence that carries a qualification. Uniformity of length is what
   the rhythm classifiers react to.

8. **Cut sentence-final participial codas.** Any sentence ending in ", creating…",
   ", reinforcing…", ", highlighting…", ", prompting…" should lose the coda or invert
   it into a main clause with an agent. This shape appears in nearly every flagged
   sentence in both documents.

9. **Replace nominalisations with the verb underneath them.** "Provides a measurable
   pathway to mitigate" → "cuts"; "the implementation of" → "installing"; "uncertainty
   remains about" → "no one has measured". C2 runs 53 abstract nouns per 1,000 words;
   the flagged paragraphs are where they concentrate.

10. **Delete paragraph-final pivots.** "Overall,", "Collectively,", "In sum," at the
    start of the last sentence are doing the work that the previous sentence should
    have done. Remove the pivot and see whether the paragraph still needs the sentence.

Two notes on applying these. First, do not treat this as a phrase blacklist: `formulaic`
is already 0.0, so removing banned words cannot move the score. The engines are
responding to the absence of named evidence and to even rhythm. Second, re-measure one
section at a time — per-paragraph confidence is "low" for most paragraphs, and a
5-point move is inside the noise band.

## 7. Data gap and caveats

- Primary calls succeeded: 4 requests, `paragraph-score` and `quick-score` for each
  report, all HTTP 200, spaced 5–10 s apart (18:27:25–18:28:06).
- A follow-up pass to reproduce the exact `rescore_run.py` path (heading markers
  stripped, 9,000-character truncation) hit sustained HTTP 429 from 18:28:49 onward.
  All four follow-up calls exhausted 8 retries each at 30 s intervals and returned 429
  every time (18:28:49–18:44:58, recorded in `sloptotal_pipeline_check.json`), so that
  pass produced no usable scores and is not cited as evidence.
- **Unresolved gap:** local `scores.json` reports slop 38.3 / 35.2, while the raw-text
  calls here returned 30.4 / 36.6. The difference is consistent with two things —
  heading markers are stripped before local scoring, and the two runs are hours apart
  against a hosted model — but I could not reproduce the local call to confirm which.
  Treat the absolute numbers as run-relative and compare A2 against C2 only within a
  single run.
- Because of that, the section deltas in §5 are the most reliable part of this
  analysis: they come from one `paragraph-score` call per document, same endpoint, same
  session.
- `paragraph-score` reports no per-paragraph confidence above "medium" and no `ai`
  verdicts, so there is no strong per-paragraph signal to chase. The report is built on
  relative ordering, not absolute thresholds.
- No source files were modified. `A2_natural.md` and `C2_voice.md` are untouched.
