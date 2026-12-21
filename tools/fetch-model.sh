#!/usr/bin/env bash
# fetch-model.sh — download a permissively-licensed GGUF model into var/models/.
#
# Default: Qwen2.5-1.5B-Instruct Q4_K_M (~1.1 GB, Apache-2.0).
# The OS auto-matches model size to RAM, so pick by target:
#
#   ./tools/fetch-model.sh 1.5b          # default: 4+ GiB machines, Pi 4, phones
#   ./tools/fetch-model.sh 7b            # 16+ GiB machines (2-part split GGUF)
#   ./tools/fetch-model.sh 0.5b          # <2 GiB machines (if available)
#
# Legal: only Apache-2.0/MIT-licensed weights may be bundled or recommended
# (see `aivond legal`). Qwen2.5 series is Apache-2.0.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MODELS="$ROOT/var/models"
SIZE="${1:-1.5b}"
mkdir -p "$MODELS"

case "$SIZE" in
  0.5b)
    URL="https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf"
    OUT="$MODELS/qwen2.5-0.5b-instruct-q4km.gguf"
    ;;
  1.5b)
    URL="https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf"
    OUT="$MODELS/qwen2.5-1.5b-instruct-q4km.gguf"
    ;;
  7b)
    # llama.cpp native split format: part 1 + part 2 (loader finds siblings)
    BASE="https://huggingface.co/Qwen/Qwen2.5-7B-Instruct-GGUF/resolve/main"
    OUT1="$MODELS/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf"
    OUT2="$MODELS/qwen2.5-7b-instruct-q4_k_m-00002-of-00002.gguf"
    ;;
  *) echo "usage: fetch-model.sh [0.5b|1.5b|7b]" >&2; exit 1;;
esac

fetch() { # url out
  local url="$1" out="$2"
  if [[ -s "$out" ]]; then echo "already present: $out"; return; fi
  echo "downloading $url"
  curl -L --fail --progress-bar -o "$out.part" "$url"
  mv "$out.part" "$out"
}

if [[ "$SIZE" == "7b" ]]; then
  fetch "$BASE/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf" "$OUT1"
  fetch "$BASE/qwen2.5-7b-instruct-q4_k_m-00002-of-00002.gguf" "$OUT2"
  echo "set [brain].model_path = \"var/models/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf\" in etc/config.toml"
else
  fetch "$URL" "$OUT"
  echo "set [brain].model_path = \"var/models/$(basename "$OUT")\" in etc/config.toml"
fi

echo ""
echo "Verify: aivond brain status && aivond brain ask \"say ok\""
echo "Licenses: Qwen2.5 = Apache-2.0 (attribution in THIRD-PARTY-attributions.txt)"