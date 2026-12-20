#!/usr/bin/env bash
# vm-boot.sh — build and boot the AIOS standalone initramfs in QEMU.
#
# Boots aiosd as PID 1 on a bare kernel (no host OS underneath):
# hardware probe -> capability matching -> sandbox -> services -> memory -> IPC.
#
# Requirements: qemu-system-x86, busybox, cpio, gzip, a built aiosd.
# Usage:
#   ./tools/vm-boot.sh            # build initramfs + boot (interactive console)
#   ./tools/vm-boot.sh --build    # only build the initramfs image
#   VM_RAM=8192 VM_CPUS=8 ./tools/vm-boot.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD="${ROOT}/var/vm"
INITRD="${BUILD}/aios-initrd.cpio.gz"
VM_RAM="${VM_RAM:-4096}"
VM_CPUS="${VM_CPUS:-4}"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"

if [[ ! -x "${ROOT}/target/release/aiosd" ]]; then
  echo "building aiosd (release)..." >&2
  cargo build --release -p aiosd --manifest-path "${ROOT}/Cargo.toml"
fi

if [[ "${1:-}" == "--build" ]]; then
  : # build only
fi

mkdir -p "${BUILD}/rootfs"
cd "${BUILD}/rootfs"
rm -rf bin etc lib lib64 sbin var notes proc sys dev tmp init aiosd
mkdir -p bin etc lib/x86_64-linux-gnu lib64 sbin var/services var/memory var/growth var/apps notes proc sys dev tmp

cp "${ROOT}/target/release/aiosd" aiosd
cp /usr/bin/busybox bin/busybox
for lib in $(ldd "${ROOT}/target/release/aiosd" | grep -oE '/[^ ]+\.so[^ ]*'); do
  cp "$lib" lib/x86_64-linux-gnu/
done
cp /lib64/ld-linux-x86-64.so.2 lib64/ 2>/dev/null || cp /lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 lib64/

cat > etc/config.toml <<'EOF'
# AIOS VM config — no model in the initramfs (too large for RAM boot).
# All OS layers (sandbox, jail, policy, services, memory, IPC) are exercised.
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
echo "  AIOS standalone boot — initramfs, aiosd is PID 1"
echo "======================================================"
echo ""
cd /
echo "--- OS self-check (aiosd demo) ---"
/aiosd demo
echo ""
echo "--- services ---"
/aiosd services list 2>/dev/null
echo ""
echo "--- IPC listener ---"
/aiosd serve &
sleep 1
printf '{"token":"t0st","tool":"sys.info","args":{}}\n' | /bin/busybox nc -w 2 127.0.0.1 9810 && echo "" || echo "(ipc probe failed)"
kill %1 2>/dev/null
echo ""
echo "======================================================"
echo "  AIOS boot complete. 'poweroff -f' to shut down."
echo "======================================================"
exec /bin/sh
EOF
chmod +x init

find . | cpio -o -H newc 2>/dev/null | gzip > "${INITRD}"
echo "initramfs: ${INITRD} ($(du -h "${INITRD}" | cut -f1))"

if [[ "${1:-}" == "--build" ]]; then
  exit 0
fi

if [[ ! -r "${KERNEL}" ]]; then
  echo "kernel ${KERNEL} not readable (try: sudo cp it, or set KERNEL=...)" >&2
  exit 1
fi

exec qemu-system-x86_64 \
  -kernel "${KERNEL}" \
  -initrd "${INITRD}" \
  -append "console=ttyS0 panic=-1 quiet" \
  -nographic \
  -m "${VM_RAM}" -smp "${VM_CPUS}" \
  -no-reboot