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
- An unmodeled program that changes a path it does not name is out of reach, and belongs to the
  sandbox (#109).
- Retargeting a path between the decision and the run is out of scope, as with every hook.
- What the walk records about a path holds by name, so a filesystem that gives one entry two
  names breaks it: one that folds case or normalizes Unicode, or a directory mounted twice
  (#187). An existing entry a decision reads under a second name is therefore unknown, other
  than a hard link in another directory, which the file's identity reaches. So is a name read
  as missing that a step may have made under another name. Two names count as different only
  when both are printable ASCII without `~`, without a trailing dot or space, and differ
  ignoring case. Keying every record by file identity was rejected: it cannot key a name that
  does not exist yet, and it would rebuild the core of the walk for a construct agents do not
  write. Out of reach are a recursive change above a directory mounted a second time, read
  through the other mount, which needs the mount table, and a filesystem that reports two
  identities for one file.

## References

- [docs/plan.md](../docs/plan.md), "Paths" and "Non-goals"
- #109, #135, #136, #187
