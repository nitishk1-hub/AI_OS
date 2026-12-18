#!/usr/bin/env bash
# Bootstrap the AIOS runtime pieces (all live under gitignored var/):
#   - native brain GGUF (Qwen2.5-1.5B-Instruct Q4_K_M, ~1.1 GB, CPU-friendly)
#   - voice venv (faster-whisper STT + piper TTS)
#   - two piper voices — the USER chooses which one speaks (aiosd voice girl|guy)
# Idempotent: safe to re-run; skips what already exists.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== aios bootstrap =="

# 1. build the OS
cargo build --release -q

# 2. config + dirs
./target/release/aiosd init

# 3. native brain weights
MODEL_DIR="var/models"
MODEL="$MODEL_DIR/qwen2.5-1.5b-instruct-q4km.gguf"
if [ ! -f "$MODEL" ]; then
  echo "-- downloading native brain (~1.1 GB)"
  mkdir -p "$MODEL_DIR"
  curl -L -o "$MODEL" "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf"
fi
echo "-- brain: $MODEL ($(du -h "$MODEL" | cut -f1))"

# 4. voice runtime (isolated venv, does not touch any system python)
VV="var/voice-venv"
if [ ! -x "$VV/bin/python" ]; then
  echo "-- creating voice venv"
  python3 -m venv "$VV"
  "$VV/bin/pip" install -q --upgrade pip
  "$VV/bin/pip" install -q "av<19" faster-whisper piper-tts
fi
# av pin: faster-whisper needs metadata_errors kwarg present in av 14-18
"$VV/bin/python" - <<'EOF'
import av, faster_whisper
assert tuple(map(int, av.__version__.split(".")[:2])) >= (14, 0), av.__version__
print(f"-- voice venv ok: faster-whisper {faster_whisper.__version__}, av {av.__version__}")
EOF

# 5. voices: girl (lessac) + guy (ryan); user picks, nothing is decided for them
mkdir -p var/voices
for v in en_US-lessac-medium en_US-ryan-high; do
  if [ ! -f "var/voices/$v.onnx" ]; then
    echo "-- downloading voice $v"
    "$VV/bin/python" -m piper.download_voices "$v" --data-dir var/voices >/dev/null
  fi
done

# 6. wire config to the bootstrap paths (only the lines we own)
python3 - <<'EOF'
import re
p = "etc/config.toml"
s = open(p).read()
s = re.sub(r'(?m)^model_path = .*$', 'model_path = "var/models/qwen2.5-1.5b-instruct-q4km.gguf"', s)
s = re.sub(r'(?m)^enabled = false$', 'enabled = true', s, count=1)  # [brain] is the first 'enabled'
s = re.sub(r'(?m)^python = .*$', 'python = "var/voice-venv/bin/python"', s)
open(p, "w").write(s)
print("-- config wired: brain enabled + voice venv")
EOF

echo
echo "== done =="
echo "try:   ./target/release/aiosd demo"
echo "       ./target/release/aiosd chat \"what files are in notes?\""
echo "       ./target/release/aiosd voice girl   # or: voice guy (your choice)"
echo "       ./target/release/aiosd jarvis text"
echo "       ./target/release/aiosd call growth '{\"op\":\"ingest\",\"url\":\"https://github.com/you/anything\"}'"
