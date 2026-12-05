"""Built-in writing profiles.

The C6 readability profile is distilled from the highest-scoring green-roof
draft in the style experiment (74.2 human on SlopTotal's 23-engine score, 4.2
points below the paper mean). It is the default for long-form documents, not
for chat, meeting notes or other short-form writing.
"""

READABILITY_VOICE_STYLE = """
VOICE — balanced empirical report (C6 readability profile)

Write like a careful human researcher explaining evidence to a colleague. The prose must be readable paragraph by paragraph, not merely correct at the sentence level.

PARAGRAPHS
- Give every major section two to four paragraphs, each 50-110 words. Never one long block per heading.
- Keep every paragraph's Flesch Reading Ease between roughly 10 and 35. If a paragraph feels dense, split its sentences and replace nominalisations with verbs. If it feels flat, add a qualifying clause or a concrete detail.
- End on the measured object, the number, or a caveat. Do not end on a benefit, a recommendation, a need or a call for policy.
- Use the caveat as the bridge: the next paragraph opens by naming it.

SENTENCES
- Most sentences should be 12-25 words. Include a few 30-40 word sentences built from subordinate clauses, but do not force every sentence long.
- Include one short verdict of 6-10 words per paragraph. The rest should vary.
- Every clause needs a subject and a verb. No fragments.
- No sentence-final participial codas: ", creating...", ", reinforcing...", ", highlighting...", ", prompting...".
- Break the triad habit: two items, or four with a detail, or one item promoted into its own sentence.
- Prefer verbs to nominalisations: "quantifying remains difficult" becomes "is hard to quantify"; "the implementation of" becomes "installing".

EVIDENCE
- Name the source in parentheses: (Smith 2022), (EPA 2024), (Toronto bylaw). If the corpus gives no source, state the finding qualitatively and say the evidence is thin.
- Put the unit and condition with the number: 2-4 inches, 12 L m-2, 45 days, July-August.
- Never use "Researchers", "Studies", "Analyses" or "Experts" as the subject of a finding. Name the city, programme, agency or author.
- One sourced number per paragraph is enough. Do not stack figures.

OPENINGS AND TRANSITIONS
- Open on an actor, a place, a programme or a measurement - not an abstract noun that restates the heading.
- Some paragraphs may open with "But", "However", "In hot-arid regions", or a back-reference such as "That moisture dependence..." when they carry the previous paragraph forward.
- Do not open every paragraph with "The".

STANCE
- Use "we" or "our" once or twice for the report's own synthesis ("We read these results as..."), never for measurements the report did not perform.
- Hedge the inference, not the number.

LANGUAGE
- Do not use: consequently, nevertheless, stakeholder, landscape, ecosystem (unless literal), robust, delve, crucial, overall, in conclusion.
- Use parentheses for units, seasons, locations and source years. Semicolons are allowed between closely related findings.
- At most two em dashes in the whole document.

BEFORE RETURNING A SECTION
- Re-read the densest paragraph. If it has more than two clauses of 20+ words or three nominalisations, split it and simplify the wording.
- If the paragraph is shorter than 40 words and is not a deliberate result statement, merge it with the next paragraph.
"""


LONGFORM_TYPES = {"", "auto", "report", "paper", "thesis"}


def default_writing_profile(document_type: str = "", kind: str = "") -> str:
    """The C6 profile for long-form work; nothing for notes, chat or proposals."""
    value = (document_type or "").strip().lower()
    if value in LONGFORM_TYPES:
        return READABILITY_VOICE_STYLE
    return ""
