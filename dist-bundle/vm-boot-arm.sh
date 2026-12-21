#!/usr/bin/env bash
# vm-boot-arm.sh — build and boot the AivonOS standalone ARM64 initramfs in QEMU.
#
# This is the Raspberry Pi / ARM-server path: aivond as PID 1 on an aarch64
# kernel, no host OS underneath. Verifiable here under qemu-system-aarch64
# (TCG), and the same initramfs layout works on real Pi hardware with the
# Pi's own kernel (see dist/INSTALL.md).
#
# Assets (auto-fetched to var/vm/ on first run if missing):
#   vmlinuz-arm64      aarch64 kernel (Debian cloud kernel by default)
#   busybox-aarch64    static musl busybox (Alpine minirootfs)
#
# Usage:
#   ./tools/vm-boot-arm.sh          # build + boot (interactive)
#   ./tools/vm-boot-arm.sh --ci     # headless: auto poweroff after self-check
#   ./tools/vm-boot-arm.sh --build  # only build the initramfs
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD="${ROOT}/var/vm"
INITRD="${BUILD}/aivon-initrd-arm64.cpio.gz"
KERNEL_ARM="${KERNEL_ARM64:-${BUILD}/vmlinuz-arm64}"
BUSYBOX_ARM="${BUILD}/busybox-aarch64"
VM_RAM="${VM_RAM:-4096}"
VM_CPUS="${VM_CPUS:-4}"

CI=0; BUILD_ONLY=0
for arg in "$@"; do
  case "$arg" in --ci) CI=1;; --build) BUILD_ONLY=1;; esac
done

# ---- assets ----
if [[ ! -f "${KERNEL_ARM}" ]]; then
  echo "fetching aarch64 test kernel (Debian cloud, arm64)..." >&2
  mkdir -p "${BUILD}"
  curl -sO --max-time 240 "http://deb.debian.org/debian/pool/main/l/linux/linux-image-6.12.95+deb12-cloud-arm64-unsigned_6.12.95-1~bpo12+1_arm64.deb"
  dpkg-deb -x linux-image-6.12.95+deb12-cloud-arm64-unsigned_6.12.95-1~bpo12+1_arm64.deb "${BUILD}/.kx"
  mv "${BUILD}/.kx/boot/vmlinuz-"* "${KERNEL_ARM}" && rm -rf "${BUILD}/.kx" linux-image-*.deb
fi
MUSL_DIR="${BUILD}/musl-arm"
if [[ ! -f "${BUSYBOX_ARM}" ]]; then
  echo "fetching aarch64 busybox + musl runtime (Alpine minirootfs)..." >&2
  mkdir -p "${BUILD}"
  curl -sO --max-time 120 "https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/aarch64/alpine-minirootfs-3.25.1-aarch64.tar.gz"
  mkdir -p "${BUILD}/.bx"
  # members are ./-prefixed; extract the whole (small) rootfs instead
  tar -xzf alpine-minirootfs-3.25.1-aarch64.tar.gz -C "${BUILD}/.bx"
  mv "${BUILD}/.bx/bin/busybox" "${BUSYBOX_ARM}" && chmod +x "${BUSYBOX_ARM}"
  # busybox is musl-dynamic: ship its loader + libc alongside
  mkdir -p "${MUSL_DIR}"
  for f in ld-musl-aarch64.so.1 libc.musl-aarch64.so.1; do
    src="$(find "${BUILD}/.bx/lib" -name "${f}*" | head -1)"
    [[ -n "$src" ]] && cp -L "$src" "${MUSL_DIR}/${f}"
  done
  rm -rf "${BUILD}/.bx" alpine-minirootfs-*.tar.gz
fi

# ---- binary ----
if [[ ! -f "${ROOT}/target/aarch64-unknown-linux-gnu/release/aivond" ]]; then
  echo "cross-building aivond for aarch64..." >&2
  (
    cd "${ROOT}"
    export PATH="$HOME/.cargo/bin:$PATH"
    export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
    export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
    cargo build --release -p aivond --target aarch64-unknown-linux-gnu
  )
fi

