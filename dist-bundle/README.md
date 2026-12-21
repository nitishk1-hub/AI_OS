# 🤖 AivonOS — VM / Bare-Metal Boot Images (Standalone OS)

**Kernel + image = AivonOS.** No host OS underneath: `aivond` is PID 1 from
the first instruction after the kernel. Both architectures are boot-verified.

```
aivon-initrd.cpio.gz       x86_64 standalone initramfs (QEMU-verified: 7B brain + persistent state)
aivon-initrd-arm64.cpio.gz ARM64 standalone initramfs (QEMU-verified: Pi-class boot)
INSTALL.md                full guide
legal/                    required attribution files
```

## 🖥️ x86_64 — full-AI boot (the showcase)

Requires any x86_64 `vmlinuz` (your distro's works) + QEMU with KVM:

```bash
qemu-system-x86_64 -kernel <vmlinuz> -initrd aivon-initrd.cpio.gz \
  -append "console=ttyS0 panic=-1 quiet" -nographic -m 12288 -smp 8 -no-reboot \
  -netdev user,id=n0,hostfwd=tcp::9811-:9811 -device virtio-net-pci,netdev=n0 \
  -drive file=aivon-data.img,if=virtio,format=raw,index=0,media=disk
```

Then open **http://localhost:9811** — the face, running inside the VM,
in your host browser. 🎭

- `aivon-data.img` holds the 7B model + persistent OS state (memory,
  services, audit) and **survives reboots**. Created automatically by
  `tools/vm-boot.sh --ai` on the main branch (multi-GB, intentionally not
  shipped in this bundle).
- From a repo checkout, one command does all of the above:
  `./tools/vm-boot.sh --ai` (add `--ci` for headless auto-poweroff tests).

## 📱 ARM64 — Pi-class boot

```bash
qemu-system-aarch64 -M virt -cpu max -kernel <arm64-kernel> \
  -initrd aivon-initrd-arm64.cpio.gz -append "console=ttyAMA0 panic=-1" \
  -nographic -m 4096 -smp 4 -no-reboot
```

Or on real hardware: build the SD image with `mk-pi-image.sh`
(see the [`target/linux-aarch64`](../../target/linux-aarch64) branch).

## 🧠 What boots inside

| layer | in the VM |
|---|---|
| hardware probe | detects VM cores/RAM → matches capability tier automatically |
| sandbox | seccomp-bpf+rlimit enforced (jail escapes probed + denied at every boot) |
| brain | 7B in-process (x86, 12 GiB VM) — `brain ask` answers on the console |
| services | signed propose→approve→run lifecycle runs at boot |
| state | memory + audit persist on the virtio disk across reboots |

## 🩺 Verify before trusting

```bash
./tools/vm-boot.sh --ai --ci     # headless: boots, self-checks, powers off — exit 0 = healthy
```

The same images boot on bare metal via grub/systemd-boot (kernel +
initrd lines) — AivonOS never needs a distro.

---
*MIT · models Apache-2.0 · `aivond legal` audits everything*