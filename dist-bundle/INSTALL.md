# AivonOS — Install Guide (Standalone OS)

AivonOS is **an operating system, not an app**. On every platform it runs as
the system itself: `aivond` is PID 1, the kernel is the only thing beneath
it, and everything (bus, capabilities, agent, brain, memory, services,
growth, face, legal) is the same binary and codebase.

```
                 ┌─────────────────────────────────────┐
  x86_64 PC ─────┤                                     │
  ARM64 (Pi) ────┤   kernel  →  aivond (PID 1)          │  one OS
  Android phone ─┤   aivon-host-* adapter per platform  │
  VM (QEMU) ─────┤                                     │
                 └─────────────────────────────────────┘
```

Verify any bundle:

```bash
sha256sum -c SHA256SUMS
./aivond-* legal        # must print: RESULT: distributable
```

---

## 1. Linux x86_64 — bare metal / full-disk install

The supervisor binary runs directly on any x86_64 Linux:

```bash
install -m 0755 aivond-linux-x86_64 /usr/local/bin/aivond
# as the OS (init replacement) or as a service:
AIVON_HOME=/opt/aivon aivond face
```

systemd hand-off (AivonOS as a managed service instead of PID 1):

```ini
# /etc/systemd/system/aivond.service
[Unit]
Description=AivonOS supervisor
[Service]
Environment=AIVON_HOME=/opt/aivon
WorkingDirectory=/opt/aivon
ExecStart=/usr/local/bin/aivond face
Restart=on-failure
[Install]
WantedBy=multi-user.target
```

True PID-1 install: point your bootloader at a kernel + the initramfs
from section 3 (`aivon-initrd.cpio.gz`) — no distro involved.

## 2. Raspberry Pi 4/5 — complete standalone SD image

One command builds the whole card image (Pi firmware + kernel are fetched
from the official Raspberry Pi OS image at build time — never committed):

```bash
./tools/mk-pi-image.sh --fetch-pios   # one-time: download+extract Pi inputs
./tools/mk-pi-image.sh --smoke-test   # optional: verify rootfs in QEMU first
./tools/mk-pi-image.sh                # -> dist/aivon-pi.img (1.3 GB)

sudo dd if=dist/aivon-pi.img of=/dev/sdX bs=4M conv=fsync
```

Boot layout (identical structure to Raspberry Pi OS, minus the OS):
p1 FAT32 = firmware + `kernel8.img` + `config.txt`/`cmdline.txt`;
p2 ext4 = AivonOS rootfs (busybox + aivond + init + etc/ + var/).
The Pi boots straight into AivonOS as PID 1 — serial console shows the
self-check. Works on Pi 3/4/5 and CM4/CM5/Zero 2 W (all dtbs included).

Add AI after first boot: `fetch-model.sh 1.5b` on the card, or configure a
remote endpoint (`aivond endpoints`). AivonOS detects the Pi's RAM and matches
model tiers automatically.

### Other ARM64 boards / servers

```bash
./tools/vm-boot-arm.sh --ci     # prove the ARM boot path in QEMU
```

## 3. VM / any x86_64 bare metal (QEMU)

```bash
# full AI boot: 7B brain + persistent state on a virtio disk
qemu-system-x86_64 -kernel <vmlinuz> -initrd aivon-initrd.cpio.gz \
  -append "console=ttyS0 panic=-1 quiet" -nographic -m 12288 -smp 8 -no-reboot \
  -netdev user,id=n0,hostfwd=tcp::9811-:9811 -device virtio-net-pci,netdev=n0 \
  -drive file=aivon-data.img,if=virtio,format=raw,index=0,media=disk
# face: http://localhost:9811 on the host
```

From a repo checkout: `./tools/vm-boot.sh --ai` (`--ci` = headless test).
`aivon-data.img` holds models + OS state and survives reboots.
ARM64 equivalent: `./tools/vm-boot-arm.sh`.

## 4. Android phones — standalone OS (not an app)

AivonOS on Android means **replacing the boot chain**, not installing an APK:

```
bootloader → AivonOS kernel (device-specific) → AivonOS initramfs → aivond (PID 1)
```

What exists today:
- `aivon-host-android` — the Android driver-layer contracts (device policy,
  app control, media, personas) behind the same capability bus. This is
  the "OS tier" glue, designed for exactly this.
- `platform/android/README.md` — the standalone-Android design: boot.img
  ramdisk replacement flow, tier-2 (no root) vs tier-3 (root/full) plans.

What a device needs to boot AivonOS standalone:
1. Unlocked bootloader
2. A kernel with the device's display/touch/input drivers (built from the
   device's common kernel source, or the stock kernel with its ramdisk
   replaced by the AivonOS initramfs)
3. The AivonOS initramfs + `aivond` aarch64 binary

Development shell shortcut (still no root, still the same OS binary):
Termux from F-Droid → `./tools/build-android-termux.sh` → the full AivonOS
CLI + face on the phone while the formal boot-image flow matures.

---

## Models

Easy path (verified downloads, Apache-2.0 Qwen2.5):

```bash
./tools/fetch-model.sh 1.5b     # or 7b / 0.5b
```

Or place GGUF weights manually in `var/models/` and set `[brain].model_path`.
The OS auto-matches model size to detected RAM.

## Remote AI API (slow hardware: Pi, phones, low-RAM machines)

Local inference on small hardware is slow — so every AivonOS also speaks to
remote models. Routing is **local-first**: the in-process brain is used
when present; any configured remote endpoint takes over when the brain is
absent or fails. Any OpenAI-compatible API works (Ollama, llama.cpp
server, LM Studio, vLLM, OpenAI, OpenRouter, ...).

In `etc/config.toml`:

```toml
[[endpoints]]
name = "myserver"
base_url = "http://192.168.1.50:11434/v1"
model = "qwen2.5:7b"
kind = "remote"        # "local" for LAN, "remote" for cloud
priority = 10          # lower = preferred among equals
```

API key: **never in config files** — export it in the environment:

```bash
export AIVON_API_KEY="sk-..."
```

Check everything:

```bash
aivond endpoints    # table of endpoints, live liveness, chosen route, key status
```

## Legal (hardcoded, see `aivond legal`)

Every distribution must keep `LICENSE`, `THIRD-PARTY-attributions.txt`,
`MODEL_CARD.md`, `COPPA_ADDENDUM.md`. Kernels are never bundled — the
operator supplies their own (GPL). Only permissively-licensed model
weights may ship. `aivond legal` audits all of this and blocks release on
violations.