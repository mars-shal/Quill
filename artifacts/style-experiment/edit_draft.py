"""Apply the detector-driven editing rules to a draft, preserving facts."""
import re

PROMPT = """You are a line editor. Rewrite the report below so it stops reading like machine text, without changing what it says.

Keep every fact, number, citation, section and claim. Add nothing. Do not delete sections or shorten the report by removing content. Return only the rewritten report in Markdown with the same headings.

Rules:
1. Every paragraph must open with a concrete actor doing something, not an abstraction.
2. End every paragraph on its last concrete fact. Delete any final sentence that widens the claim into a benefit, a need, a barrier or a call for standards.
3. A number must name its source in the same sentence, or be deleted. Never attribute a number to "analyses", "researchers", "studies" or "experts".
4. Keep one contrast per paragraph, not a chain of despite/yet/while.
5. Vary sentence length inside each paragraph: one short declarative of four to seven words that states a fact, plus at least one longer qualified sentence.
6. No sentence-final participial codas (", creating…", ", reinforcing…", ", highlighting…", ", prompting…").
7. Break triads: two items, or four with a detail, or one item promoted to its own sentence.
8. Replace nominalisations with verbs.
9. Delete "Overall", "Collectively", "In sum" pivots.
10. No fragments. Every clause needs a subject and a verb.

REPORT:
"""

def edit(agent, text: str) -> str:
    reply = agent.Quill(PROMPT + text, temperature=0.4) or ""
    reply = reply.strip()
    if reply.startswith("```"):
        reply = re.sub(r"^```(?:markdown|md)?\s*", "", reply)
        reply = re.sub(r"\s*```$", "", reply).strip()
    # Refuse an edit that lost the structure or most of the text.
    before = len(re.findall(r"^#{1,6}\s", text, flags=re.M))
    after = len(re.findall(r"^#{1,6}\s", reply, flags=re.M))
    if after < before or len(reply.split()) < 0.7 * len(text.split()):
        return text
    return reply
