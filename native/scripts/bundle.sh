#!/usr/bin/env bash
# Bundles the native app with the models it loads, the sentence-embedding model
# folder (`minilm/`) and the OCR model folder (`ocr/`), as `rune bundle` resources:
# `Contents/Resources` in the macOS `.app`, `usr/share/quill-native` on Linux and
# next to the executable on Windows, where `native/src/embed.rs` and
# `native/src/ocr.rs` find them. The app needs no Python and no search server.
#
#   native/scripts/build-tools.sh        # once: stages the models
#   native/scripts/bundle.sh app,dmg     # macOS; appimage,deb on Linux; win-dir,win-zip on Windows
#
# Reads VERSION (default: native/Cargo.toml's) and, on macOS, APPLE_SIGN_IDENTITY
# (default: ad-hoc). Builds the release app and the bundler when they are missing.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
formats=${1:?which formats, for example app,dmg or appimage,deb}
out=${2:-$root/dist}
tools=${TOOLS_DIR:-$root/native/target/tools}
# Git Bash on Windows spells paths /d/a/...; the Windows rune binary needs D:/a/...
command -v cygpath >/dev/null 2>&1 && tools=$(cygpath -m "$tools")
cd "$root"

exe=native/target/release/quill-native
[ -f "$exe.exe" ] && exe="$exe.exe"
[ -f "$exe" ] || (cd native && cargo build --release)

rune=native/vendor/rune/target/release/rune
if [ ! -f "$rune" ] && [ ! -f "$rune.exe" ]; then
  (cd native/vendor/rune && cargo build --release -p rune-cli)
fi
[ -f "$rune.exe" ] && rune="$rune.exe"

version=${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' native/Cargo.toml | head -1)}

icon=native/assets/icon/kahku.png
sign=()
if [ "$(uname -s)" = Darwin ]; then
  icon=native/assets/icon/kahku.icns
  sign=(--sign-identity "${APPLE_SIGN_IDENTITY:--}")
fi

resources=()
# `rune bundle --resource` copies a directory recursively, so the model folder goes in whole.
if [ ! -f "$tools/minilm/model.onnx" ]; then
  echo "bundle.sh: no embedding model in $tools/minilm; run native/scripts/build-tools.sh first" >&2
  exit 1
fi
resources+=(--resource "$tools/minilm:minilm")
for model in PP-OCRv6_det_small PP-OCRv6_rec_small ch_ppocr_mobile_v2.0_cls_mobile; do
  if [ ! -f "$tools/ocr/$model.onnx" ]; then
    echo "bundle.sh: no OCR model $model.onnx in $tools/ocr; run native/scripts/build-tools.sh first" >&2
    exit 1
  fi
done
resources+=(--resource "$tools/ocr:ocr")

"$rune" bundle \
  --manifest-path native/Cargo.toml \
  --bin-path "$exe" \
  --name kahku \
  --id app.quill.native \
  --version "$version" \
  --icon "$icon" \
  --category Office \
  "${resources[@]}" \
  "${sign[@]}" \
  --format "$formats" \
  -o "$out"
ls -l "$out"
