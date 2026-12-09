# 9. The policy holds every rule, and nothing is exported

**Status:** accepted · **Date:** 2026-12-06

## Context

Each harness has native permission rules of its own, matched on how a command is spelled: Claude
Code's raw-string globs and Codex's token prefixes. `git push` matches `git push --dry-run`, and a
rule for a safe subcommand misses it behind `env` or `timeout`. Keeping rules in both places means
two sources of truth.

## Decision

Every deny, ask and allow, for shell commands and for tools (#94), belongs in the hellnah policy. A
harness contributes its judge, its sandbox and the registration of the hellnah hook, never a rule.

hellnah does not sync its rules into native configuration, because a synced rule becomes a rule
on spelling, and it does not read native configuration either, because each harness merges it from
several files of its own format (#96, not planned).

## Consequences

- The user's native rules move into the policy, as far as each harness lets hellnah answer for
  them.
- hellnah can only deny in Codex, so there Codex's sandbox and its approval prompt or reviewer
  judge the calls hellnah does not deny, with no rules of Codex's own. #95 adds only an allow for
  escalations Codex would prompt for.
- A native deny left behind, and in Claude Code and agy a native ask, still wins over a hellnah
  allow, so it only makes the result stricter.

## References

- #94, #95, #96
- [docs/plan.md](../docs/plan.md), "Problem" and "Harness adapters"
