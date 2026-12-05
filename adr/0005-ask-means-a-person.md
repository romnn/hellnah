# 5. Ask means a person

**Status:** accepted · **Date:** 2026-12-06

## Context

Several harnesses can answer a permission prompt without a person: Codex's `auto_review`, a
classifier, an approving hook, an auto mode, or a headless run with nobody to ask. A rule says
`ask` for the calls its author wants to see before they run, such as a force push. If a model or a
mode could answer it, `ask` would mean what no answer already means (ADR 3).

## Decision

`ask` means a person confirms the call. No classifier, mode or approving hook answers it through
hellnah. Where a harness cannot put the call in front of a person, the ask is a deny whose reason
says a person must run or approve the command:

- Claude Code and agy receive the ask, and reject it themselves when they run headless;
- Codex has no ask, so the adapter denies;
- OpenCode can prompt only for a direct call to one of its file tools outside code mode, so the
  plugin denies an ask about any other call;
- pi's confirm always has a timeout, and is false without a UI.

## Consequences

- In Claude Code any `PermissionRequest` hook that answers allow approves a hook's ask, so no
  such hook may approve a call hellnah asked about.
- A person can still opt out with agy's `--dangerously-skip-permissions` or `opencode run --auto`,
  which the hook cannot see. That is the person's choice, not a judge's.

## References

- [research/harness-contracts.md](../research/harness-contracts.md)
- [docs/plan.md](../docs/plan.md), "Goal" and "Harness adapters"
