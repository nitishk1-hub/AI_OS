#!/usr/bin/env bash
# vm-boot.sh — build and boot the AivonOS standalone initramfs in QEMU.
#
# Modes:
#   ./tools/vm-boot.sh              minimal boot: OS layers only (no model)
#   ./tools/vm-boot.sh --ai         full boot: 7B brain from a virtio data disk
#                                   + persistent var/ state across reboots
#   ./tools/vm-boot.sh --build      only build images, don't boot
#
# Env:
#   VM_RAM   (default: 4096 minimal / 12288 --ai)
#   VM_CPUS  (default: 4 / 8 for --ai)
#   KERNEL   (default: /boot/vmlinuz-$(uname -r); sudo cp if not readable)
#
# The --ai data disk (var/vm/aivon-data.img, 6G sparse) carries:
#   /data/models/*.gguf        the 7B split model
#   /data/aivon/var/            persistent OS state (memory, services, growth, audit)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD="${ROOT}/var/vm"
INITRD="${BUILD}/aivon-initrd.cpio.gz"
DATA_IMG="${BUILD}/aivon-data.img"
MODEL_DIR="${ROOT}/var/models"

AI=0
BUILD_ONLY=0
CI=0
for arg in "$@"; do
  case "$arg" in
    --ai) AI=1 ;;
    --build) BUILD_ONLY=1 ;;
    --ci) CI=1 ;;
  esac
done
[[ "${CI}" == "1" ]] && export CI

if [[ "${AI}" == "1" ]]; then
  VM_RAM="${VM_RAM:-12288}"
  VM_CPUS="${VM_CPUS:-8}"
else
  VM_RAM="${VM_RAM:-4096}"
  VM_CPUS="${VM_CPUS:-4}"
fi

if [[ ! -x "${ROOT}/target/release/aivond" ]]; then
  echo "building aivond (release)..." >&2
  cargo build --release -p aivond --manifest-path "${ROOT}/Cargo.toml"
fi

# ---------------------------------------------------------------- data disk
if [[ "${AI}" == "1" && ! -f "${DATA_IMG}" ]]; then
  echo "building AivonOS data disk (one-time; copies the 7B model)..." >&2
  STAGE="${BUILD}/stage"
  mkdir -p "${STAGE}/models" "${STAGE}/aivon/var/services" "${STAGE}/aivon/var/memory" \
           "${STAGE}/aivon/var/growth" "${STAGE}/aivon/var/apps"
  ln -f "${MODEL_DIR}"/qwen2.5-7b-instruct-q4_k_m-0000*.gguf "${STAGE}/models/" 2>/dev/null || \
    cp "${MODEL_DIR}"/qwen2.5-7b-instruct-q4_k_m-0000*.gguf "${STAGE}/models/"
  truncate -s 6G "${DATA_IMG}"
  mke2fs -q -d "${STAGE}" -L aivondata -m 0 "${DATA_IMG}"
  echo "data disk: ${DATA_IMG}"
fi

# ---------------------------------------------------------------- initramfs
mkdir -p "${BUILD}/rootfs"
cd "${BUILD}/rootfs"
rm -rf bin etc lib lib64 sbin var notes proc sys dev tmp init aivond
mkdir -p bin etc lib/x86_64-linux-gnu lib64 sbin var/services var/memory var/growth var/apps notes proc sys dev tmp

cp "${ROOT}/target/release/aivond" aivond
cp /usr/bin/busybox bin/busybox
for lib in $(ldd "${ROOT}/target/release/aivond" | grep -oE '/[^ ]+\.so[^ ]*'); do
  cp "$lib" lib/x86_64-linux-gnu/
done
cp /lib64/ld-linux-x86-64.so.2 lib64/ 2>/dev/null || cp /lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 lib64/

BASE_CFG='exec_allow = ["ls", "cat", "head", "tail", "wc", "sort", "grep", "echo", "date", "uptime", "df", "du", "free"]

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
face_bind = "0.0.0.0:9811"
'

if [[ "${AI}" == "1" ]]; then
  cat > etc/config.toml <<EOF
${BASE_CFG}
[brain]
enabled = true
max_tokens = 220
model_path = "/data/models/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf"
n_ctx = 2048
temperature = 0.3
EOF

  cat > init <<'EOF'
#!/bin/busybox sh
/bin/busybox --install -s /bin/ 2>/dev/null
/bin/busybox --install -s /sbin/ 2>/dev/null
mount -t proc none /proc
mount -t sysfs none /sys
mount -t devtmpfs none /dev 2>/dev/null
mount -t tmpfs none /tmp

# Networking (QEMU user-net): enables host -> VM face via port-forward.
ip link set lo up 2>/dev/null
ip link set eth0 up 2>/dev/null
echo "--- network ---"
ip -o link show 2>/dev/null | head -4
# Static config: QEMU slirp always uses 10.0.2.0/24 (udhcpc needs a script
# that an initramfs doesn't have, so configure directly — deterministic).
ip addr flush dev eth0 2>/dev/null
ip addr add 10.0.2.15/24 dev eth0 2>/dev/null
ip route add default via 10.0.2.2 dev eth0 2>/dev/null
echo "nameserver 10.0.2.3" > /etc/resolv.conf
ip -o addr show eth0 2>/dev/null | head -2

echo ""
echo "======================================================"
echo "  AivonOS standalone boot (AI) — aivond is PID 1"
echo "======================================================"
echo ""
cd /

# Mount the persistent data disk (models + var state).
mkdir -p /data
mount -t ext4 /dev/vda /data || echo "WARN: data disk mount failed"
ls /data/models/ 2>/dev/null

