#!/usr/bin/env bash
# mk-pi-image.sh — build a complete AivonOS SD-card image for Raspberry Pi 4/5.
#
# AivonOS boots as the OS itself on the Pi:
#   Pi firmware -> kernel8.img -> ext4 rootfs -> /init -> aivond (PID 1)
#
# Layout (same proven structure as Raspberry Pi OS, minus the OS):
#   p1  FAT32  256 MiB  firmware + kernel8.img + config.txt + cmdline.txt
#   p2  ext4     1 GiB  AivonOS rootfs (busybox + aivond + init + etc/ + var/)
#
# Inputs (cached under var/vm/pi/ — extracted ONCE from the official
# Raspberry Pi OS Lite image; see --fetch-pios below):
#   kernel8.img, bootcode.bin, start4*.elf, fixup4*.dat, backups/*.dtb,
#   overlays/*.dtbo
# These files are DOWNLOADED at build time, never committed to this repo
# (kernel is GPL, firmware is BSD-3 — the operator's build fetches them).
#
# Usage:
#   ./tools/mk-pi-image.sh --fetch-pios     # download+extract Pi files (once)
#   ./tools/mk-pi-image.sh                  # build dist/aivon-pi.img
#   ./tools/mk-pi-image.sh --smoke-test     # also boot the rootfs tree in QEMU
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PI="${ROOT}/var/vm/pi"
OUT="${ROOT}/dist/aivon-pi.img"
SMOKE=0
FETCH=0
for arg in "$@"; do
  case "$arg" in
    --fetch-pios) FETCH=1;;
    --smoke-test) SMOKE=1;;
    --out) shift_next=1;;
  esac
done

