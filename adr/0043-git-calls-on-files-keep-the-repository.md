# 43. Git calls that change files, objects or the index keep the repository

**Status:** accepted · **Date:** 2026-12-29

## Context

ADR 24 lists the git calls after which `git.repo` and `git.remotes` stay known, and leaves every
repository fact unknown after any other. Agents apply a patch, export one or move a file and then
switch, commit or push in the same command, so a rule on that step asked although nothing it reads
had changed. In eight days of one decision log, 47 of the 158 asks over an unsettled git rule had a
`git apply` or a `git format-patch` in the command (#486).

## Decision

- `git archive`, `commit-tree`, `format-patch`, `hash-object`, `merge-tree`, `mv`, `rm`,
  `update-index` and `write-tree` change no ref, setting or remote, so every repository fact holds
  after them, as after `git add` (ADR 21).
- `git am`, `git apply` and `git read-tree` make a local change (ADR 24), unless git reads settings
  from a file in the work tree, such as one `include.path` names, or finds one through a symlink
  there: a patch may hold it, and the words do not say. Then every fact is unknown.
- A word hellnah cannot read, `git apply --unsafe-paths`, which reaches into `.git`, and
  `git archive --exec`, which names a program, leave every fact unknown.

## What this amends

- **ADR 24.** More calls than it lists keep a repository's facts.

## References

- #486; ADR 20, ADR 21, ADR 24, ADR 30
