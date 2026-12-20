# AIOS — Android (standalone OS, not an app)

AIOS on a phone replaces the boot chain:
bootloader -> AIOS kernel -> AIOS initramfs -> aiosd (PID 1)

No APK. No Android runtime. See DESIGN.md for the full bring-up plan
(tiers, boot.img ramdisk swap flow, per-device kernel requirements).

Meanwhile, the same OS binary runs on-device via Termux for development:
  pkg install rust cmake clang make git
  ./build-android-termux.sh
  aiosd face   # http://127.0.0.1:9811 on the phone
