# 🤖 AivonOS — Linux x86_64 (Standalone OS)

**The agent-first operating system.** This bundle contains the native
x86_64 supervisor binary. Run it directly, as a service, or as PID 1.

```
aivond-linux-x86_64     the OS (demo · face · chat · update · legal — all built in)
INSTALL.md             full install guide (systemd, PID-1, models, remote API)
legal/                 required attribution files (keep them — the OS audits for them)
fetch-model.sh         downloads an Apache-2.0 Qwen2.5 brain
```

## ⚡ First run (60 seconds)

```bash
chmod +x aivond-linux-x86_64
./aivond-linux-x86_64 demo        # full self-check: sandbox, jail, services, security probes
./aivond-linux-x86_64 legal       # compliance audit — must print "distributable"
```

## 🧠 Give it a brain

```bash
./fetch-model.sh 1.5b                        # local, in-process, private (4+ GiB RAM)
# — or remote API (zero hardware requirements):
#   add [[endpoints]] to etc/config.toml, export AIVON_API_KEY, then:
./aivond-linux-x86_64 endpoints               # show routing + liveness
```

## 🎭 Talk to it

```bash
./aivond-linux-x86_64 face                    # 🎭 open http://127.0.0.1:9811 (voice-first orb)
./aivond-linux-x86_64 chat "list the notes folder"
./aivond-linux-x86_64 repl                    # interactive session
```

## 🛠️ It installs its own software

```bash
./aivond-linux-x86_64 call pkg '{"op":"install","name":"tree"}'   # Kali/Debian repo → app.tree
./aivond-linux-x86_64 call web '{"op":"fetch","url":"https://example.com"}'  # robots.txt enforced
```

## 🔄 Self-update (you approve)

```bash
./aivond-linux-x86_64 update check     # what's new (read-only)
./aivond-linux-x86_64 update apply     # asks approval → backup → build → install
```

## ⚙️ Run as a service

See `INSTALL.md` for the systemd unit, or run it as **PID 1** with the
initramfs from the [`target/vm`](../../target/vm) branch — no distro needed.

---
*MIT · models Apache-2.0 · `aivond-linux-x86_64 legal` for the full hardcoded policy*