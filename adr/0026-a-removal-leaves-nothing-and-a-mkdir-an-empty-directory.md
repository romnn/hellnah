# 26. A removal that succeeds leaves nothing, and a `mkdir` an empty directory

**Status:** accepted · **Date:** 2026-12-17

## Context

G4 makes a path a step's words change unknown to the steps after it. Agents set up a throwaway
repository by clearing its directory first, `rm -rf $D && mkdir -p $D && cd $D && git init`, and
rerun the setup, so `$D` often still holds an older repository with a remote. ADR 23 gives the
init's checkout no remotes only where its `.git` is absent, and the files written after the init
keep that only where their paths are placed in the checkout. With every changed path unknown, the
setup asked wherever a policy leaves identities in throwaway repositories to the harness (#319).

## Decision

- Each path a step changes records what the change left there: anything, as G4 says, or, on the
  path of the walk where the step succeeded, nothing or an empty directory.
- A trusted `rm -f`, with no switch but `-r`, `-R` and `-v`, leaves nothing at a path it names
  and below it, where the name has no `..` after a name: such a `..` may climb out of a directory
  that is not there, which the kernel does not. Without `-f`, rm may prompt, skip a tree and still
  succeed.
- A trusted `mkdir` leaves an empty directory at each directory it makes where nothing was, the
  ones `-p` makes on its way included.
- A removal of a path where nothing is, and a `mkdir` of a directory that is there, change
  nothing, on either path of the walk.
- A path at or below a changed one takes what the nearest change at or above it left, unless a
  change at or above it left anything. A later change below is a changed path of its own. Where
  paths of the walk join, a path keeps what a change left only where both left the same.
- Only what is at a path and where a path leads read it. A glob, a search, a file's text and a
  repository lookup take every changed path as changed, as before.
- Nothing else is learned: not what `cp`, `mv` or `tar` leave, nor any file's content. What a
  program does beyond its words, a git call that rewrites a work tree included, leaves it as it
  leaves the snapshot (ADR 20, X1).

## Consequences

- `rm -rf $D && mkdir -p $D && cd $D && git init -q` has no `.git` in `$D` where the removal
  succeeded, and the files written after the init are placed in the new checkout.
- `rm -rf $D; …` without `set -e` keeps `$D` unknown where something was there, since the removal
  may fail.
- A snapshot symlink whose target climbs with `..` out of a directory that is not there, and
  `rm -rf link/` on a symlink to a directory, which empties the target and leaves it, are read
  where the walk resolves them; only a second spelling of the same place in one command shows
  the difference, which agents do not write (X7).

## References

- #319; ADR 7, ADR 20 (amends G4), ADR 23.
