# 30. Repository facts hold across changes to paths git does not read

**Status:** accepted · **Date:** 2026-12-23

## Context

G7 made every repository fact unknown after an earlier step whose words change a path, whatever
the path. ADR 20's own case table says `cargo test && git push origin feat` keeps the push's
facts, but a program without a model has an unknown effect on each path its words name, so
`cargo test` changes `./test`, and the push lost them. So did a push after a commit message
written to `/tmp/msg`, a `mkdir -p` of a scratch directory, or a `sed -i` of a tracked file. In two
days of one decision log, 126 of 456 asks were a push whose facts were unsettled, and in 62 of them
such a step was the only cause (#357).

ADR 24 already placed each changed path for `git.repo` and `git.remotes`, but gave up on any
change in the worktree, since a file there may be a config include.

## Decision

- A repository fact a git or gh call reads, `git.checkout`, `git.rebasing`, `git.repo`,
  `git.remotes`, the facts of a push and what `git checkout NAME` finds, holds across an earlier
  step unless that step changed or opened for output a place git reads it from:
  - the repository's git directory, or the one its worktrees share;
  - the `.git` git looks for in the directory it runs in and in each one above it, up to the top
    of the worktree;
  - a file git reads settings from, as `git config --list --show-origin` names them, the user's
    config files wherever git would read them, and every file an `include.path` or
    `includeIf.*.path` names, whatever its condition and whether the file is there or not;
  - or a directory above one of these.
- A symlink the command makes may lead a file git reads elsewhere, so it leaves them unknown, as
  does a step the walk cannot place. An open lands on the file the walk resolves (#352).
- Every other path holds nothing git reports, in the worktree too.
- What ADRs 21 and 24 say of git and gh calls stands: after a local change only `git.repo` and
  `git.remotes` stay known.

## What this amends

- **ADR 20, G7.** A repository fact is unknown after a step that changes a place git reads it
  from, not after any named change.
- **ADR 24.** The worktree no longer leaves `git.repo` and `git.remotes` unknown, and an include
  whose file is not there yet counts, outside the worktree too, which its consequences had left
  to X7.

## Consequences

- `cargo test && git push`, `cat > /tmp/msg <<'EOF' … EOF` before a commit and a push, and
  `sed -i … README.md && git commit -qam x && git push` keep the push's facts.
- A write to `.git/config`, `.git/HEAD`, a ref, `~/.gitconfig` or a file an include names, a
  `mkdir` of a `.git` between where git runs and the top of the worktree, and a symlink still
  leave them unknown.
- The lookup asks git for its settings with their values, to read the includes, once per
  directory a git call runs in.

## References

- #357, #352
- ADR 16, ADR 20, ADR 21, ADR 24
