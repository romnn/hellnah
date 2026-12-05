# 11. No project policy files

**Status:** accepted · **Date:** 2026-12-06

## Context

A policy kept in a repository would travel with the project. But the agent can write to the
repository, so a policy found there could loosen the user's, and a cloned repository would
bring rules, and with #105 check programs, that nobody reviewed. Layering a project policy that
may only tighten (#119) needs discovery, trust and a merge, and a project file written for a newer
hellnah would fail to load and deny every call in that repository.

## Decision

hellnah reads only the user's policy. A repository that wants its own rules registers its own
hellnah hook, with its own policy, in its harness's project settings, and the harness combines
the two hooks' answers, so that in Claude Code a deny from either wins.

The user's hook never takes its policy from a project (#107): it reads `HELLNAH_POLICY` only
where `HOME` is unset or is not the account's own home, as in tests, and the example policy asks
before a write to the project code OpenCode and pi load, which runs inside the harness.

## Consequences

- hellnah needs no discovery, trust or layering mechanism.
- A project hook's answers combine as the harness combines hooks, which differs per harness.
- A rule meant for every repository of one kind is written once in the user's policy, against
  `repo.*` names.

## References

- #119, not planned, and #107
- [docs/plan.md](../docs/plan.md), "Non-goals"
- [research/harness-contracts.md](../research/harness-contracts.md), "What a project can change
  about the hooks"
