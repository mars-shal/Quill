import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from utilis.ocr import backend, extract_pdf_text

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def make_scanned_pdf(path: Path) -> bool:
    try:
        from PIL import Image, ImageDraw, ImageFont
    except Exception:
        return False
    font_path = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
    if not os.path.exists(font_path):
        return False
    image = Image.new("RGB", (1400, 700), "white")
    draw = ImageDraw.Draw(image)
    font = ImageFont.truetype(font_path, 46)
    draw.text((90, 120), "Green roofs reduce rooftop temperature", fill="black", font=font)
    draw.text((90, 200), "by up to five degrees Celsius in summer.", fill="black", font=font)
    image.save(path, "PDF", resolution=150.0)
    return True


def main() -> int:
    if backend() is None:
        print("SKIP  no OCR backend installed")
        return 0
    with tempfile.TemporaryDirectory(dir="/tmp/opencode" if os.path.isdir("/tmp/opencode") else None) as tmp:
        path = Path(tmp) / "scanned.pdf"
        if not make_scanned_pdf(path):
            print("SKIP  Pillow or DejaVu font unavailable")
            return 0
        result = extract_pdf_text(path.read_bytes())
    text = result.get("text", "").lower()
    check("the backend is named", result.get("backend") in ("rapidocr", "tesseract"), str(result))
    check("the scan produces text", "green roofs" in text and "temperature" in text, text[:200])
    check("the scan is not empty", result.get("empty") is False, str(result.get("empty")))
    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
