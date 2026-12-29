"""Regenerates the OCR parity fixtures from the real RapidOCR (the Python sidecar's engine).

    uv run --frozen --extra ocr python native/tests/fixtures/ocr/generate.py

It renders three synthetic pages, runs RapidOCR on them step by step, and saves
what each step produced, so native/src/ocr/ can be checked against the engine it
replaces: detection boxes, classifier labels, recognised text, the final result,
and small hand-built cases for DB post-processing, the polygon offset, minimum
area rectangles, contours, perspective crops and CTC decoding.

The fixtures are committed; run this only when RapidOCR or the pipeline changes.
Needs the DejaVu and Liberation fonts (Debian: fonts-dejavu-core fonts-liberation).
"""

from __future__ import annotations

import base64
import json
from pathlib import Path

import cv2
import numpy as np
import pyclipper
from PIL import Image, ImageDraw, ImageFont
from rapidocr import RapidOCR
from rapidocr.ch_ppocr_det.utils import DBPostProcess
from rapidocr.ch_ppocr_rec.utils import CTCLabelDecode
from rapidocr.utils.process_img import get_rotate_crop_image
from shapely.geometry import Polygon

OUT = Path(__file__).resolve().parent
FONTS = "/usr/share/fonts/truetype"


def font(name: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(f"{FONTS}/{name}", size)


def page(width: int, height: int, lines: list[tuple[int, int, str, str, int]]) -> Image.Image:
    image = Image.new("RGB", (width, height), "white")
    draw = ImageDraw.Draw(image)
    for x, y, text, face, size in lines:
        draw.text((x, y), text, fill="black", font=font(face, size))
    return image


def make_pages() -> dict[str, Image.Image]:
    sans = "liberation/LiberationSans-Regular.ttf"
    serif = "dejavu/DejaVuSerif.ttf"
    lines = page(
        1100,
        640,
        [
            (60, 50, "Quarterly Report 2026", sans, 60),
            (60, 190, "The quick brown fox jumps over the lazy dog.", serif, 36),
            (60, 300, "Invoice 4821 is due on 31 March, total 1,250.00 USD", sans, 26),
            (60, 380, "Scanned pages must be read by the local engine.", sans, 22),
        ],
    )
    # One line turned by 10 degrees under a straight heading.
    strip = page(760, 90, [(20, 20, "Rotated line of printed text", sans, 40)])
    strip = strip.rotate(10, expand=True, fillcolor="white", resample=Image.BICUBIC)
    rotated = page(1000, 560, [(60, 40, "Field notes from the archive", sans, 44)])
    rotated.paste(strip, (80, 200))
    # A page scanned upside down: every line needs the 180 degree classifier.
    upside = page(
        1000,
        420,
        [
            (50, 40, "Minutes of the board meeting", sans, 44),
            (50, 160, "Attendance was recorded on 12 May 2025.", sans, 30),
        ],
    ).rotate(180)
    return {"lines.png": lines, "rotated.png": rotated, "upside.png": upside}


def listify(array) -> list:
    return np.asarray(array).tolist()


def reference(engine: RapidOCR, name: str, image: Image.Image) -> dict:
    """RapidOCR's own steps, in its own order, with each step's output kept."""
    original = engine.load_img(image)
    img, op_record = engine.preprocess_img(original)
    crops, det = engine.detect_and_crop(img, op_record)
    rotated_crops, cls = engine.cls_and_rotate(crops)
    rec = engine.recognize_txt(rotated_crops)
    final = engine(image)
    return {
        "image": name,
        "size": [image.width, image.height],
        "preprocess": op_record["preprocess"],
        "det": {"boxes": listify(det.boxes), "scores": [round(float(s), 5) for s in det.scores]},
        "cls": [[label, round(float(score), 5)] for label, score in cls.cls_res],
        "rec": [[text, float(score)] for text, score in zip(rec.txts, rec.scores)],
        "final": {
            "boxes": listify(final.boxes),
            "txts": list(final.txts),
            "scores": [float(s) for s in final.scores],
        },
    }


def b64(array: np.ndarray) -> str:
    return base64.b64encode(np.ascontiguousarray(array).tobytes()).decode()


def blob_map(rng: np.random.RandomState, height: int, width: int) -> np.ndarray:
    """A probability map (u8) of a few soft text-like blobs, some rotated, some faint."""
    canvas = np.zeros((height, width), np.uint8)
    for _ in range(rng.randint(3, 7)):
        cx, cy = rng.randint(10, width - 10), rng.randint(8, height - 8)
        w, h = rng.randint(6, 70), rng.randint(3, 16)
        angle = rng.choice([0, 0, rng.uniform(-25, 25)])
        rect = cv2.boxPoints(((cx, cy), (w, h), angle)).astype(np.int32)
        value = int(rng.choice([230, 255, 200, 110]))
        cv2.fillPoly(canvas, [rect], value)
    for _ in range(rng.randint(0, 3)):  # a ring: a contour with a hole
        cx, cy = rng.randint(14, width - 14), rng.randint(14, height - 14)
        cv2.ellipse(canvas, (cx, cy), (rng.randint(5, 12), rng.randint(4, 9)), 0, 0, 360, 240, 2)
    return cv2.GaussianBlur(canvas, (3, 3), 0)


def db_cases() -> list[dict]:
    post = DBPostProcess(
        thresh=0.3,
        box_thresh=0.5,
        max_candidates=1000,
        unclip_ratio=1.6,
        use_dilation=True,
        score_mode="fast",
    )
    cases = []
    for seed in range(8):
        rng = np.random.RandomState(seed)
        height, width = 96, 160
        pred_u8 = blob_map(rng, height, width)
        pred = (pred_u8.astype(np.float32) / 255.0)[None, None]
        for dest in ((height, width), (height * 2, width * 2)):
            boxes, scores = post(pred.copy(), dest)
            cases.append(
                {
                    "width": width,
                    "height": height,
                    "dest": list(dest),
                    "pred": b64(pred_u8),
                    "boxes": listify(boxes),
                    "scores": [float(s) for s in scores],
                }
            )
    return cases


def offset_cases() -> list[dict]:
    rng = np.random.RandomState(3)
    cases = []
    for _ in range(40):
        cx, cy = rng.uniform(40, 400), rng.uniform(40, 300)
        w, h = rng.uniform(8, 300), rng.uniform(4, 40)
        angle = float(rng.choice([0.0, 90.0, rng.uniform(0, 90)]))
        box = cv2.boxPoints(((cx, cy), (w, h), angle)).astype(np.float32)
        poly = Polygon(box)
        distance = poly.area * 1.6 / poly.length
        offset = pyclipper.PyclipperOffset()
        offset.AddPath(box, pyclipper.JT_ROUND, pyclipper.ET_CLOSEDPOLYGON)
        grown = np.array(offset.Execute(distance)).reshape(-1, 2)
        cases.append({"box": listify(box), "distance": distance, "grown": listify(grown)})
    return cases


def min_rect_cases() -> list[dict]:
    rng = np.random.RandomState(5)
    cases = []
    for _ in range(40):
        count = rng.randint(3, 40)
        points = np.unique(rng.randint(0, 120, size=(count, 2)).astype(np.int32), axis=0)
        if len(points) < 3:
            continue
        rect = cv2.minAreaRect(points.reshape(-1, 1, 2))
        cases.append(
            {
                "points": listify(points),
                "corners": listify(cv2.boxPoints(rect)),
                "short_side": float(min(rect[1])),
            }
        )
    return cases


def contour_cases() -> list[dict]:
    rng = np.random.RandomState(11)
    cases = []
    for _ in range(10):
        mask = (blob_map(rng, 60, 100) > 80).astype(np.uint8)
        found = cv2.findContours(mask * 255, cv2.RETR_LIST, cv2.CHAIN_APPROX_SIMPLE)
        contours = found[-2]
        cases.append(
            {
                "width": 100,
                "height": 60,
                "mask": b64(mask),
                "contours": [listify(c.reshape(-1, 2)) for c in contours],
            }
        )
    return cases


def ctc_cases() -> list[dict]:
    chars = list("abcdefghij kl")
    decoder = CTCLabelDecode(character=list(chars))
    rng = np.random.RandomState(9)
    vocab = len(chars) + 2  # blank, the characters, the space the decoder adds
    cases = []
    for _ in range(6):
        batch, steps = 3, 30
        logits = rng.uniform(0.0, 0.2, size=(batch, steps, vocab))
        for row in range(batch):
            for step in range(steps):
                if rng.rand() < 0.7:
                    logits[row, step, rng.randint(0, vocab)] += rng.uniform(0.5, 0.8)
        logits = np.round(logits, 4).astype(np.float32)
        lines, _ = decoder(logits, False)
        cases.append(
            {
                "vocab": chars,
                "steps": steps,
                "preds": listify(logits),
                "lines": [[text, score] for text, score in lines],
            }
        )
    return cases


def crop_case(image: Image.Image, det_box: list) -> dict:
    bgr = cv2.cvtColor(np.array(image), cv2.COLOR_RGB2BGR)
    points = np.array(det_box, dtype=np.float32)
    crop = get_rotate_crop_image(bgr, points.copy())
    Image.fromarray(cv2.cvtColor(np.ascontiguousarray(crop), cv2.COLOR_BGR2RGB)).save(OUT / "crop.png")
    return {"image": "rotated.png", "box": det_box, "size": [crop.shape[1], crop.shape[0]]}


def main() -> None:
    engine = RapidOCR()
    pages = make_pages()
    references = []
    for name, image in pages.items():
        image.save(OUT / name, optimize=True)
        references.append(reference(engine, name, image))
    # The rotated line's detection box, for the perspective crop case.
    rotated = next(r for r in references if r["image"] == "rotated.png")
    tilted = max(rotated["det"]["boxes"], key=lambda b: abs(b[0][1] - b[1][1]))
    payload = {
        "rapidocr": __import__("rapidocr").__version__ if hasattr(__import__("rapidocr"), "__version__") else "3.10.0",
        "pages": references,
        "crop": crop_case(pages["rotated.png"], tilted),
        "db": db_cases(),
        "offset": offset_cases(),
        "min_rect": min_rect_cases(),
        "contours": contour_cases(),
        "ctc": ctc_cases(),
    }
    (OUT / "reference.json").write_text(json.dumps(payload, separators=(",", ":")))
    for ref in references:
        print(ref["image"], ref["final"]["txts"], [round(s, 3) for s in ref["final"]["scores"]])


if __name__ == "__main__":
    main()
