# 3. Three answers, and no rule means the harness decides

**Status:** accepted · **Date:** 2026-12-06

## Context

Each harness has its own judgment for calls nobody configured: Claude Code's and Codex's
classifiers, Codex's `auto_review`, and the permission prompts of agy and OpenCode. A permission
engine that answered every call would replace that judgment with a fixed default. The harnesses
also read hook answers in different terms, so one word must mean one thing everywhere.

## Decision

hellnah gives every call one of four results, with the same meaning in every harness:

| Result | Meaning |
| --- | --- |
| `deny` | Blocked, and the reason goes back to the agent. |
| `ask` | A person confirms (ADR 5). |
| `allow` | hellnah lets the call run without its own prompt or the harness's judge. |
| no answer | hellnah has no opinion, and the harness's rules, judge and sandbox decide. |

No answer is the default: a call that no rule answers is the harness's.

## Consequences

- The harnesses' judges keep the grey zone, and a policy names only what it is sure of.
- An allow never overrides what a harness enforces on its own: a native deny, and in Claude Code
  and agy a native ask, still stops the call, as do Claude Code's protected paths.
- Where a harness cannot take an answer, the adapter maps it: an ask becomes a deny saying a
  person must run the command (ADR 5), and an allow becomes no answer, as in Codex, whose
  `PreToolUse` hook cannot allow.
- A rule that means "no opinion" is a rule that does not exist, so no answer is never a rule's
  answer (ADR 2).

## References

- [research/harness-contracts.md](../research/harness-contracts.md), the adapter table
- [docs/plan.md](../docs/plan.md), "Goal"
- #106