# ---------------------------------------------------------------- fetch inputs
if [[ "$FETCH" == "1" ]]; then
  mkdir -p "$PI"
  IMG_XZ="$PI/rpios-lite.img.xz"
  if [[ ! -f "$IMG_XZ" ]]; then
    echo "fetching official Raspberry Pi OS Lite (64-bit) image ..."
    BASE="https://downloads.raspberrypi.com/raspios_lite_arm64/images"
    DIR="$(curl -s "$BASE/" | grep -oE 'href="raspios_lite_arm64-[0-9-]+/"' | tail -1 | grep -oE '[0-9-]+')"
    FILE="$(curl -s "$BASE/$DIR/" | grep -oE 'href="[0-9-]+-raspios-trixie-arm64-lite\.img\.xz"' | head -1 | sed 's/href="//;s/"//')"
    curl -L --fail -o "$IMG_XZ" "$BASE/$DIR/$FILE"
    curl -sL -o "$IMG_XZ.sha256" "$BASE/$DIR/$FILE.sha256"
    ( cd "$PI" && sha256sum -c "$(basename "$IMG_XZ").sha256" )
  fi
  echo "extracting boot partition (needs sudo for loop mount) ..."
  MNT="$PI/.mnt"
  # NOTE: the .xz must be decompressed before losetup can partition it.
  xz -dkf "$IMG_XZ"
  RAW="${IMG_XZ%.xz}"
  sudo mkdir -p "$MNT" "$PI/files"
  LOOP=$(sudo losetup -Pf --show "$RAW")
  sudo mount "${LOOP}p1" "$MNT"
  cp "$MNT/kernel8.img" "$PI/files/"
  for f in bootcode.bin start4.elf start4x.elf start8.elf start8b.elf fixup4.dat fixup4x.dat fixup.dat; do
    [[ -f "$MNT/$f" ]] && cp "$MNT/$f" "$PI/files/" || true
  done
  # dtb location changed across RPiOS generations: new layout puts *.dtb at
  # the FAT root; older ones under backups/. Handle both, keep both in cache.
  mkdir -p "$PI/files/backups" "$PI/files/overlays"
  for d in "$MNT"/*.dtb; do [[ -f "$d" ]] && { cp "$d" "$PI/files/"; cp "$d" "$PI/files/backups/"; }; done
  [[ -d "$MNT/backups" ]] && for d in "$MNT"/backups/*.dtb; do [[ -f "$d" ]] && cp "$d" "$PI/files/backups/"; done
  [[ -d "$MNT/overlays" ]] && cp "$MNT"/overlays/*.dtbo "$PI/files/overlays/" 2>/dev/null || true
  sudo umount "$MNT"
  sudo losetup -d "$LOOP"
  rm -rf "$MNT" "$RAW" "$IMG_XZ" "$IMG_XZ.sha256"
  sudo chown -R "$(id -un):$(id -gn)" "$PI/files"
  echo "Pi inputs cached in $PI/files:"
  ls "$PI/files" | head -8
  exit 0
fi

# ---------------------------------------------------------------- prerequisites
[[ -f "$PI/files/kernel8.img" ]] || { echo "run first: $0 --fetch-pios"; exit 1; }
command -v sfdisk >/dev/null || { echo "need sfdisk (apt: util-linux)"; exit 1; }
command -v mkfs.fat >/dev/null || { echo "need mkfs.fat (apt: dosfstools)"; exit 1; }
command -v mcopy >/dev/null || { echo "need mcopy (apt: mtools)"; exit 1; }
command -v mke2fs >/dev/null || { echo "need mke2fs (apt: e2fsprogs)"; exit 1; }

if [[ ! -f "$ROOT/target/aarch64-unknown-linux-gnu/release/aivond" ]]; then
  echo "cross-building aivond ..."
  (
    cd "$ROOT"
    export PATH="$HOME/.cargo/bin:$PATH"
    export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
    export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
    cargo build --release -p aivond --target aarch64-unknown-linux-gnu
  )
fi

# ---------------------------------------------------------------- rootfs tree (p2)
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
RT="$WORK/rootfs"
mkdir -p "$RT"/{bin,etc,lib,lib64,usr/lib,sbin,var/services,var/memory,var/growth,var/apps,notes,proc,sys,dev,tmp}

cp "$ROOT/target/aarch64-unknown-linux-gnu/release/aivond" "$RT/aivond"
cp "$ROOT/var/vm/busybox-aarch64" "$RT/bin/busybox"
chmod +x "$RT/bin/busybox" "$RT/aivond"

# glibc runtime for aivond
for lib in libc.so.6 libm.so.6 libgcc_s.so.1 libgomp.so.1 libstdc++.so.6 libpthread.so.0; do
  [[ -e "/usr/aarch64-linux-gnu/lib/$lib" ]] && cp "/usr/aarch64-linux-gnu/lib/$lib" "$RT/usr/lib/"
done
cp /usr/aarch64-linux-gnu/lib/libc.so.6 "$RT/lib/" 2>/dev/null || true
cp /usr/aarch64-linux-gnu/lib/ld-linux-aarch64.so.1* "$RT/lib64/" 2>/dev/null || true
# musl runtime for busybox
cp "$ROOT"/var/vm/musl-arm/* "$RT/lib/" 2>/dev/null || true

cp "$ROOT/etc/config.toml" "$RT/etc/config.toml"
# VM/Pi config: no local model by default (add one via fetch-model.sh or use a remote endpoint)
python3 - "$RT/etc/config.toml" <<'EOF'
import sys, re
p = sys.argv[1]
s = open(p).read()
s = re.sub(r'(?m)^enabled = true$', 'enabled = false', s, count=0)  # conservative: caller tunes
s = re.sub(r'(?m)^model_path = .*$', 'model_path = ""', s)
s = re.sub(r'(?m)^allow_private_network = .*$', 'allow_private_network = true', s)
open(p, "w").write(s)
EOF
# brain off unless a model exists on the card (user can add later)
sed -i '/^\[brain\]/,/^\[/{s/^enabled = .*/enabled = false/}' "$RT/etc/config.toml"

cat > "$RT/init" <<'EOF'
#!/bin/busybox sh
/bin/busybox --install -s /bin/ 2>/dev/null
/bin/busybox --install -s /sbin/ 2>/dev/null
mount -t proc none /proc
mount -t sysfs none /sys
mount -t devtmpfs none /dev 2>/dev/null
mount -t tmpfs none /tmp
# AivonOS workspace lives at / on the Pi root partition
echo ""
echo "======================================================"
echo "  AivonOS standalone boot (Raspberry Pi) — aivond is PID 1"
echo "======================================================"
echo ""
cd /
/aivond demo 2>&1 | tail -25
echo ""
echo "======================================================"
echo "  AivonOS on Pi ready. Face: aivond face (network up = host browse)"
echo "======================================================"
exec /bin/sh
EOF
chmod +x "$RT/init"

