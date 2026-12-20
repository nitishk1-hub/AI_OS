#!/usr/bin/env bash
# mk-pi-image.sh — build an AIOS boot image for Raspberry Pi 4/5 (standalone OS).
#
# AIOS boots on the Pi as the OS itself: Pi firmware -> Pi kernel ->
# AIOS initramfs -> aiosd (PID 1). No Raspberry Pi OS, no distro.
#
# The Pi firmware requires the Pi's own kernel + firmware files, so this
# script takes them as input (from any Raspberry Pi OS SD card / GitHub
# rpi-firmware release):
#
#   ./tools/mk-pi-image.sh --firmware <dir-with-bcm2711-rp1_files> \
#       --kernel <kernel8.img or Image file> [--out dist/aios-pi.img]
#
# Typical --firmware contents (Pi 4): bootcode.bin, start.elf, start4.elf,
# fixup4.dat, backups/*.dtb, overlays/*.dtbo. Pi 5 uses start4x.elf etc.
#
# Output: a raw SD-card image (FAT32 boot partition) you can dd to a card:
#   sudo dd if=dist/aios-pi.img of=/dev/sdX bs=4M conv=fsync
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${ROOT}/dist/aios-pi.img"
FIRMWARE=""
KERNEL=""
INITRD="${ROOT}/var/vm/aios-initrd-arm64.cpio.gz"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --firmware) FIRMWARE="$2"; shift 2;;
    --kernel) KERNEL="$2"; shift 2;;
    --initrd) INITRD="$2"; shift 2;;
    --out) OUT="$2"; shift 2;;
    *) echo "unknown arg: $1" >&2; exit 1;;
  esac
done

[[ -n "$FIRMWARE" && -d "$FIRMWARE" ]] || { echo "usage: mk-pi-image.sh --firmware <dir> --kernel <file> [--out <img>]"; exit 1; }
[[ -n "$KERNEL" && -f "$KERNEL" ]] || { echo "missing --kernel (kernel8.img / Image for your Pi model)"; exit 1; }
[[ -f "$INITRD" ]] || { echo "building ARM64 initramfs first..."; "$ROOT/tools/vm-boot-arm.sh" --build; }

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# --- FAT32 boot partition (~512 MiB) ---
truncate -s 512M "$WORK/boot.fat"
mkfs.fat -F 32 "$WORK/boot.fat"

mkdir -p "$WORK/mnt"
# mount needs root; use mcopy/mtools if available, else instruct
if command -v mcopy >/dev/null; then
  # mtools: no root needed
  export MTOOLSRC=""
  mcopy -i "$WORK/boot.fat" "$FIRMWARE"/bootcode.bin ::/ 2>/dev/null || true
  for f in start4.elf start4x.elf start8.elf start.elf fixup4.dat fixup4x.dat fixup.dat; do
    [[ -f "$FIRMWARE/$f" ]] && mcopy -i "$WORK/boot.fat" "$FIRMWARE/$f" "::/$f"
  done
  mkdir -p "$WORK/dtb"
  [[ -d "$FIRMWARE/backups" ]] && for d in "$FIRMWARE"/backups/*.dtb; do mcopy -i "$WORK/boot.fat" "$d" "::/$(basename "$d")"; done
  [[ -d "$FIRMWARE/overlays" ]] && mmd -i "$WORK/boot.fat" ::/overlays
  # kernel: Pi firmware looks for kernel8.img (or Image + kernel= line)
  if [[ "$KERNEL" == *.img ]]; then
    mcopy -i "$WORK/boot.fat" "$KERNEL" "::/kernel8.img"
    KNAME="kernel8.img"
  else
    mcopy -i "$WORK/boot.fat" "$KERNEL" "::/Image"
    KNAME="Image"
  fi
  mcopy -i "$WORK/boot.fat" "$INITRD" "::/aios-initrd-arm64.cpio.gz"
  cat > "$WORK/config.txt" <<'EOF'
# AIOS standalone config (Raspberry Pi 4/5, 64-bit)
arm_64bit=1
dtoverlay=miniuart-bt
enable_uart=1
# boot AIOS: kernel + initramfs, aiosd becomes PID 1
kernel=Image
initramfs aios-initrd-arm64.cpio.gz followkernel
# UART console for headless viewing (115200 on GPIO 14/15)
enable_gic=1
uart_2ndstage=1
EOF
  # adjust kernel= line if we used kernel8.img
  if [[ "$KNAME" == "kernel8.img" ]]; then
    sed -i 's/^kernel=Image/kernel=kernel8.img/' "$WORK/config.txt"
  fi
  mcopy -i "$WORK/boot.fat" "$WORK/config.txt" "::/config.txt"
  cp "$WORK/boot.fat" "$OUT"
  echo ""
  echo "Pi image ready: $OUT"
  echo "Write it:       sudo dd if=$OUT of=/dev/sdX bs=4M conv=fsync"
  echo "View console:   serial UART (GPIO14/15, 115200) — AIOS self-check runs at boot"
else
  echo "mtools (mcopy) not found — install it (sudo apt install mtools)." >&2
  echo "Boot partition contents prepared at: $WORK (copy manually to a FAT32 partition)" >&2
  exit 1
fi