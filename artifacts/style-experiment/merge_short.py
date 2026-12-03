"""Merge very short prose paragraphs within a section, then score the result."""
import re, sys
from pathlib import Path
HERE = Path(__file__).resolve().parent


def merge(text: str, floor: int = 45) -> str:
    blocks = re.split(r"\n\s*\n", text)
    out = []
    for block in blocks:
        block = block.strip()
        if not block:
            continue
        is_heading = bool(re.match(r"^#{1,6}\s", block))
        is_special = block.startswith((">", "- ", "* ", "|", "```")) or is_heading
        if is_special:
            out.append(block)
            continue
        # prose: merge with the previous prose block in the same section
        if (out and not re.match(r"^#{1,6}\s", out[-1]) and not out[-1].startswith((">", "- ", "* ", "|", "```"))
                and (len(block.split()) < floor or len(out[-1].split()) < floor)):
            out[-1] = out[-1].rstrip() + " " + block
        else:
            out.append(block)
    # second pass: merge any remainder under the floor forward
    merged = []
    for block in out:
        if (merged and not re.match(r"^#{1,6}\s", block) and not block.startswith((">", "- ", "* ", "|", "```"))
                and not re.match(r"^#{1,6}\s", merged[-1]) and not merged[-1].startswith((">", "- ", "* ", "|", "```"))
                and len(merged[-1].split()) < floor):
            merged[-1] = merged[-1].rstrip() + " " + block
        else:
            merged.append(block)
    return "\n\n".join(merged).strip() + "\n"


if __name__ == "__main__":
    src, dst = sys.argv[1], sys.argv[2]
    text = (HERE / src).read_text()
    (HERE / dst).write_text(merge(text))
    print(dst, len((HERE / dst).read_text().split()), "words",
          len([b for b in (HERE / dst).read_text().split("\n\n") if b.strip()]), "blocks")