# Persistent var/: first boot seeds it on the disk, later boots reuse it.
if [ ! -d /data/aivon/var ]; then
  mkdir -p /data/aivon/var/services /data/aivon/var/memory /data/aivon/var/growth /data/aivon/var/apps
fi
rm -rf /var
ln -s /data/aivon/var /var

echo "--- brain status ---"
/aivond brain status
echo ""

echo "--- OS self-check (aivond demo) ---"
/aivond demo 2>&1 | tail -20
echo ""

echo "--- AivonOS thinks (brain ask) ---"
/aivond brain ask "Reply with exactly: ai-brain-online"
echo ""

echo "--- agent turn (tools + brain) ---"
/aivond chat "What is in the notes folder? Use a tool." 2>&1 | tail -6
echo ""

# The face: served for the HOST browser via QEMU port-forward (host:9811).
/aivond face &
FACE_PID=$!
sleep 2
echo "--- face self-test (inside VM) ---"
wget -q -O /tmp/face.html http://127.0.0.1:9811/ && echo "face serving: $(wc -c < /tmp/face.html) bytes" || echo "face self-test FAILED"

echo "======================================================"
echo "  AivonOS AI boot complete. Persistent state on /data."
echo "  FACE: open http://localhost:9811 in your HOST browser"
echo "  'poweroff -f' to shut down; state survives reboot."
echo "======================================================"
if grep -q aivon-ci /proc/cmdline; then
  sleep 3
  sync
  /sbin/poweroff -f
fi
exec /bin/sh
EOF
  chmod +x init
else
  cat > etc/config.toml <<EOF
${BASE_CFG}
[brain]
enabled = false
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
echo "  AivonOS standalone boot — initramfs, aivond is PID 1"
echo "======================================================"
echo ""
cd /
echo "--- OS self-check (aivond demo) ---"
/aivond demo
echo ""
echo "--- services ---"
/aivond services list 2>/dev/null
echo ""
echo "--- IPC listener ---"
/aivond serve &
sleep 1
printf '{"token":"t0st","tool":"sys.info","args":{}}\n' | /bin/busybox nc -w 2 127.0.0.1 9810 && echo "" || echo "(ipc probe failed)"
kill %1 2>/dev/null
echo ""
# networking + face for host browser
ip link set lo up 2>/dev/null
ip link set eth0 up 2>/dev/null
echo "--- network ---"
ip -o link show 2>/dev/null | head -4
# Static config: QEMU slirp always uses 10.0.2.0/24 (udhcpc needs a script
# that an initramfs doesn't have, so configure directly — deterministic).
ip addr flush dev eth0 2>/dev/null
ip addr add 10.0.2.15/24 dev eth0 2>/dev/null
ip route add default via 10.0.2.2 dev eth0 2>/dev/null
echo "nameserver 10.0.2.3" > /etc/resolv.conf
ip -o addr show eth0 2>/dev/null | head -2
/aivond face &
sleep 2
wget -q -O /dev/null http://127.0.0.1:9811/ && echo "face serving on host http://localhost:9811" || echo "face self-test failed"
echo ""
echo "======================================================"
echo "  AivonOS boot complete. 'poweroff -f' to shut down."
echo "  FACE: http://localhost:9811 (host browser)"
echo "======================================================"
if grep -q aivon-ci /proc/cmdline; then
  sleep 3
  sync
  /sbin/poweroff -f
fi
exec /bin/sh
EOF
  chmod +x init
fi

find . | cpio -o -H newc 2>/dev/null | gzip > "${INITRD}"
echo "initramfs: ${INITRD} ($(du -h "${INITRD}" | cut -f1))"

if [[ "${BUILD_ONLY}" == "1" ]]; then
  exit 0
fi

KERNEL_USE="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
if [[ ! -r "${KERNEL_USE}" ]]; then
  echo "kernel ${KERNEL_USE} not readable (try: sudo cp it, or set KERNEL=...)" >&2
  exit 1
fi

APPEND="console=ttyS0 panic=-1 quiet"
[[ "${CI}" == "1" ]] && APPEND="${APPEND} aivon-ci"
QEMU_ARGS=(
  -kernel "${KERNEL_USE}"
  -initrd "${INITRD}"
  -append "${APPEND}"
  -nographic
  -m "${VM_RAM}" -smp "${VM_CPUS}"
  -no-reboot
)
if [[ -r /dev/kvm && -w /dev/kvm ]]; then
  QEMU_ARGS+=( -enable-kvm )
fi
# user-mode networking with face port-forward: host browser -> http://localhost:9811 -> VM face
# virtio-net: built into the kernel (=y); e1000 is a module and invisible to initramfs boots
QEMU_ARGS+=( -netdev "user,id=n0,hostfwd=tcp::9811-:9811" -device "virtio-net-pci,netdev=n0" )
if [[ "${AI}" == "1" ]]; then
  QEMU_ARGS+=( -drive "file=${DATA_IMG},if=virtio,format=raw,index=0,media=disk" )
  # llama.cpp builds with -march=native; the default qemu64 CPU lacks AVX2/FMA
  # and the binary would die with SIGILL. Expose the host CPU instead (KVM only).
  if [[ -r /dev/kvm && -w /dev/kvm ]]; then
    QEMU_ARGS+=( -cpu host )
  else
    echo "WARN: no KVM; TCG cannot emulate -cpu host — AI mode may SIGILL" >&2
  fi
fi

exec qemu-system-x86_64 "${QEMU_ARGS[@]}"