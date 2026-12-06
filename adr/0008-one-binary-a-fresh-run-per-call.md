# 8. One Rust binary, a fresh run per call, no daemon

**Status:** accepted · **Date:** 2026-12-06

## Context

Every harness runs a hook for each call: a command, or in OpenCode and pi an in-process extension
that runs one. A daemon would keep a parsed policy warm, but
it adds a socket, a lifecycle, a version that drifts from the binary, and a process an agent can
kill or replace.

## Decision

hellnah is one Rust binary that serves every harness through `hellnah hook <harness>`, and each
call runs it fresh: it reads the policy's settings, then the rules for a call it has an opinion
on, decides, answers and exits. The OpenCode plugin and the pi
extension run the same binary for every call. There is no daemon and no state shared between
calls, apart from the log the settings name (ADR 15).

The hook decides in a child process of the same binary, so that it can answer for a crash, a panic
or a hang (ADR 14).

## Consequences

- Each such call reads the policy again, so reading it has to stay fast enough for every tool
  call.
- A policy change applies to the next call, with nothing to reload.
- The decision lives in one place for every harness.

## References

- [docs/plan.md](../docs/plan.md), "Non-goals"
- #104
