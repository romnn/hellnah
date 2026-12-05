# 9. The policy holds every rule, and nothing is exported

**Status:** accepted · **Date:** 2026-12-06

## Context

Each harness has native permission rules of its own: Claude Code's `permissions`, Codex's
execpolicy, agy's and OpenCode's allow and deny lists. They match command prefixes, so they are
wrong in both directions: `git push` matches `git push --dry-run`, and a prefix for a safe
subcommand misses it behind `env` or `timeout`. Keeping rules in both places means two sources of
truth, and the native one wins in several harnesses.

## Decision

Every deny, ask and allow, for shell commands and for tools (#94), lives in the hellnah policy and
nowhere else. A harness contributes its judge, its sandbox and the registration of the hellnah
hook, never a rule.

hellnah does not sync its rules into native configuration, because a synced rule becomes a prefix
rule, and it does not read native configuration either, because each harness merges it from
several files of its own format.

## Consequences

- The user moves their native rules into the policy once, and keeps native rule lists empty.
- A native ask or deny that remains still wins over a hellnah allow in Claude Code and agy, so
  one left behind only makes the result stricter.
- Codex is the exception for now: its hook can only deny, so its execpolicy rules and sandbox stay
  the layer that enforces there, and hellnah adds denies and reasons.
- Values a harness and the policy both need, such as the sandbox's writable roots, are kept in one
  list that renders both, as a dotfiles template does.

## References

- #94, tools in the policy
- [docs/plan.md](../docs/plan.md), "Paths" and "Harness adapters"
