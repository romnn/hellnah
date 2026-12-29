# 41. A push of an object id updates the ref it names

**Status:** accepted · **Date:** 2026-12-29

## Context

Agents that work in several worktrees push a commit by its id, as in
`git push origin 2d151610d:refs/heads/feat`, so that the push does not depend on what a branch holds
by then. ADR 17 left such a push unknown, since a source that names no local ref may be the all-zero
id, which deletes, and ADR 32 left it unknown after a fetch or a push. In five days of one decision
log, 30 of 1,361 asks were such a push, and all of them ran (#476).

git looks a source up among the local refs first. Where none goes by it, four or more hexadecimal
digits are an object id, full or abbreviated. The push then updates the destination, or git refuses
it because it has no such object.

## Decision

- A source of 4 to 64 hexadecimal digits, not all zero, that no local ref goes by is an object. With
  a destination that is a full name, the push updates that ref.
- hellnah does not ask git whether it has the object, since a push git refuses updates nothing.
- The all-zero id stays unknown, and so do an id that several local refs go by, an id without a
  destination and one whose destination is no full name.
- A fetch or a push that only adds and moves refs keeps the facts of a later push of an id.

## What this amends

- **ADR 17.** An object id is a source the repository settles.
- **ADR 32.** An object id is a source a later push keeps its facts with, beside `HEAD` and one
  local branch.

## Consequences

- `git push --force-with-lease=feat:<id> origin <id>:refs/heads/feat` has a known `git.pushed` and
  `git.deleted` beside its pinned lease.
- `git push origin <id>:refs/heads/main` meets a rule on the default branch for certain.
- Other revisions, such as `HEAD~1:refs/heads/feat`, stay unknown until a log shows agents pushing
  them.

## References

- #476; ADR 17, ADR 32
