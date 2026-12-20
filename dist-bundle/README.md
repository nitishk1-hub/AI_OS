# AIOS — Linux aarch64 (standalone OS: Pi 4/5, ARM servers)

Same OS binary family, ARM64 build. Proven booting as PID 1 in QEMU (see target/vm branch, aios-initrd-arm64).

## Raspberry Pi
1. Take firmware files from any Raspberry Pi OS card (or rpi-firmware releases)
2. `./mk-pi-image.sh --firmware <dir> --kernel <kernel8.img-or-Image>`
3. `sudo dd` the output to an SD card. The Pi boots AIOS directly — no Raspberry Pi OS.

## ARM servers
Run the binary on any aarch64 Linux, or boot the arm64 initramfs from target/vm.

AIOS auto-detects RAM and picks the model tier (4 GiB -> 1.5B, 8+ GiB -> 7B).
