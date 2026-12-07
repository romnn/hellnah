# 16. Repository state comes from read-only git, and is unknown on doubt

**Status:** accepted · **Date:** 2026-12-07

## Context

Some decisions need the state of the git repository a command acts on, not only its command line:
which checkout it is, whether a rebase is in progress, and later where a push goes (#111, #112,
#114). That state lives in `.git` files and config files that git reads with its own rules:
includes, worktrees, packed refs and precedence. A command can also change that state before a
later step reads it, as `git checkout main && git push` or `echo x > .git/HEAD; git push` do.

## Decision

- hellnah asks git, and does not read `.git` itself. Read-only `git rev-parse` runs with a
  cleared environment except `HOME`, and `XDG_CONFIG_HOME` when the call sets it to a known value (the lookup is unknown otherwise), with trace2 off,
  `--no-optional-locks` and `core.fsmonitor=false`. They run only the git program the walk
  resolved, and only when the policy's `programs` trust it, since the lookup runs it before the
  call is decided. Output that is not exact absolute UTF-8 paths gives no answer.
- The answer is a snapshot taken when the call is decided. A lookup that fails, or does not finish
  within one second over the whole decision and all its shell readings, is unknown, never a deny
  (ADR 14). A probe past the deadline is killed and not waited for.
- Only the filesystem view the walk reads through answers a lookup, once per git program,
  directory and decision. It is unknown when a step before it changed any path, since a path may
  be a config file or a symlink to one, or ran a program not known to leave repository state
  alone. Only the file and text models and plain wrappers are known to; every git call may run
  helpers from its config, `uv run` may build the project first, and any program without a
  model may do anything. So `cargo test && git push` and
  `git status && git push` leave the push's repository unknown: an allow rests on that state as a
  certainty.
- A step that runs beside the lookup, in a pipeline or in the background, makes the call opaque
  when it changes any path or may change repository state (#137).
- An option or variable that points git elsewhere (`--git-dir`, `--work-tree`, `-c`, a `GIT_*`
  variable other than an editor or pager) leaves the repository unknown, and so do `git init` and
  `git clone`, which act on the repository they name.
- A linked worktree's main checkout is the worktree git finds for the shared git directory,
  which `rev-parse` run beside that directory confirms, following `core.worktree`. A
  repository kept apart with `--separate-git-dir` and no `core.worktree` records no other, so
  its main checkout is the directory holding the git directory, as git itself takes it.
- A rebase is in progress as git tells it: `rebase-apply` without `applying`, or else
  `rebase-merge`. A marker that is a symlink leaves it unknown.
- Policy examples and the corpus declare repositories by value in their fixture, with a rebase in
  progress as a path such as `/w/.git/rebase-merge/`.

## Consequences

- `git.checkout` and `git.rebasing` can be read in `when` for git calls that act on the repository
  they find, which `init`, `clone`, `version` and `help` do not, so a rule naming one of those
  fails to load. #112 and #114 add the push target and the GitHub repository through the same
  lookup.
- #174 renamed them from `repo.checkout` and `repo.rebasing`.
- State another process changes between the decision and the run is not seen, as for any path.
- A local `refs/remotes/<remote>/HEAD` can lag the server's default branch; it is what git knows.
- An unmodeled program, a git call or any change before a git call costs that call its
  repository facts.
- git sees only `HOME` from the environment, so a config that `XDG_CONFIG_HOME` supplies, such as
  a `safe.directory` exception, is missed, which leaves the answer unknown.

## References

- #111, #112, #114, #137; ADR 7 (effects land on resolved paths), ADR 14 (every failure is a deny).
