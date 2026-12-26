# 40. A rule holds for a search by one path it reads

**Status:** accepted · **Date:** 2026-12-26

## Context

One effect stands for a directory and everything a search reads below it. `inside()` holds for it
when some path is in the list, and `outside()` when some path is not, each on its own. So an
exception written with `outside()` never settled a search: with
`inside(env_files) && outside(committed)` and a committed `.env`, `cat .env` left the rule while
`grep -rn API_PORT .` still asked, since `outside(committed)` holds for every other file (#446).

## Decision

- A rule holds for an effect on a tree when its whole condition holds for one path of the tree, the
  directory included. ADR 39 left this out.
- The condition is evaluated for the tree as a whole first, and a no stands. Otherwise hellnah
  evaluates it for the directory and for each path below that can meet it, and the rule leaves the
  effect when it surely holds for none. This never makes a rule hold that did not before.
- The paths that can meet it are those in the lists of its `inside()` calls. A condition negates
  neither `inside()` nor `outside()` (ADR 2), so where it fails once those calls are
  answered no, a path in none of the lists cannot meet it. A list that holds the whole tree, as
  `workspace` does, singles out nothing and is left as it is.
- The first answer stays wherever the paths are not surely known: a changed directory, a link among
  them or on the way to the directory, a walk that follows links and meets one, a list that does not
  resolve, more than 8 paths or 4096 names. It stays too for a condition without `outside()`, which
  has no exception to settle, and for one that runs a check.

## Consequences

- `grep -rn API_PORT .` leaves the rule where every `.env` below is as committed, and asks where an
  ignored `.env.local` lies there.
- `outside(committed)` asks git about up to 8 files for one search, two to four calls each, which
  fits the second a decision has for git. A repository with more `.env` files keeps asking.
- A search from above the workspace with `inside(workspace)` in the condition has every file of the
  workspace to look at, so it mostly keeps the first answer.

## References

- #390, #419, #446; ADR 2, ADR 38, ADR 39
