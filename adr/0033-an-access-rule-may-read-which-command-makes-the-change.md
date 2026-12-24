# 33. An access rule may read which command makes the change

**Status:** accepted · **Date:** 2026-12-24

## Context

An `access` rule covers a change whatever program makes it, and its `when` reads only the
location (ADR 2). A rule that guards git's own files, `inside(git_directories)` with
`**/.git/**`, asks on `git worktree remove ../app-fix`, whose `.git` file it deletes, although git
refuses to remove a worktree with changes unless `--force`. Exempting the worktrees' directory
loses the ask on `rm -rf` of one, and a `command = "rm"` rule beside it asks for every `rm` whose
words it cannot settle. 34 of 456 asks in two days of one decision log were `git worktree remove`
of a finished worktree (#365).

## Decision

- An access rule's condition may call `by(command, …)`: whether the program that makes the change
  is one of the commands it names. Each argument is a command as a `command` rule names one,
  checked at load the same way, in quotes or in a `[let]` list, and a run matches it as a
  `command` rule's subject matches it, unknown where the run's words may make it the command.
- A change a tool or a redirection makes has no program, so `by()` is false for it: in
  `git worktree remove ../app-fix 2> .git/log`, the shell writes `.git/log`, not git.
- A rule keeps its one subject. `by()` only narrows an access rule's condition, so a `command`,
  `tool` or `call` rule refuses it at load, and what counts as safe stays the policy's (ADR 6).
- A `[let]` list may take a predicate's name, since a condition only calls a predicate, so a
  new predicate never breaks a policy that loads.

## What this amends

- **ADR 2.** An `access` rule's condition reads the command a change comes from through `by()`,
  besides its location.

## Consequences

- `!by("git worktree")` beside `inside(git_directories)` lets `git worktree remove` go to the
  harness, while `rm -rf ../app-fix` and `echo x > .git/HEAD` still ask.
- git's model reads one subcommand word, so `by()` names `git worktree`, as a `command` rule does;
  a `command = "git worktree"` rule reads `arg("remove")` and `flag("--force")`.

## References

- #365; ADR 2, ADR 6
