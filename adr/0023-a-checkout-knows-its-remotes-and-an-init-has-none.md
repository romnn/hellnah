# 23. A checkout knows its remotes, and a repository `git init` makes in the command has none

**Status:** accepted · **Date:** 2026-12-16

## Context

Agents build throwaway repositories for tests and reproductions, and two common rules cannot
leave them alone: an ask on a commit identity set on the command line, and an ask on a checkout
outside the repositories a policy lists in `git.repo` (#297). A repository without remotes reaches
no one until a remote is added, which the policy already guards (ADR 22), so a policy wants to
tell such a repository apart. G7 leaves every repository unknown after a git call that does more
than read, and ADR 22 lets only a clone give the checkout it makes a fact, which any later change
then forgets, a first commit included.

## Decision

- `git.remotes` is the names of the remotes of the checkout a git call acts on, on every git
  subcommand that has `git.checkout`: each `NAME` of a `remote.NAME.*` setting, read as ADR 16
  reads the repository, under G7's conditions. A remote without a URL counts, as git counts it.
- A `git init` in the command gives the checkout it makes `[]`. This narrows G7 for that fact, at
  that path, and only for a trusted git with no option before the subcommand, an init with at most
  one literal operand and no option but `-q`, `-b`, `--object-format` and `--ref-format`, in a
  directory whose `.git` the snapshot shows absent, since git keeps the config of a repository it
  initializes again and a template may hold remotes; on the path where the init succeeded; at the
  directory git enters, through a symlink to it.
- Both an init's `[]` and a clone's remote need the setup git gives a new repository to be the one
  the call was decided on: a trusted git whose user config is known, as the repository lookup
  needs it, and no earlier step in the command that may change it, as a git or gh call that does
  more than read or a change to the user or system config file may.
- A clone that ADR 22 lets give its checkout a repository gives it its remote too: the one `-o`
  names, or `origin`, whatever the source's repository is.
- What an init or a clone gives its checkout holds until a later step that may change it. A commit
  by a trusted git that makes its branch, ADR 21's `HeadBranch` change, changes refs and no config,
  so the checkout keeps its remotes and its repository across it; any other change, an untrusted
  git's included, forgets both, as ADR 22 says.

## Consequences

- A policy can leave identities and checkouts in a repository without remotes to the harness, in
  one made by an earlier call and in one `git init` makes in the same command.
- `clone.defaultRemoteName` and an `includeIf` for a new checkout's path are the user's
  configuration, taken as given (ADR 20, X6).
- A write after the init, as `printf … > a.rs` is, forgets the checkout's remotes, as any named
  change forgets what a clone gave (ADR 22), and so does a call with `-c`, which hellnah does not
  read through.

## References

- #297, #290; ADR 16, ADR 20 (amends G7), ADR 21, ADR 22.
