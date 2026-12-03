"""Editor pass for the empirical-paper voice (v3)."""
import re

PROMPT = """You are a line editor. Rewrite the report below so it reads like an empirical green-roof paper, without changing what it says.

Keep every fact, number, citation, section and claim. Add nothing. Do not delete sections or shorten the report by removing content. Return only the rewritten report in Markdown with the same headings, using 2-4 paragraphs per major section separated by blank lines.

Rules:
1. One paragraph in four may start a fresh subject; the rest begin with a back-reference, a concession, or a named source. Never use "Researchers", "Studies" or "Analyses" as the subject of a finding.
2. In each paragraph, mix one short declarative (6-10 words), one long qualified sentence (30-45 words), and several mid-length sentences. Do not keep every sentence short.
3. Use parentheses for units, seasons, locations and source years; a colon to set up a mechanism; semicolons between closely related findings.
4. Every clause needs a subject and a verb. No fragments.
5. No sentence-final participial codas (", creating…", ", reinforcing…", ", highlighting…", ", prompting…").
6. Break triads: two items, or four with a detail, or one item in its own sentence.
7. Bind every number to its source and conditions, or state the qualitative finding and that the evidence is thin. Never invent precision.
8. End paragraphs on the object measured or a caveat, never on benefits, resilience or policy guidance. Use the caveat to bridge to the next paragraph.
9. Give major sections 2-4 paragraphs, uneven in length. Never one paragraph per heading.
10. Close the report on a specific unresolved measurement, not a call for standards or policy.

REPORT:
"""

def edit(agent, text: str) -> str:
    reply = (agent.Quill(PROMPT + text, temperature=0.4) or "").strip()
    if reply.startswith("```"):
        reply = re.sub(r"^```(?:markdown|md)?\s*", "", reply)
        reply = re.sub(r"\s*```$", "", reply).strip()
    before = len(re.findall(r"^#{1,6}\s", text, flags=re.M))
    after = len(re.findall(r"^#{1,6}\s", reply, flags=re.M))
    if after < before or len(reply.split()) < 0.8 * len(text.split()):
        return text
    return reply
