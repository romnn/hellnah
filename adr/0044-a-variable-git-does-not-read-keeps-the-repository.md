# 44. A variable git does not read keeps the repository

**Status:** accepted · **Date:** 2026-12-29

## Context

Agents export a variable or two at the start of a command and then use git. Any exported variable
outside `plain_variables` left every repository fact unknown, so a rule on `git.repo` or `git.force`
asked although git never read the variable. Listing it as plain is no answer, since that says that it
changes what no command does, and many choose what a build tool runs. In eight days of one decision
log, 21 asks went away once three such variables were listed (#485).

## Decision

- Repository facts hold across a variable the command exports, unsets or assigns, unless git, the
  shell or the loader may read it to choose what it does. Those are the names a policy may not list
  as plain without a value: `GIT_*`, `HOME`, `PATH`, `XDG_CONFIG_HOME`, `LD_*` and `BASH_ENV` among
  them.
- Where any variable may have changed, as after `eval "$(mise env -s bash)"`, they are unknown.
- They are unknown too where `git` is a version manager's shim, a file of another name or one in a
  directory `shims`, since it may choose a git by any variable, and after a change to
  `DEVELOPER_DIR` where it is `/usr/bin/git`, which on macOS starts the git of that directory.
- The variable still keeps the call from an allow, since git may start a program that reads it.

## What this amends

- **ADR 30.** What it says of a change to a path git does not read holds for a variable.

## References

- #485; ADR 16, ADR 30
