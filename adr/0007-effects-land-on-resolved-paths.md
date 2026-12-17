# 7. Effects land on resolved paths

**Status:** accepted · **Date:** 2026-12-06

## Context

A rule about `.git`, `~/.ssh` or the workspace is about the files a command touches, not about how
its arguments are spelled. `rm -rf ../x`, `env -C .. rm -rf x`, a symlink and a glob all reach
files their text does not name, and a lexical `..` before following a symlink lands in the wrong
directory.

## Decision

A command's effects, such as reading, writing, deleting or executing, land on paths, and each path
resolves as the operation will: against each possible working directory, through the filesystem's
symlinks, and with the shell's glob expansion. A rule matches both the name a path was written as
and the object it resolves to. What the walk cannot establish, such as a path through state an
earlier step may have changed, is unknown.

A program without a model has an unknown effect only on the paths it names. Its implicit reads,
such as `curl --netrc` reading `~/.netrc`, are outside what a hook can see.

## Consequences

- A path rule holds for spellings that resolve to it, not only the one it names.
- A program that changes a path its words do not name is out of scope, and belongs to the
  sandbox (ADR 20, X1).
- Retargeting a path between the decision and the run is out of scope, as with every hook.
- Where a removal succeeds, as `rm -f` with no switch but `-r`, `-R` and `-v` does on a path
  with no `..` after a name, nothing is at its path or below it, and a `mkdir` that succeeds makes
  empty directories where nothing was. Both hold until a later step changes something there, which leaves a directory the
  command made known to be one, and what is in it unknown, or a git call may rewrite a work tree
  (#319).
- What the walk records about a path holds by its resolved name. A symlink is the only way two
  names reach one file that hellnah follows. Hard links, case folding, Unicode normalization and
  a directory mounted twice are out of scope (ADR 20, X2).

## References

- [docs/plan.md](../docs/plan.md), "Paths" and "Non-goals"
- #109, #135, #136; ADR 20
