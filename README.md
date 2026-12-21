<div align="center">

# 🤖 AivonOS

### An agent-first operating system — the AI *is* the OS

**One binary. Every platform. The AI boots as PID 1, thinks in-process,
shows a living face, installs its own software, and updates itself —
with you approving.**

[![build](https://github.com/nitishk1-hub/AivonOS/actions/workflows/build.yml/badge.svg)](https://github.com/nitishk1-hub/AivonOS/actions/workflows/build.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Models: Apache-2.0](https://img.shields.io/badge/models-Apache--2.0-blue.svg)](MODEL_CARD.md)
[![Legal: audited](https://img.shields.io/badge/legal-audited-green.svg)](https://github.com/nitishk1-hub/AivonOS/blob/main/crates/aivon-core/src/legal.rs)

**[⬇️ Downloads & Releases](https://github.com/nitishk1-hub/AivonOS/releases)** ·
**[📱 Per-platform branches](https://github.com/nitishk1-hub/AivonOS/branches)** ·
**[⚖️ Legal policy](#-legal--compliance-hardcoded)**

</div>

---

## ✨ What makes AivonOS different

| | |
|---|---|
| 🧠 **Thinks in-process** | A real LLM (Qwen2.5 7B/1.5B GGUF) runs *inside* the OS binary via llama.cpp — no Ollama, no server, no Python, no cloud required |
| 🌐 **Remote-AI fallback** | Small hardware? Point `[[endpoints]]` at any OpenAI-compatible API. Routing is local-first, remote as fallback — one config |
| 🎭 **Living face** | Jarvis-style orb that speaks, listens, and shows thinking/acting/answer states — voice-first, keyboard is the fallback |
| 🛠️ **Installs its own software** | `pkg` installs from Kali/Debian repos; growth *ingests* GitHub projects and builds them; both become bus tools the AI uses directly |
| 🔒 **Security by construction** | Capability-checked syscall bus, jail, seccomp sandbox tiers (probed, never assumed), signed services with approve/rollback, full audit log |
| 🌱 **Self-growing** | The AI writes Rust organs, health-probes them, hot-registers them, auto-rolls-back failures — and reflects on its journal daily |
| 🔄 **Self-updating** | `aivond update` checks the repo, shows you the diff, builds, backs up, installs — **you approve, it executes** |
| ⚖️ **Legally hardened** | Hardcoded compliance policy (permissive deps only, attribution mandatory, robots.txt always honored, no telemetry) enforced in CI via `aivond legal` |
| 📱 **Standalone everywhere** | Boots as PID 1 on x86_64, ARM64 (Pi), VMs — and Android by boot-image surgery, *not as an app* |

## 🏗️ Architecture

```
┌─────────────────────────────────────────────────────────────┐
│  aivond  (the supervisor — runs as PID 1 on bare hardware)   │
│                                                             │
│  🎭 face (http UI + voice)     🔄 update   ⚖️ legal         │
│  ┌───────────────────────────────────────────────────────┐  │
│  │  agent loop ── in-process brain (llama.cpp GGUF)      │  │
│  │       │        or remote API (local-first routing)    │  │
│  │       ▼                                               │  │
│  │  tool bus  ← the ONLY way to touch the system         │  │
│  │    capability policy + audit log on every call        │  │
│  ├───────────────────────────────────────────────────────┤  │
│  │  syscall table:                                      │  │
│  │  fs · exec(sandboxed) · sys.info · memory · svc ·    │  │
│  │  infer · web(robots.txt) · pkg(.deb) · growth ·      │  │
│  │  android.boot · app.* (ingested/installed software)   │  │
│  ├───────────────────────────────────────────────────────┤  │
│  │  host adapter (aivon-host-linux / -android)            │  │
│  │  sandbox tiers · jail · /proc /sys · device policy    │  │
│  └───────────────────────────────────────────────────────┘  │
└─────────────────────────────────────────────────────────────┘
```

Everything above the host adapter is **platform-free pure logic** — swap
the kernel and the OS survives. That's the design.

## 🚀 Quick start (60 seconds)

```bash
git clone https://github.com/nitishk1-hub/AivonOS && cd AivonOS
cargo build --release                          # or grab a prebuilt from Releases

./target/release/aivond demo                    # ✅ full self-check: sandbox, jail,
                                               #    memory, services, policy probes
./tools/fetch-model.sh 1.5b                    # download a brain (Apache-2.0 Qwen2.5)
./target/release/aivond chat "list the notes folder"   # the AI acts through tools
./target/release/aivond face                    # 🎭 open http://127.0.0.1:9811
```

No model? No problem — the offline planner + tool bus still work, and you
can wire a remote API instead (next section).

## 🧠 Giving it a brain

**Option A — local, in-process (no network, private):**
```bash
./tools/fetch-model.sh 1.5b        # 4+ GiB RAM machines, Pi 4, phones
./tools/fetch-model.sh 7b          # 16+ GiB machines (split GGUF, auto-found)
./target/release/aivond brain status
./target/release/aivond brain ask "hello"
```
The OS auto-matches model tier to detected RAM (≥16 GiB → 7B, ≥4 GiB → 1.5B…).

**Option B — remote API (fast hardware requirements, zero):**
```toml
# etc/config.toml — any OpenAI-compatible API: Ollama, OpenRouter, vLLM, OpenAI...
[[endpoints]]
name = "myserver"
base_url = "http://192.168.1.50:11434/v1"
model = "qwen2.5:7b"
kind = "remote"
priority = 10
```
```bash
export AIVON_API_KEY="..."          # env only — keys never touch config or git
./target/release/aivond endpoints   # live probe table + chosen route
```

## 🎭 The face (voice-first)

```bash
./target/release/aivond face        # → http://127.0.0.1:9811
```

A living orb that **speaks answers aloud** (browser TTS) and **listens to
you** (mic button) — the OS is designed voice-first; keyboard/mouse are
the rare fallback. State is expressed visually: 🔵 idle · 🟣 thinking ·
🟠 acting (tool calls) · 🟢 speaking · 🔴 alert. App panels appear *only*
when an app explicitly needs the screen — face-first by policy.

## 🧰 Command reference

| command | what it does |
|---|---|
| `aivond demo` | Full boot self-check incl. security probes (must-deny tests) |
| `aivond chat "<intent>"` | One agent turn: plan → tools → answer |
| `aivond repl` | Interactive agent session |
| `aivond brain status / ask "<p>"` | In-process model status / raw generation |
| `aivond face` | Visual face server (http + live events + voice) |
| `aivond endpoints` | Inference routing table with live liveness |
| `aivond tools` | The syscall table (what the AI can do) |
| `aivond call <tool> '<json>'` | Direct bus call as `cli` actor |
| `aivond audit [n]` | Tail the audit log (every call, allowed or denied) |
| `aivond services list / approve / rollback / run` | Signed service lifecycle |
| `aivond growth status / propose / ingest` | Self-grown organs + GitHub software ingest |
| `aivond pkg ...` | Install software from Kali/Debian repos (see below) |
| `aivond update check / apply` | Repo-aware self-update — **you approve** |
| `aivond legal` | Hardcoded legal policy + repo distribution audit |
| `aivond jarvis [loop\|text]` | Voice loop (whisper STT + piper TTS) |
| `aivond serve` | TCP tool bus for external programs (token-gated, read-only) |
| `aivond init` | Write etc/config.toml + create var/ tree |

## 🛠️ Software installation — two native paths

**Binary packages (Kali/Debian repos, no build):**
```bash
aivond call pkg '{"op":"search","query":"nmap"}'
aivond call pkg '{"op":"install","name":"tree"}'     # → app.tree, instantly usable
aivond call pkg '{"op":"license","name":"tree"}'     # license reported per install
aivond call app.tree '{"argv":[".","-L","1"]}'
```

**Source ingest (builds from GitHub, wraps as a tool):**
```bash
aivond call growth '{"op":"ingest","url":"https://github.com/sharkdp/hexyl","name":"hexyl"}'
aivond call app.hexyl '{"argv":["notes/boot.log"]}'
```

**Self-grown organs (the AI writes Rust, health-tests, goes live):**
```bash
aivond call growth '{"op":"propose","name":"wordcount","description":"counts words","source":"...","lang":"rust"}'
```

## 🌐 Automated browsing (legally hardened)

```bash
aivond call web '{"op":"fetch","url":"https://example.com"}'
aivond call web '{"op":"links","url":"https://example.com"}'
aivond call web '{"op":"forms","url":"https://example.com"}'
```
robots.txt is **always** enforced — there is no override flag, by design.

## 📱 Standalone OS on every platform

| platform | how | status |
|---|---|---|
| **x86_64 Linux** | run the binary, systemd service, or PID 1 via initramfs | ✅ proven |
| **VM / bare metal** | `./tools/vm-boot.sh --ai` → 7B brain + persistent state + face at localhost:9811 | ✅ proven |
| **Raspberry Pi 3/4/5, CM, Zero** | `./tools/mk-pi-image.sh --fetch-pios && ./tools/mk-pi-image.sh` → `dist/aivon-pi.img` → `dd` to SD | ✅ image built & verified |
| **ARM64 servers/SBCs** | `./tools/vm-boot-arm.sh` (QEMU) or the aarch64 binary | ✅ boot proven |
| **Android phones** | boot-image surgery: `aivond call android.boot '{"op":"pack",...}'` keeps the vendor kernel (all drivers), swaps in AivonOS — **not an app** | ✅ tool built; per-device bring-up next |
| **Remote-AI mode** | any OpenAI-compatible API, local-first routing | ✅ proven |

Details: [`dist/INSTALL.md`](dist/INSTALL.md) (in each release bundle) and
[`platform/android/README.md`](platform/android/README.md).

## 🔄 Self-update (AI-managed, human-approved)

```bash
aivond update check          # fetch remote, show new commits + diffstat (read-only)
aivond update apply          # shows changes → asks "Apply? [y/N]" → backup → pull → build → verify
```
Daily checking is cron-friendly (`update check` never installs anything).
A failed build leaves the old binary untouched; every apply keeps a
rollback point in `var/backups/`.

## 🔒 Security model

- **Capability-checked syscall bus** — every tool call derives its required
  capability *from its arguments*; the bus checks the actor's grants before dispatch.
- **Jail** — all fs/exec paths confined; `..` and absolute escapes denied (probed in `demo`).
- **Sandbox tiers, probed at boot, never assumed** — `namespaced` (userns+chroot+seccomp)
  → `seccomp-bpf` (hand-built BPF allowlist, x86_64 **and aarch64** tables) → `rlimit` floor.
- **Signed services** — propose → sign → admin approve → run → history → rollback; the agent can never self-approve.
- **Growth safety** — organs run as hardened child processes; failures auto-rollback, then quarantine.
- **Audit everything** — every call lands in `var/audit.jsonl`.
- **IPC** — TCP tool bus is token-gated and read-only by default.

## ⚖️ Legal & compliance (hardcoded)

```bash
aivond legal    # prints the policy + audits this repo; CI fails if not distributable
```

The policy is **not configurable**: permissive-license dependencies only
(allowlist-audited), attribution files mandatory in every distribution,
models must be permissively licensed (Qwen2.5 = Apache-2.0), packages are
runtime-fetched and never redistributed, robots.txt always honored, no
telemetry/phone-home, AS-IS warranty. Kernels are never bundled —
operators supply their own (GPL stays with the kernel).

> Engineering-grade hygiene, not legal advice — a lawyer should review
> before commercial launch.

## 🔧 Build from source

```bash
cargo build --release                 # the OS
cargo test --workspace                # all tests
./tools/build-all.sh                  # full distribution bundle -> dist/
./tools/vm-boot.sh --ai --ci          # boot-test in a VM, headless
./tools/vm-boot-arm.sh --ci           # ARM64 boot-test
```

CI (GitHub Actions) runs tests + legal audit + all four build targets on
every push; tagging `v*` auto-publishes releases.

## 📁 Repository layout

```
crates/
  aivon-core        pure OS logic: tool bus, capability policy, audit, legal
  aivon-agent       plan-execute loop, scheduler, native runner
  aivon-brain       in-process llama.cpp inference
  aivon-memory      episodic store + hybrid recall
  aivon-services    signed service lifecycle
  aivon-growth      self-growing organs, GitHub ingest, reflection
  aivon-host-linux  Linux driver layer: jail, sandbox, fs, exec, web, pkg
  aivon-host-android Android adapter contracts + boot-image surgery
  aivond            the supervisor: config, grants, face, update, CLI
tools/             vm-boot, vm-boot-arm, mk-pi-image, build-all, fetch-model
platform/android/  standalone-Android OS design
```

## ⚠️ Known limits (documented, not hidden)

- cgroup budgets not applied on unprivileged hosts — rlimits stand in.
- In the seccomp tier (no mountns), allowlisted programs can still see host
  paths; argument heuristics are policy, not kernel, enforcement. The
  `namespaced` tier fixes this where the kernel permits userns.
- `execve` stays in the syscall allowlist (needed for the initial exec), so
  a compromised allowlisted binary is the residual trust boundary.
- Seccomp BPF: x86_64 + aarch64 tables; other arches fall back to rlimit.
- Android boot surgery handles v0–v2 images; v3/v4 (vendor_boot) flow is
  the next milestone.
- `.deb` installs execute no maintainer scripts (data files only) — by design.

## 📄 License

MIT — see [LICENSE](LICENSE). Third-party attributions in
[THIRD-PARTY-attributions.txt](THIRD-PARTY-attributions.txt); model
licensing in [MODEL_CARD.md](MODEL_CARD.md); child-safety posture in
[COPPA_ADDENDUM.md](COPPA_ADDENDUM.md).

<div align="center">

**AivonOS — the OS that runs on AI, not the other way around.**

</div>