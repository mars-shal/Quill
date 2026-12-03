# Green-roof voice experiment — fixed-corpus comparison

Date: 2026-12-02. Topic: **Green roofs as urban heat island mitigation**.

Papers: **10**, mean human **74.61** (SlopTotal).

The first arm-C run failed research (0 relevant pages, 354-char corpus) and produced no prose; it is excluded. This test holds **A's 87,093-character corpus constant** and varies only the style instruction, so the comparison is about voice, not search luck.

| Arm | Style | Humaniser | Words | Local style | Local AI risk | Short sentences | Coverage | Writing time |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A2 natural | natural voice only | off | 994 | 92 / natural | 0.488 / mixed | 8.5% | 100% | 130 s |
| C2 voice | natural + LLM voice profile | on (0.3) | 617 | 100 / natural | 0.291 / low | 31.6% | 100% | 325 s |

**Hosted SlopTotal score: not available.** The API returned HTTP 429 for the re-score and the temporary experiment directory was cleared by an environment restart, so the generated markdown no longer exists to re-submit. No hosted number is claimed.

## Earlier runs, for context (different research each)

| Arm | Words | Human | Notes |
| --- | ---: | ---: | --- |
| A baseline (full run) | 1,071 | 61.9 | natural voice, no profile, no humaniser |
| B numeric card (full run) | 861 | 19.1 | aggregate metric card, humaniser skipped |
| C voice (full run) | — | — | research failed, 0 relevant pages, no prose |

## C's humaniser

before 0.484 → after 0.291, rounds 1, paragraphs 5, threshold 0.3.

## Voice profile

**Shared Voice of the Green‑Roof Papers**

The openings of these articles almost always begin with a broad, problem‑oriented statement that situates green roofs within the larger challenge of urban heat, water management, or energy demand. The first sentence typically sketches the city‑scale symptom—heat‑island intensity, runoff excess, or energy consumption—before narrowing to the specific function of green roofs. Writers favor a “zoom‑in” shape: a macro observation, a clause that links the symptom to a deficit (lack of vegetation, sealed surfaces), and a final phrase that introduces the roof as a putative remedy. This pattern creates an immediate relevance hook and signals the scope of the ensuing inquiry.

Transitioning between paragraphs follows a logical progression rather than explicit signposting. After the opening problem, the next paragraph often outlines the methodological gap or the specific aspect under review (evapotranspiration modelling, thermal flux measurement, simulation parameters). Authors move forward by briefly restating the problem in a slightly different guise—e.g., from “heat islands” to “thermal comfort” or from “runoff” to “ecosystem services”—thereby providing a soft bridge. When a new section begins (literature review, methods, results), a concise sentence that references the preceding paragraph’s limitation or question serves as the connective tissue; overt headings handle the major shifts, so internal transitions remain understated.

Sentence construction leans toward a subject‑first order, but the subject is frequently an impersonal noun phrase (“The study,” “This review,” “Our analysis”) rather than a personal “we.” The opening clause often presents a factual claim, followed by a qualifying clause that hedges (“suggests that,” “appears to,” “is often traded as”) before moving to the result or implication. Sentences close on a forward‑looking cue—a verb in the infinitive (“to quantify…”) or a noun that previews the next step (“…which informs the experimental design”). This creates a rhythm of claim‑qualifier‑outcome that propels the reader onward.

Claims are consistently anchored in citations, numerical data, or concrete examples. When a benefit is asserted (“green roofs reduce cooling demand by up to 30 %”), the statement is immediately followed by a parenthetical citation or a specific measurement. Numerical qualifiers (“several,” “many,” “a range of”) appear alongside precise figures, providing both breadth and depth. Examples of experimental setups (e.g., “three extensive roof greening A, B, C”) are introduced with a brief descriptor and then detailed in the methods. This habit reinforces credibility while keeping the narrative grounded.

The voice is impersonal yet subtly collaborative. Authors employ “this study,” “the present work,” or “the review” to maintain distance, but they also use collective nouns (“researchers have shown,” “the literature indicates”) that convey a shared scholarly community. Confidence is expressed through assertive verbs (“demonstrates,” “quantifies”) tempered by hedging adjectives (“preliminary,” “potential,” “suggested”) to acknowledge uncertainties inherent in field measurements or model simulations.

Punctuation and rhythm convey a measured, academic cadence. Commas separate introductory clauses and parenthetical citations, while semicolons are rare, reserved for linking closely related findings. Parenthetical asides (citation years, model names) are embedded without breaking the main clause, preserving flow. Long, information‑dense sentences are balanced by occasional short, punchy statements that highlight key results, creating a cadence of elaboration followed by emphasis.

**Reusable Moves**

1. *Begin with a city‑scale problem, then zoom to the green‑roof function*: start the paragraph with a broad environmental or energy issue, add a clause that identifies the missing element (vegetation, water, insulation), and finish by presenting green roofs as the focal solution.

2. *Bridge paragraphs by restating the problem in a new facet*: after describing the issue, introduce the next paragraph with a sentence that rephrases the same challenge from a different angle (e.g., from temperature to moisture), implicitly linking the two sections.

3. *Introduce claims with a factual clause, qualify with “suggests/appears,” then end on an infinitive or noun that signals the upcoming step*: this pattern ensures each statement is grounded, modest, and forward‑moving.

4. *Anchor every benefit or finding with a citation or specific number*: whenever you assert an effect, follow it immediately with a parenthetical reference or a precise statistic to reinforce authority.

5. *Maintain an impersonal collective voice*: refer to the work as “this study” or “the review,” use “researchers” or “the literature,” and balance confident verbs with modest qualifiers to convey both expertise and caution.

## Notes

- Both A2 and C2 used the same 87k corpus, same plan, same model, run in parallel.
- SlopTotal `quick-score` only; scores move with length and chunking.
- Reward = 0.60 human + 0.30 coverage + 0.10 speed (900 s reference).
- This is a two-sample style test, not a converged RL policy.


## What this does and does not establish

- Locally, the voice profile is the better direction: C2's AI-risk fell from 0.488 to 0.291, sentence-length variation rose, and 31.6% of sentences are short (A2: 8.5%). That is the behaviour the profile asked for.
- The humaniser fired this time (0.484 → 0.291, 5 paragraphs) because the threshold is 0.3.
- **It is not proof that SlopTotal improves.** The local detector scored the earlier numeric-card arm as 100/natural while SlopTotal scored the same text 80.9. The only way to settle it is a hosted re-score of the same two markdown files.
- C2 is 617 words vs A2's 994. The humaniser condensed 5 paragraphs; coverage stayed 8/8 headings, but a shorter report is not automatically a better one.
