# Data Minimization Policy - AivonOS

## Purpose
This document describes the data minimization practices implemented in AivonOS,
ensuring that only the data strictly necessary for operation is collected,
stored, or transmitted.

## Core Principles

### 1. Collection Limitation
- AivonOS collects only data essential for system operation, error debugging,
  and user-requested features.
- No arbitrary monitoring or keylogging is performed.
- Audio input is captured only during explicit user-initiated sessions or
  when the "always-on" hotword is actively listening (opt-in only).

### 2. Storage Limitation
- Audit journals (var/audit.jsonl) are append-only with configurable retention.
- Memory episodes (var/memory/episodes.jsonl) are capped at 2000 entries
  (see config: `memory store` parameter).
- Growth add-on history is retained per the growth store's rollback/quarantine
  mechanism; old binaries are archived in `var/growth/history/`.

### 3. Purpose Limitation
- Collected data is used solely for:
  - In-process LLM context (episodes for recall)
  - Audit trail and debugging (audit.jsonl)
  - Growth self-healing (state/quarantine history)
  - User-requested features (memory recall, reflection)
- Data is never used for advertising, profiling, or third-party sharing.

### 4. User Control
- User can purge audit journals via `aivond audit` or manual file removal.
- Memory episodes can be cleared via the memory tool.
- Growth add-ons can be quarantined or disabled at any time.
- Voice recordings are captured only for the duration of `record_secs` (configurable).
- The user chooses the TTS voice gender (girl/guy); no auto-assignment.

### 5. Geographic Compliance
- EU GDPR: No personal data is collected without explicit consent. The
  system operates as a local-first agent with no cloud dependency by default.
- COPPA: The system is not designed for children under 13. If deployed in
  a context where children may interact, appropriate restrictions should be
  enabled via config (e.g., disabling voice capture).
- Geographic addendums are per-deployment, not compiled-in. Admins should
  review etc/config.toml and var/ directories for region-specific requirements.

## Data Categories

### Audit Log (var/audit.jsonl)
- What: JSONL entries for each tool call, with actor, tool, args, ok/result
- Why: Debugging, security monitoring, growth self-healing retention
- Retention: Configurable; cursor tracked in var/.cache/reflect.cursor
- User action: `aivond audit [n]` to view; manual deletion allowed

### Memory Episodes (var/memory/episodes.jsonl)
- What: Remembered facts ("kind", "text") with episodic storage
- Why: Auto-recall context for future turns
- Retention: Capped at `reflect_threshold` (default 150) new entries per boot cycle
- User action: Memory can be cleared; episodes marked as preferred are exempt

### Growth State (var/growth/)
- What: Pending/live/quarantined add-on binaries, state files (fails count)
- Why: Self-healing, runtime reconfiguration
- Retention: History kept in var/growth/history/; quarantine in var/growth/quarantine/
- User action: `aivond growth status`, `aivond growth quarantine <name>`, `aivond growth rollback <name>`

### Voice Audio
- What: Temporary wav file (var/.cache/utterance.wav) recorded for `record_secs`
- Why: Speech-to-text transcription
- Retention: Temporary; overwritten on each capture cycle
- User action: `aivond voice girl|guy` to change persona; `aivond voice status` to view config

## Compliance Checklist

- [ ] No persistent OAuth/API key storage in code or default config
- [ ] All audio captured is transient (record_secs-bounded)
- [ ] No user content leaves the device unless explicitly shared
- [ ] Configuration is user-owned (etc/config.toml)
- [ ] Growth add-ons run sandboxed (rlimits, env_clear, timeout)
- [ ] Capability grants are opt-in per-actor (agent, cli, ipc)
- [ ] No background phone home; endpoints must be explicitly configured
- [ ] Reflection cursor is user-controllable via var/.cache/reflect.cursor

## Updates
- 2026-12-19: Initial draft — per conversation checkpoint requirements
- Review annually or when new crates/features are added.