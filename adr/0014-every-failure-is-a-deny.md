# 14. Every failure hellnah can reach is a deny

**Status:** accepted · **Date:** 2026-12-06

## Context

Harnesses read a hook's failure differently. Codex lets the call run on every failure, and Claude
Code does unless the hook is registered to block, and even then not on exit 0 with output it cannot
parse. A crash, a panic, a hang or a partial answer could let through exactly the call a deny rule
was written for.

## Decision

Every failure hellnah itself can catch is answered as a deny in the harness's own terms (#104):

- the hook decides in a child process of itself, which prints its mode and then its verdict, and
  the hook alone writes the harness's answer;
- an error, a panic, a crash, an unreadable verdict and an oversized payload are each a deny
  saying the call was blocked, and so is no verdict within 5 seconds of the hook's start, whose
  decision then logs the call as one the hook gave up on (ADR 27);
- a policy that fails to load is a deny with the error and how to repair it;
- the answer is at most 512 bytes and goes out in one `write`, which to a pipe writes all of it or
  fails; an answer that cannot be written exits with status 2 and the reason on stderr, which
  every harness reads as a block, the shims' `defer` in log-only mode included.

A value hellnah cannot look up is unknown, not a failure, and goes through the rules as unknown
(ADR 2). Two failures are not denies: a record the log cannot take, which is reported while the
decision stands, and a policy that does not load on a call of a tool hellnah has no opinion on,
which gets no answer (ADR 15). In log-only mode a failure lets the call go on, since that mode only records, once the
decision has read that mode from the settings (ADR 15).

## Consequences

- No harness reads a failure hellnah catches as an allow.
- A binary that cannot start, and a harness timeout no longer than the deadline, stay the
  harness's to handle: Claude Code blocks them with `onFailure: "block"`, and in Codex a wrapper
  covers a binary that cannot start but not a timeout.
- A bug in hellnah blocks calls until it is fixed, and the reason asks the agent to report it.

## References

- #104, #140
- [research/harness-contracts.md](../research/harness-contracts.md), "Failure behavior"
