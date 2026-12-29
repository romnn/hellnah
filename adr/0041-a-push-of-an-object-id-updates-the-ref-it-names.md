# 41. A push of an object id updates the ref it names

**Status:** accepted · **Date:** 2026-12-29

## Context

Agents that work in several worktrees push a commit by its id, as in
`git push origin 2d151610d:refs/heads/feat`, so that the push does not depend on what a branch holds
by then. ADR 17 left such a push unknown, since a source that names no local ref may be the all-zero
id, which deletes. In five days of one decision log, 30 of 1,361 asks were such a push, and all of
them ran (#476).

git looks a source up among the local refs first. Where none goes by it, four or more hexadecimal
digits are an object id, full or abbreviated.

## Decision

- A source of 4 to 64 hexadecimal digits, not all zero, that no local ref goes by is an object. With
  a destination that is a full name, the push updates that ref.
- hellnah does not ask git whether it has the object, since a push git refuses updates nothing.
- The all-zero id stays unknown, and so do an id that several local refs go by, an id without a
  destination and one whose destination is no full name.

## What this amends

- **ADR 17.** An object id is a source that settles what a push updates. After a fetch or another
  push it stays unknown, as ADR 32 says, since either may make a ref of that name, such as the tag
  `2026`.

## References

- #476; ADR 17, ADR 32
