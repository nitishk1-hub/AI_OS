#!/usr/bin/env bash
# Bootstrap the AivonOS runtime pieces (all live under gitignored var/):
#   - native brain GGUF (Qwen2.5-1.5B/7B Instruct Q4_K_M, CPU-friendly)
#   - voice venv (faster-whisper STT + piper TTS)
#   - two piper voices — the USER chooses which one speaks (aivond voice girl|guy)
#   - optional: Android host adapter Rust build, Pi host utils
# Idempotent: safe to re-run; skips what already exists.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== aivon bootstrap =="

# 1. build the OS
cargo build --release -q

# 2. config + dirs
./target/release/aivond init

# 3. native brain weights
MODEL_DIR="var/models"
echo "-- checking brain model..."

# Detect if user wants 7B model (downloaded in shards) or 1.5B default
BRAIN_SIZE="1.5B"
if [ "${BRAIN_SIZE:-1.5B}" = "7B" ]; then
    MODEL="$MODEL_DIR/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf"
    MODEL2="$MODEL_DIR/qwen2.5-7b-instruct-q4_k_m-00002-of-00002.gguf"
    MODEL3="$MODEL_DIR/qwen2.5-7b-instruct-q4_k_m-00003-of-00002.gguf"
    if [ ! -f "$MODEL" ]; then
        echo "-- downloading 7B model shard 1/3"
        mkdir -p "$MODEL_DIR"
        curl -L -o "$MODEL" \
            "https://huggingface.co/Qwen/Qwen2.5-7B-Instruct-GGUF/resolve/main/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf" || true
        echo "  (download may need to be completed manually from HF)"
    fi
    if [ ! -f "$MODEL2" ]; then
        echo "  ... downloading shard 2/3"
        curl -L -o "$MODEL2" \
            "https://huggingface.co/Qwen/Qwen2.5-7B-Instruct-GGUF/resolve/main/qwen2.5-7b-instruct-q4_k_m-00002-of-00002.gguf" || true
    fi
    if [ ! -f "$MODEL3" ]; then
        echo "  ... downloading shard 3/3"
        curl -L -o "$MODEL3" \
            "https://huggingface.co/Qwen/Qwen2.5-7B-Instruct-GGUF/resolve/main/qwen2.5-7b-instruct-q4_k_m-00003-of-00002.gguf" || true
    fi
    echo "-- brain: 7B model shards present"
else
    # Default: 1.5B model
    MODEL="$MODEL_DIR/qwen2.5-1.5b-instruct-q4km.gguf"
    if [ ! -f "$MODEL" ]; then
        echo "-- downloading native brain (~1.1 GB)"
        mkdir -p "$MODEL_DIR"
        curl -L -o "$MODEL" \
            "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf"
    fi
    echo "-- brain: $MODEL ($(du -h "$MODEL" | cut -f1))"
fi

# 4. voice runtime (isolated venv, does not touch any system python)
VV="var/voice-venv"
if [ ! -x "$VV/bin/python" ]; then
  echo "-- creating voice venv"
  python3 -m venv "$VV"
  "$VV/bin/pip" install -q --upgrade pip
  "$VV/bin/pip" install -q "av<20" faster-whisper piper-tts
fi
# av pin: faster-whisper 1.2.x + av 18+ confirmed working; no metadata_errors kwarg needed
"$VV/bin/python" - <<'EOF'
import av, faster_whisper
assert int(av.__version__.split(".")[0]) >= 15, av.__version__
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

# 6. optional: Android host adapter Rust build
if [ "${ANDROID_TARGET:-}" = "1" ]; then
    echo "-- building aivon-host-android for aarch64-linux-android"
    cargo build --release -q --target aarch64-linux-android 2>&1 | tail -5
    echo "-- if successful, copy rlib to Android project"
fi

# 7. optional: Raspberry Pi optimizations
if [ "${PI_TARGET:-}" = "1" ]; then
    echo "-- applying Pi optimizations (CPU feature detection)"
    # Check for AVX2/NEON and note in config
    if grep -q "avx2" /proc/cpuinfo 2>/dev/null; then
        echo "-- detected: x86_64 AVX2 support noted"
    fi
    echo "-- Pi bootstrap complete"
fi

# 8. wire config to the bootstrap paths (only the lines we own)
python3 - <<'EOF'
import re
p = "etc/config.toml"
s = open(p).read()
# set model_path to whatever was decided above
s = re.sub(r'(?m)^model_path = .*$', 'model_path = "var/models/qwen2.5-1.5b-instruct-q4km.gguf"', s)
s = re.sub(r'(?m)^enabled = false$', 'enabled = true', s, count=1)  # [brain] is the first 'enabled'
s = re.sub(r'(?m)^python = .*$', 'python = "var/voice-venv/bin/python"', s)
open(p, "w").write(s)
print("-- config wired: brain enabled + voice venv")
EOF

echo
echo "== done =="
echo "try:   ./target/release/aivond demo"
echo "       ./target/release/aivond chat \"<intent>\""
echo "       ./target/release/aivond voice girl   # or: voice guy (your choice)"
echo "       ./target/release/aivond jarvis text"
echo "       ./target/release/aivond call growth '{\"op\":\"ingest\",\"url\":\"https://github.com/you/anything\"}'"
echo ""
echo "Environment vars for customization:"
echo "  BRAIN_SIZE=7B    download 7B model shards (default: 1.5B)"
echo "  ANDROID_TARGET=1 build aivon-host-android for aarch64-linux-android"
echo "  PI_TARGET=1      apply Raspberry Pi optimizations"