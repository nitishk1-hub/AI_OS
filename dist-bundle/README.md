# 🤖 AivonOS — Android (Standalone OS — **not an app**)

AivonOS on a phone **replaces the boot chain**. No APK, no Play Store, no
Android runtime underneath:

```
bootloader (unlocked) → device kernel (vendor drivers intact) → AivonOS ramdisk → aivond (PID 1)
```

```
DESIGN.md               the full standalone-Android OS design (4-layer device strategy)
build-android-termux.sh on-device dev shell (Termux) — same OS binary
legal/                  required attribution files
```

## 🌍 How "all devices" works (the 4-layer strategy)

| layer | coverage | mechanism |
|---|---|---|
| **1. Stock-kernel reuse** | ~90% | keep the phone's kernel (all vendor drivers inside), swap only the ramdisk |
| **2. GKI + vendor modules** | Android 12+ | load vendor `.ko` modules from vendor_boot |
| **3. Community mainline** | 250+ devices | postmarketOS-style device packages |
| **4. AI-written drivers** | real gaps | AI drafts/ports drivers for documented hardware; you flash + iterate |

## 🔧 Boot-image surgery (built & tested — layer 1)

On a repo checkout (or anywhere `aivond` runs), on the phone's stock
`boot.img`:

```bash
# 1. inspect the stock image (version, sections, cmdline, dtb)
aivond call android.boot '{"op":"inspect","path":"var/android/boot.img"}'

# 2. pack it with the AivonOS ramdisk — kernel/second/dtb preserved byte-for-byte
aivond call android.boot '{"op":"pack","path":"var/android/boot.img",
   "ramdisk":"var/android/aivon-ramdisk.gz","out":"var/android/boot-aivon.img"}'

# 3. flash (unlocked bootloader required — this WIPES data)
fastboot flash boot var/android/boot-aivon.img
fastboot reboot
```

Handles boot images **v0–v2**; v3/v4 (vendor_boot, Android 13+) is
detected and reported, not mangled — layer 2 is the next milestone.

## 📲 On-device dev shell (today, no root)

Termux (from F-Droid) runs the *identical* OS binary on the phone:

```bash
pkg update && pkg install rust cmake clang make git
git clone https://github.com/nitishk1-hub/AivonOS && cd AivonOS
./tools/build-android-termux.sh
aivond chat "hello"        # the OS, on the phone
aivond face                # http://127.0.0.1:9811 in the phone browser
```

## 🧠 AI on phones

Small hardware → use a remote API (recommended) or a small local model:
`fetch-model.sh 0.5b` / `1.5b`, or `[[endpoints]]` in `etc/config.toml` +
`AIVON_API_KEY`. The OS picks tiers from detected RAM automatically.

## 🚦 Bring-up checklist (per device)

1. Unlock bootloader (⚠️ wipes data — your decision, documented loudly)
2. Pull stock `boot.img` (OTA zip or `fastboot getvar`/extract)
3. `android.boot inspect` → AI reads the layout
4. `android.boot pack` → flash → watch the console (serial/ADB)
5. Anything missing in dmesg → layer 4 (AI-written driver) with your hardware in hand

---
*MIT · models Apache-2.0 · kernels never redistributed — operators build/
supply their own from vendor sources · `aivond legal` audits everything*