"""Optional OCR for scanned PDFs.

The primary backend is RapidOCR (ONNX): it is pip-installable, has no system
binary, and bundles the models inside the PyInstaller sidecar. Tesseract is
used only if it is already installed. If neither is available the caller gets
an explicit `OCRUnavailable`, never an empty string that looks like a clean
scanned page.
"""

from __future__ import annotations

import io
import logging
from typing import Any


class OCRUnavailable(RuntimeError):
    """No OCR backend is installed."""


def backend() -> str | None:
    try:
        import rapidocr  # noqa: F401
        return "rapidocr"
    except Exception:
        pass
    try:
        import pytesseract  # noqa: F401
        return "tesseract"
    except Exception:
        return None


def _result_texts(result: Any) -> list[str]:
    """Normalise RapidOCR 1.x tuples and 3.x output objects."""
    texts: list[str] = []
    payload = result
    if isinstance(result, tuple) and result:
        payload = result[0]
    if hasattr(payload, "txts"):
        payload = payload.txts
    if isinstance(payload, dict):
        payload = payload.get("txts") or payload.get("text") or []
    if isinstance(payload, str):
        return [payload]
    for item in payload or []:
        if isinstance(item, str):
            texts.append(item)
        elif isinstance(item, (list, tuple)) and len(item) >= 2:
            texts.append(str(item[1]))
        elif isinstance(item, dict):
            texts.append(str(item.get("text") or item.get("txt") or ""))
    return [t.strip() for t in texts if str(t).strip()]


def extract_pdf_text(data: bytes, *, max_pages: int = 8, dpi: int = 200) -> dict:
    """OCR the first `max_pages` of a PDF and return text + confidence metadata."""
    if not data.startswith(b"%PDF"):
        raise ValueError("not a PDF")
    name = backend()
    if name is None:
        raise OCRUnavailable("no OCR backend installed (rapidocr or tesseract)")
    try:
        import pypdfium2 as pdfium
    except Exception as exc:
        raise OCRUnavailable("pypdfium2 is required to render PDF pages") from exc

    pdf = pdfium.PdfDocument(io.BytesIO(data))
    count = min(len(pdf), max(1, max_pages))
    if name == "rapidocr":
        # RapidOCR logs every model load at INFO; the pipeline's own log is the
        # useful one. Keep warnings and errors, drop the banner.
        logging.getLogger("RapidOCR").setLevel(logging.WARNING)
        from rapidocr import RapidOCR
        engine = RapidOCR()
        read = lambda image: _result_texts(engine(image))  # noqa: E731
    else:
        import pytesseract
        read = lambda image: [pytesseract.image_to_string(image)]  # noqa: E731

    lines: list[str] = []
    for index in range(count):
        page = pdf[index]
        image = page.render(scale=dpi / 72).to_pil()
        lines.extend(read(image))
    text = "\n".join(line for line in lines if line).strip()
    return {
        "text": text,
        "pages": count,
        "backend": name,
        "dpi": dpi,
        "empty": not bool(text),
    }
