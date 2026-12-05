# 3. Three answers, and no rule means the harness decides

**Status:** accepted · **Date:** 2026-12-06

## Context

Each harness has its own judge for calls nobody configured: Claude Code's and Codex's
classifiers, Codex's `auto_review`, agy's and OpenCode's permission prompts. A permission engine
that answered every call would replace that judgment with whatever its default happened to be,
and the default would be wrong for most of the calls it decides.

The harnesses also read answers differently, so the same word must not mean different things in
different places.

## Decision

hellnah gives every call one of four results:

| Result | Meaning |
| --- | --- |
| `deny` | Blocked. The reason goes back to the agent. |
| `ask` | A person confirms (ADR 5). |
| `allow` | Runs without asking anyone, the harness's own judge included. |
| no answer | hellnah has no opinion, and the harness's own rules, judge and sandbox decide. |

The meaning is the same in every harness. Each adapter maps the answer to the harness's own
terms, and where a harness cannot deliver one, the adapter falls back to the stricter answer,
never the looser one.

No answer is the default: a call that no rule answers is left to the harness.

## Consequences

- The harnesses' judges keep the grey zone. A policy names what it is sure of, and nothing more.
- An `allow` is a strong claim, since it also skips the harness's judge. A rule that allows has to
  state what the call does (ADR 2).
- Where a harness has no allow, such as a Codex `exec` turn without `auto_review`, an `allow`
  cannot be delivered and the call stays with the harness.
- `let_harness_decide` is no rule answer: a rule that means "no opinion" is a rule that does not
  exist.

## References

- [research/harness-contracts.md](../research/harness-contracts.md), the adapter table
- [docs/plan.md](../docs/plan.md), "Goal"
- #106
