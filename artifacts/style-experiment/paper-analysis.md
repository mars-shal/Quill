# Paper style analysis for C2

All 10 PDFs verified `%PDF` and were extracted with MarkItDown; measurements use a pdfplumber rebuild of column-cropped body text. `p01`, `p06` and `p08` have text-layer faults and inform only the reading.

## Papers recovered

| # | Short title | Words | Status |
|---|---|---|---|
| 1 | Evapotranspiration review (2026) | 17,249 | columns |
| 2 | Thermal performance of green roofs (2012) | 3,628 | clean |
| 3 | Three ET protocols, Paris (2024) | 14,252 | word joins |
| 4 | Types, climates, urban densities (2017) | 8,211 | columns |
| 5 | Extensive roof, Istanbul (2013) | 6,405 | table noise |
| 6 | Benefits and ecosystem services (2021) | 14,339 | duplicate layer |
| 7 | Green roofs and building energy (2012) | 8,197 | word joins |
| 8 | Summer energy, Melbourne (2023) | 12,041 | duplicate layer |
| 9 | Climatic/non-climatic review (2024) | 18,083 | clean |
| 10 | White, green, black roofs, US (2014) | 9,778 | columns |

Words are raw MarkItDown tokens including references and page furniture; status flags are extraction artefacts.

## C2 against the papers

**Openings.** The papers do not share one formula. They start with a policy fact, a definition, a site description, or a direct question: *"But how effective are they compared to standard roofings"* (p02). The reviews open wide; empirical papers state the context once. C2 uses the review frame in all eight sections.

Seven of C2's 8 paragraphs open on a fresh noun phrase; none opens with a connective, and only one picks up the previous claim. In the papers, 15% open with a prepositional or contrastive phrase and 18% with "The"; they pick up the previous claim ("Such constraints have prompted alternative approaches", p09). C2's headings carry every transition.

**Paragraph shape.** C2 has one paragraph per heading, 43–111 words, all the same shape. The papers run 2–6 paragraphs per section; the seven-paper paragraph IQR is 59–175 words, a quarter over 175, some 300-word review paragraphs. Short two-sentence paragraphs sit beside long developed ones.

**Sentences.** C2: median 16.5 words, 90th percentile 26, longest 34, 25% under 12 words, 0% over 35. p09: median 25, 90th 40, longest 103, 23% over 35. The papers alternate long, clause-heavy sentences with short verdicts. C2 clips every idea to the same middle-short length.

**Starts and endings.** C2 starts 5% of sentences with "The", 0% with "In", "This" or "These"; p09 starts 9.2% with "The", 7.1% "In", 6.6% "This/These". C2 ends on abstractions: *cooling, conditions, maintenance, performance, potential, viable*. The papers end on measured objects (*membrane, runoff, substrate, building*) or a parenthetical citation. In the seven-paper set, 16.6% of sentences end on a citation; C2 has none.

**Claims, evidence, numbers.** The papers put the source in the claim's sentence, and attach site, season, roof type and unit to each number: *"Although these figures can vary substantially between cities"* (p09). C2 has zero citations and zero parentheses. Only 17.5% of its sentences contain a number, against 65% in p09; its numbers (56 °F, 20 °F, 30%, six months) float free of source, site and method. C2 is not too numeric; it is under-evidenced.

**Stance and hedging.** The profile claims the papers avoid "we". They do not: 10% of paper sentences use we/our (p04 17.6%, p10 23.5%), usually for their own measurements: *"our study represents one of the few where"* (p04). Prior work is named by author, not an anonymous "Researchers". C2 uses "Researchers" three times, names nobody, and has no first person. Its hedges ("typically", "often", "can") qualify invented generalisations, not measured results.

**Punctuation and register.** C2 has no parentheses, no colons, two em dashes, and the only contraction in the 12-text set ("didn't"). The papers use parentheses for citations, units and conditions; colons to introduce mechanism lists. C2's punctuation is uniform, and the contraction breaks register.

**Paragraph endings.** Five of eight C2 sections close on a significance claim or recommendation: "guide policy", "resilient urban design", "financially viable", "will address these gaps". The papers close on a value, caveat or limitation that sets up the next paragraph. C2 reads as eight sealed blocks, not an argument.

## Gap-closing moves

1. **Plant the bridge at the end of the previous paragraph.** End on a limitation, a conflicting result, or an open question, then open the next paragraph by naming it. Do not close every section with a benefit statement.
2. **Open only one paragraph in four on a fresh subject.** The rest begin with a back-reference ("That moisture dependence…"), a concession ("In hot-arid climates, however…"), or a cited author.
3. **Name the agent.** Use "we/our" for the synthesis and the authors' own measurements; use author-date citations for prior work. Delete "Researchers" as a subject.
4. **Bind every number to its source and conditions.** Give site, season, roof type and unit with a citation. If the corpus has no figure, state the qualitative finding and say the evidence is thin; never invent precision.
5. **Write some long sentences.** Build 35–50 word sentences from subordinate clauses and parenthetical citations, then follow with a 6–10 word verdict.
6. **Vary paragraph size and count.** Give major sections 2–5 paragraphs; allow a two-sentence result and a 200-word argument. Never one paragraph per heading.
7. **Use the evidence order: phenomenon → mechanism → measurement → qualification.** Do not assert a mechanism and then drop an unsourced magnitude.
8. **End paragraphs on the object measured or the caveat.** Prefer *membrane temperature, runoff volume, kWh/m²* to *performance, benefits, resilience*; cut triads and significance clauses.
9. **Use parentheses and colons for evidence.** Parentheses for citations, units and conditions; a colon to set up a list of mechanisms. Remove em dashes and contractions.

## Problems in the current voice profile

- **"rather than a personal 'we'" is wrong.** We/our appears in 10% of paper sentences, up to 23.5% in p10. This produces C2's zero first person, a detector tell.
- **"Sentences close on a forward-looking cue" is the most damaging line.** It produces C2's policy/recommendation closers. Replace it with "end on the evidence, the caveat, or the next question".
- **"Transitioning … rather than explicit signposting" is false.** The papers use "However", "For example", "At the same time" and concessive openers. C2's heading-only transitions follow from this advice.
- **"Semicolons are rare" is false.** p09 runs 16.5 semicolons per 100 sentences. Specify punctuation's job, not its frequency.
- **"Occasional short, punchy statements" backfired.** C2 has no long sentences: max 34 words, 0% over 35. Say how to build long sentences.
- **"Numerical qualifiers ('several,' 'many') appear alongside precise figures"** licenses the unsupported "several degrees" opening. Require a value, or state that no consensus value exists.
- **"Anchor every benefit with a citation or number"** gives no fallback when the corpus lacks a number, so the model invents one. Add: cite, or say the studies do not quantify it.
- **"The study", "This review", "Our analysis"** is inconsistent ("our" is first person) and fosters C2's vague "Researchers".

The profile describes an essayistic voice. The scored papers are empirical papers with named agents, sourced numbers, uneven paragraphs and explicit bridges. Rewrite the profile around those behaviours.
