# AIOS — an agent-first operating layer

AIOS is an operating system for running AI and its tools, where **the agent
is the init process**: intents come in, capability-checked syscalls go out.
The long-term goal (Path A → B in `PLAN.md`) is to remove the dependency on
general-purpose OS conventions, not by writing a toy kernel first, but by
building the entire OS *logic* platform-independently now and swapping the
host underneath it later.

## Architecture

```
┌───────────────────────────────────────────────┐
│ aiosd (supervisor = init)                     │
│  ├─ agent loop (aios-agent)                   │   intent in
│  │    model-driven (any OpenAI-compatible     │   ────────►
│  │    endpoint: llama.cpp, Ollama, remote)    │
│  │    or offline planner (deterministic)      │
│  ├─ tool bus (aios-core)  ← single choke point│
│  │    capability policy + JSONL audit         │
│  ├─ syscall table = registered tools          │
│  └─ host adapter (aios-host-linux)            │
│       fs (jailed) · exec (rlimits) · sys.info │
└───────────────────────────────────────────────┘
```

- **`crates/aios-core`** — pure OS logic: tool bus, capability policy,
  audit. Zero platform APIs. This survives a kernel rewrite.
- **`crates/aios-host-linux`** — the driver layer. Everything that knows
  about Linux lives here, and this is the first thing to be replaced.
- **`crates/aios-agent`** — plan-execute supervisor loop + offline planner
  that exercises the exact same bus/policy/audit path (works with no model).
- **`crates/aiosd`** — the daemon: config, grants, IPC endpoint, CLI.

## Security model (v0)

- **Per-call capability derivation**: tools declare which capability each
  call needs *from its arguments*; the bus checks it against the calling
  actor's grants before dispatch. Grants are ceilings (jail prefix,
  allowlist subset, timeout/output budgets).
- **Actors**: `agent` (the supervisor, full jail RW + allowlisted exec),
  `ipc` (remote TCP callers — read-only, token-gated).
- **exec is not a shell**: argv straight to execve, `env_clear`,
  `RLIMIT_AS`/`RLIMIT_CPU` via `pre_exec`, wall-clock timeout + SIGKILL.
- **fs is jailed**: canonicalized root, no absolute paths, no `..`,
  symlink-escape rejection.
- **Audit**: every call is recorded (actor, tool, args, outcome, ms).

## Quick start

```sh
cargo build --release
./target/release/aiosd init          # writes etc/config.toml
./target/release/aiosd demo          # boot self-check, incl. policy probes
./target/release/aiosd tools         # see the syscall table
./target/release/aiosd chat "list notes"   # offline planner
./target/release/aiosd repl          # interactive

# with a local model (Ollama example):
#   edit etc/config.toml -> base_url = "http://127.0.0.1:11434/v1"
./target/release/aiosd repl

# expose the tool bus over TCP (read-only actor, token-gated):
#   set [serve] ipc_token, then:
./target/release/aiosd serve
```

## Roadmap

| milestone | what |
|---|---|
| **v0** (this) | bus + capabilities + audit + jailed tools + model/offline loop |
| **v1** | proper sandbox: user namespaces, seccomp-bpf, cgroup budgets |
| **v2** | memory subsystem: embedding index + episodic store as OS service |
| **v3** | inference scheduler: VRAM as a managed resource, weight paging |
| **v4** | self-modification: services as code the agent edits under review/signing/rollback policy |
| **Path B** | microkernel: move host adapter to userland driver domain |
