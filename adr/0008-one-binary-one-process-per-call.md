# 8. One Rust binary, one process per call, no daemon

**Status:** accepted · **Date:** 2026-12-06

## Context

Every harness runs its hooks as a command per call. A daemon would keep a parsed policy warm, but
it adds a socket, a lifecycle, versions that drift from the binary, and a process an agent can
kill or replace. Hooks in a scripting runtime start slowly and need that runtime on every machine.

## Decision

hellnah is one Rust binary that serves every harness through `hellnah hook <harness>`, and each
call starts it fresh. It reads the policy, decides, answers and exits.

The hook runs its decision in a child process of the same binary, so it can answer for a crash,
a panic or a hang (ADR 14). There is no daemon and no state shared between calls, apart from the
optional log of log-only mode.

## Consequences

- Each call parses the policy and builds its models, so both have to stay fast enough for every
  tool call.
- A policy change applies to the next call, with nothing to reload.
- The OpenCode plugin and the pi extension are thin shims that run the binary; the decision lives
  in one place.
- Installing hellnah means one binary per machine, from a release, Homebrew or `cargo install`.

## References

- [docs/plan.md](../docs/plan.md), "Goal" and "Non-goals"
- #104, the supervising hook
