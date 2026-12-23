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
  directory whose `.git` is absent, as the snapshot shows it or an earlier removal left it (ADR 26),
  since git keeps the config of a repository it initializes again and a template may hold
  remotes; on the path where the init succeeded; at the directory git enters, through a symlink
  to it.
- Both an init's `[]` and a clone's remote need what git gives a new repository to be what it
  was when the call was decided, since a `git config` or a write to a config file or a template
  may change it. For both, ADR 24's conditions must hold for the settings git reads outside any
  repository: no earlier git or gh call that may change remotes, no symlink, and no change or
  open for output at a file git reads settings from there, as `git config --list --show-origin`
  names them, or at a directory above one (#319). A clone of a local repository needs them for
  that repository too, whose remotes it reads (#352).
- A clone that ADR 22 lets give its checkout a repository gives it its remote too: the one `-o`
  names, or `origin`, whatever the source's repository is.
- What an init or a clone gives its checkout holds until a later step that may change it. A
  change in its worktree outside its `.git`, where the file a command writes resolves to, keeps
  it: git keeps a new repository's config in its `.git`. A change there, to the checkout's
  directory or above it, or anywhere outside it, where the user's config may set a remote for
  every repository, forgets it. A commit
  by a trusted git that makes its branch, ADR 21's `HeadBranch` change, changes refs and no config,
  so the checkout keeps its remotes and its repository across it; any other change, an untrusted
  git's included, forgets both, as ADR 22 says.

## Consequences

- A policy can leave identities and checkouts in a repository without remotes to the harness, in
  one made by an earlier call and in one `git init` makes in the same command.
- `clone.defaultRemoteName` and an `includeIf` for a new checkout's path are the user's
  configuration, taken as given (ADR 20, X6).
- Making or clearing directories before an init, as `rm -rf $D && mkdir -p $D && cd $D &&
  git init` does, keeps its `[]` (#319). A config file or template that contributes no setting
  yet is no origin git names, so a write that creates one with a remote before the init is missed,
  as ADR 24 misses one outside the worktree; such a command is one agents do not write (X7). The
  user's own config files are not missed: ADR 24 counts them wherever git would read them.
- A write after the init, as `printf … > a.rs` is, keeps the checkout's remotes, and so does a
  commit with an identity set by `-c` (#304, #305) or by git's identity variables, such as
  `GIT_AUTHOR_NAME`, which name no program, repository or config and so leave the call's facts as
  they are (#319). They still keep the call from an allow, as G1 says of any variable
  `plain_variables` does not list.

## References

- #297, #290; ADR 16, ADR 20 (amends G7), ADR 21, ADR 22.
