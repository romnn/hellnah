# 19. `read_only` comes from a complete account, and defaults to unknown

**Status:** accepted · **Date:** 2026-12-07

## Context

A policy should allow reading with one rule, `command = "*"`, `when = "read_only"`, instead of
naming every reader, and leave what a chain writes to its other rules (#79). A model lists the path
effects it found, but an empty list means three things: a call that surely does nothing, a call the
model does not read, and a call whose changes lie outside paths. `git reset --hard` reads with
certainty and has no path effect, yet it changes the index and the worktree. So the list of effects
alone cannot say that a call only reads.

## Decision

- A model states whether its account of a call is complete, in one field of its behavior:
  whether the call changes state that neither its effects nor its children show. `no` means the
  effects and children are everything the call does, `yes` a known change such as a commit, a
  merged pull request or `kubectl apply`, and the default is unknown.
- `read_only` is worked out in one place from that account:
  - `no` when the account says `yes`, an effect writes, deletes or executes, or the call runs a
    command;
  - `yes` only when the account is complete, every effect reads or lists, and the call runs
    nothing, opaque code included;
  - unknown otherwise, which a program without a model always is.
- Bookkeeping is no change: state a tool keeps for itself and rebuilds on its own, such as
  kubectl's discovery cache, gh's log cache and git's refresh of the index's stat data. File
  content, refs, config, the object store, the worktree and anything remote are changes.
- Programs the user's own configuration names, such as a credential helper, a textconv driver or a
  pager, are trusted. Options on the command line that turn one on, such as `--show-signature`,
  `--ext-diff` or a format with `%G`, leave the account open.
- hellnah assumes a command an agent runs writes to no terminal, so no pager starts. An option that
  opens something regardless, such as `--web` or `git --paginate`, leaves the account open.
- The walk caps each run's `read_only` by the redirections and wrappers around it, so a reader whose
  output a redirection or `nohup` sends to a file does not only read. A variable the command line
  sets for a program leaves its `read_only` unknown.
- `read_only` is a built-in name. A `"*"` rule may use it, and a rule that names programs may use
  it only when hellnah models each of them, so `command = "tailscale"` fails to load.

## Consequences

- A model opts in form by form, and every form it does not prove complete stays unknown, so a gap
  leaves a call to the harness rather than allowing it.
- The gh api and kubectl facts are gone; their request guards now decide whether the account is
  complete.
- `cat a > b`, `{ cat a; } > b` and `nohup cat a` are not read-only, while `cat a 2>/dev/null` is.
- `LC_ALL=C sort file` is unknown, and so is a command that `exec` sends to a file.

## References

- #79, #129; ADR 6, ADR 16.