# ---------------------------------------------------------------- smoke test (optional)
if [[ "$SMOKE" == "1" ]]; then
  echo "--- smoke-testing rootfs tree as initramfs in QEMU (arm64) ---"
  ( cd "$RT" && find . | cpio -o -H newc 2>/dev/null | gzip > "$WORK/smoke.cpio.gz" )
  KERNEL_ARM="${ROOT}/var/vm/vmlinuz-arm64"
  timeout 240 qemu-system-aarch64 -M virt -cpu max \
    -kernel "$KERNEL_ARM" -initrd "$WORK/smoke.cpio.gz" \
    -append "console=ttyAMA0 panic=-1 quiet aivon-ci" \
    -nographic -m 2048 -smp 2 -no-reboot 2>&1 | grep -E "AivonOS|sandbox|ok=|Power down|panic" | head -8 || true
fi

# ---------------------------------------------------------------- assemble image
BOOT_FAT="$WORK/boot.fat"
ROOTFS_EXT4="$WORK/rootfs.ext4"
truncate -s 256M "$BOOT_FAT"
mkfs.fat -F 32 "$BOOT_FAT"

# firmware + kernel into FAT (mtools, no root)
for f in bootcode.bin start4.elf start4x.elf start8.elf start8b.elf fixup4.dat fixup4x.dat fixup.dat; do
  [[ -f "$PI/files/$f" ]] && mcopy -i "$BOOT_FAT" "$PI/files/$f" "::/$f"
done
mcopy -i "$BOOT_FAT" "$PI/files/kernel8.img" "::/kernel8.img"
mmd -i "$BOOT_FAT" ::/backups ::/overlays
# dtbs at FAT root (new firmware) AND mirrored to backups/ (older firmware)
for d in "$PI/files"/*.dtb; do
  [[ -f "$d" ]] && { mcopy -i "$BOOT_FAT" "$d" "::/$(basename "$d")"; mcopy -i "$BOOT_FAT" "$d" "::/backups/$(basename "$d")"; }
done
for d in "$PI/files"/overlays/*.dtbo; do [[ -f "$d" ]] && mcopy -i "$BOOT_FAT" "$d" "::/overlays/$(basename "$d")"; done

cat > "$WORK/config.txt" <<'EOF'
# AivonOS standalone config — Raspberry Pi 4 / 5 (64-bit)
arm_64bit=1
kernel=kernel8.img
enable_uart=1
uart_2ndstage=1
# AivonOS is the OS: rootfs on p2, no Raspberry Pi OS involved
dtoverlay=miniart-bt
EOF
mcopy -i "$BOOT_FAT" "$WORK/config.txt" "::/config.txt"

# single-line cmdline (Pi firmware requirement)
printf 'console=serial0,115200 console=tty1 rw root=/dev/mmcblk0p2 rootwait' > "$WORK/cmdline.txt"
mcopy -i "$BOOT_FAT" "$WORK/cmdline.txt" "::/cmdline.txt"

truncate -s 1073741824 "$ROOTFS_EXT4"   # mke2fs -d needs a pre-sized file
mke2fs -q -d "$RT" -L AivonOSROOT -m 1 "$ROOTFS_EXT4"

# final image: MBR, p1 FAT32 @ 4MiB (256MiB), p2 Linux (rest, 1GiB fs)
mkdir -p "$ROOT/dist"
IMG="$OUT"
# 8192 + 524288 (p1) + 2097152 (p2) = 2629632 sectors needed; 1400M = 2867200
truncate -s 1400M "$IMG"
{
  echo "label: dos"
  echo "unit: sectors"
  echo "start=8192, size=524288, type=c"   # p1: 4MiB..260MiB FAT32 (LBA)
  echo "start=532480, size=2097152, type=83" # p2: 260MiB..1.3GiB Linux
} | sfdisk "$IMG"

dd if="$BOOT_FAT" of="$IMG" bs=512 seek=8192 conv=notrunc status=none
dd if="$ROOTFS_EXT4" of="$IMG" bs=512 seek=532480 conv=notrunc status=none

( cd "$ROOT/dist" && sha256sum aivon-pi.img > aivon-pi.img.sha256 )
echo ""
echo "======================================================"
echo " AivonOS Pi image: $OUT ($(du -h "$IMG" | cut -f1))"
echo " checksum:      dist/aivon-pi.img.sha256"
echo ""
echo " Flash:  sudo dd if=$OUT of=/dev/sdX bs=4M conv=fsync"
echo " Boot:   insert card, power Pi, watch serial/HDMI console"
echo " After:  aivond endpoints (remote AI), fetch-model.sh (local AI)"
echo "======================================================"