# 6. The engine holds knowledge, the policy holds decisions

**Status:** accepted · **Date:** 2026-12-06

## Context

Two kinds of statement meet in a permission check: what a command does, such as "`git push -f`
force-pushes" or "`rm -r` deletes recursively", and what the user wants done about it. When the
engine decides, a user who disagrees has to fork it. When the policy describes commands, every
policy repeats the same parsing knowledge, slightly wrong each time.

Some facts drifted into the wrong kind: `delete_branch` and `watch` repeat an option a rule can
test directly, and `kills_default_server` encodes one user's rule.

## Decision

- **The engine holds knowledge.** Command models report what a call does: its options, operands,
  effects on paths, and the facts about it.
- **A fact exists only for knowledge a rule cannot compute** from the options and arguments, such
  as whether a `gh api` call only reads, or which ref a `git push` updates. A fact that repeats an
  option, or a rule's choice, is retired (#131).
- **The policy holds every decision.** Nothing is preconfigured: with an empty policy, every call
  is the harness's (ADR 3).
- `policy/default.toml` is an example to copy and change, not a built-in default.

## Consequences

- A user who disagrees with a decision changes their policy, not hellnah.
- A model that cannot work out what a form does marks it unknown rather than guessing, so the
  knowledge is either right or absent.
- New rules mostly need no engine change. A new program needs a model before rules can test its
  options by meaning.

## References

- #131, retiring facts that repeat an option or a rule
- [docs/plan.md](../docs/plan.md), "Decisions" and "Command models"
