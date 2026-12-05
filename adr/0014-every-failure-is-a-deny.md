# 14. Every failure hellnah can reach is a deny

**Status:** accepted · **Date:** 2026-12-06

## Context

Harnesses read a hook's failure differently. Codex lets the call run on every failure, Claude
Code does unless the hook is registered to block, and blocks nothing on exit 0 with output it
cannot parse. A crash, a panic, a hang or a partial answer could therefore let through exactly the
call a deny rule was written for.

## Decision

Every failure hellnah can reach is answered as a deny in the harness's own terms (#104):

- the hook decides in a child process of itself, which prints only its verdict, and writes every
  answer itself;
- an error, a panic, a crash, an unreadable verdict, an oversized payload and no verdict within
  5 seconds are each a deny saying the call was blocked;
- a policy that fails to load is a deny with the error and how to repair it;
- the answer is written in one `write` of at most 512 bytes, so the harness reads all of it or
  none.

A value hellnah cannot look up is unknown, not a failure, and goes through the rules as unknown
(ADR 2).

In log-only mode every failure lets the call go on, since that mode only records.

## Consequences

- No harness reads a hellnah failure as an allow.
- A binary that cannot start, and a harness timeout shorter than the deadline, stay the harness's
  to handle: Claude Code blocks them with `onFailure: "block"`, and Codex needs a wrapper.
- A bug in hellnah blocks calls until it is fixed, and the reason asks the agent to report it.

## References

- #104, #140
- [research/harness-contracts.md](../research/harness-contracts.md), "Failure behavior"
