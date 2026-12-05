# 13. `hellnah test` validates a policy, and every load runs the same checks

**Status:** accepted · **Date:** 2026-12-06

## Context

A policy guards every tool call. A broken one is found either before it is deployed or in the
middle of a session, where every call then fails. A rule that never fires looks exactly like a
rule that works, until the call it was written for gets through.

## Decision

Every load of a policy, the hook's included, runs the same checks, and a policy that fails them is
not used.

`hellnah test` runs those checks, then every rule's examples and every case of the corpus beside
the policy, which are real calls with their expected answers. It reports every mismatch and exits
non-zero if there is one, so it can guard a deployment.

## Consequences

- A policy that `hellnah test` accepts also loads in the hook. The examples and the corpus run
  only in `hellnah test`, so the hook does not spend time proving the policy on every call.
- A policy that fails to load is answered as a deny with the error and how to repair it (ADR 14).

## References

- [docs/content/docs/testing.md](../docs/content/docs/testing.md)
- ADR 2, the load checks
