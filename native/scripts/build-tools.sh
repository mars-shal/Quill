#!/usr/bin/env bash
# Stages the models the native app bundles beside itself, in `native/target/tools`
# (or the folder given as the first argument), where `native/scripts/bundle.sh`
# picks them up:
#
# - `minilm/`: the sentence-embedding model (all-MiniLM-L6-v2, the ONNX export
#   fastembed runs) that native/src/embed.rs loads;
# - `ocr/`: PaddleOCR's PP-OCRv6 detector and recogniser and the text-direction
#   classifier (the ONNX files RapidOCR runs) that native/src/ocr.rs loads.
#
# Nothing here needs Python. Files are copied from local caches when a checkout
# already has them (the sidecar build's fastembed cache, the repo's .venv), and
# downloaded from pinned URLs otherwise; every file is checked against its SHA-256.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-$root/native/target/tools}
mkdir -p "$out"
cd "$root"

# The embedding model: three files of a pinned revision of the Hugging Face repo
# fastembed loads, copied from build/fastembed-cache when a sidecar build left it
# there, downloaded otherwise.
model_repo=Qdrant/all-MiniLM-L6-v2-onnx
model_rev=d13954661f83248295ba75c1ed411eef3b7b936e
model_files=(
  "model.onnx bbd7b466f6d58e646fdc2bd5fd67b2f5e93c0b687011bd4548c420f7bd46f0c5"
  "tokenizer.json 851ca67100d372ca3ae031a6abd168f53489eebfd7d89523f35c5c9b4d372c3c"
  "tokenizer_config.json abda01c8c14c5151ae498aceb30db406d6b91242c394fd88d3b6fd5a63a101e6"
)
cache=build/fastembed-cache/models--Qdrant--all-MiniLM-L6-v2-onnx/snapshots/$model_rev

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

mkdir -p "$out/minilm"
for entry in "${model_files[@]}"; do
  read -r name sum <<<"$entry"
  target=$out/minilm/$name
  if [ -f "$target" ] && [ "$(sha256_of "$target")" = "$sum" ]; then
    continue
  fi
  if [ -f "$cache/$name" ]; then
    cp -L "$cache/$name" "$target"
  else
    echo "==> embedding model: downloading $name"
    curl -fsSL --retry 3 -o "$target.part" "https://huggingface.co/$model_repo/resolve/$model_rev/$name"
    mv "$target.part" "$target"
  fi
  if [ "$(sha256_of "$target")" != "$sum" ]; then
    rm -f "$target"
    echo "build-tools.sh: $name does not match its pinned SHA-256" >&2
    exit 1
  fi
done

# The OCR models: the three files of RapidOCR 3.10.0 (its default_models.yaml pins
# their URLs and SHA-256), copied from the repo's .venv when RapidOCR is installed
# there, downloaded from the same pinned location otherwise.
ocr_base=https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx
ocr_files=(
  "PP-OCRv6_det_small.onnx PP-OCRv6/det/PP-OCRv6_det_small.onnx 090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f"
  "PP-OCRv6_rec_small.onnx PP-OCRv6/rec/PP-OCRv6_rec_small.onnx 6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884"
  "ch_ppocr_mobile_v2.0_cls_mobile.onnx PP-OCRv4/cls/ch_ppocr_mobile_v2.0_cls_mobile.onnx e47acedf663230f8863ff1ab0e64dd2d82b838fceb5957146dab185a89d6215c"
)
rapidocr_dir=""
if [ -x .venv/bin/python ]; then
  rapidocr_dir=$(.venv/bin/python -I -c 'import pathlib, rapidocr; print(pathlib.Path(rapidocr.__file__).parent)' 2>/dev/null || true)
fi

mkdir -p "$out/ocr"
for entry in "${ocr_files[@]}"; do
  read -r name remote sum <<<"$entry"
  target=$out/ocr/$name
  if [ -f "$target" ] && [ "$(sha256_of "$target")" = "$sum" ]; then
    continue
  fi
  if [ -n "$rapidocr_dir" ] && [ -f "$rapidocr_dir/models/$name" ] && [ "$(sha256_of "$rapidocr_dir/models/$name")" = "$sum" ]; then
    cp -L "$rapidocr_dir/models/$name" "$target"
  else
    echo "==> OCR model: downloading $name"
    curl -fsSL --retry 3 -o "$target.part" "$ocr_base/$remote"
    mv "$target.part" "$target"
  fi
  if [ "$(sha256_of "$target")" != "$sum" ]; then
    rm -f "$target"
    echo "build-tools.sh: $name does not match its pinned SHA-256" >&2
    exit 1
  fi
done
# The models' licence record travels with them (Apache-2.0, Baidu and the PaddleOCR authors):
# RapidOCR's own copy when it is installed locally, else a short record of the same terms.
copied=""
if [ -n "$rapidocr_dir" ]; then
  for licence in "$rapidocr_dir"/../rapidocr-*.dist-info/licenses/MODEL_LICENSES.md; do
    [ -f "$licence" ] && cp -L "$licence" "$out/ocr/MODEL_LICENSES.md" && copied=1
  done
fi
if [ -z "$copied" ]; then
  cat > "$out/ocr/MODEL_LICENSES.md" <<'EOF'
# OCR models

PP-OCRv6_det_small.onnx, PP-OCRv6_rec_small.onnx and ch_ppocr_mobile_v2.0_cls_mobile.onnx
are PaddleOCR models (Copyright Baidu and the PaddlePaddle authors), converted to ONNX
and published by RapidOCR (https://github.com/RapidAI/RapidOCR). They are licensed under
the Apache License, Version 2.0: https://www.apache.org/licenses/LICENSE-2.0
EOF
fi
ls -l "$out"
