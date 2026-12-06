# 11. No project policy files

**Status:** accepted · **Date:** 2026-12-06

## Context

A policy kept in a repository would travel with the project. But the agent can write to the
repository, so a policy found there could loosen the user's. Layering a project policy that may
only tighten (#119) needs discovery, trust and a merge, and a project file written for a newer
hellnah would fail to load and deny every call in that repository.

## Decision

hellnah reads only the user's policy. A repository that wants its own rules registers its own
hellnah hook, with its own policy, in its harness's project settings, and the harness combines the
two hooks' answers. The user's hook never takes its policy from a project (#107).

## Consequences

- hellnah needs no discovery, trust or layering mechanism.
- Project files that a harness loads can still turn the user's hook off. The example policy asks
  before a write to the project settings and code each harness is known to load, but not to a
  plugin directory those settings name elsewhere (#107).

## References

- #119, closed as not planned, with the maintainer's reasoning, and #107
- [docs/plan.md](../docs/plan.md), "Non-goals"
