# 4. Decisions combine by strength, never by order

**Status:** accepted · **Date:** 2026-12-06

## Context

A call can match several rules, run several programs, and take several paths through the shell.
Rule languages that resolve conflicts by order, priority or the first match make a policy's
meaning depend on where a rule sits, and an include or a default rule changes the meaning of
rules written elsewhere. A user adding one rule then cannot know what else it overrides.

## Decision

Answers combine by strength alone:

- `deny` wins over `ask`, and `ask` over `allow`;
- an `allow` needs every execution on every path of the walk allowed, and at least one execution;
- a transparent wrapper such as `timeout 5` or `nice` is not an execution of its own, so an allow
  for a program also covers it wrapped;
- when no rule answers some execution, the call gets no `allow`, and with no stronger answer it is
  the harness's (ADR 3).

A policy has no order, no priority, no default rule and no includes. An exception is a second
rule that states the opposite condition, not a rule placed above another.

## Consequences

- Rules can be read, added and removed one at a time: none changes the meaning of another.
- `if p; then t=build; else t=.git; fi; rm -rf "$t"` is denied, because one path deletes `.git`.
- A policy cannot say "allow everything except", which needs an order; it allows what a call
  does instead (ADR 2).
- Splitting a policy over files would need includes, so a policy is one file.

## References

- [docs/plan.md](../docs/plan.md), "Decisions"
- ADR 2, combining rules
