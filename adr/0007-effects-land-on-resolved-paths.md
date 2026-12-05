# 7. Effects land on resolved paths

**Status:** accepted · **Date:** 2026-12-06

## Context

A rule about `.git`, `~/.ssh` or the workspace is about the files a command touches, not about
how its arguments are spelled. `rm -rf ../x`, `env -C .. rm -rf x`, a symlink into `/etc` and a
glob all reach files their text does not name. Matching text misses all of them, and a lexical
`..` before following a symlink lands on the wrong directory.

## Decision

An effect is a read, write, delete or execute on a path, and each path resolves as the operation
will:

- relative paths against each possible working directory, and `~` and `$HOME` from the reported
  environment;
- symlinks component by component against the filesystem, with `..` applied after each symlink;
- the final component followed only by operations that follow it;
- globs expanded against the filesystem as the shell will, and a recursive effect reaches
  everything below its path;
- filesystem state an earlier step on the same path may have changed is unknown, except a symlink
  `ln -s` creates, which later steps resolve through.

A path keeps both the name it was written as and the object it resolves to, and a rule matches
either.

A program without a model has an unknown effect only on the paths it names. Its implicit reads,
such as `curl --netrc` reading `~/.netrc`, are outside what a hook can see.

## Consequences

- Rules name places, not spellings, and hold for every spelling of the same file.
- A path the walk cannot resolve is unknown, and ADR 2 says which rules ask from unknown.
- An unmodeled program that changes a path it does not name, or that loads configuration an agent
  planted earlier, is out of reach. That belongs to the sandbox.
- Retargeting a path between the decision and the run is out of scope, as with every hook.

## References

- [docs/plan.md](../docs/plan.md), "Paths" and "Non-goals"
- #109, #135, #136
