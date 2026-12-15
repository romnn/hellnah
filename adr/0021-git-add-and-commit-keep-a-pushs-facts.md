# 21. `git add` and `git commit` keep the repository facts a later step reads

**Status:** accepted · **Date:** 2026-12-15

## Context

ADR 20's G7 left a repository's state unknown after any git or gh call not shown to only read. A
push written after a `git add` or `git commit` in the same command therefore lost `git.pushed`,
`git.force`, `git.pinned_lease`, `git.checkout` and `git.rebasing`, so a policy could not tell a
pull request's branch push from a push to the default branch, though committing and pushing in one
command is how agents publish a branch (#278).

What a later step reads of a repository is the name `HEAD` gives, the config, the names of refs,
the rebase state and the checkouts. `git add` changes only the index, and `git commit` the index
and the tip of the branch `HEAD` names, which it creates on an unborn `HEAD`, unless it fails or
only reports, as `--dry-run` does. Neither changes the rest; their hooks and message settings are
the user's configuration, trusted as ADR 19 trusts it.

## Decision

- A git or gh model reports what a call may change of that state: nothing, the branch an unborn
  `HEAD` names, or anything. `git add` changes nothing of it, unless `--edit` hands its patch to
  an editor; `git commit` may make `HEAD`'s branch; every other call that may do more than read,
  and every call whose options the model cannot all place, may change anything.
- A later step keeps every fact that reads none of what was changed. A commit whose `HEAD` names
  a branch that is there, or is detached, changes none of it. On an unborn `HEAD`, whether it
  makes the branch, which every worktree of the repository then sees, depends on whether it
  succeeds, which the command does not settle, so it may change anything. The snapshot reads
  `HEAD`'s branch, so that it tells an unborn `HEAD` apart.
- `git add` and `git commit` read the paths their pathspecs and message files name, a symlink
  itself as git stages it, and write none, so no path they name hides the repository either.
  `git add --intent-to-add` reads no content, and its paths stay unknown.
- A git or gh the policy does not trust may change anything, as before.

## Consequences

- `git add -A && git commit -qm x && git push` keeps the push's facts, and a force push after a
  commit still denies.
- `git checkout`, `git switch`, `git config`, `git fetch` and every other call keep leaving the
  repository unknown.
- The first push of a new repository, `git commit -m init && git push -u origin main`, still asks.

## References

- #278; ADR 16, ADR 19, ADR 20 (amends G7).
