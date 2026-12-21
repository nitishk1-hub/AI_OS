# 🤖 AivonOS — Linux aarch64 / Raspberry Pi (Standalone OS)

**The agent-first OS on ARM.** Same binary family as x86_64 — Pi 3/4/5,
CM4/CM5, Zero 2 W, and ARM servers. AivonOS boots as PID 1; no Raspberry Pi
OS, no distro, no apps.

```
aivond-linux-aarch64    the OS binary (seccomp sandbox with a real arm64 syscall table)
mk-pi-image.sh         builds a complete SD-card image (auto-fetches Pi firmware/kernel)
INSTALL.md             full guide
legal/                 required attribution files
fetch-model.sh         Apache-2.0 Qwen2.5 brains (arch-matched)
```

## 🥧 Raspberry Pi — flash and boot (the fast path)

```bash
# on any Linux build machine:
./mk-pi-image.sh --fetch-pios     # one-time: official RPiOS → firmware + kernel8.img + dtbs
./mk-pi-image.sh --smoke-test     # optional: verify the rootfs in QEMU first
./mk-pi-image.sh                  # → dist/aivon-pi.img (1.3 GB)

sudo dd if=dist/aivon-pi.img of=/dev/sdX bs=4M conv=fsync
# insert card → power the Pi → AivonOS self-check appears on serial/HDMI
```

Card layout: **p1** FAT32 (firmware + kernel8.img + config) · **p2** ext4
(AivonOS rootfs: busybox + aivond + init). Identical structure to the proven
Raspberry Pi OS layout — minus the OS.

## 🧠 AI on a Pi

Local inference works but is slow on small RAM — two options:

```bash
# local (Pi 4 8GB): small model, auto-matched to RAM
./fetch-model.sh 1.5b              # or 0.5b on 4GB cards

# remote API (recommended for Pi 3/4): edit etc/config.toml on the card
#   [[endpoints]] name/base_url/model/kind="remote"
#   export AIVON_API_KEY=...   (via systemd env or your shell)
aivond endpoints                    # verify routing
```

## 🖥️ Other ARM64 boards / servers

```bash
./aivond-linux-aarch64 demo         # runs on any aarch64 Linux
# or boot the ARM64 initramfs from the target/vm branch (QEMU-verified)
```

## 🎭 The face

```bash
aivond face        # then open http://<pi-ip>:9811 from any browser on your LAN
```

Voice-first orb: it speaks answers, listens to your mic, and shows
thinking/acting states live.

---
*MIT · models Apache-2.0 · Pi firmware/kernel fetched at build time, never
redistributed (GPL/BSD stay with their owners) · `aivond legal` audits everything*