# AIOS — an agent-first operating system

AIOS is a standalone operating system where **the agent is the init
process**: intents come in, capability-checked syscalls go out. One binary,
every platform — x86_64 Linux, ARM64 (Raspberry Pi), VMs, and (by design)
Android phones as a boot-target OS, *not* an app. The OS thinks in its own
binary (in-process llama.cpp brain, no servers), speaks to remote AI APIs
as fallback, shows a Jarvis-style living face, updates itself with user
approval, and carries a hardcoded legal-compliance layer.

- 🌐 Public repo: <https://github.com/nitishk1-hub/AI_OS>
- 📦 Prebuilt binaries + boot images: [Releases](https://github.com/nitishk1-hub/AI_OS/releases)
- ⚖️ License: MIT (code) · models: Apache-2.0 (Qwen2.5) · run `aiosd legal`

The long-term plan (Path A → B) is to remove the dependency on
general-purpose OS conventions by building the entire OS *logic*
platform-independently, with the host OS reduced to a replaceable driver
layer.

## Architecture

```
┌────────────────────────────────────────────────────┐
│ aiosd (supervisor = init)                          │
│  ├─ agent loop (aios-agent)                        │  intent in
│  │    endpoints (v3): scheduler probes + routes    │  ──────►
│  │    model loop → next endpoint → offline planner │
│  ├─ tool bus (aios-core)  ← single choke point     │
│  │    capability policy (live RwLock) + audit      │
│  ├─ syscall table                                  │
│  │    fs · exec · sys.info · memory (v2)           │
│  │    svc (v4) · infer (v3)                        │
│  ├─ services (aios-services): propose→sign→        │
│  │    approve→run→rollback, own actors/caps        │
│  └─ host adapter (aios-host-linux)                 │
│       fs jail · sandbox tiers (v1) · /proc, /sys   │
└────────────────────────────────────────────────────┘
```

- **`crates/aios-core`** — pure OS logic: tool bus, capability policy,
  audit. Zero platform APIs. Survives a kernel rewrite.
- **`crates/aios-host-linux`** — the driver layer. Everything that knows
  about Linux lives here (and `sys_seccomp` numbers, sadly).
- **`crates/aios-agent`** — plan-execute loop, offline planner, and the
  **v3 inference scheduler** (endpoint registry, liveness probes,
  local-first routing, RAM/VRAM telemetry).
- **`crates/aios-memory`** — v2 episodic store: JSONL + hybrid recall
  (cosine over embeddings when an embedder is reachable, deterministic
  keyword scoring as the floor). The chat loop auto-injects top hits.
- **`crates/aios-services`** — v4 controlled self-modification: services
  are declarative tool-call plans with their own actors and narrower
  grants, gated by sign → approve → history → rollback.
- **`crates/aiosd`** — the daemon: config, grants, IPC, admin CLI.

## Sandbox tiers (v1, probed at boot — never assumed)

| tier | what it gives you |
|---|---|
| `namespaced` | unprivileged userns + mountns/netns/ipc/uts + read-only bind mounts of `/usr /bin /lib …` + chroot to jail + seccomp |
| `seccomp-bpf` | hand-built BPF allowlist (~104 syscalls, `sys_seccomp(217)` — the legacy `prctl` path is a silent no-op on recent kernels), no network syscalls, no `ptrace/mount/clone` |
| `rlimit` | env_clear + RLIMIT_AS/CPU/NOFILE + timeout only |

This host runs the **seccomp-bpf** tier (Ubuntu's AppArmor restricts
unprivileged userns; the probe detects it). On top of the tier, every
exec call is additionally confined by argument heuristics: no `..`, no
absolute paths outside the jail, no `find -exec`.

## Security model

- **Per-call capability derivation**: tools declare which capability each
  call needs *from its arguments*; the bus checks it against the calling
  actor before dispatch. Grants are ceilings (jail prefix, allowlist
  subset, timeout/output budgets, per-boolean service/memory rights).
- **Actors**: `agent` (supervisor), `cli` (admin debug), `ipc`
  (TCP callers, read-only, token-gated), `service:<name>` (each service
  gets only what it declared, granted on approval and at boot),
  `Addon{name}` for runtime-grown organs and ingested apps.
- **Growth safety**: add-ons run as separate hardened processes
  (env_clear, rlimits, wall-clock timeout), never in-process; health
  gates precede registration; consecutive failures trigger automatic
  rollback to the last known-good build, then quarantine. Ingested
  GitHub projects build and wrap the same way; python/node pipelines
  are config-gated (max-Rust policy by default).
- **No recursive self-modification**: a service may not use the `svc`
  tool; approving is an admin action, separate from the agent's caps.
- **Audit**: every call — allowed, denied, grants, service steps — is a
  JSONL line in `var/audit.jsonl`.

## Quick start

```sh
cargo build --release
./target/release/aiosd demo              # full self-check incl. policy probes
./target/release/aiosd tools             # the syscall table
./target/release/aiosd chat "list notes" # agent turn (offline planner w/o model)

# the AI: local brain (in-process, no server) or remote API — your choice:
./tools/fetch-model.sh 1.5b              # download a Qwen2.5 GGUF (Apache-2.0)
./target/release/aiosd brain ask "hi"    # local, in-process
./target/release/aiosd endpoints         # show routing: local-first, remote fallback
# remote: add [[endpoints]] in etc/config.toml + export AIOS_API_KEY=...

# the face (Jarvis-style orb, voice-first, http://127.0.0.1:9811):
./target/release/aiosd face

# standalone OS in a VM (aiosd = PID 1, no host OS):
./tools/vm-boot.sh --ai                  # x86_64, 7B brain, persistent state
./tools/vm-boot-arm.sh --ci              # ARM64 (Pi-class)

# build everything for distribution:
./tools/build-all.sh                     # -> dist/aios-*/ (binaries + images + docs)

# service lifecycle:
./target/release/aiosd services list
./target/release/aiosd approve <name>            # admin gate
./target/release/aiosd rollback <name>

# updates (AI-managed, user-approved) and compliance:
./target/release/aiosd update check
./target/release/aiosd legal                   # hardcoded policy + repo audit

# TCP tool bus (read-only actor, token-gated): set [serve] ipc_token, then
./target/release/aiosd serve
```

## Status & what runs where

| layer | implementation | external deps |
|---|---|---|
| v0 tool bus, capabilities, audit | `aios-core` (pure Rust) | none |
| v1 sandbox tiers (userns+chroot+netns / seccomp-bpf / rlimit, live-probed) | `aios-host-linux` | kernel |
| v2 memory subsystem (episodes, hybrid recall, auto-injection) | `aios-memory` | optional embedder |
| v3 inference scheduler (endpoints, probes, local-first routing) | `aios-agent::scheduler` | none |
| v4 services (propose→sign→approve→run→rollback) | `aios-services` | none |
| **v5 native brain** — Qwen2.5 GGUF reasoning **inside the daemon binary** | `aios-brain` (llama-cpp-2) | none (no Ollama/server) |
| **v5 voice** — Jarvis loop: STT → intent → tools → empathetic TTS | `aiosd::jarvis` | whisper.cpp-family venv, piper voices (girl/guy — **user's choice**) |
| **v6 growth organs** — agent writes Rust, rustc builds, health-probes, hot-registers, auto-heals/rolls back | `aios-growth` | rustc (already needed to build the OS) |
| **v6 GitHub ingest** — clone → detect → build → `app.<name>` tool + manual into memory | `aios-growth::ingest` | git, cargo |
| **v6 reflection** — mines the audit journal: lessons, preferences, service candidates | `aios-growth::reflect` | none |
| Path B microkernel | — | open |

## Jarvis usage

```sh
./target/release/aiosd voice girl | voice guy   # persona voice — user decides, always
./target/release/aiosd jarvis                   # one utterance from mic (falls back to text)
./target/release/aiosd jarvis loop              # continuous voice session
./target/release/aiosd jarvis text              # same persona/empathy, typed
./target/release/aiosd jarvis file <a.wav>      # STT an audio file

# native brain without any voice:
./target/release/aiosd chat "what files are in notes?"   # in-process Qwen2.5 + tool bus
./target/release/aiosd brain status
```

On a headless host without a capture device, `jarvis` degrades to text mode
automatically; speech synthesis and STT work whenever an audio endpoint exists.

## Growth examples

```sh
# agent (or you) grows a text-stats organ:
./target/release/aiosd call growth '{"op":"propose","name":"wordcount",...}'   # rustc-built, health-checked, live
./target/release/aiosd call addon.wordcount '{"text":"eight little words right here"}'

# install real software from GitHub — build + wrap + memorize the manual:
./target/release/aiosd call growth '{"op":"ingest","url":"https://github.com/sharkdp/hexyl","name":"hexyl"}'
./target/release/aiosd call app.hexyl '{"argv":["notes/boot.log"]}'   # hex dump, no human install step

# or install binary packages from the Kali/Debian repo (no build needed):
./target/release/aiosd call pkg '{"op":"search","query":"nmap"}'
./target/release/aiosd call pkg '{"op":"install","name":"tree"}'      # -> app.tree tool
./target/release/aiosd call pkg '{"op":"license","name":"tree"}'      # license reported per install
./target/release/aiosd call app.tree '{"argv":[".","-L","1"]}'

# reflection: daily activity -> lessons/preferences/candidate services
./target/release/aiosd reflect
```

## Known limits (documented, not hidden)

- cgroup budgets not applied (unprivileged host has no writable cgroup fs)
  — rlimits stand in; `RLIMIT_AS` caps per-process memory.
- In the seccomp tier (no mountns), allowlisted programs can still see
  host paths; the argument heuristics are policy, not kernel, enforcement.
  The `namespaced` tier fixes this where the kernel permits userns.
- `execve` must stay in the syscall allowlist (needed for the initial
  exec), so a compromised allowlisted binary is the residual trust
  boundary; v1-of-v2 mitigations: `find -exec` disabled, path checks.
- Seccomp BPF: x86_64 + aarch64 syscall tables; other arches fall to `rlimit`.

## Standalone-OS targets

| target | how | status |
|---|---|---|
| x86_64 Linux | run binary, or systemd service, or PID 1 via initramfs | ✅ proven |
| VM / bare metal | `tools/vm-boot.sh` (QEMU; face via port-forward) | ✅ proven, 7B + persistent disk |
| ARM64 (Pi 4/5, SBCs) | `tools/vm-boot-arm.sh` (QEMU virt), `tools/mk-pi-image.sh --fetch-pios` → complete SD image (auto-fetches Pi firmware/kernel from official RPiOS, builds FAT+ext4 image) | ✅ boot proven; image built & content-verified |
| Android | standalone boot-chain design (`platform/android/README.md`); Termux dev shell today | 🟡 design + builder |
| Remote-AI mode | `[[endpoints]]` (any OpenAI-compatible API), local-first routing | ✅ proven |

Legal: every distribution must pass `aiosd legal` (hardcoded policy:
permissive-license deps only, attribution files mandatory, robots.txt
always honored, no telemetry, AS-IS warranty). Engineering hygiene, not
legal advice.
