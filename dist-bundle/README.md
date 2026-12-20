# AIOS — VM / bare-metal boot images

Standalone initramfs images: kernel + this image = AIOS as PID 1, no host OS.

## x86_64 (full AI: 7B brain + persistent state)
```
qemu-system-x86_64 -kernel <vmlinuz> -initrd aios-initrd.cpio.gz \
  -append "console=ttyS0 panic=-1 quiet" -nographic -m 12288 -smp 8 -no-reboot \
  -netdev user,id=n0,hostfwd=tcp::9811-:9811 -device virtio-net-pci,netdev=n0 \
  -drive file=aios-data.img,if=virtio,format=raw,index=0,media=disk
```
Face at http://localhost:9811. (aios-data.img is created on first run via tools/vm-boot.sh --ai in the main branch; it holds models + persistent OS state.)

## ARM64 (Pi-class, QEMU virt)
```
qemu-system-aarch64 -M virt -cpu max -kernel <arm64-kernel> \
  -initrd aios-initrd-arm64.cpio.gz -append "console=ttyAMA0 panic=-1" \
  -nographic -m 4096 -smp 4 -no-reboot
```
Same images boot on real hardware: x86_64 bare metal via grub/systemd-boot; Pi via mk-pi-image.sh (target/linux-aarch64 branch).
