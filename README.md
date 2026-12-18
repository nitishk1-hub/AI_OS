# AIOS — an agent-first operating layer

AIOS is an operating system for running AI and its tools, where **the agent
is the init process**: intents come in, capability-checked syscalls go out.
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
  gets only what it declared, granted on approval and at boot).
- **No recursive self-modification**: a service may not use the `svc`
  tool; approving is an admin action, separate from the agent's caps.
- **Audit**: every call — allowed, denied, grants, service steps — is a
  JSONL line in `var/audit.jsonl`.

## Quick start

```sh
cargo build --release
./target/release/aiosd init              # writes etc/config.toml
./target/release/aiosd demo              # v1–v4 self-check incl. policy probes
./target/release/aiosd tools             # the syscall table
./target/release/aiosd chat "list notes" # offline planner (no model needed)
./target/release/aiosd repl              # interactive

# model-driven (any OpenAI-compatible endpoint), configure in etc/config.toml:
#   [agent] base_url = "http://127.0.0.1:11434/v1"   # or [[endpoints]] for routing
#   [memory] embed_base_url/embed_model for vector recall

# service lifecycle:
./target/release/aiosd services list
./target/release/aiosd approve <name>            # admin gate
./target/release/aiosd services run <name>
./target/release/aiosd rollback <name>

# TCP tool bus (read-only actor, token-gated): set [serve] ipc_token, then
./target/release/aiosd serve
```

## Status

v0 ✅ · v1 ✅ (seccomp/namespaces, live-probed tiers) · v2 ✅ (memory
subsystem + auto-recall injection) · v3 ✅ (endpoint scheduler with
probes, local-first routing, RAM/VRAM telemetry; weight paging is next)
· v4 ✅ (signed service registry, approve/rollback, boot-run, own actors)
· Path B (microkernel host-domain) — open.

## Known limits (documented, not hidden)

- cgroup budgets not applied (unprivileged host has no writable cgroup fs)
  — rlimits stand in; `RLIMIT_AS` caps per-process memory.
- In the seccomp tier (no mountns), allowlisted programs can still see
  host paths; the argument heuristics are policy, not kernel, enforcement.
  The `namespaced` tier fixes this where the kernel permits userns.
- `execve` must stay in the syscall allowlist (needed for the initial
  exec), so a compromised allowlisted binary is the residual trust
  boundary; v1-of-v2 mitigations: `find -exec` disabled, path checks.
- Seccomp BPF is x86_64-only; other arches fall to `rlimit`.
