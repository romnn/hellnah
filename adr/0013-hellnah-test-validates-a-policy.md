# 13. `hellnah test` validates a policy, and every load runs the same checks

**Status:** accepted · **Date:** 2026-12-06

## Context

A policy is code that guards every tool call. A broken one is found either before it is deployed
or by an agent in the middle of a session, where every call then fails. A rule that never fires
looks exactly like a rule that works, until the call it was written for gets through.

## Decision

`hellnah test` validates a policy before it is deployed: it loads it with every check, runs each
rule's examples, and runs every case of the corpus beside it, a scenario of real calls with their
expected answers. It exits non-zero on the first failure, so it can guard a deployment, as the
user's dotfiles do.

Every load, the hook's included, runs the same load checks, so a policy that `hellnah test`
rejects is never half-used. The examples and the corpus, which only prove the policy, run only in
`hellnah test`.

## Consequences

- A policy is deployed only after its examples and corpus hold.
- A policy that fails to load is answered as a deny with the error and how to repair it (ADR 14).
- Each rule needs examples, and the corpus grows from logged real calls.

## References

- [docs/content/docs/testing.md](../docs/content/docs/testing.md)
- ADR 2, the load checks
