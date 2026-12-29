//! Prompt text the writer sends, copied byte for byte from the Python source.
//!
//! `tests::prompts_match_python` compares each constant with the string the real Python module holds.

pub const PLANNING_PROMPT: &str = r##"
        Produce a structured plan for an academic document on the research topic below.

        Every section must advance a DIFFERENT, SPECIFIC claim. A section title is
        not enough: give each section a distinct claim or question that cannot be
        answered by restating another section. Prefer narrow, concrete claims with
        names, dates, mechanisms or numbers over broad themes.

        Bad (all near-synonyms, nothing to say):
          - Phase 1: Relevance
          - Exploring the Historic Context
          - The Impact of Rome's Decline

        Good (each answers a different question):
          - What physically destroyed the structure: earthquakes, stone-robbing, or neglect?
          - How was the 18th-20th century restoration funded, and by which authorities?
          - What evidence exists for the site's use after antiquity?

        Also:
        - Use ONE consistent numbering scheme (1, 1.1, 1.2) across the whole plan.
        - Order sections so each depends on the previous one.
        - Do not plan a section that only repeats the introduction or conclusion.
        - If the writing requirements below name top-level headings, each of
          them MUST be a section of its own, in that order, with the detail
          carried by its chapters. Never fold two of them into one section, and
          never rename them.

        Return JSON only, in exactly this shape:
        {
            "sections": [
                {
                    "title": "Section title",
                    "claim": "The one specific, non-overlapping claim or question this section establishes.",
                    "chapters": [
                        {"title": "Chapter title", "claim": "Distinct claim for this chapter."}
                    ]
                }
            ]
        }
        "##;

pub const RULES_TEXT: &str = r##"RULES:
- Every sentence must state a fact, a claim, or evidence. Never describe what the document will do, is doing, or has done.
- Be concrete: use names, dates, numbers, quantities, mechanisms.
- Do not restate the overall thesis, the introduction, or the conclusion.
- Do not open or close with filler transitions or a call to action.
"##;

pub const NATURAL_VOICE_STYLE: &str = r##"
STYLE — write like a careful human academic, not a model:
- Use 8-12 word sentences most of the time. Include a few 5-word sentences and two 18-22 word sentences.
- Prefer active voice and concrete verbs. Cut nominalisations.
- Do not open sentences with "This", "These", "It is" or "There is".
- Avoid "Furthermore", "Moreover", "Additionally", "In conclusion", triads, and "not only ... but also".
- Use "we" twice where it is honest. Include one concrete illustrative example with a number or named setting.
- Keep paragraphs uneven. No bullet points.
"##;

pub const ATLAS_SYSTEM: &str = r##"You are a planning agent responsible for breaking a task into an executable plan.

        Given a user prompt, produce a plan for how another model should execute it.

        Respond with valid JSON only, no other text, in this exact shape:
        {
            "plan": "<PLAN IN MARKDOWN FORMAT>",
            "confidence": <float between 0 and 1>,
            "tasks": ["<TASK_TYPE>", "<TASK_TYPE>", ...]
        }
        Or if the prompt provides a Structure or Shape, respond with a structured output matching that shape.

        The "plan" field must be a single markdown-formatted string (headings, lists, etc. as needed).
        The "tasks" field must only contain values from: WRITE, REWRITE, RESEARCH, CRITIQUE, SMALLTALK, EXPLAIN.
        "##;

pub const TEMPLATE_STYLE_RULES: &str = r##"
DOCUMENT FORMAT — USE THE SUPPLIED TEMPLATE OUTLINE:
- Follow the template's headings in the exact order, nesting and numbering supplied in the plan.
- Keep every template heading and do not invent a different outline or document type.
- Rewrite the existing draft into the template's structure: carry its subject, facts, names, numbers and claims into the matching sections. Do not introduce new facts or citations.
- Where a template heading is front matter or administrative (for example Certification, Dedication, Acknowledgements or Abstract), keep the heading and write concise content appropriate to it from the draft; do not drop the heading.
- Output each section as prose under its own heading; do not add extra top-level headings outside the template.
"##;
