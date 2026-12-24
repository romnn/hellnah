# 32. A fetch, a push and GitHub calls keep a push's facts

**Status:** accepted · **Date:** 2026-12-24

## Context

ADR 24 counts `git fetch` as a local change, which leaves every repository fact but `git.repo` and
`git.remotes` unknown, and lets `git push` and every gh call that writes change anything. So
`git fetch -q origin main && git push`, `git push origin feat; git push origin other` and
`gh pr edit 1 --title x && git push` left the push with no facts, and a rule on pushes asked about
each. In two days of one decision log, 21 of 118 unsettled pushes of an ordinary branch followed a
fetch, a rebase, a switch, another push or a gh write (#359).

A fetch into remote-tracking refs and tags, and a push that sets no upstream, leave `HEAD`, the
local branches and the config alone, and the facts of a push read refs only by name: the local
refs its sources name, `HEAD`'s branch, and each remote's `HEAD` for `git.remote_default`. A gh
command such as `gh pr edit` changes nothing of the checkout it runs in.

## Decision

- A git call may also add or move a repository's refs and change nothing else of it: it removes
  no ref and changes neither `HEAD`, the config, nor a remote's `HEAD`, a reach between nothing
  and a local change. A trusted git does so in `git fetch` with ADR 24's options, neither
  `--prune` nor `--prune-tags`, and at least one refspec, each without `:`, which git stores
  where the remote's mapping puts it and which leaves the refs it does not fetch alone, and in
  `git push` with a parse it reads, no `--set-upstream`, a refspec it names, since
  `push.autoSetupRemote` sets an upstream only on a push that names none, and nothing it deletes,
  so no `--delete`, `--prune`, `--mirror` or `:dst` refspec, since a deletion removes the
  remote-tracking ref too, which a remote's `HEAD` may name. Either holds only in a repository
  with no submodule, whose worktree shows no `.gitmodules` and whose common git directory no
  `modules`, since git may fetch or push a submodule with its own refspecs and settings, which
  may prune. `git fetch origin`, `--all`, a refspec with a
  destination, a fetch that prunes, and any such call in a repository with submodules stay a
  local change.
- After such a change, a later call keeps what git reports of the repository, and a push keeps
  what it reads only where every source it names is `HEAD` or one local branch, as git's own
  source lookup finds it. A ref the change adds can only make such a name ambiguous, where git
  refuses the push, while it may make a missing name a ref, a tag move, or a name that is two
  refs one. Every other source, a tag, an object id or a remote-tracking ref, leaves the push
  unknown. `git.remote_default` holds, since no such change touches a remote's `HEAD`. What a
  checkout reads of a name stays unknown.
- gh's `pr edit`, `pr ready`, `pr comment`, `pr review`, and the `issue` commands that write
  (`create`, `edit`, `comment`, `close`, `reopen`, `lock`, `unlock`, `pin`, `unpin`, `transfer`,
  `delete`) change no repository. Every other gh call that may write still may change anything:
  `gh pr merge` and `gh pr close` may delete or switch a branch, `gh pr create` may push and add
  a remote, and `gh issue develop` may make one.

## What this amends

- **ADR 24.** `git fetch` and `git push` record the narrower change above where their words
  allow, and gh's GitHub-only commands record none.

## Consequences

- `git fetch -q origin main && git push`, `git push origin feat; git push origin other` and
  `gh pr ready 1; git push` keep the push's facts.
- `git fetch origin && git push`, `git fetch -q origin main && git push origin v1`,
  `git push -u origin feat; git push origin main` and `git switch main && git push` leave the push
  unknown.
- In a repository with submodules, a fetch or a push before a push leaves it unknown, as before.
  A submodule cloned by hand into a path the superproject records, with neither, is one agents
  do not set up (X7).

## References

- #359; ADR 20 (G7), ADR 21, ADR 24, ADR 30
