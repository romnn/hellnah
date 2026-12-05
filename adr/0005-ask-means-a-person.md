# 5. Ask means a person

**Status:** accepted · **Date:** 2026-12-06

## Context

Several harnesses can answer a permission prompt without a person: Codex's `auto_review`, a
classifier, an approving hook, an "auto" or "yolo" mode, or a headless run that has nobody to
ask. A policy rule that says `ask` is written for the calls its author wants to see before they
run, such as a force push. If a model or a mode could answer it, `ask` would mean "allow, unless
some judge objects", which is what no answer already means (ADR 3).

## Decision

`ask` means a person confirms the call. No classifier, mode or approving hook answers it through
hellnah. Where a harness cannot put the call in front of a person, the adapter turns the ask into
a deny whose reason says a person must run or approve the command:

- Codex has no ask, so an ask is a deny there;
- a Claude Code ask without an interactive session is a deny;
- agy denies a `force_ask` headless, and `opencode run` rejects an ask;
- pi's confirm always has a timeout and is false without a UI.

## Consequences

- In Claude Code any PermissionRequest hook that answers allow approves a hook's ask, so hellnah
  has to be the only approving PermissionRequest hook, and the user's native allow rules move into
  the policy.
- A person can still opt out with agy's `--dangerously-skip-permissions` or `opencode run --auto`,
  which the hook cannot see. That is the person's choice, not a judge's.
- Headless runs see more denies than an interactive session; the reason tells the agent to hand
  the command to a person.

## References

- [research/harness-contracts.md](../research/harness-contracts.md)
- [docs/plan.md](../docs/plan.md), "Goal" and "Harness adapters"