# ---- initramfs ----
mkdir -p "${BUILD}/rootfs-arm"
cd "${BUILD}/rootfs-arm"
rm -rf bin etc lib usr sbin var notes proc sys dev tmp init aivond
mkdir -p bin etc lib usr/lib sbin var/services var/memory var/growth var/apps notes proc sys dev tmp

cp "${ROOT}/target/aarch64-unknown-linux-gnu/release/aivond" aivond
cp "${BUSYBOX_ARM}" bin/busybox
chmod +x bin/busybox
# aarch64 shared libs for aivond (cross runtime)
for lib in /usr/aarch64-linux-gnu/lib/libc.so.6 /usr/aarch64-linux-gnu/lib/libm.so.6 \
           /usr/aarch64-linux-gnu/lib/libgcc_s.so.1 /usr/aarch64-linux-gnu/lib/libgomp.so.1 \
           /usr/aarch64-linux-gnu/lib/libstdc++.so.6 /usr/aarch64-linux-gnu/lib/libpthread.so.0; do
  [[ -e "$lib" ]] && cp "$lib" usr/lib/
done
cp /usr/aarch64-linux-gnu/lib/ld-linux-aarch64.so.1* lib/ 2>/dev/null || true
cp /usr/aarch64-linux-gnu/lib/libc.so.6 lib/ 2>/dev/null || true
# musl runtime for busybox (its interpreter is /lib/ld-musl-aarch64.so.1)
cp "${MUSL_DIR}"/* lib/ 2>/dev/null || true

cat > etc/config.toml <<'EOF'
exec_allow = ["ls", "cat", "head", "tail", "wc", "sort", "grep", "echo", "date", "uptime", "df", "du", "free"]

[agent]
jail_root = ""
fs_max_read_bytes = 262144
exec_max_mem_mb = 1024
exec_max_output_bytes = 16384
exec_timeout_ms = 5000
max_steps = 8
probe_timeout_ms = 700
temperature = 0.2
model = "qwen2.5:7b"

[memory]
enabled = true

[services]
allow_self_approve = false
run_at_boot = false

[brain]
enabled = false

[voice]
tts_enabled = false

[growth]
allow_python = false
autonomous = false

[learning]
reflect_at_boot = false

[serve]
bind = "127.0.0.1:9810"
ipc_allow_exec = false
ipc_token = "t0st"
face_bind = "127.0.0.1:9811"
EOF

cat > init <<'EOF'
#!/bin/busybox sh
/bin/busybox --install -s /bin/ 2>/dev/null
/bin/busybox --install -s /sbin/ 2>/dev/null
mount -t proc none /proc
mount -t sysfs none /sys
mount -t devtmpfs none /dev 2>/dev/null
mount -t tmpfs none /tmp
echo ""
echo "======================================================"
echo "  AivonOS standalone boot (ARM64) — aivond is PID 1"
echo "======================================================"
echo ""
cd /
echo "--- OS self-check (aivond demo) ---"
/aivond demo 2>&1 | tail -25
echo ""
echo "--- services ---"
/aivond services list 2>/dev/null
echo ""
echo "======================================================"
echo "  AivonOS ARM64 boot complete. 'poweroff -f' to shut down."
echo "======================================================"
if grep -q aivon-ci /proc/cmdline; then
  sync
  /sbin/poweroff -f
fi
exec /bin/sh
EOF
chmod +x init

find . | cpio -o -H newc 2>/dev/null | gzip > "${INITRD}"
echo "arm64 initramfs: ${INITRD} ($(du -h "${INITRD}" | cut -f1))"

[[ "$BUILD_ONLY" == "1" ]] && exit 0

if [[ ! -r "${KERNEL_ARM}" ]]; then
  echo "kernel ${KERNEL_ARM} missing" >&2
  exit 1
fi

APPEND="console=ttyAMA0 panic=-1 quiet"
[[ "$CI" == "1" ]] && APPEND="${APPEND} aivon-ci"

# TCG emulation (no KVM for aarch64 on x86 hosts) — slower but faithful.
exec qemu-system-aarch64 \
  -M virt -cpu max \
  -kernel "${KERNEL_ARM}" \
  -initrd "${INITRD}" \
  -append "${APPEND}" \
  -nographic \
  -m "${VM_RAM}" -smp "${VM_CPUS}" \
  -no-reboot