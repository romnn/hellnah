# 4. Decisions combine by strength, never by order

**Status:** accepted · **Date:** 2026-12-06

## Context

A call can match several rules, run several programs, and take several paths through the shell.
Rule languages that resolve conflicts by order, priority or the first match make a rule's meaning
depend on where it sits, and an include or a default rule changes the meaning of rules written
elsewhere.

## Decision

Answers combine by strength alone:

- `deny` wins over `ask`, and `ask` over `allow`;
- an `allow` needs at least one execution, and every execution on every path of the walk
  allowed;
- a transparent wrapper such as `timeout 5` or `nice` needs no allow rule of its own, though its
  own effects count and it must be a program the policy lets an allow run, so an allow for a
  program also covers it wrapped;
- with no stronger answer and not every execution allowed, the call is the harness's (ADR 3).

A policy has no order, no priority, no default rule and no includes. Its files are read as one set
of rules, so moving a rule to another file changes no decision.

## Consequences

- Rules can be read, added and removed one at a time: none changes the meaning of another.
- A deny rule fires on any path of the walk where it holds, such as the branch of an `if` that
  deletes `.git`.
- An exception to a rule is a second rule that states the opposite condition, not a rule placed
  above the first.

## References

- [docs/plan.md](../docs/plan.md), "Decisions"
- ADR 2, combining rules
