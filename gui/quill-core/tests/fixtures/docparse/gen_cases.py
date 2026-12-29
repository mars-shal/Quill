"""Generates cases.json: what the real utilis/documentparser.py makes of each text.

Run from the repository root:
    .venv/bin/python -I gui/quill-core/tests/fixtures/docparse/gen_cases.py

The deterministic cases run with llm_restructuring off. The restructuring cases replace the
provider call with the canned replies listed in the case, in order, and record the prompts the
parser sent, so the Rust port is held to the same grouping and the same prompts.
"""
import json
import pathlib
import sys
import types

ROOT = pathlib.Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT))

import utilis.documentparser as dp  # noqa: E402
import utilis.model as model  # noqa: E402

model._record_usage = lambda *a, **k: None

PARAGRAPH = (
    "The harbour cranes of Port Verdana lifted six tonnes each and moved cargo along the eastern quay "
    "for almost fifty years before the container ships came."
)

CASES = [
    {
        "name": "structure",
        "text": "\n\n".join([
            "# Harbour cranes of Port Verdana",
            "Opening words under the title, with an escaped \\_underscore and a ![logo](x.png) image.",
            "## 1.2 Origins 12",
            "The first cranes went up in 1931.",
            "- steam winch",
            "- iron jib",
            "1. order the cranes",
            "2) raise them",
            "> A quoted line from the harbour log.",
            "### Mechanism",
            "| Part | Role |\n|------|------|\n| jib | reach |\n| winch | lift |",
            "[IMG]",
            "Figure 2: The eastern quay in 1932",
            "\`\`\`python\nprint('hi')\n\`\`\`",
            "**Decline**",
            "DECLINE OF THE CRANES",
            "CHAPTER 3: LATER YEARS",
            "Container ships arrived in the 1970s.",
            "APPENDIX B: Tonnage tables",
            "Table of Contents",
            "2.1 Overview 4",
            "2.1.1 Detail 5",
            "# Closing",
            "The end.",
            "The end.",
        ]),
    },
    {
        "name": "preamble and duplicates",
        "text": "Words before any heading.\n\nWords before any heading.\n\n## First\n\nBody of the first section.\n\n## Second\n\nBody of the second.",
    },
    {
        "name": "fence-less code",
        "text": "# Firmware\n\nThe sketch reads the sensor.\n\n#define SENSOR_PIN A0\nint state = 0;\nvoid setup() {\n  pinMode(SENSOR_PIN, INPUT);\n}\n\nAfter the code comes prose again.\n\n# **define LED_PIN 13**\n\nMore words.",
    },
    {
        "name": "empty",
        "text": "",
    },
    {
        "name": "only code and no title",
        "text": "int main() {\n  return 0;\n}\n\nA closing sentence.",
    },
    {
        "name": "restructure flat section",
        "text": "# Port Verdana\n\n## Cranes\n\n" + "\n\n".join(f"{PARAGRAPH} Paragraph {i}." for i in range(8)),
        "replies": [
            json.dumps({"children": [
                {"title": "Early years.", "block_indices": [0, 1, 2]},
                {"title": "Later years", "block_indices": [3, 4, 99, 5]},
                {"title": "", "block_indices": [6]},
                {"title": "Never assigned", "block_indices": "x"},
            ]}),
        ],
    },
    {
        "name": "restructure retries a reply that is not JSON",
        "text": "# Port Verdana\n\n## Cranes\n\n" + "\n\n".join(f"{PARAGRAPH} Paragraph {i}." for i in range(7)),
        "replies": [
            "I would group them like this: first, then second.",
            "Here you go: {\"children\": [{\"title\": \"Cranes\", \"block_indices\": [0, 1]}, {\"title\": \"Subsection 2.2\", \"block_indices\": [2, 3]}, {\"title\": \"Quay work\", \"block_indices\": [4, 5, 6]},]}",
        ],
    },
    {
        "name": "restructure gives up after three bad replies",
        "text": "# Port Verdana\n\n## Cranes\n\n" + "\n\n".join(f"{PARAGRAPH} Paragraph {i}." for i in range(7)),
        "replies": ["no", "still no", "{\"children\": 3}"],
    },
]


class Completions:
    def __init__(self, replies, sent):
        self.replies, self.sent = list(replies), sent

    def create(self, model, messages, temperature):
        self.sent.append({"model": model, "messages": messages, "temperature": temperature})
        text = self.replies.pop(0)
        message = types.SimpleNamespace(content=text)
        return types.SimpleNamespace(choices=[types.SimpleNamespace(message=message)], usage=None)


out = []
for case in CASES:
    replies = case.get("replies")
    parser = dp.DocumentParser(llm_restructuring=bool(replies), provider={"api_key": "k", "base_url": "http://127.0.0.1:9", "model": "doc-model"})
    parser._pace = lambda tokens: None
    sent = []
    if replies:
        parser._openai.chat = types.SimpleNamespace(completions=Completions(replies, sent))
    entry = parser.parse_text(case["text"], name="chat-draft.md", persist=False)
    entry.pop("unique_id")
    out.append({"name": case["name"], "text": case["text"], "replies": replies, "sent": sent, "entry": entry})

path = pathlib.Path(__file__).with_name("cases.json")
path.write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
print("wrote", path, len(out), "cases")
