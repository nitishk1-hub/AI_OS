#!/usr/bin/env bash
# build-all.sh — produce the AivonOS distribution bundle in dist/.
#
# Targets:
#   linux-x86_64   native binary (this machine)
#   linux-aarch64  cross binary (Raspberry Pi 4/5, ARM SBCs/servers)  [optional]
#   vm             initramfs image for QEMU (boot test / bare VM)
#   android        built ON-device via tools/build-android-termux.sh (see INSTALL.md)
#
# Usage: ./tools/build-all.sh [--no-aarch64]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"
DIST="$ROOT/dist"
STAMP="$(date +%Y%m%d)"
OUT="$DIST/aivon-$STAMP"
mkdir -p "$OUT"

NO_AARCH64=0
[[ "${1:-}" == "--no-aarch64" ]] && NO_AARCH64=1

echo "==> [1/4] linux-x86_64"
cargo build --release -p aivond
cp target/release/aivond "$OUT/aivond-linux-x86_64"

if [[ "$NO_AARCH64" == "0" ]]; then
  echo "==> [2/4] linux-aarch64 (cross)"
  if command -v aarch64-linux-gnu-gcc >/dev/null && \
     rustup target list --installed 2>/dev/null | grep -q aarch64-unknown-linux-gnu; then
    (
      export PATH="$HOME/.cargo/bin:$PATH"
      export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
      export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
      cargo build --release -p aivond --target aarch64-unknown-linux-gnu
    )
    cp "target/aarch64-unknown-linux-gnu/release/aivond" "$OUT/aivond-linux-aarch64"
  else
    echo "    skipped: install gcc-aarch64-linux-gnu, g++-aarch64-linux-gnu and"
    echo "    'rustup target add aarch64-unknown-linux-gnu' to enable this target"
  fi
else
  echo "==> [2/4] linux-aarch64 skipped (--no-aarch64)"
fi

echo "==> [3/5] vm images (x86_64 + arm64)"
./tools/vm-boot.sh --ai --build >/dev/null
cp var/vm/aivon-initrd.cpio.gz "$OUT/aivon-initrd.cpio.gz"
./tools/vm-boot-arm.sh --build >/dev/null
cp var/vm/aivon-initrd-arm64.cpio.gz "$OUT/aivon-initrd-arm64.cpio.gz"
# NOTE: aivon-data.img (models + persistent state, multi-GB) is intentionally
# NOT bundled — it is created on first `vm-boot.sh --ai` run on the target.

echo "==> [4/5] tools + platform docs"
mkdir -p "$OUT/tools" "$OUT/platform/android"
cp tools/vm-boot.sh tools/vm-boot-arm.sh tools/mk-pi-image.sh \
   tools/build-android-termux.sh "$OUT/tools/"
cp platform/android/README.md "$OUT/platform/android/DESIGN.md"

echo "==> [5/5] docs + checksums"
cp "$ROOT/dist/INSTALL.md" "$OUT/INSTALL.md" 2>/dev/null || true
( cd "$OUT" && sha256sum INSTALL.md aivon-initrd*.cpio.gz aivond-* tools/* platform/android/* > SHA256SUMS )

echo ""
echo "Bundle ready:"
ls -la "$OUT"
echo ""
echo "Android: standalone boot design in platform/android/DESIGN.md;"
echo "         on-device dev shell via tools/build-android-termux.sh."