# AivonOS on Android — Standalone OS Design

AivonOS on a phone is **an operating system, not an app**. No APK, no Play
Store, no Android runtime underneath. The boot chain becomes:

```
bootloader (unlocked)
   └── AivonOS kernel            (device drivers: display, touch, input, wifi)
         └── AivonOS initramfs
               └── aivond      (PID 1 — the OS)
                     ├── tool bus + capability policy
                     ├── face (framebuffer/DRM output, or headless + remote)
                     └── aivon-host-android  ← the Android driver-layer adapter
```

The same `aivond` binary and the same crates run on x86_64, aarch64 SBCs,
VMs, and phones. Only `aivon-host-*` differs — that is the architectural
rule of this repo (`crates/aivon-host-android` exists for exactly this).

## Tiers (from aivon-host-android)

| Tier | Access | What AivonOS can do |
|------|--------|------------------|
| 2 | no root | foreground-service style supervision via device policy, accessibility-mediated app control, media capture with user grants |
| 3 | root / custom boot | full native supervisor: real exec/fs, PMIC control, thermal policy — "the OS" |

Standalone boot (replacing Android) is tier 3 by definition: AivonOS *is*
the system, so every capability decision is made by AivonOS policy, not by
Android permissions.

## Boot-image flow (device bring-up)

1. **Unlock bootloader** (wipes data — user decision, documented loudly).
2. **Get a device kernel**: build the device's common kernel (e.g. a
   Pixel's `common-android13+` source) with the AivonOS config needs:
   - framebuffer/DRM for the panel, input (touchscreen/keys), wifi
   - `CONFIG_DEVTMPFS`, ext4, initramfs support
   - Or pragmatically: take the stock `boot.img` kernel and swap only the
     ramdisk (see step 4) — stock kernels already carry all drivers.
3. **Cross-build AivonOS**: `aarch64-linux-android` or `aarch64-unknown-linux-gnu`
   static/musl binary (see `tools/build-all.sh`; phone kernels boot the same
   initramfs format as any arm64 Linux).
4. **Assemble the boot image**: unpack stock `boot.img`
   (`unpackbootimg`), replace the ramdisk with the AivonOS initramfs
   (busybox-aarch64 + aivond + etc/config.toml), repack
   (`mkbootimg --cmdline "console=tty0 init=/init"`), flash with
   `fastboot flash boot`.
5. **First boot**: AivonOS probes the device (cores/RAM/devices), matches
   capabilities, loads a phone-sized model (0.5B–1.5B q4), and the face
   renders on the panel.

## Supporting ALL devices — the 4-layer strategy

Writing a driver per phone is the wrong strategy (undocumented panels/GPUs
make it impossible). Instead, layers — most devices need NO new code:

| layer | coverage | mechanism |
|---|---|---|
| **1. Stock-kernel reuse** | ~90% of devices | Keep the device's own kernel (it already contains every vendor driver — GPL forces sources). Replace ONLY the ramdisk with AivonOS's. Tool: `android.boot` (below) |
| **2. GKI + vendor modules** | Android 12+ | Device boots a generic kernel image + vendor `.ko` modules from `vendor_boot.img`; AivonOS initramfs loads the vendor modules |
| **3. Community mainline** | 250+ devices | postmarketOS-style device packages (kernel + DT + firmware, permissively licensed); AivonOS consumes them like `pkg` consumes .debs |
| **4. AI-written drivers** | genuine gaps on documented hardware | When dmesg shows a missing driver AND the hardware is documented (datasheet/downstream source exists), the AI drafts/ports the driver; user flashes, iterates via serial logs |

The AI orchestrates all four through the bus — the growth philosophy
applied to hardware adaptation: detect → plan → surgery/build → test →
rollback.

### `android.boot` — boot-image surgery (built, tested)

```bash
# inspect a stock boot.img: version, sections, cmdline, dtb
aivond call android.boot '{"op":"inspect","path":"var/android/boot.img"}'

# pack it with the AivonOS ramdisk — kernel/second/dtb preserved byte-for-byte
aivond call android.boot '{"op":"pack","path":"var/android/boot.img",
  "ramdisk":"var/android/aivon-ramdisk.gz","out":"var/android/boot-aivon.img"}'
# then: fastboot flash boot boot-aivon.img  (unlocked bootloader required)
```

Handles boot image v0/v1/v2. v3/v4 (vendor_boot split, Android 13+) is
detected and reported honestly, not mangled — that flow (layer 2) is next.

## What must exist per device (honest status)

- [x] OS layer (bus, policy, brain, memory, services, face) — done, platform-free
- [x] Android adapter contracts (`aivon-host-android`: device, appctl, media, personas)
- [x] aarch64 standalone boot path — proven in QEMU (`tools/vm-boot-arm.sh`)
- [x] boot-image surgery tool (`android.boot`: inspect/pack, v0-v2, unit-tested)
- [ ] v3/v4 vendor_boot module-loading flow (layer 2)
- [ ] device kernel matrix (per-phone validation) — per-device work, AI-orchestrated
- [ ] DRM/fbdev face backend for panel output (today: headless + remote face over USB networking)

## Legal

Same hardcoded policy everywhere (`aivond legal`). Stock-kernel reuse is
fine: kernels are never redistributed by AivonOS — the operator builds or
supplies their own from vendor sources (GPL applies to the kernel, not
to AivonOS).