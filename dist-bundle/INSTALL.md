# AIOS — Install Guide (Standalone OS)

AIOS is **an operating system, not an app**. On every platform it runs as
the system itself: `aiosd` is PID 1, the kernel is the only thing beneath
it, and everything (bus, capabilities, agent, brain, memory, services,
growth, face, legal) is the same binary and codebase.

```
                 ┌─────────────────────────────────────┐
  x86_64 PC ─────┤                                     │
  ARM64 (Pi) ────┤   kernel  →  aiosd (PID 1)          │  one OS
  Android phone ─┤   aios-host-* adapter per platform  │
  VM (QEMU) ─────┤                                     │
                 └─────────────────────────────────────┘
```

Verify any bundle:

```bash
sha256sum -c SHA256SUMS
./aiosd-* legal        # must print: RESULT: distributable
```

---

## 1. Linux x86_64 — bare metal / full-disk install

The supervisor binary runs directly on any x86_64 Linux:

```bash
install -m 0755 aiosd-linux-x86_64 /usr/local/bin/aiosd
# as the OS (init replacement) or as a service:
AIOS_HOME=/opt/aios aiosd face
```

systemd hand-off (AIOS as a managed service instead of PID 1):

```ini
# /etc/systemd/system/aiosd.service
[Unit]
Description=AIOS supervisor
[Service]
Environment=AIOS_HOME=/opt/aios
WorkingDirectory=/opt/aios
ExecStart=/usr/local/bin/aiosd face
Restart=on-failure
[Install]
WantedBy=multi-user.target
```

True PID-1 install: point your bootloader at a kernel + the initramfs
from section 3 (`aios-initrd.cpio.gz`) — no distro involved.

## 2. Linux aarch64 — Raspberry Pi 4/5, ARM servers (standalone OS)

Same OS, ARM binary:

```bash
./tools/vm-boot-arm.sh --ci     # prove the ARM boot path in QEMU first
```

On a Pi, build the SD-card layout with your Pi kernel + the ARM64
initramfs (see `tools/mk-pi-image.sh`). AIOS detects the Pi's RAM at boot
and matches itself to the right tier automatically (4 GiB → 1.5B model,
8 GiB+ → 7B). Use small models on Pi 4.

## 3. VM / any x86_64 bare metal (QEMU)

```bash
# full AI boot: 7B brain + persistent state on a virtio disk
qemu-system-x86_64 -kernel <vmlinuz> -initrd aios-initrd.cpio.gz \
  -append "console=ttyS0 panic=-1 quiet" -nographic -m 12288 -smp 8 -no-reboot \
  -netdev user,id=n0,hostfwd=tcp::9811-:9811 -device virtio-net-pci,netdev=n0 \
  -drive file=aios-data.img,if=virtio,format=raw,index=0,media=disk
# face: http://localhost:9811 on the host
```

From a repo checkout: `./tools/vm-boot.sh --ai` (`--ci` = headless test).
`aios-data.img` holds models + OS state and survives reboots.
ARM64 equivalent: `./tools/vm-boot-arm.sh`.

## 4. Android phones — standalone OS (not an app)

AIOS on Android means **replacing the boot chain**, not installing an APK:

```
bootloader → AIOS kernel (device-specific) → AIOS initramfs → aiosd (PID 1)
```

What exists today:
- `aios-host-android` — the Android driver-layer contracts (device policy,
  app control, media, personas) behind the same capability bus. This is
  the "OS tier" glue, designed for exactly this.
- `platform/android/README.md` — the standalone-Android design: boot.img
  ramdisk replacement flow, tier-2 (no root) vs tier-3 (root/full) plans.

What a device needs to boot AIOS standalone:
1. Unlocked bootloader
2. A kernel with the device's display/touch/input drivers (built from the
   device's common kernel source, or the stock kernel with its ramdisk
   replaced by the AIOS initramfs)
3. The AIOS initramfs + `aiosd` aarch64 binary

Development shell shortcut (still no root, still the same OS binary):
Termux from F-Droid → `./tools/build-android-termux.sh` → the full AIOS
CLI + face on the phone while the formal boot-image flow matures.

---

## Models

Place GGUF weights in `var/models/` (Qwen2.5 series, Apache-2.0) and set
`[brain].model_path`. The OS auto-matches model size to detected RAM.

## Legal (hardcoded, see `aiosd legal`)

Every distribution must keep `LICENSE`, `THIRD-PARTY-attributions.txt`,
`MODEL_CARD.md`, `COPPA_ADDENDUM.md`. Kernels are never bundled — the
operator supplies their own (GPL). Only permissively-licensed model
weights may ship. `aiosd legal` audits all of this and blocks release on
violations.