"""Editor pass for the C6 readability profile: simplify, do not polish."""
import re

PROMPT = """You are a line editor. Rewrite the report below so every paragraph is readable and specific, without changing what it says.

Keep every fact, number, citation, section and claim. Add nothing. Do not delete sections or shorten the report by removing content. Return only the rewritten report in Markdown with the same headings.

Rules:
1. Give each major section two to four paragraphs, each 50-110 words. Split any paragraph that is one long block.
2. Keep every paragraph's Flesch Reading Ease between roughly 10 and 35. Split sentences that carry more than two subordinate clauses. Replace nominalisations with verbs.
3. Most sentences should be 12-25 words; include a few 30-40 word sentences and one short verdict of 6-10 words per paragraph. Do not force every sentence long.
4. Every clause needs a subject and a verb. No fragments.
5. No sentence-final participial codas (", creating...", ", reinforcing...", ", highlighting...", ", prompting...").
6. Break triads: two items, or four with a detail, or one item in its own sentence.
7. Name the source in parentheses. Put the unit and condition with the number. Never use "Researchers", "Studies", "Analyses" or "Experts" as the subject.
8. End paragraphs on the measured object, the number or a caveat, never on benefits, resilience, policy guidance or a recommendation.
9. Do not use: consequently, nevertheless, stakeholder, landscape, ecosystem (unless literal), robust, delve, crucial, overall, in conclusion.
10. Re-read the densest paragraph. If it has more than two clauses of 20+ words or three nominalisations, split it and simplify the wording.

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
