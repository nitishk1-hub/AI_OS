# AIOS on Android — Standalone OS Design

AIOS on a phone is **an operating system, not an app**. No APK, no Play
Store, no Android runtime underneath. The boot chain becomes:

```
bootloader (unlocked)
   └── AIOS kernel            (device drivers: display, touch, input, wifi)
         └── AIOS initramfs
               └── aiosd      (PID 1 — the OS)
                     ├── tool bus + capability policy
                     ├── face (framebuffer/DRM output, or headless + remote)
                     └── aios-host-android  ← the Android driver-layer adapter
```

The same `aiosd` binary and the same crates run on x86_64, aarch64 SBCs,
VMs, and phones. Only `aios-host-*` differs — that is the architectural
rule of this repo (`crates/aios-host-android` exists for exactly this).

## Tiers (from aios-host-android)

| Tier | Access | What AIOS can do |
|------|--------|------------------|
| 2 | no root | foreground-service style supervision via device policy, accessibility-mediated app control, media capture with user grants |
| 3 | root / custom boot | full native supervisor: real exec/fs, PMIC control, thermal policy — "the OS" |

Standalone boot (replacing Android) is tier 3 by definition: AIOS *is*
the system, so every capability decision is made by AIOS policy, not by
Android permissions.

## Boot-image flow (device bring-up)

1. **Unlock bootloader** (wipes data — user decision, documented loudly).
2. **Get a device kernel**: build the device's common kernel (e.g. a
   Pixel's `common-android13+` source) with the AIOS config needs:
   - framebuffer/DRM for the panel, input (touchscreen/keys), wifi
   - `CONFIG_DEVTMPFS`, ext4, initramfs support
   - Or pragmatically: take the stock `boot.img` kernel and swap only the
     ramdisk (see step 4) — stock kernels already carry all drivers.
3. **Cross-build AIOS**: `aarch64-linux-android` or `aarch64-unknown-linux-gnu`
   static/musl binary (see `tools/build-all.sh`; phone kernels boot the same
   initramfs format as any arm64 Linux).
4. **Assemble the boot image**: unpack stock `boot.img`
   (`unpackbootimg`), replace the ramdisk with the AIOS initramfs
   (busybox-aarch64 + aiosd + etc/config.toml), repack
   (`mkbootimg --cmdline "console=tty0 init=/init"`), flash with
   `fastboot flash boot`.
5. **First boot**: AIOS probes the device (cores/RAM/devices), matches
   capabilities, loads a phone-sized model (0.5B–1.5B q4), and the face
   renders on the panel.

## What must exist per device (honest status)

- [x] OS layer (bus, policy, brain, memory, services, face) — done, platform-free
- [x] Android adapter contracts (`aios-host-android`: device, appctl, media, personas)
- [x] aarch64 standalone boot path — proven in QEMU (`tools/vm-boot-arm.sh`)
- [ ] device kernel matrix (per-phone driver support) — per-device work
- [ ] DRM/fbdev face backend for panel output (today: headless + remote face over USB networking)
- [ ] `mk-android-boot.sh` automation (unpack/swap/repack) — designed above

## Legal

Same hardcoded policy everywhere (`aiosd legal`). Stock-kernel reuse is
fine: kernels are never redistributed by AIOS — the operator builds or
supplies their own from vendor sources (GPL applies to the kernel, not
to AIOS).