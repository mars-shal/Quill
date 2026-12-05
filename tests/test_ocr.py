import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from utilis.ocr import OCRUnavailable, _result_texts, backend, extract_pdf_text

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def main() -> int:
    check("backend is reported or None", backend() in (None, "rapidocr", "tesseract"), str(backend()))
    check("RapidOCR 1.x tuple", _result_texts(([["box", "hello", 0.9], ["box", "world", 0.8]], 0.1)) == ["hello", "world"])
    check("RapidOCR 3.x object", _result_texts(type("R", (), {"txts": ["alpha", "beta"]})()) == ["alpha", "beta"])
    check("dict payload", _result_texts({"txts": ["gamma"]}) == ["gamma"])
    check("empty payload", _result_texts([]) == [])
    import utilis.ocr as ocr_mod
    _real_backend = ocr_mod.backend
    ocr_mod.backend = lambda: None
    try:
        extract_pdf_text(b"%PDF-1.4\n")
        check("missing backend raises", False, "returned instead of raising")
    except OCRUnavailable:
        check("missing backend raises", True)
    except Exception as exc:
        check("missing backend raises", False, f"{type(exc).__name__}: {exc}")
    finally:
        ocr_mod.backend = _real_backend
    try:
        extract_pdf_text(b"not a pdf")
        check("non-PDF rejected", False, "returned instead of raising")
    except ValueError:
        check("non-PDF rejected", True)

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
