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

- A git call may also change a repository's remote-tracking refs, tags and `FETCH_HEAD` alone, a
  reach between nothing and a local change. A trusted git does so in `git fetch` with ADR 24's
  options when each refspec is `tag NAME` or has no destination or one under `refs/remotes/` or
  `refs/tags/`, and in `git push` with a parse it reads, no `--set-upstream`, and a refspec it
  names, since `push.autoSetupRemote` sets an upstream only on a push that names none.
- After such a change, a later call keeps what git reports of the repository, and a push keeps
  what it reads where nothing the change may have done can matter to it: every source it names
  is a ref that is there, which the change can only move, remove or make ambiguous, where git
  refuses the push, while a missing name may become a ref, as a fetched tag does; every remote's
  fetch mapping, through which a fetch and a push write, writes only remote-tracking refs or
  tags; and no `followRemoteHEAD` is `always`, so a fetch only makes a remote's missing `HEAD`,
  which stays unknown. The refs stay as the snapshot shows them: leaving one out would read as
  absent, which a push mapping takes for "applies to nothing". What a checkout reads of a name,
  which remote-tracking branches may make a revision, stays unknown.
- gh's `pr edit`, `pr ready`, `pr comment`, `pr review` and `issue` commands but `issue develop`
  change no repository. Every other gh call that may write still may change anything:
  `gh pr merge` and `gh pr close` may delete or switch a branch, `gh pr create` may push and add
  a remote, and `gh issue develop` may make a branch.
- A fetch into a local branch, a push with `--set-upstream` or that names no refspec, a switch and
  a rebase stay ADR 24's local change or more.

## What this amends

- **ADR 24.** `git fetch` and `git push` record the narrower change above where their words
  allow, and gh's GitHub-only commands record none.

## Consequences

- `git fetch -q origin main && git push`, `git push origin feat; git push origin other`,
  `git push origin main && git push origin v1` and `gh pr ready 1; git push` keep the push's
  facts, while `git fetch --tags origin && git push origin v2`, for a tag `v2` not there yet,
  leaves the push unknown.
- A remote's `HEAD` a fetch with `--prune` leaves dangling, after the remote renamed its default
  branch in the same command, keeps the old name; that needs a rename between two steps of one
  command.
- `git fetch origin '+refs/heads/*:refs/heads/*' && git push`, `git switch main && git push` and
  `git push -u origin feat; git push origin main` still leave the push with no facts.

## References

- #359; ADR 20 (G7), ADR 21, ADR 24, ADR 30
