# 22. A checkout is the github.com repository its remotes name, and a clone passes its source's on

**Status:** accepted · **Date:** 2026-12-16

## Context

Some repositories are worked almost entirely by agents, and a policy should be able to be looser
there, letting `git checkout -b <branch> <rev>` run in any checkout of one while every other
checkout still asks (#290). Such a repository has a persistent checkout and many throwaway clones,
on several disks and machines, so no path names it. ADR 18 settled that a repository is its
github.com name, never a checkout path, but gave a name only to `git push` and `gh pr merge`, as
the repository the call requests. A checkout and the repository a push goes to can differ: a
remote may fetch from one URL and push to another.

Agents also clone and work in the clone in one command,
`git clone -q /data/work /data/land && cd /data/land && git checkout -q -b land HEAD`, and G7
leaves every repository unknown after the clone, so without more no step in such a command has a
name.

## Decision

- `git.repo` is the github.com repository of the checkout a git call acts on, as `owner/name` in
  lowercase, on every git subcommand that has `git.checkout`, `git push` included. The name a
  push requests, which ADR 18 called `git.repo`, is now `git.push_repo`.
- It comes from the checkout's remotes, read as ADR 16 reads the repository, under G7's
  conditions. A remote counts by its fetch URL, its first `url` after the last empty one, which
  clears the list; `pushurl` and `pushInsteadOf` play no part. A URL that ADR 18 proves to be on
  github.com names that repository. An absolute path that is a repository's worktree stands for
  that repository's remotes, followed until every repository reached is read once, within the
  decision's lookup budget. The name is known when the remotes name exactly one repository; none,
  several, an `insteadOf` rewrite, a remote helper, any other URL, a relative path, a path through
  `..`, which git resolves after the symlinks before it, or a path inside a repository rather than
  its own leave it unknown, as does a bare repository or a git directory, which the repository
  lookup does not read.
- A `git clone` in the command gives the checkout it makes its source's name: the one a github.com
  URL names, or the one a local repository's remotes name, read before the clone. This narrows G7
  for that one fact, at that one path, and only:
  - for a trusted git with no option before the subcommand, a clone with literal source and
    destination and only options that pick what it fetches, how a local clone stores it (#367)
    and how much it prints, so that the new checkout's only remote is its source;
  - for a destination absent in the snapshot and after the steps before, since a clone into a
    directory that is there may fail and leave it as it was, and when no earlier step may have
    changed what git gives the clone, as a URL rewrite would, under ADR 23's conditions (#352);
  - on the path where the clone succeeded, so that after `;` a step that may run where the shell
    started has no name, unless errexit ends the shell where the clone fails;
  - until a later change in the command that ADR 23 does not keep, which leaves it unknown
    again.
- The clone's path is a directory the walk can enter, for the same span. The clone's other effects
  stay unknown, as for any word of a call the model does not read, so a source or destination
  with `..` after a named directory changes everything and leaves no name.

## Consequences

- A policy can let a checkout run in the repositories a `[let]` list names, in persistent
  checkouts and in clones made in the same command with `&&`.
- Each call reads the remotes as it finds them, so a call that changes them can point any checkout
  at a listed repository for the calls after it. The policy guards that: the docs pair the example
  with rules that ask before `git remote add`, `set-url`, `rename` and `remove`, and before any
  setting under `remote.` or `url.`.
- Settings the user's own config gives a new clone, as an `includeIf` for its path may, are the
  user's configuration, taken as given (ADR 20, X6).
- A rule that read `git.repo` on `git push` as the repository the push requests reads
  `git.push_repo` now. An old rule still loads and reads the checkout's repository instead, which
  differs where a remote's push URL leads elsewhere, or in a fork that fetches from several
  repositories and pushes to one; the changelog marks the rename as breaking.

## References

- #290, #114; ADR 16, ADR 18, ADR 20 (amends G7), ADR 21.
