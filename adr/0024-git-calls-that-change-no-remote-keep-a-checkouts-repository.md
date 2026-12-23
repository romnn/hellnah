# 24. Git calls that change no remote keep a checkout's repository and remotes

**Status:** accepted · **Date:** 2026-12-17

## Context

`git.repo` (ADR 22) and `git.remotes` (ADR 23) come from a repository's remotes, read under G7,
which leaves every repository unknown after a git call that may do more than read. Agents clean
up after a merge in one command, `git switch -q main && git merge -q --ff-only origin/main &&
git branch -D feature`, and a policy that loosens a rule in the repositories it lists then asks
there, although no step touched a remote (#298). The models of these calls also gave their
operands, branch names, commits and remotes, the fallback's unknown path effects, each of which
alone left every repository unknown.

## Decision

- A git call records how far it may change repository state: nothing, as `git add` does (ADR
  21); the branch an unborn `HEAD` names, as a commit does (ADR 21); its refs, `HEAD`, worktrees,
  index, work tree, branch settings and identity and none of its remotes; or anything.
- The third, a local change, is what a trusted git does in `git switch`, `git checkout`,
  `git branch`, `git merge`, `git rebase`, `git cherry-pick` and `git revert` with options the
  model reads, `git fetch` with only the options that fetch what its words name,
  `git worktree remove`, and a `git config` that writes or removes identity keys alone,
  `user.name`, `user.email` and their `author.` and `committer.` twins, in the repository's own
  config (#319). Any other git call, an untrusted git and every gh call may change anything, as
  before.
- After a local change, `git.repo` and `git.remotes` stay what the repository's settings give,
  and every other repository fact stays unknown under G7, as a push's.
- They also need that no step before made a symlink, which may lead a file git read elsewhere,
  changed or opened for output anything in the repository's worktree or git directory, where its
  own config and the files it includes from its tree are, or changed or opened for output a file
  git read settings from, as `git config --list --show-origin` names them, includes among them,
  at the file git opens through its symlinks, or a directory above one. An open for output lands
  on the file the walk resolved it to (#352). The user's config files, `.gitconfig` in the home
  directory git gets and `git/config` in its XDG config home, `~/.config` where that is unset or
  empty, count wherever git would read them,
  since git names only files that hold a setting and a step may make one (#352). A step that may
  change anything, or that the walk cannot place, leaves them unknown.
- The operands of `switch`, `merge`, `rebase`, `cherry-pick`, `fetch` and `branch` name no path,
  so they have no path effects; `merge -F` reads its file; a fetch reads the local repository or
  bundle its first operand may name, since git reads a word that names no remote as a path: any
  word with no URL scheme or `host:` before a `/`, a remote's name included, and a `file://`
  URL's path, unknown where it holds an escape, but not another URL, a relative one from the top
  of the worktree, where git reads it, or at an unknown place where an earlier step may have
  moved that; and `worktree remove`
  deletes the directory it names when the operand is a path git cannot take for the end of a
  worktree's, one that is absolute or starts with `./` or `../`, and a directory of unknown place
  otherwise.

## Consequences

- A policy can loosen a rule in the repositories it lists for the commands agents run to clean
  up after a merge, and `git.remotes` holds across them too.
- An `includeIf.onbranch` that adds a remote on another branch is the user's configuration,
  taken as given (ADR 20, X6), as ADR 22 takes an `includeIf` for a new checkout's path.
- A config file outside the worktree that contributes no setting yet is no origin git names, so
  a write that adds a remote to such an include is missed; such a command is one agents do not
  write (X7). Inside the worktree, every write leaves the facts unknown. ADR 30 counts such an
  include, and keeps the facts across a write elsewhere in the worktree.

## References

- #298, #278; ADR 16, ADR 20 (amends G7), ADR 21, ADR 22, ADR 23.
