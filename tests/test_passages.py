import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from utilis.passages import Source, build_passages, chunk_text, source_id

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def main() -> int:
    a = source_id(url="https://example.org/a")
    b = source_id(url="https://example.org/a")
    c = source_id(url="https://example.org/b")
    d = source_id(url="https://example.org/a", doi="10.1/x")
    check("source IDs are stable", a == b, f"{a} != {b}")
    check("different URLs differ", a != c, a)
    check("DOI wins over URL", d != a and d.startswith("src_"), d)

    text = ("First paragraph. " * 40).strip() + "\n\n" + ("Second paragraph. " * 40).strip()
    chunks = chunk_text(text, max_chars=300)
    check("chunking respects the ceiling", all(len(c) <= 300 for c in chunks), [len(c) for c in chunks])
    check("chunking keeps the content", "First" in " ".join(chunks) and "Second" in " ".join(chunks))
    check("short text is one chunk", chunk_text("One sentence.", max_chars=300) == ["One sentence."])
    check("empty text has no chunks", chunk_text("", max_chars=300) == [])

    source = Source.build(url="https://example.org/a", title="A", text=text)
    passages = build_passages(source, max_chars=300)
    check("passages carry the source ID", all(p.source_id == source.id for p in passages), source.id)
    check("passage IDs are stable", [p.id for p in passages] == [p.id for p in build_passages(source, max_chars=300)])
    check("ordinals are contiguous", [p.ordinal for p in passages] == list(range(len(passages))))
    check("offsets are inside the text", all(0 <= p.start < p.end <= len(source.text) for p in passages))

    pdf = Source.build(url="https://example.org/a.pdf", title="PDF", is_pdf=True, ocr=True, text="Scanned text.")
    check("PDF metadata survives", pdf.to_dict()["is_pdf"] and pdf.to_dict()["ocr"])

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
