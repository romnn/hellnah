# 16. Repository state comes from read-only git, and is unknown on doubt

**Status:** accepted · **Date:** 2026-12-07

## Context

Some decisions need the state of the git repository a command acts on, not only its command line:
which checkout it is, whether a rebase is in progress, and later where a push goes (#111, #112,
#114). That state lives in `.git` files and config files that git reads with its own rules:
includes, worktrees, packed refs and precedence. A command can also change that state before a
later step reads it, as `git checkout main && git push` or `echo x > .git/HEAD; git push` do.

## Decision

- hellnah asks git, and does not read `.git` itself. A read-only `git rev-parse` runs with a
  cleared environment except `HOME`, `--no-optional-locks` and `core.fsmonitor=false`, from the
  git program the walk resolved. The probe never writes, and a missed git rule cannot become a
  wrong answer.
- The answer is a snapshot taken when the call is decided. A lookup that fails, or does not finish
  within one second over the whole decision, is unknown, never a deny (ADR 14).
- Only the filesystem view the walk reads through answers a lookup, once per directory and
  decision. It is unknown when a step before it may have changed what git would report. That is
  the case when the step changed anything, changed a path outside the worktree or under a git
  directory, or ran a program that is not known to leave repository state alone. Only programs
  with a model, and git's own read-only subcommands (`add`, `diff`, `log`, `show`, `status`),
  are known to. So `cargo test && git push` leaves the push's repository unknown: an allow rests
  on that state as a certainty, which a build script could change.
- A step that runs beside the lookup, in a pipeline or in the background, makes the call opaque
  when it may change what git reports (#137).
- An option or variable that points git elsewhere (`--git-dir`, `--work-tree`, `-c`, a `GIT_*`
  variable other than an editor or pager) leaves the repository unknown.
- Policy examples and the corpus declare repositories by value in their fixture, with a rebase in
  progress as a path such as `/w/.git/rebase-merge/`.

## Consequences

- `repo.checkout` and `repo.rebasing` can be read in `when` for git calls. #112 and #114 add the
  push target and the GitHub repository through the same lookup.
- State another process changes between the decision and the run is not seen, as for any path.
- A local `refs/remotes/<remote>/HEAD` can lag the server's default branch; it is what git knows.
- An unmodeled program before a git call costs that call its repository facts.

## References

- #111, #112, #114, #137; ADR 7 (effects land on resolved paths), ADR 14 (every failure is a deny).
