#!/usr/bin/env bash
# build-android-termux.sh — build AivonOS (aivond) directly ON an Android phone.
#
# Run this inside Termux on the device. No root needed (AivonOS runs as a
# normal app process; tier-2 capabilities). This is the supported Android
# path today; the APK/foreground-service tier (aivon-host-android contract
# + Kotlin supervisor) is the designed future milestone.
#
# One-time setup on the phone (Termux from F-Droid, NOT Play Store):
#   pkg update
#   pkg install rust cmake clang make python git
#   pip install numpy   (only if you enable voice via faster-whisper later)
#
# Then, from the AivonOS repo on the phone:
#   ./tools/build-android-termux.sh
#
# Output: $PREFIX/bin/aivond  (run `aivond face`, `aivond chat "..."`, etc.)
set -euo pipefail

if [ -z "${PREFIX:-}" ] || [ ! -d "${PREFIX}" ]; then
  echo "ERROR: this script must run inside Termux on Android (PREFIX not set)." >&2
  echo "Install Termux from F-Droid: https://f-droid.org/packages/com.termux/" >&2
  exit 1
fi

case "$(uname -o 2>/dev/null || uname)" in
  *inux*) uname -a | grep -qi android || { echo "WARNING: not obviously Android; continuing anyway"; } ;;
esac

command -v cargo >/dev/null || { echo "run: pkg install rust"; exit 1; }
command -v cmake >/dev/null || { echo "run: pkg install cmake"; exit 1; }
command -v clang >/dev/null || { echo "run: pkg install clang"; exit 1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# llama.cpp builds best with clang on Termux; keep defaults but cap jobs on phones.
JOBS="$(getprop ro.cpu.num 2>/dev/null || nproc)"
CARGO_BUILD_JOBS="$JOBS" cargo build --release -p aivond

mkdir -p "$PREFIX/bin"
cp target/release/aivond "$PREFIX/bin/aivond"

cat <<'DONE'

==========================================================
 AivonOS installed on this Android device.
   aivond chat "hello"        # agent turn (add a model first)
   aivond face                # visual face -> open in browser
   aivond legal               # license/compliance audit

 Model: download a GGUF (e.g. Qwen2.5-1.5B-Instruct q4_k_m,
 Apache-2.0) into var/models/ and set [brain].model_path in
 etc/config.toml. Small models run best on phones.
==========================================================
DONE